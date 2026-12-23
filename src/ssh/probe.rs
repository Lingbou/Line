use std::{
    io,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{RecvTimeoutError, TryRecvError},
    },
    time::{Duration, Instant},
};

use crate::platform;

use super::{
    SshError, SshRunner,
    process::{TailStream, spawn_tail_stream, wait_for_child_until},
    runner::{spawn_openssh, validate_openssh_version},
};

/// Result of waiting for a bounded output stream.
pub(super) enum StreamOutcome {
    Ready(io::Result<Vec<u8>>),
    Cancelled,
    TimedOut,
    Panicked,
}

/// Result of enforcing the saved-password OpenSSH baseline before a probe.
pub(super) enum VersionGate {
    Supported,
    Cancelled,
    TimedOut,
}

/// Ensures a probe's whole process group is gone before the worker returns,
/// even when the OpenSSH root exits before one of its descendants.
pub(super) struct IsolatedProcessGroup {
    root_pid: u32,
}

impl IsolatedProcessGroup {
    pub(super) fn new(root_pid: u32) -> Self {
        Self { root_pid }
    }

    pub(super) fn terminate(&self) {
        platform::current().terminate_probe_process_group(self.root_pid);
    }
}

impl Drop for IsolatedProcessGroup {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Wait for a bounded helper reader while observing cancellation and a
/// wall-clock deadline.
pub(super) fn wait_for_stream(
    stream: &TailStream,
    cancel: Option<&AtomicBool>,
    deadline: Instant,
) -> StreamOutcome {
    loop {
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed)) {
            return StreamOutcome::Cancelled;
        }
        match stream.receiver.try_recv() {
            Ok(result) => return StreamOutcome::Ready(result),
            Err(TryRecvError::Disconnected) => return StreamOutcome::Panicked,
            Err(TryRecvError::Empty) => {}
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return StreamOutcome::TimedOut;
        }
        match stream
            .receiver
            .recv_timeout(remaining.min(Duration::from_millis(25)))
        {
            Ok(result) => return StreamOutcome::Ready(result),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return StreamOutcome::Panicked,
        }
    }
}

impl SshRunner {
    /// Enforce OpenSSH 8.4+ for saved-password profiles within the probe's
    /// shared cancellation and deadline budget.
    pub(super) fn check_password_capability(
        &self,
        cancel: Option<&AtomicBool>,
        deadline: Instant,
    ) -> Result<VersionGate, SshError> {
        let mut probe = Command::new(&self.ssh_program);
        probe.arg("-V");
        probe.stdin(Stdio::null());
        probe.stdout(Stdio::piped());
        probe.stderr(Stdio::piped());
        platform::current().isolate_probe_process_group(&mut probe);
        platform::current().reset_child_signals(&mut probe);

        let mut child = spawn_openssh(&mut probe)?;
        let _process_group = IsolatedProcessGroup::new(child.id());
        let stdout = spawn_tail_stream(
            child
                .stdout
                .take()
                .expect("stdout was configured as piped before probing ssh"),
            false,
        );
        let stderr = spawn_tail_stream(
            child
                .stderr
                .take()
                .expect("stderr was configured as piped before probing ssh"),
            false,
        );
        let remaining = deadline.saturating_duration_since(Instant::now());
        let outcome = wait_for_child_until(&mut child, cancel, Some(remaining))?;
        if outcome.cancelled {
            return Ok(VersionGate::Cancelled);
        }
        if outcome.timed_out {
            return Ok(VersionGate::TimedOut);
        }

        let stdout = match wait_for_stream(&stdout, cancel, deadline) {
            StreamOutcome::Ready(Ok(bytes)) => bytes,
            StreamOutcome::Ready(Err(error)) => return Err(SshError::VersionProbe(error)),
            StreamOutcome::Cancelled => return Ok(VersionGate::Cancelled),
            StreamOutcome::TimedOut => return Ok(VersionGate::TimedOut),
            StreamOutcome::Panicked => {
                return Err(SshError::VersionProbe(io::Error::other(
                    "OpenSSH version stdout reader terminated unexpectedly",
                )));
            }
        };
        let stderr = match wait_for_stream(&stderr, cancel, deadline) {
            StreamOutcome::Ready(Ok(bytes)) => bytes,
            StreamOutcome::Ready(Err(error)) => return Err(SshError::VersionProbe(error)),
            StreamOutcome::Cancelled => return Ok(VersionGate::Cancelled),
            StreamOutcome::TimedOut => return Ok(VersionGate::TimedOut),
            StreamOutcome::Panicked => {
                return Err(SshError::VersionProbe(io::Error::other(
                    "OpenSSH version stderr reader terminated unexpectedly",
                )));
            }
        };

        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
        validate_openssh_version(&text)?;
        Ok(VersionGate::Supported)
    }
}
