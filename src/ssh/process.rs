#[cfg(unix)]
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ExitStatus};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::config::Profile;
use crate::platform;
use crate::private_fs;

use super::{OUTPUT_TAIL_LIMIT, SessionResult, SshError};

pub(super) fn prepare_line_directory(line_dir: &Path) -> Result<(), SshError> {
    private_fs::create_private_dir(line_dir).map_err(|source| SshError::CreateLineDirectory {
        path: line_dir.to_path_buf(),
        source,
    })?;

    #[cfg(unix)]
    {
        let known_hosts = line_dir.join("known_hosts");
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&known_hosts)
            .map_err(|source| SshError::CreateLineDirectory {
                path: line_dir.to_path_buf(),
                source,
            })?;
        private_fs::set_private_mode(&known_hosts, 0o600).map_err(|source| {
            SshError::CreateLineDirectory {
                path: line_dir.to_path_buf(),
                source,
            }
        })?;
    }

    Ok(())
}

pub(super) fn resolve_path(line_dir: &Path, path: &Path) -> PathBuf {
    line_dir.join(path)
}

pub(super) fn destination(profile: &Profile) -> String {
    // OpenSSH accepts bare IPv6 literals in destination position. Brackets
    // belong to the convenient `[address]:port` input syntax, not to the
    // actual hostname passed to ssh.
    let host = profile.host.trim();
    let host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host)
        .to_owned();

    if profile.username.trim().is_empty() {
        host
    } else {
        format!("{}@{host}", profile.username.trim())
    }
}

pub(super) fn spawn_stderr_reader(
    stderr: ChildStderr,
    forward_live: bool,
) -> JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || read_tail(stderr, forward_live))
}

/// Read an output stream on a helper thread and deliver its bounded tail over
/// a channel.
///
/// Unlike joining a reader thread directly, receiving from this channel can
/// observe cancellation and a wall-clock deadline. Background probes use it
/// so a descendant that inherits a pipe cannot keep a worker blocked forever.
pub(super) fn spawn_tail_stream<R>(mut reader: R, forward_live: bool) -> TailStream
where
    R: Read + Send + 'static,
{
    let (sender, receiver) = mpsc::sync_channel(1);
    let snapshot = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::clone(&snapshot);
    thread::spawn(move || {
        let _ = sender.send(read_tail_with_snapshot(
            &mut reader,
            forward_live,
            Some(&writer),
        ));
    });
    TailStream { receiver, snapshot }
}

/// A bounded output stream plus a live snapshot of the bytes read so far.
pub(super) struct TailStream {
    pub(super) receiver: Receiver<io::Result<Vec<u8>>>,
    snapshot: Arc<Mutex<Vec<u8>>>,
}

impl TailStream {
    /// Copy the current bounded tail without waiting for EOF. A terminated
    /// command may still have output that has already been consumed by the
    /// reader thread.
    pub(super) fn snapshot(&self) -> Vec<u8> {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

fn read_tail(reader: impl Read, forward_live: bool) -> io::Result<Vec<u8>> {
    read_tail_with_snapshot(reader, forward_live, None)
}

fn read_tail_with_snapshot(
    mut reader: impl Read,
    forward_live: bool,
    snapshot: Option<&Mutex<Vec<u8>>>,
) -> io::Result<Vec<u8>> {
    let mut tail = Vec::with_capacity(OUTPUT_TAIL_LIMIT);
    let mut buffer = [0_u8; 8192];

    loop {
        let bytes_read = reader.read(&mut buffer)?;
        if bytes_read == 0 {
            break;
        }

        // Forward diagnostics as they arrive. This must not depend on
        // stderr being a terminal: direct CLI users may redirect it to a
        // file or pipe. A closed parent stderr must not prevent us from
        // draining the pipe and allowing ssh to exit.
        if forward_live {
            let mut output = io::stderr().lock();
            let _ = output.write_all(&buffer[..bytes_read]);
            let _ = output.flush();
        }

        if bytes_read >= OUTPUT_TAIL_LIMIT {
            tail.clear();
            tail.extend_from_slice(&buffer[bytes_read - OUTPUT_TAIL_LIMIT..bytes_read]);
        } else {
            let overflow = tail
                .len()
                .saturating_add(bytes_read)
                .saturating_sub(OUTPUT_TAIL_LIMIT);
            if overflow > 0 {
                tail.drain(..overflow);
            }
            tail.extend_from_slice(&buffer[..bytes_read]);
        }
        if let Some(snapshot) = snapshot {
            *snapshot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = tail.clone();
        }
    }

    Ok(tail)
}

pub(super) fn wait_for_child(
    child: &mut Child,
    cancel: Option<&AtomicBool>,
) -> Result<(ExitStatus, bool), SshError> {
    let outcome = wait_for_child_until(child, cancel, None)?;
    Ok((outcome.status, outcome.cancelled))
}

pub(super) struct WaitOutcome {
    pub(super) status: ExitStatus,
    pub(super) cancelled: bool,
    pub(super) timed_out: bool,
}

/// Wait for a child while honoring cancellation and an optional hard deadline.
///
/// Once either condition fires, the child's process tree is terminated and
/// the wait continues until the root child is reaped. This keeps the same
/// cleanup guarantee as [`wait_for_child`] for bounded background probes.
pub(super) fn wait_for_child_until(
    child: &mut Child,
    cancel: Option<&AtomicBool>,
    timeout: Option<Duration>,
) -> Result<WaitOutcome, SshError> {
    if cancel.is_none() && timeout.is_none() {
        let status = child.wait().map_err(SshError::Wait)?;
        return Ok(WaitOutcome {
            status,
            cancelled: false,
            timed_out: false,
        });
    }
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    let mut cancelled = false;
    let mut timed_out = false;
    loop {
        if !cancelled && !timed_out && cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed)) {
            platform::current().terminate_child_tree(child);
            cancelled = true;
        } else if !timed_out && deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            platform::current().terminate_child_tree(child);
            timed_out = true;
        }
        match child.try_wait().map_err(SshError::Wait)? {
            Some(status) => {
                return Ok(WaitOutcome {
                    status,
                    cancelled,
                    timed_out,
                });
            }
            None => thread::sleep(Duration::from_millis(25)),
        }
    }
}

pub(super) fn collect_stderr(reader: JoinHandle<io::Result<Vec<u8>>>) -> Result<String, SshError> {
    let bytes = reader
        .join()
        .map_err(|_| SshError::StderrReaderPanicked)?
        .map_err(SshError::ReadStderr)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(super) fn session_result(status: ExitStatus, stderr_tail: String) -> SessionResult {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        SessionResult {
            exit_code: status.code(),
            signal: status.signal(),
            stderr_tail,
        }
    }

    #[cfg(not(unix))]
    {
        SessionResult {
            exit_code: status.code(),
            signal: None,
            stderr_tail,
        }
    }
}

pub(super) fn exit_status_parts(status: ExitStatus) -> (Option<i32>, Option<i32>) {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        (status.code(), status.signal())
    }

    #[cfg(not(unix))]
    {
        (status.code(), None)
    }
}

pub(super) fn bounded_lossy(bytes: &[u8]) -> String {
    let start = bytes.len().saturating_sub(OUTPUT_TAIL_LIMIT);
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}
