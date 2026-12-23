//! OpenSSH execution for a connection profile.
//!
//! The TUI deliberately does not implement an SSH protocol stack. This
//! module is the seam between the rest of the application and the system
//! `ssh` executable. Keeping that seam here gives us terminal compatibility
//! while still making invocation and result handling testable.
//!
//! Password profiles use OpenSSH's `SSH_ASKPASS` protocol. In V1 the saved
//! plaintext password is placed in the environment of the short-lived `ssh`
//! process and its askpass child. It is never placed in argv, diagnostics, or
//! logs, but another process running as the same OS user may be able to inspect
//! it through `/proc`; this is an explicit consequence of V1's plaintext,
//! convenience-first credential model.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

use crate::config::ValidationError;

mod askpass;
mod batch;
mod health;
mod host_keys;
mod probe;
mod process;
mod runner;

pub use askpass::askpass_entrypoint;
pub use batch::{
    BATCH_COMMAND_MAX_CONCURRENCY, BATCH_COMMAND_TIMEOUT, BatchCommandRun, CommandResult,
};
pub use health::{HEALTH_CHECK_MAX_CONCURRENCY, HealthCheckBatch, HealthStatus, HealthUpdate};
pub use host_keys::is_host_key_changed;
pub use runner::SshRunner;

/// OpenSSH is given ten seconds for DNS/TCP connection establishment.
pub const CONNECT_TIMEOUT_SECONDS: u16 = 10;

/// Maximum output tail retained for one process stream.
pub const OUTPUT_TAIL_LIMIT: usize = 16 * 1024;

/// Maximum amount of stderr retained after a session exits. Stderr is still
/// forwarded live to the user's terminal; this bound only limits the text the
/// TUI may show in its post-session error panel.
pub const STDERR_TAIL_LIMIT: usize = OUTPUT_TAIL_LIMIT;

/// Errors raised while preparing or running OpenSSH.
#[derive(Debug, Error)]
pub enum SshError {
    #[error("could not determine the line executable: {0}")]
    CurrentExecutable(#[source] io::Error),

    #[error("could not check the installed OpenSSH version: {0}")]
    VersionProbe(#[source] io::Error),

    #[error("Line password login requires OpenSSH 8.4 or newer; found {0}")]
    UnsupportedVersion(String),

    #[error("could not create line directory {path}: {source}")]
    CreateLineDirectory {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("could not start OpenSSH: {0}")]
    Spawn(#[source] io::Error),

    #[error("could not wait for OpenSSH: {0}")]
    Wait(#[source] io::Error),

    #[error("could not read OpenSSH diagnostics: {0}")]
    ReadStderr(#[source] io::Error),

    #[error("OpenSSH diagnostics reader terminated unexpectedly")]
    StderrReaderPanicked,

    #[error("could not start ssh-keygen: {0}")]
    KeygenSpawn(#[source] io::Error),

    #[error("could not wait for ssh-keygen: {0}")]
    KeygenWait(#[source] io::Error),

    #[error(
        "ssh-keygen could not replace the host key (exit code {exit_code:?}, signal {signal:?}): {stderr}"
    )]
    ReplaceHostKeyFailed {
        exit_code: Option<i32>,
        signal: Option<i32>,
        stderr: String,
    },

    #[error("could not lock Line's known-hosts file: {0}")]
    KnownHostsLock(#[source] io::Error),

    #[error("invalid SSH profile: {0}")]
    InvalidProfile(#[from] ValidationError),

    #[error(
        "saved passwords need OpenSSH's SSH_ASKPASS helper, which is unavailable on Windows; use a key for this connection"
    )]
    SavedPasswordsUnsupported,

    #[error("invalid transfer path: {0}")]
    InvalidTransferPath(String),

    #[error("invalid remote command: {0}")]
    InvalidCommand(String),

    #[error("could not read OpenSSH command output: {0}")]
    ReadCommandOutput(#[source] io::Error),

    #[error("OpenSSH command output reader terminated unexpectedly")]
    CommandOutputReaderPanicked,

    #[error("could not read saved connections while resolving jump hops: {0}")]
    JumpProfiles(#[source] crate::config::ConfigError),

    #[error(
        "this connection uses saved connection {profile_id} as a jump host, but that connection no longer exists; edit the chain to repair it"
    )]
    MissingJumpProfile { profile_id: String },

    #[error("a jump host cannot reference the connection it belongs to")]
    SelfReferentialJumpProfile,

    #[error(
        "saved connection \"{name}\" is used as a jump host but stores a password; jump hosts must authenticate with a key"
    )]
    PasswordJumpProfile { name: String },
}

/// Which direction a one-shot file transfer moves data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferDirection {
    Upload,
    Download,
}

impl TransferDirection {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Upload => "Upload",
            Self::Download => "Download",
        }
    }

    #[must_use]
    pub const fn flipped(self) -> Self {
        match self {
            Self::Upload => Self::Download,
            Self::Download => Self::Upload,
        }
    }
}

/// The observable outcome of an SSH child process.
///
/// A non-zero exit status is not an [`SshError`]: authentication failures,
/// host-key changes, and a remote command's exit status are all normal SSH
/// outcomes which the TUI can present to the user and return from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionResult {
    /// Conventional process exit code, if the process exited normally.
    pub exit_code: Option<i32>,
    /// Signal number when the process was terminated by a signal (Unix).
    pub signal: Option<i32>,
    /// The last [`STDERR_TAIL_LIMIT`] bytes of stderr, decoded lossily as
    /// UTF-8. All stderr is forwarded to the terminal while the session is
    /// running.
    pub stderr_tail: String,
}

impl SessionResult {
    /// Whether OpenSSH exited normally with status zero.
    #[must_use]
    pub const fn success(&self) -> bool {
        matches!(self.exit_code, Some(0)) && self.signal.is_none()
    }

    /// Whether the child ended because the user interrupted the terminal.
    #[must_use]
    pub fn interrupted(&self) -> bool {
        crate::platform::current().is_interrupt_signal(self.signal)
    }

    /// Index of the jump hop the OpenSSH diagnostics single out, if any.
    ///
    /// Every hop in a chain runs its own `ssh`, so a failure names the hop it
    /// could not reach. Callers pass the hosts the chain resolved to, in
    /// order. The match is on whole host tokens to keep a short host name from
    /// matching inside a longer address.
    #[must_use]
    pub fn failing_jump_hop(&self, hosts: &[String]) -> Option<usize> {
        hosts
            .iter()
            .position(|host| mentions_host(&self.stderr_tail, host))
    }

    /// Index of the port-forward rule the OpenSSH diagnostics single out.
    ///
    /// OpenSSH prints the listen port on the line that reports a bind or
    /// remote-forward failure. Matching is limited to those lines so an
    /// unrelated diagnostic containing the same number cannot attribute a
    /// failure to the wrong rule.
    #[must_use]
    pub fn failing_port_forward(&self, forwards: &[crate::config::PortForward]) -> Option<usize> {
        let failing_lines: Vec<&str> = self
            .stderr_tail
            .lines()
            .filter(|line| is_port_forward_failure_line(line))
            .collect();
        if failing_lines.is_empty() {
            return None;
        }
        forwards.iter().position(|forward| {
            let port = forward.listen_port().to_string();
            failing_lines
                .iter()
                .any(|line| contains_port_token(line, &port))
        })
    }
}

fn is_port_forward_failure_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("remote port forwarding failed")
        || lower.contains("could not request local forwarding")
        || lower.contains("cannot listen to port")
        || (lower.contains("bind ")
            && (lower.contains("address already in use")
                || lower.contains("permission denied")
                || lower.contains("cannot assign requested address")
                || lower.contains("invalid argument")))
}

fn contains_port_token(line: &str, port: &str) -> bool {
    line.match_indices(port).any(|(start, _)| {
        let before = line[..start].chars().next_back();
        let after = line[start + port.len()..].chars().next();
        !before.is_some_and(|character| character.is_ascii_digit())
            && !after.is_some_and(|character| character.is_ascii_digit())
    })
}

fn mentions_host(diagnostics: &str, host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    diagnostics.match_indices(host).any(|(start, _)| {
        let before = diagnostics[..start].chars().next_back();
        let after = diagnostics[start + host.len()..].chars().next();
        !before.is_some_and(host_token_char) && !after.is_some_and(host_token_char)
    })
}

/// Characters that continue a host or address token in OpenSSH diagnostics.
fn host_token_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | ':')
}

#[cfg(test)]
mod forward_failure_tests {
    use super::*;
    use crate::config::PortForward;

    fn result(stderr: &str) -> SessionResult {
        SessionResult {
            exit_code: Some(255),
            signal: None,
            stderr_tail: stderr.into(),
        }
    }

    #[test]
    fn identifies_the_rule_whose_listen_port_failed_to_bind() {
        let rules = vec![
            PortForward::local(None, 8080, "localhost", 80),
            PortForward::dynamic(None, 1080),
        ];
        let diagnostic = "bind [127.0.0.1]:1080: Address already in use\nchannel_setup_fwd_listener_tcpip: cannot listen to port: 1080\nCould not request local forwarding.\n";

        assert_eq!(result(diagnostic).failing_port_forward(&rules), Some(1));
    }

    #[test]
    fn identifies_a_remote_forward_refusal() {
        let rules = vec![PortForward::remote(
            Some("127.0.0.1".into()),
            9000,
            "localhost",
            3000,
        )];
        let diagnostic = "Error: remote port forwarding failed for listen port 9000\n";

        assert_eq!(result(diagnostic).failing_port_forward(&rules), Some(0));
    }

    #[test]
    fn ignores_diagnostics_that_do_not_report_a_forward_failure() {
        let rules = vec![PortForward::local(None, 8080, "localhost", 80)];
        let diagnostic = "ssh: connect to host 10.0.0.5 port 8080: Connection refused\n";

        assert_eq!(result(diagnostic).failing_port_forward(&rules), None);
    }

    #[test]
    fn does_not_match_a_port_inside_a_longer_number() {
        let rules = vec![PortForward::dynamic(None, 1080)];
        let diagnostic = "bind [127.0.0.1]:10800: Address already in use\n";

        assert_eq!(result(diagnostic).failing_port_forward(&rules), None);
    }
}

#[cfg(test)]
pub(super) mod test_support {
    #[cfg(unix)]
    use std::fs;
    #[cfg(unix)]
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    use std::path::{Path, PathBuf};

    #[cfg(unix)]
    use tempfile::TempDir;

    use crate::config::{AuthMethod, Profile};

    pub(super) fn profile(auth: AuthMethod) -> Profile {
        Profile {
            id: "id".into(),
            name: "Example".into(),
            host: "example.com".into(),
            port: 2222,
            username: "alice".into(),
            jump_chain: Vec::new(),
            forwards: Vec::new(),
            forward_only: false,
            auth,
        }
    }

    #[cfg(unix)]
    pub(super) fn fake_ssh(dir: &TempDir, record: &Path, body: &str) -> PathBuf {
        fake_program(
            dir,
            "fake-ssh",
            &body.replace("$RECORD", &record.display().to_string()),
        )
    }

    /// A fake OpenSSH built from a POSIX shell script.
    #[cfg(unix)]
    pub(super) fn fake_program(dir: &TempDir, name: &str, body: &str) -> PathBuf {
        let path = dir.path().join(name);
        let script = format!("#!/bin/sh\n{body}\n");
        let mut file = fs::File::create(&path).expect("create fake executable");
        file.write_all(script.as_bytes())
            .expect("write fake executable");
        file.sync_all().expect("sync fake executable");
        let mut permissions = file.metadata().expect("fake metadata").permissions();
        permissions.set_mode(0o700);
        file.set_permissions(permissions)
            .expect("chmod fake executable");
        drop(file);
        path
    }
}
