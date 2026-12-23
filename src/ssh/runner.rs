use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;

use uuid::Uuid;

use crate::config::{AuthMethod, ConfigStore, EndpointHop, JumpHop, Profile, Profiles};
use crate::platform;

use super::askpass::{MARKER_ENV, PASSWORD_PREFIX};
use super::process::{
    collect_stderr, destination, prepare_line_directory, resolve_path, session_result,
    spawn_stderr_reader, wait_for_child,
};
use super::{CONNECT_TIMEOUT_SECONDS, SessionResult, SshError, TransferDirection};

/// A configured OpenSSH launcher.
///
/// `line_dir` is normally `~/.line`; relative key paths in a [`Profile`] are
/// resolved beneath it. The launcher disables the user's `~/.ssh/config` but
/// retains system policy, and uses a Line-owned known-hosts file.
#[derive(Clone, Debug)]
pub struct SshRunner {
    pub(super) line_dir: PathBuf,
    pub(super) ssh_program: PathBuf,
    pub(super) ssh_keygen_program: PathBuf,
    scp_program: PathBuf,
    askpass_program: PathBuf,
    pub(super) probe_version: bool,
    forward_stderr: bool,
}

impl SshRunner {
    /// Construct a launcher using the system `ssh` and this process's binary
    /// as the askpass helper.
    pub fn new(line_dir: impl Into<PathBuf>) -> Result<Self, SshError> {
        let askpass_program = std::env::current_exe().map_err(SshError::CurrentExecutable)?;
        let platform = platform::current();
        Ok(Self {
            line_dir: line_dir.into(),
            ssh_program: platform.ssh_program(),
            ssh_keygen_program: platform.ssh_keygen_program(),
            scp_program: platform.scp_program(),
            askpass_program,
            probe_version: true,
            forward_stderr: true,
        })
    }

    /// Inject process paths without exposing test plumbing as production API.
    #[cfg(test)]
    #[must_use]
    #[cfg(unix)]
    pub(super) fn for_test(
        line_dir: impl Into<PathBuf>,
        ssh_program: impl Into<PathBuf>,
        ssh_keygen_program: impl Into<PathBuf>,
        askpass_program: impl Into<PathBuf>,
    ) -> Self {
        Self {
            line_dir: line_dir.into(),
            ssh_program: ssh_program.into(),
            ssh_keygen_program: ssh_keygen_program.into(),
            scp_program: PathBuf::from("scp"),
            askpass_program: askpass_program.into(),
            probe_version: false,
            forward_stderr: false,
        }
    }

    /// Execute OpenSSH for a profile, handing the terminal to it until the
    /// child exits.
    pub fn connect(&self, profile: &Profile) -> Result<SessionResult, SshError> {
        self.connect_inner(profile, None)
    }

    /// Execute OpenSSH while observing a process-wide shutdown flag. This is
    /// used by the binary for SIGTERM/SIGHUP cleanup; regular library callers
    /// can keep using [`Self::connect`] without setting up signal handling.
    pub fn connect_with_cancel(
        &self,
        profile: &Profile,
        cancel: &AtomicBool,
    ) -> Result<SessionResult, SshError> {
        self.connect_inner(profile, Some(cancel))
    }

    /// Transfer a local path to or from a saved connection with the system
    /// `scp` client, using the same authentication and jump-chain settings as
    /// an SSH session.
    pub fn transfer(
        &self,
        profile: &Profile,
        direction: TransferDirection,
        local_path: &Path,
        remote_path: &str,
    ) -> Result<SessionResult, SshError> {
        self.transfer_inner(profile, direction, local_path, remote_path, None)
    }

    /// Transfer while observing a process-wide shutdown flag, matching
    /// [`Self::connect_with_cancel`].
    pub fn transfer_with_cancel(
        &self,
        profile: &Profile,
        direction: TransferDirection,
        local_path: &Path,
        remote_path: &str,
        cancel: &AtomicBool,
    ) -> Result<SessionResult, SshError> {
        self.transfer_inner(profile, direction, local_path, remote_path, Some(cancel))
    }

    fn transfer_inner(
        &self,
        profile: &Profile,
        direction: TransferDirection,
        local_path: &Path,
        remote_path: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<SessionResult, SshError> {
        profile.validate()?;
        if matches!(profile.auth, AuthMethod::Password { .. })
            && !platform::current().supports_saved_passwords()
        {
            return Err(SshError::SavedPasswordsUnsupported);
        }
        if self.probe_version && matches!(profile.auth, AuthMethod::Password { .. }) {
            ensure_supported_openssh(&self.ssh_program)?;
        }
        validate_transfer_paths(local_path, remote_path)?;
        prepare_line_directory(&self.line_dir)?;

        let mut command = Command::new(&self.scp_program);
        self.configure_scp_command(&mut command, profile, direction, local_path, remote_path)?;
        command.stdin(Stdio::inherit());
        command.stdout(Stdio::inherit());
        command.stderr(Stdio::piped());

        platform::current().reset_child_signals(&mut command);
        let _interrupt_guard = platform::current().install_interrupt_guard();
        let mut child = spawn_openssh(&mut command)?;
        let stderr = child
            .stderr
            .take()
            .expect("stderr was configured as piped before spawning scp");
        let reader = spawn_stderr_reader(stderr, self.forward_stderr);

        let (status, cancelled) = wait_for_child(&mut child, cancel)?;
        let stderr_tail = if cancelled {
            drop(reader);
            String::new()
        } else {
            collect_stderr(reader)?
        };
        Ok(session_result(status, stderr_tail))
    }

    fn connect_inner(
        &self,
        profile: &Profile,
        cancel: Option<&AtomicBool>,
    ) -> Result<SessionResult, SshError> {
        profile.validate()?;
        if matches!(profile.auth, AuthMethod::Password { .. })
            && !platform::current().supports_saved_passwords()
        {
            return Err(SshError::SavedPasswordsUnsupported);
        }
        if self.probe_version && matches!(profile.auth, AuthMethod::Password { .. }) {
            ensure_supported_openssh(&self.ssh_program)?;
        }

        // OpenSSH creates known_hosts itself, but only when its parent exists.
        // Creating the already-configured ~/.line directory here also makes a
        // first-run connection work when the user has not yet saved a profile.
        prepare_line_directory(&self.line_dir)?;

        let mut command = Command::new(&self.ssh_program);
        self.configure_command(&mut command, profile)?;

        // stdout and stdin remain attached to the terminal. `-tt` below
        // forces a remote pty, which is what lets full-screen shells/programs
        // behave exactly as they do under a direct `ssh` invocation. Stderr
        // is piped only so we can retain a bounded diagnostic tail; a reader
        // thread forwards every byte immediately to the real stderr stream.
        command.stdin(Stdio::inherit());
        command.stdout(Stdio::inherit());
        command.stderr(Stdio::piped());

        // The binary ignores terminal interrupts in the parent only while it
        // waits for SSH. Restore normal dispositions in the child after fork
        // so Ctrl-C still reaches and terminates OpenSSH as expected.
        platform::current().reset_child_signals(&mut command);
        let _interrupt_guard = platform::current().install_interrupt_guard();

        let mut child = spawn_openssh(&mut command)?;
        let stderr = child
            .stderr
            .take()
            .expect("stderr was configured as piped before spawning ssh");
        let reader = spawn_stderr_reader(stderr, self.forward_stderr);

        let (status, cancelled) = wait_for_child(&mut child, cancel)?;
        let stderr_tail = if cancelled {
            // A wrapper/ProxyCommand descendant may still hold a duplicate of
            // stderr after the ssh process is killed. Do not let that orphaned
            // descriptor block TUI restoration indefinitely.
            drop(reader);
            String::new()
        } else {
            collect_stderr(reader)?
        };

        Ok(session_result(status, stderr_tail))
    }

    /// Build the ProxyCommand that reaches the target through the jump chain.
    ///
    /// OpenSSH expands `%h:%p` against the destination of the process whose
    /// configuration carries the ProxyCommand, so each hop nests the command
    /// for the hop before it. For `hop1,hop2` the result is:
    ///
    /// ```text
    /// ssh -o ProxyCommand='ssh ... -W %h:%p -- hop1' -W %h:%p -- hop2
    /// ```
    ///
    /// The command is carried by the target's OpenSSH process, so `%h:%p`
    /// expands to the target, and the nested command's `%h:%p` expands to
    /// `hop2` for the process that connects to it.
    fn proxy_command(
        &self,
        chain: &[ResolvedHop],
        system_config: &Path,
        null_device: &Path,
        known_hosts: &Path,
    ) -> String {
        let mut command = None;
        for hop in chain {
            command = Some(self.proxy_hop(
                hop,
                command.as_deref(),
                system_config,
                null_device,
                known_hosts,
            ));
        }
        command.unwrap_or_default()
    }

    fn proxy_hop(
        &self,
        hop: &ResolvedHop,
        inner: Option<&str>,
        system_config: &Path,
        null_device: &Path,
        known_hosts: &Path,
    ) -> String {
        let jump = &hop.endpoint;
        let mut args = vec![
            self.ssh_program.to_string_lossy().into_owned(),
            "-F".into(),
            system_config.to_string_lossy().into_owned(),
            "-o".into(),
            format!("ConnectTimeout={CONNECT_TIMEOUT_SECONDS}"),
            "-o".into(),
            format!("UserKnownHostsFile={}", known_hosts.display()),
            "-o".into(),
            format!("GlobalKnownHostsFile={}", null_device.display()),
            "-o".into(),
            "StrictHostKeyChecking=accept-new".into(),
            "-o".into(),
            "LogLevel=ERROR".into(),
            "-o".into(),
            "ConnectionAttempts=1".into(),
        ];
        match &hop.auth {
            AuthMethod::Key { private_key, .. } => {
                args.extend([
                    "-i".into(),
                    resolve_path(&self.line_dir, private_key)
                        .to_string_lossy()
                        .into_owned(),
                    "-o".into(),
                    "IdentitiesOnly=yes".into(),
                    "-o".into(),
                    "IdentityAgent=none".into(),
                    "-o".into(),
                    "BatchMode=yes".into(),
                    "-o".into(),
                    "PreferredAuthentications=publickey".into(),
                    "-o".into(),
                    "PubkeyAuthentication=yes".into(),
                    "-o".into(),
                    "PasswordAuthentication=no".into(),
                    "-o".into(),
                    "KbdInteractiveAuthentication=no".into(),
                ]);
            }
            AuthMethod::Password { .. } => {
                args.extend([
                    "-o".into(),
                    "BatchMode=no".into(),
                    "-o".into(),
                    "PreferredAuthentications=password,keyboard-interactive".into(),
                    "-o".into(),
                    "PubkeyAuthentication=no".into(),
                    "-o".into(),
                    "PasswordAuthentication=yes".into(),
                    "-o".into(),
                    "KbdInteractiveAuthentication=yes".into(),
                    "-o".into(),
                    "NumberOfPasswordPrompts=1".into(),
                ]);
            }
        }
        let mut command = args
            .iter()
            .map(|argument| shell_quote(argument))
            .collect::<Vec<_>>()
            .join(" ");

        // The nested command is already quoted for its own OpenSSH process, so
        // it is quoted exactly once more, for the shell that runs this command
        // as a ProxyCommand. Re-quoting the whole option would escape those
        // inner quotes a second time.
        if let Some(inner) = inner {
            command.push_str(" -o ProxyCommand=");
            command.push_str(&shell_quote_nested(inner));
        }

        let mut tail = vec!["-W".to_owned(), "%h:%p".to_owned()];
        if jump.port != 22 {
            tail.extend(["-p".to_owned(), jump.port.to_string()]);
        }
        tail.push("--".to_owned());
        tail.push(jump.destination());
        command.push(' ');
        command.push_str(
            &tail
                .iter()
                .map(|argument| shell_quote(argument))
                .collect::<Vec<_>>()
                .join(" "),
        );
        command
    }

    fn configure_command(&self, command: &mut Command, profile: &Profile) -> Result<(), SshError> {
        let invocation = self.prepare_invocation(profile)?;
        self.apply_connection_options(command, profile, &invocation, "-p");
        if !profile.forward_only {
            command.arg("-tt");
        }
        if !profile.forwards.is_empty() {
            command.arg("-o").arg("ExitOnForwardFailure=yes");
            for forward in &profile.forwards {
                command.arg(forward.flag()).arg(forward.openssh_spec());
            }
        }
        if profile.forward_only {
            command.arg("-N");
        }

        // End option parsing before accepting a host read from a JSON profile.
        command.arg("--").arg(destination(profile));
        Ok(())
    }

    fn configure_scp_command(
        &self,
        command: &mut Command,
        profile: &Profile,
        direction: TransferDirection,
        local_path: &Path,
        remote_path: &str,
    ) -> Result<(), SshError> {
        let invocation = self.prepare_invocation(profile)?;
        self.apply_connection_options(command, profile, &invocation, "-P");
        command.arg("-r");
        let remote = scp_remote(profile, remote_path);
        match direction {
            TransferDirection::Upload => {
                command.arg(local_path).arg(&remote);
            }
            TransferDirection::Download => {
                command.arg(&remote).arg(local_path);
            }
        }
        Ok(())
    }

    /// Build the non-interactive OpenSSH probe used by health checks.
    ///
    /// It keeps authentication, host-key policy, and jump-chain behavior,
    /// but deliberately omits terminal allocation, forward-only mode, and
    /// port-forwarding flags. `exit 0` is understood by POSIX shells, cmd.exe,
    /// and PowerShell alike, so one probe works across remote platforms.
    pub(super) fn configure_health_command(
        &self,
        command: &mut Command,
        profile: &Profile,
    ) -> Result<(), SshError> {
        let invocation = self.prepare_invocation(profile)?;
        self.apply_connection_options(command, profile, &invocation, "-p");
        command
            .arg("-T")
            .arg("--")
            .arg(destination(profile))
            .arg("exit")
            .arg("0");
        Ok(())
    }

    /// Build the non-interactive OpenSSH invocation used by batch commands.
    ///
    /// The command string is passed as a single remote argument after `--`,
    /// so shell operators stay intact and the destination can never be parsed
    /// as an option.
    pub(super) fn configure_batch_command(
        &self,
        command: &mut Command,
        profile: &Profile,
        remote_command: &str,
    ) -> Result<(), SshError> {
        let invocation = self.prepare_invocation(profile)?;
        self.apply_connection_options(command, profile, &invocation, "-p");
        command
            .arg("-T")
            .arg("--")
            .arg(destination(profile))
            .arg(remote_command);
        Ok(())
    }

    fn prepare_invocation(&self, profile: &Profile) -> Result<OpenSshInvocation, SshError> {
        let platform = platform::current();
        Ok(OpenSshInvocation {
            system_config: platform.system_ssh_config(),
            null_device: platform.null_device(),
            known_hosts: self.line_dir.join("known_hosts"),
            jump_chain: self.resolve_jump_chain(profile)?,
        })
    }

    /// Options shared by `ssh` and `scp`: the system config, Line-owned
    /// known-hosts policy, jump chain, and authentication.
    fn apply_connection_options(
        &self,
        command: &mut Command,
        profile: &Profile,
        invocation: &OpenSshInvocation,
        port_flag: &str,
    ) {
        command
            // Keep local OpenSSH diagnostics stable for post-session error
            // classification. LC_MESSAGES is much narrower than LC_ALL, so if
            // the system config forwards LC_* variables, the remote session
            // keeps its numeric/date/locale behavior while only messages are
            // forced to C.
            .env_remove("LC_ALL")
            .env("LC_MESSAGES", "C")
            .env("LANGUAGE", "C")
            .arg("-F")
            .arg(&invocation.system_config)
            .arg("-o")
            .arg(format!("ConnectTimeout={CONNECT_TIMEOUT_SECONDS}"))
            .arg("-o")
            .arg(format!(
                "UserKnownHostsFile={}",
                invocation.known_hosts.display()
            ))
            .arg("-o")
            .arg(format!(
                "GlobalKnownHostsFile={}",
                invocation.null_device.display()
            ))
            .arg("-o")
            .arg("StrictHostKeyChecking=accept-new")
            .arg("-o")
            // OpenSSH reports a successfully accepted first-use host key at
            // INFO level. Line already chose accept-new, so that routine
            // notice only adds noise between the TUI and remote shell. ERROR
            // keeps authentication, network, and changed-host-key failures.
            .arg("LogLevel=ERROR")
            .arg("-o")
            .arg("ConnectionAttempts=1")
            .arg(port_flag)
            .arg(profile.port.to_string());

        if !invocation.jump_chain.is_empty() {
            command.arg("-o").arg(format!(
                "ProxyCommand={}",
                self.proxy_command(
                    &invocation.jump_chain,
                    &invocation.system_config,
                    &invocation.null_device,
                    &invocation.known_hosts
                )
            ));
        }

        match &profile.auth {
            AuthMethod::Key { private_key, .. } => {
                let key_path = resolve_path(&self.line_dir, private_key);
                command
                    .arg("-i")
                    .arg(key_path)
                    .arg("-o")
                    .arg("IdentitiesOnly=yes")
                    .arg("-o")
                    .arg("IdentityAgent=none")
                    .arg("-o")
                    .arg("PreferredAuthentications=publickey")
                    .arg("-o")
                    .arg("PubkeyAuthentication=yes")
                    .arg("-o")
                    .arg("PasswordAuthentication=no")
                    .arg("-o")
                    .arg("KbdInteractiveAuthentication=no")
                    .arg("-o")
                    .arg("BatchMode=yes");

                // Do not allow askpass settings inherited from a parent shell
                // to turn an encrypted/invalid key into an unexpected prompt.
                command
                    .env_remove(MARKER_ENV)
                    .env_remove("SSH_ASKPASS_REQUIRE")
                    .env_remove("SSH_ASKPASS");
            }
            AuthMethod::Password { password } => {
                let token = Uuid::new_v4().simple().to_string();
                let password_var = format!("{PASSWORD_PREFIX}{token}");

                command
                    .arg("-o")
                    .arg("BatchMode=no")
                    .arg("-o")
                    .arg("PreferredAuthentications=password,keyboard-interactive")
                    .arg("-o")
                    .arg("PubkeyAuthentication=no")
                    .arg("-o")
                    .arg("PasswordAuthentication=yes")
                    .arg("-o")
                    .arg("KbdInteractiveAuthentication=yes")
                    .arg("-o")
                    // One try for password plus one for keyboard-interactive:
                    // the saved value is submitted at most twice overall on
                    // ordinary single-prompt servers.
                    .arg("NumberOfPasswordPrompts=1")
                    // OpenSSH 8.4+ honours `force` even when stdin is a tty;
                    // this keeps stdin available for the remote session while
                    // obtaining the saved password without sshpass.
                    .env(MARKER_ENV, &token)
                    .env(&password_var, password)
                    .env("SSH_ASKPASS", &self.askpass_program)
                    .env("SSH_ASKPASS_REQUIRE", "force")
                    // A DISPLAY value is required by older OpenSSH versions
                    // before they consider invoking SSH_ASKPASS. The helper
                    // does not contact an X server, so a harmless fallback is
                    // enough when the user is on a plain console.
                    .env(
                        "DISPLAY",
                        std::env::var_os("DISPLAY").unwrap_or_else(|| OsString::from(":0")),
                    );
            }
        }
    }

    /// Resolve every hop against the saved profiles before OpenSSH runs.
    ///
    /// Endpoint hops keep the profile identity, which is what a pasted
    /// `ssh -J` command does. A profile-backed hop brings its own endpoint and
    /// key so the referenced connection means what it says. The referenced
    /// profile's own jump chain is deliberately not expanded, so references
    /// cannot form a cycle.
    fn resolve_jump_chain(&self, profile: &Profile) -> Result<Vec<ResolvedHop>, SshError> {
        let mut saved: Option<Profiles> = None;
        let mut chain = Vec::with_capacity(profile.jump_chain.len());
        for hop in &profile.jump_chain {
            let reference = match hop {
                JumpHop::Endpoint(endpoint) => {
                    chain.push(ResolvedHop {
                        endpoint: endpoint.clone(),
                        auth: profile.auth.clone(),
                    });
                    continue;
                }
                JumpHop::Profile(reference) => reference,
            };
            if reference.profile_id == profile.id {
                return Err(SshError::SelfReferentialJumpProfile);
            }
            if saved.is_none() {
                saved = Some(
                    ConfigStore::at(&self.line_dir)
                        .load()
                        .map_err(SshError::JumpProfiles)?,
                );
            }
            let referenced = saved
                .as_ref()
                .expect("profiles are loaded above")
                .by_id(&reference.profile_id)
                .ok_or_else(|| SshError::MissingJumpProfile {
                    profile_id: reference.profile_id.clone(),
                })?;
            if matches!(referenced.auth, AuthMethod::Password { .. }) {
                return Err(SshError::PasswordJumpProfile {
                    name: referenced.name.clone(),
                });
            }
            chain.push(ResolvedHop {
                endpoint: EndpointHop {
                    username: Some(referenced.username.clone()),
                    host: referenced.host.clone(),
                    port: referenced.port,
                },
                auth: referenced.auth.clone(),
            });
        }
        Ok(chain)
    }
}

/// A jump hop after profile references are resolved.
struct ResolvedHop {
    endpoint: EndpointHop,
    auth: AuthMethod,
}

struct OpenSshInvocation {
    system_config: PathBuf,
    null_device: PathBuf,
    known_hosts: PathBuf,
    jump_chain: Vec<ResolvedHop>,
}

pub(super) fn spawn_openssh(command: &mut Command) -> Result<std::process::Child, SshError> {
    let mut attempts = 0;
    loop {
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(err)
                if attempts < 10
                    && (err.kind() == std::io::ErrorKind::ExecutableFileBusy
                        || err.raw_os_error() == Some(26)) =>
            {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(err) => return Err(SshError::Spawn(err)),
        }
    }
}

fn validate_transfer_paths(local_path: &Path, remote_path: &str) -> Result<(), SshError> {
    let local = local_path.to_string_lossy();
    if local.trim().is_empty() {
        return Err(SshError::InvalidTransferPath(
            "local path cannot be empty".into(),
        ));
    }
    if local.starts_with('-') {
        return Err(SshError::InvalidTransferPath(
            "local path cannot begin with '-'".into(),
        ));
    }
    if local.chars().any(char::is_control) {
        return Err(SshError::InvalidTransferPath(
            "local path cannot contain control characters".into(),
        ));
    }
    if remote_path.trim().is_empty() {
        return Err(SshError::InvalidTransferPath(
            "remote path cannot be empty".into(),
        ));
    }
    if remote_path.chars().any(char::is_control) {
        return Err(SshError::InvalidTransferPath(
            "remote path cannot contain control characters".into(),
        ));
    }
    Ok(())
}

fn scp_remote(profile: &Profile, remote_path: &str) -> String {
    let host = profile.host.trim();
    let host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    format!("{}@{}:{}", profile.username.trim(), host, remote_path)
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\''"))
}

/// Quote a nested ProxyCommand so the shell that runs the outer ProxyCommand
/// keeps it in one argument while the inner quotes survive to the nested
/// OpenSSH process. The value is already shell-quoted, so only the characters
/// that stay live inside double quotes need escaping.
///
/// Percent signs are doubled as well. OpenSSH expands `%h`/`%p` against the
/// destination of the connection whose value it is reading, and the whole
/// nested command is part of that value, so an unescaped inner token would be
/// expanded against the *target* and the inner hop would silently forward to
/// the wrong host. `%%` survives the outer pass as `%`, which the nested
/// OpenSSH process then expands against its own destination.
fn shell_quote_nested(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('`', "\\`")
        .replace('%', "%%");
    format!("\"{escaped}\"")
}

pub(super) fn ensure_supported_openssh(program: &Path) -> Result<(), SshError> {
    let mut probe = Command::new(program);
    probe.arg("-V");
    platform::current().reset_child_signals(&mut probe);
    let output = probe.output().map_err(SshError::VersionProbe)?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    validate_openssh_version(&text)
}

pub(super) fn validate_openssh_version(text: &str) -> Result<(), SshError> {
    let Some((major, minor)) = parse_openssh_version(text) else {
        return Err(SshError::UnsupportedVersion(text.trim().to_owned()));
    };
    if (major, minor) < (8, 4) {
        return Err(SshError::UnsupportedVersion(format!("{major}.{minor}")));
    }
    Ok(())
}

fn parse_openssh_version(text: &str) -> Option<(u32, u32)> {
    let version = text.split("OpenSSH_").nth(1)?;
    let mut parts = version.splitn(3, ['.', 'p', ' ']);
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    use std::path::{Path, PathBuf};

    #[cfg(unix)]
    use tempfile::TempDir;

    #[cfg(unix)]
    use crate::config::AuthMethod;

    #[cfg(unix)]
    use super::super::test_support::{fake_ssh, profile};
    #[cfg(unix)]
    use super::super::{STDERR_TAIL_LIMIT, SshError};
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_refuses_saved_passwords_before_spawning_ssh() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let runner = SshRunner::new(dir.path().join("line")).expect("runner");
        let error = runner
            .connect(&super::super::test_support::profile(AuthMethod::Password {
                password: "secret".into(),
            }))
            .expect_err("saved passwords are unsupported on Windows");

        assert!(
            matches!(error, SshError::SavedPasswordsUnsupported),
            "{error:?}"
        );
    }

    #[test]
    fn parses_supported_openssh_versions() {
        assert_eq!(
            parse_openssh_version("OpenSSH_10.0p2, OpenSSL 3.5.7"),
            Some((10, 0))
        );
        assert_eq!(parse_openssh_version("OpenSSH_8.4p1 Debian"), Some((8, 4)));
        assert_eq!(parse_openssh_version("not openssh"), None);
    }

    #[cfg(unix)]
    #[test]
    fn old_openssh_is_allowed_for_keys_but_rejected_for_saved_passwords() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            if [ "$1" = "-V" ]; then
                printf 'OpenSSH_8.3p1 test\n' >&2
                exit 0
            fi
            printf 'connected\n' > "$RECORD"
            exit 0
            "#,
        );
        let mut runner =
            SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");
        runner.probe_version = true;

        assert!(
            runner
                .connect(&profile(AuthMethod::Key {
                    private_key: PathBuf::from("keys/Example/key"),
                    public_key: PathBuf::from("keys/Example/key.pub"),
                }))
                .unwrap()
                .success()
        );
        assert_eq!(fs::read_to_string(&record).unwrap(), "connected\n");
        let error = runner
            .connect(&profile(AuthMethod::Password {
                password: "secret".into(),
            }))
            .unwrap_err();
        assert!(matches!(error, SshError::UnsupportedVersion(version) if version == "8.3"));
    }

    #[cfg(unix)]
    #[test]
    fn single_jump_chain_is_passed_to_openssh() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            printf '%s\n' "$@" > "$RECORD"
            exit 0
            "#,
        );
        let line_dir = dir.path().join("line");
        let runner = SshRunner::for_test(&line_dir, fake, "ssh-keygen", "/bin/false");
        let mut target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        target.jump_chain = vec![JumpHop::endpoint(
            Some("root".into()),
            "124.222.134.112",
            22,
        )];

        runner.connect(&target).expect("ssh invocation");

        let args = fs::read_to_string(record).expect("recorded args");
        assert!(args.lines().any(|arg| {
            arg.starts_with("ProxyCommand=")
                && arg.contains("-W")
                && arg.contains("'%h:%p'")
                && arg.contains("root@124.222.134.112")
        }));
    }

    #[cfg(unix)]
    #[test]
    fn multi_hop_chain_nests_each_hop_into_the_proxy_command() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            printf '%s\n' "$@" > "$RECORD"
            exit 0
            "#,
        );
        let line_dir = dir.path().join("line");
        let runner = SshRunner::for_test(&line_dir, fake, "ssh-keygen", "/bin/false");
        let mut target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        target.jump_chain = vec![
            JumpHop::endpoint(Some("root".into()), "124.222.134.112", 2222),
            JumpHop::endpoint(Some("root".into()), "10.77.0.2", 22),
        ];

        runner.connect(&target).expect("ssh invocation");

        let args = fs::read_to_string(record).expect("recorded args");
        let proxy = args
            .lines()
            .find(|arg| arg.starts_with("ProxyCommand="))
            .expect("proxy command argument");
        // The target connection goes through hop 2, and hop 2 through hop 1.
        assert!(proxy.contains("'root@10.77.0.2'"), "{proxy}");
        assert!(proxy.contains("'root@124.222.134.112'"), "{proxy}");
        assert!(proxy.contains("'-p' '2222'"), "{proxy}");
        assert_eq!(proxy.matches("ProxyCommand=").count(), 2, "{proxy}");
        // Each nested ssh carries its own forward and ordering separator.
        assert_eq!(proxy.matches("'-W'").count(), 2, "{proxy}");
        assert_eq!(proxy.matches("'--'").count(), 2, "{proxy}");
        // The outer process expands its own tokens; the nested command keeps
        // its tokens escaped so the nested ssh expands them against hop 2.
        assert_eq!(proxy.matches("'%h:%p'").count(), 1, "{proxy}");
        assert_eq!(proxy.matches("'%%h:%%p'").count(), 1, "{proxy}");
        assert!(
            proxy.find("'root@124.222.134.112'") < proxy.find("'root@10.77.0.2'"),
            "the first hop is nested inside the second: {proxy}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn port_forwards_are_passed_to_openssh_in_order() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            printf '%s\n' "$@" > "$RECORD"
            exit 0
            "#,
        );
        let line_dir = dir.path().join("line");
        let runner = SshRunner::for_test(&line_dir, fake, "ssh-keygen", "/bin/false");
        let mut target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        target.forwards = vec![
            crate::config::PortForward::local(Some("127.0.0.1".into()), 8080, "localhost", 80),
            crate::config::PortForward::remote(None, 9000, "10.0.0.2", 3000),
            crate::config::PortForward::dynamic(Some("127.0.0.1".into()), 1080),
        ];

        runner.connect(&target).expect("ssh invocation");

        let args: Vec<String> = fs::read_to_string(record)
            .expect("recorded args")
            .lines()
            .map(str::to_owned)
            .collect();
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-o", "ExitOnForwardFailure=yes"])
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-L", "127.0.0.1:8080:localhost:80"])
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-R", "9000:10.0.0.2:3000"])
        );
        assert!(args.windows(2).any(|pair| pair == ["-D", "127.0.0.1:1080"]));
        let local = args
            .iter()
            .position(|arg| arg == "-L")
            .expect("local forward");
        let remote = args
            .iter()
            .position(|arg| arg == "-R")
            .expect("remote forward");
        let dynamic = args
            .iter()
            .position(|arg| arg == "-D")
            .expect("dynamic forward");
        assert!(local < remote && remote < dynamic, "{args:?}");
        assert!(args.contains(&"-tt".to_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn forward_only_omits_remote_tty_and_adds_n() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            printf '%s\n' "$@" > "$RECORD"
            exit 0
            "#,
        );
        let line_dir = dir.path().join("line");
        let runner = SshRunner::for_test(&line_dir, fake, "ssh-keygen", "/bin/false");
        let mut target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        target.forwards = vec![crate::config::PortForward::dynamic(None, 1080)];
        target.forward_only = true;

        runner.connect(&target).expect("ssh invocation");

        let args: Vec<String> = fs::read_to_string(record)
            .expect("recorded args")
            .lines()
            .map(str::to_owned)
            .collect();
        assert!(args.contains(&"-N".to_owned()), "{args:?}");
        assert!(!args.contains(&"-tt".to_owned()), "{args:?}");
        assert!(args.windows(2).any(|pair| pair == ["-D", "1080"]));
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-o", "ExitOnForwardFailure=yes"])
        );
    }

    #[cfg(unix)]
    #[test]
    fn invalid_port_forward_is_rejected_before_ssh_runs() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(&dir, &record, "exit 0");
        let line_dir = dir.path().join("line");
        let runner = SshRunner::for_test(&line_dir, fake, "ssh-keygen", "/bin/false");
        let mut target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        target.forwards = vec![crate::config::PortForward::local(None, 0, "localhost", 80)];

        let error = runner.connect(&target).expect_err("invalid forward");

        assert!(matches!(error, SshError::InvalidProfile(_)), "{error:?}");
        assert!(!record.exists(), "ssh must not run with an invalid forward");
    }

    #[cfg(unix)]
    #[test]
    fn scp_receives_same_connection_options_without_shell_flags() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            printf '%s\n' "$@" > "$RECORD"
            exit 0
            "#,
        );
        let line_dir = dir.path().join("line");
        let mut runner = SshRunner::for_test(&line_dir, "/bin/false", "ssh-keygen", "/bin/false");
        runner.scp_program = fake;
        let mut target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        target.jump_chain = vec![JumpHop::endpoint(
            Some("root".into()),
            "124.222.134.112",
            22,
        )];
        target.forwards = vec![crate::config::PortForward::dynamic(None, 1080)];
        target.forward_only = true;

        runner
            .transfer(
                &target,
                TransferDirection::Upload,
                Path::new("local.txt"),
                "remote.txt",
            )
            .expect("upload invocation");
        let upload: Vec<String> = fs::read_to_string(&record)
            .expect("recorded upload args")
            .lines()
            .map(str::to_owned)
            .collect();
        assert!(upload.windows(2).any(|pair| pair == ["-P", "2222"]));
        assert!(upload.contains(&"-r".to_owned()));
        assert!(
            !upload
                .windows(2)
                .any(|pair| pair == ["-o", "ExitOnForwardFailure=yes"])
        );
        assert!(!upload.contains(&"-tt".to_owned()), "{upload:?}");
        assert!(!upload.contains(&"-N".to_owned()), "{upload:?}");
        assert!(!upload.contains(&"-L".to_owned()), "{upload:?}");
        assert!(!upload.contains(&"-D".to_owned()), "{upload:?}");
        assert!(upload.iter().any(|arg| arg.starts_with("ProxyCommand=")));
        assert!(upload.iter().any(|arg| arg.contains("keys/Example/key")));
        let tail = &upload[upload.len() - 2..];
        assert_eq!(tail, ["local.txt", "alice@example.com:remote.txt"]);

        runner
            .transfer(
                &target,
                TransferDirection::Download,
                Path::new("downloaded.txt"),
                "remote.txt",
            )
            .expect("download invocation");
        let download: Vec<String> = fs::read_to_string(&record)
            .expect("recorded download args")
            .lines()
            .map(str::to_owned)
            .collect();
        let tail = &download[download.len() - 2..];
        assert_eq!(tail, ["alice@example.com:remote.txt", "downloaded.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn transfer_rejects_bad_paths_before_spawning_scp() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(&dir, &record, "exit 0");
        let line_dir = dir.path().join("line");
        let mut runner = SshRunner::for_test(&line_dir, "/bin/false", "ssh-keygen", "/bin/false");
        runner.scp_program = fake;
        let target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });

        for (local, remote) in [
            ("", "remote.txt"),
            ("-local.txt", "remote.txt"),
            ("local.txt", ""),
            ("local.txt", "bad\npath"),
        ] {
            let error = runner
                .transfer(&target, TransferDirection::Upload, Path::new(local), remote)
                .expect_err("invalid path");
            assert!(
                matches!(error, SshError::InvalidTransferPath(_)),
                "{error:?}"
            );
        }
        assert!(!record.exists(), "scp must not run with invalid paths");
    }

    #[cfg(unix)]
    #[test]
    fn cancelled_transfer_terminates_its_process_tree() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            printf '%s\n' "$$" > "$RECORD"
            sleep 30 &
            printf '%s\n' "$!" >> "$RECORD"
            wait
            "#,
        );
        let line_dir = dir.path().join("line");
        let mut runner = SshRunner::for_test(&line_dir, "/bin/false", "ssh-keygen", "/bin/false");
        runner.scp_program = fake;
        let target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let worker_cancel = std::sync::Arc::clone(&cancel);
        let handle = std::thread::spawn(move || {
            runner.transfer_with_cancel(
                &target,
                TransferDirection::Upload,
                Path::new("local.txt"),
                "remote.txt",
                &worker_cancel,
            )
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let pids = loop {
            let pids: Vec<i32> = fs::read_to_string(&record)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| line.parse().ok())
                .collect();
            if pids.len() == 2 {
                break pids;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "fake scp did not record shell and sleep pids: {pids:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };

        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let result = handle
            .join()
            .expect("transfer thread")
            .expect("transfer outcome");
        assert!(!result.success());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let alive: Vec<i32> = pids
                .iter()
                .copied()
                .filter(|pid| unsafe { libc::kill(*pid, 0) } == 0)
                .collect();
            if alive.is_empty() {
                break;
            }
            if std::time::Instant::now() >= deadline {
                panic!("cancelled transfer left processes alive: {alive:?}");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    #[cfg(unix)]
    #[test]
    fn profile_backed_hop_uses_the_referenced_endpoint_and_key() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            printf '%s\n' "$@" > "$RECORD"
            exit 0
            "#,
        );
        let line_dir = dir.path().join("line");
        let store = crate::config::ConfigStore::at(&line_dir);
        store
            .save(&crate::config::Profiles {
                profiles: vec![Profile {
                    id: "bastion".into(),
                    name: "Bastion".into(),
                    host: "10.77.0.9".into(),
                    port: 2200,
                    username: "ops".into(),
                    jump_chain: Vec::new(),
                    forwards: Vec::new(),
                    forward_only: false,
                    auth: AuthMethod::Key {
                        private_key: PathBuf::from("keys/Bastion/key"),
                        public_key: PathBuf::from("keys/Bastion/key.pub"),
                    },
                }],
                ..crate::config::Profiles::default()
            })
            .expect("save jump profile");

        let runner = SshRunner::for_test(&line_dir, fake, "ssh-keygen", "/bin/false");
        let mut target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        target.jump_chain = vec![crate::config::JumpHop::Profile(crate::config::ProfileHop {
            profile_id: "bastion".into(),
        })];

        runner.connect(&target).expect("ssh invocation");

        let args = fs::read_to_string(record).expect("recorded args");
        let proxy = args
            .lines()
            .find(|arg| arg.starts_with("ProxyCommand="))
            .expect("proxy command argument");
        assert!(proxy.contains("'ops@10.77.0.9'"), "{proxy}");
        assert!(proxy.contains("'-p' '2200'"), "{proxy}");
        // The hop authenticates with the referenced profile's key, not the
        // target's.
        assert!(proxy.contains("keys/Bastion/key"), "{proxy}");
        assert!(!proxy.contains("keys/Example/key"), "{proxy}");
        // The program itself stays quoted, whatever the platform temp path is.
        assert!(proxy.starts_with("ProxyCommand='"), "{proxy}");
    }

    #[cfg(unix)]
    #[test]
    fn profile_backed_hop_without_a_saved_profile_is_reported() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(&dir, &record, "exit 0");
        let line_dir = dir.path().join("line");
        crate::config::ConfigStore::at(&line_dir)
            .save(&crate::config::Profiles::default())
            .expect("save empty store");

        let runner = SshRunner::for_test(&line_dir, fake, "ssh-keygen", "/bin/false");
        let mut target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        target.jump_chain = vec![crate::config::JumpHop::Profile(crate::config::ProfileHop {
            profile_id: "deleted".into(),
        })];

        let error = runner.connect(&target).expect_err("stale reference");
        assert!(
            matches!(&error, SshError::MissingJumpProfile { profile_id } if profile_id == "deleted"),
            "{error:?}"
        );
        assert!(error.to_string().contains("deleted"));
        assert!(!record.exists(), "ssh must not run with a stale reference");
    }

    #[cfg(unix)]
    #[test]
    fn password_backed_jump_profile_is_rejected() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(&dir, &record, "exit 0");
        let line_dir = dir.path().join("line");
        crate::config::ConfigStore::at(&line_dir)
            .save(&crate::config::Profiles {
                profiles: vec![Profile {
                    id: "bastion".into(),
                    name: "Bastion".into(),
                    host: "10.77.0.9".into(),
                    port: 22,
                    username: "ops".into(),
                    jump_chain: Vec::new(),
                    forwards: Vec::new(),
                    forward_only: false,
                    auth: AuthMethod::Password {
                        password: "secret".into(),
                    },
                }],
                ..crate::config::Profiles::default()
            })
            .expect("save jump profile");

        let runner = SshRunner::for_test(&line_dir, fake, "ssh-keygen", "/bin/false");
        let mut target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        target.jump_chain = vec![crate::config::JumpHop::Profile(crate::config::ProfileHop {
            profile_id: "bastion".into(),
        })];

        let error = runner.connect(&target).expect_err("password jump hop");
        assert!(
            matches!(&error, SshError::PasswordJumpProfile { name } if name == "Bastion"),
            "{error:?}"
        );
        assert!(error.to_string().contains("must authenticate with a key"));
    }

    #[cfg(unix)]
    #[test]
    fn a_connection_cannot_use_itself_as_a_jump_host() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(&dir, &record, "exit 0");
        let line_dir = dir.path().join("line");
        crate::config::ConfigStore::at(&line_dir)
            .save(&crate::config::Profiles::default())
            .expect("save store");

        let runner = SshRunner::for_test(&line_dir, fake, "ssh-keygen", "/bin/false");
        let mut target = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        target.jump_chain = vec![crate::config::JumpHop::Profile(crate::config::ProfileHop {
            profile_id: target.id.clone(),
        })];

        let error = runner.connect(&target).expect_err("self reference");
        assert!(
            matches!(error, SshError::SelfReferentialJumpProfile),
            "{error:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn key_profile_uses_isolated_openssh_options_and_returns_status() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            {
                printf '%s\n' "$@" > "$RECORD"
                printf 'warning from ssh\n' >&2
                exit 7
            }
            "#,
        );
        let line_dir = dir.path().join("line");
        let runner = SshRunner::for_test(&line_dir, &fake, "ssh-keygen", "/bin/false");
        let result = runner
            .connect(&profile(AuthMethod::Key {
                private_key: PathBuf::from("keys/Example/key"),
                public_key: PathBuf::from("keys/Example/key.pub"),
            }))
            .expect("ssh invocation");

        assert_eq!(result.exit_code, Some(7));
        assert_eq!(result.signal, None);
        assert_eq!(result.stderr_tail, "warning from ssh\n");

        let args = fs::read_to_string(record).expect("recorded args");
        let args: Vec<&str> = args.lines().collect();
        let expected_config = if Path::new("/etc/ssh/ssh_config").is_file() {
            "/etc/ssh/ssh_config"
        } else {
            "/dev/null"
        };
        assert!(args.windows(2).any(|pair| pair == ["-F", expected_config]));
        assert!(args.contains(&"ConnectTimeout=10"));
        let expected_known_hosts = format!(
            "UserKnownHostsFile={}",
            line_dir.join("known_hosts").display()
        );
        assert!(args.iter().any(|arg| *arg == expected_known_hosts));
        assert!(args.contains(&"GlobalKnownHostsFile=/dev/null"));
        assert!(args.contains(&"StrictHostKeyChecking=accept-new"));
        assert!(args.contains(&"LogLevel=ERROR"));
        assert!(args.contains(&"-tt"));
        assert!(args.windows(2).any(|pair| pair == ["-p", "2222"]));
        let expected_key = line_dir
            .join("keys/Example/key")
            .to_string_lossy()
            .into_owned();
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-i", expected_key.as_str()])
        );
        assert!(args.contains(&"IdentityAgent=none"));
        assert!(!args.contains(&"-J"));
        assert_eq!(args.last().copied(), Some("alice@example.com"));
    }

    #[cfg(unix)]
    #[test]
    fn connection_uses_message_locale_without_forwarding_lc_all() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            printf 'LC_ALL=%s\n' "${LC_ALL-unset}" > "$RECORD"
            printf 'LC_MESSAGES=%s\n' "${LC_MESSAGES-unset}" >> "$RECORD"
            printf 'LANGUAGE=%s\n' "${LANGUAGE-unset}" >> "$RECORD"
            exit 0
            "#,
        );
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");

        runner
            .connect(&profile(AuthMethod::Key {
                private_key: PathBuf::from("keys/Example/key"),
                public_key: PathBuf::from("keys/Example/key.pub"),
            }))
            .expect("ssh invocation");

        assert_eq!(
            fs::read_to_string(record).expect("recorded environment"),
            "LC_ALL=unset\nLC_MESSAGES=C\nLANGUAGE=C\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn routine_first_connect_notice_is_suppressed_without_losing_errors() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("unused");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            log_level=INFO
            for argument in "$@"; do
                case "$argument" in
                    LogLevel=*) log_level=${argument#LogLevel=} ;;
                esac
            done
            if [ "$log_level" != "ERROR" ]; then
                printf "Warning: Permanently added 'example.com' (ED25519) to the list of known hosts.\n" >&2
            fi
            printf 'Permission denied (publickey).\n' >&2
            printf 'ssh: connect to host example.com port 22: Connection refused\n' >&2
            printf 'WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\n' >&2
            exit 255
            "#,
        );
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");

        let result = runner
            .connect(&profile(AuthMethod::Key {
                private_key: PathBuf::from("keys/Example/key"),
                public_key: PathBuf::from("keys/Example/key.pub"),
            }))
            .expect("ssh invocation");

        assert_eq!(result.exit_code, Some(255));
        assert_eq!(
            result.stderr_tail,
            concat!(
                "Permission denied (publickey).\n",
                "ssh: connect to host example.com port 22: Connection refused\n",
                "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\n",
            )
        );
        assert!(super::super::is_host_key_changed(&result));
    }

    #[cfg(unix)]
    #[test]
    fn password_profile_uses_forced_askpass_without_secret_in_arguments() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            {
                printf '%s\n' "$@" > "$RECORD"
                printf 'ASKPASS=%s\n' "$SSH_ASKPASS" >> "$RECORD"
                printf 'ASKPASS_REQUIRE=%s\n' "$SSH_ASKPASS_REQUIRE" >> "$RECORD"
                printf 'TOKEN=%s\n' "$LINE_INTERNAL_ASKPASS" >> "$RECORD"
                eval "pass=\${LINE_INTERNAL_ASKPASS_PASSWORD_$LINE_INTERNAL_ASKPASS}"
                printf 'PASS=%s\n' "$pass" >> "$RECORD"
                exit 0
            }
            "#,
        );
        let line_dir = dir.path().join("line");
        let runner = SshRunner::for_test(&line_dir, &fake, "ssh-keygen", "/tmp/line-test-binary");
        let secret = "correct horse battery staple";
        let result = runner
            .connect(&profile(AuthMethod::Password {
                password: secret.into(),
            }))
            .expect("ssh invocation");

        assert!(result.success());
        let record_content = fs::read_to_string(&record).expect("recorded invocation");
        let (arg_text, env_text) = record_content
            .split_once("ASKPASS=")
            .expect("askpass marker");
        assert!(!arg_text.contains(secret));
        assert!(env_text.contains("ASKPASS_REQUIRE=force"));
        assert!(env_text.contains("/tmp/line-test-binary"));

        let token = env_text
            .lines()
            .find_map(|line| line.strip_prefix("TOKEN="))
            .expect("askpass token");
        assert!(Uuid::parse_str(token).is_ok());

        let pass = env_text
            .lines()
            .find_map(|line| line.strip_prefix("PASS="))
            .expect("askpass password");
        assert_eq!(pass, secret);
    }

    #[cfg(unix)]
    #[test]
    fn session_result_retains_only_the_final_sixteen_kibibytes_of_diagnostics() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("unused");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            {
                head -c 17000 /dev/zero | tr '\000' x >&2
                printf 'THE-END\n' >&2
                exit 255
            }
            "#,
        );
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");
        let result = runner
            .connect(&profile(AuthMethod::Key {
                private_key: PathBuf::from("keys/Example/key"),
                public_key: PathBuf::from("keys/Example/key.pub"),
            }))
            .expect("ssh invocation");

        assert_eq!(result.stderr_tail.len(), STDERR_TAIL_LIMIT);
        assert!(result.stderr_tail.ends_with("THE-END\n"));
        assert_eq!(result.exit_code, Some(255));
    }

    #[cfg(unix)]
    #[cfg(unix)]
    #[test]
    fn interrupt_signal_is_classified_for_terminal_restoration() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("unused");
        let fake = fake_ssh(&dir, &record, "kill -INT $$");
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");
        let result = runner
            .connect(&profile(AuthMethod::Key {
                private_key: PathBuf::from("keys/Example/key"),
                public_key: PathBuf::from("keys/Example/key.pub"),
            }))
            .expect("ssh invocation");

        assert_eq!(result.signal, Some(libc::SIGINT));
        assert!(result.interrupted());
    }

    #[cfg(unix)]
    #[test]
    fn signal_termination_is_returned_instead_of_becoming_a_runner_error() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("unused");
        let fake = fake_ssh(&dir, &record, "kill -TERM $$");
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");
        let result = runner
            .connect(&profile(AuthMethod::Key {
                private_key: PathBuf::from("keys/Example/key"),
                public_key: PathBuf::from("keys/Example/key.pub"),
            }))
            .expect("ssh invocation");

        assert_eq!(result.exit_code, None);
        assert_eq!(result.signal, Some(15));
        assert!(!result.success());
    }

    #[cfg(unix)]
    #[test]
    fn connection_prepares_private_line_and_known_hosts_permissions() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("unused");
        let fake = fake_ssh(&dir, &record, "exit 0");
        let line_dir = dir.path().join("line");
        let runner = SshRunner::for_test(&line_dir, fake, "ssh-keygen", "/bin/false");
        runner
            .connect(&profile(AuthMethod::Key {
                private_key: PathBuf::from("keys/Example/key"),
                public_key: PathBuf::from("keys/Example/key.pub"),
            }))
            .expect("ssh invocation");

        #[cfg(unix)]
        {
            let directory_mode = fs::metadata(&line_dir)
                .expect("line directory")
                .permissions()
                .mode()
                & 0o777;
            let known_hosts_mode = fs::metadata(line_dir.join("known_hosts"))
                .expect("known_hosts")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(directory_mode, 0o700);
            assert_eq!(known_hosts_mode, 0o600);
        }
        #[cfg(windows)]
        {
            // Windows has no POSIX mode bits; the files must merely exist.
            assert!(line_dir.is_dir());
            assert!(line_dir.join("known_hosts").exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn bracketed_ipv6_input_is_passed_to_openssh_as_a_bare_literal() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("record");
        let fake = fake_ssh(&dir, &record, "printf '%s\\n' \"$@\" > \"$RECORD\"");
        let line_dir = dir.path().join("line");
        let runner = SshRunner::for_test(&line_dir, fake, "ssh-keygen", "/bin/false");
        let mut ipv6 = profile(AuthMethod::Key {
            private_key: PathBuf::from("keys/Example/key"),
            public_key: PathBuf::from("keys/Example/key.pub"),
        });
        ipv6.host = "[2001:db8::10]".into();

        runner.connect(&ipv6).expect("ssh invocation");
        let args = fs::read_to_string(record).expect("recorded args");
        assert_eq!(args.lines().last(), Some("alice@2001:db8::10"));
    }
}
