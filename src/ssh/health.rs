use std::{
    collections::VecDeque,
    io,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::{
    config::{AuthMethod, Profile},
    platform,
};

use super::{
    SessionResult, SshError, SshRunner, is_host_key_changed,
    process::{prepare_line_directory, session_result, spawn_tail_stream, wait_for_child_until},
    runner::{spawn_openssh, validate_openssh_version},
};

/// Maximum number of saved profiles probed at the same time.
///
/// A single probe may nest several OpenSSH processes for a jump chain, so the
/// batch stays deliberately small while still keeping interactive checks
/// responsive for a short connection list.
pub const HEALTH_CHECK_MAX_CONCURRENCY: usize = 4;

/// Overall wall-clock cap for one profile, including authentication and the
/// remote no-op command. OpenSSH's own connect timeout expires first for a
/// single unreachable endpoint; this bounds chains and stalled handshakes too.
const HEALTH_CHECK_TIMEOUT: Duration = Duration::from_secs(12);

/// Observable result of one explicit health check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HealthStatus {
    /// OpenSSH authenticated, passed host-key policy, and ran `exit 0`.
    Healthy,
    /// OpenSSH reached a server but rejected the saved credentials.
    AuthenticationFailed,
    /// The probe hit its hard deadline or OpenSSH reported a timeout.
    TimedOut,
    /// DNS, TCP, a jump hop, or forwarding to the target did not connect.
    Unreachable,
    /// The saved host key is no longer valid for this endpoint.
    HostKeyChanged,
    /// OpenSSH returned another failure, including a failed remote command.
    Failed,
    /// The caller cancelled the check or the application is shutting down.
    Cancelled,
}

impl HealthStatus {
    /// Compact label used by the connection list.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Healthy => "HEALTHY",
            Self::AuthenticationFailed => "AUTH FAIL",
            Self::TimedOut => "TIMED OUT",
            Self::Unreachable => "UNREACHABLE",
            Self::HostKeyChanged => "HOST KEY",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
        }
    }
}

/// One result delivered by a running [`HealthCheckBatch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthUpdate {
    pub profile_id: String,
    pub status: HealthStatus,
}

/// A bounded set of background health checks started for an explicit user
/// action.
///
/// Dropping or cancelling the batch signals every worker and joins the worker
/// threads. Each worker terminates its OpenSSH child tree before returning,
/// so no probe outlives the batch.
pub struct HealthCheckBatch {
    cancel: Arc<AtomicBool>,
    updates: Receiver<HealthUpdate>,
    workers: Vec<JoinHandle<()>>,
    finished: bool,
}

impl HealthCheckBatch {
    /// Take the next completed check without blocking.
    pub fn try_recv(&mut self) -> Option<HealthUpdate> {
        if self.finished {
            return None;
        }
        match self.updates.try_recv() {
            Ok(update) => Some(update),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.finished = true;
                None
            }
        }
    }

    /// Whether every worker has sent its result and exited.
    #[must_use]
    pub const fn is_finished(&self) -> bool {
        self.finished
    }

    /// Stop all in-flight probes and wait for their process trees to exit.
    pub fn cancel(&mut self) {
        self.finished = true;
        self.cancel.store(true, Ordering::Relaxed);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

impl Drop for HealthCheckBatch {
    fn drop(&mut self) {
        self.cancel();
    }
}

enum StreamOutcome {
    Ready(io::Result<Vec<u8>>),
    Cancelled,
    TimedOut,
    Panicked,
}

enum VersionGate {
    Supported,
    Cancelled,
    TimedOut,
}

/// Ensures a probe's whole process group is gone before the worker returns,
/// even when the OpenSSH root exits before one of its descendants.
struct ProbeProcessGroup {
    root_pid: u32,
}

impl Drop for ProbeProcessGroup {
    fn drop(&mut self) {
        platform::current().terminate_probe_process_group(self.root_pid);
    }
}

impl SshRunner {
    /// Check whether this profile can complete an authenticated OpenSSH
    /// session and execute a harmless remote `exit 0`.
    pub fn check_health(&self, profile: &Profile) -> Result<HealthStatus, SshError> {
        self.check_health_inner(profile, None, HEALTH_CHECK_TIMEOUT)
    }

    /// Check a profile while observing a shutdown/cancellation flag.
    pub fn check_health_with_cancel(
        &self,
        profile: &Profile,
        cancel: &AtomicBool,
    ) -> Result<HealthStatus, SshError> {
        self.check_health_inner(profile, Some(cancel), HEALTH_CHECK_TIMEOUT)
    }

    /// Start checking a batch of profiles without blocking the caller.
    ///
    /// Results are delivered in completion order through the returned batch.
    /// The batch is capped at [`HEALTH_CHECK_MAX_CONCURRENCY`] workers and
    /// cancels every in-flight probe when dropped.
    #[must_use]
    pub fn start_health_checks(&self, profiles: Vec<Profile>) -> HealthCheckBatch {
        let (sender, updates) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        if profiles.is_empty() {
            return HealthCheckBatch {
                cancel,
                updates,
                workers: Vec::new(),
                finished: true,
            };
        }

        let worker_count = profiles.len().min(HEALTH_CHECK_MAX_CONCURRENCY);
        let queue = Arc::new(Mutex::new(VecDeque::from(profiles)));
        let mut workers = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let queue = Arc::clone(&queue);
            let cancel = Arc::clone(&cancel);
            let sender = sender.clone();
            let runner = self.clone();
            workers.push(thread::spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let profile = {
                        let mut queue = queue
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        queue.pop_front()
                    };
                    let Some(profile) = profile else {
                        break;
                    };
                    let profile_id = profile.id.clone();
                    let status = runner
                        .check_health_inner(&profile, Some(&cancel), HEALTH_CHECK_TIMEOUT)
                        .unwrap_or(HealthStatus::Failed);
                    if sender.send(HealthUpdate { profile_id, status }).is_err() {
                        break;
                    }
                    if status == HealthStatus::Cancelled {
                        break;
                    }
                }
            }));
        }
        drop(sender);

        HealthCheckBatch {
            cancel,
            updates,
            workers,
            finished: false,
        }
    }

    fn check_health_inner(
        &self,
        profile: &Profile,
        cancel: Option<&AtomicBool>,
        timeout: Duration,
    ) -> Result<HealthStatus, SshError> {
        let deadline = Instant::now() + timeout;
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed)) {
            return Ok(HealthStatus::Cancelled);
        }
        profile.validate()?;
        if matches!(profile.auth, AuthMethod::Password { .. })
            && !platform::current().supports_saved_passwords()
        {
            return Err(SshError::SavedPasswordsUnsupported);
        }
        if self.probe_version && matches!(profile.auth, AuthMethod::Password { .. }) {
            match self.check_password_capability(cancel, deadline)? {
                VersionGate::Supported => {}
                VersionGate::Cancelled => return Ok(HealthStatus::Cancelled),
                VersionGate::TimedOut => return Ok(HealthStatus::TimedOut),
            }
        }
        if Instant::now() >= deadline {
            return Ok(HealthStatus::TimedOut);
        }
        prepare_line_directory(&self.line_dir)?;
        if Instant::now() >= deadline {
            return Ok(HealthStatus::TimedOut);
        }

        let mut command = Command::new(&self.ssh_program);
        self.configure_health_command(&mut command, profile)?;
        command.stdin(Stdio::null());
        command.stdout(Stdio::null());
        command.stderr(Stdio::piped());
        // Unlike the foreground session path, health checks run on worker
        // threads. Installing process-wide SIGINT/SIGQUIT dispositions there
        // would race with other workers and the TUI; the cancellation flag is
        // the single owner of lifecycle control for these probes.
        platform::current().isolate_probe_process_group(&mut command);
        platform::current().reset_child_signals(&mut command);

        let mut child = spawn_openssh(&mut command)?;
        let _process_group = ProbeProcessGroup {
            root_pid: child.id(),
        };
        let stderr = child
            .stderr
            .take()
            .expect("stderr was configured as piped before spawning ssh");
        let stderr_stream = spawn_tail_stream(stderr, false);
        let remaining = deadline.saturating_duration_since(Instant::now());
        let outcome = wait_for_child_until(&mut child, cancel, Some(remaining))?;
        if outcome.cancelled {
            return Ok(HealthStatus::Cancelled);
        }
        if outcome.timed_out {
            return Ok(HealthStatus::TimedOut);
        }
        let stderr_tail = match wait_for_stream(&stderr_stream, cancel, deadline) {
            StreamOutcome::Ready(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
            StreamOutcome::Ready(Err(error)) => return Err(SshError::ReadStderr(error)),
            StreamOutcome::Cancelled => return Ok(HealthStatus::Cancelled),
            StreamOutcome::TimedOut => return Ok(HealthStatus::TimedOut),
            StreamOutcome::Panicked => return Err(SshError::StderrReaderPanicked),
        };
        Ok(classify_health_result(&session_result(
            outcome.status,
            stderr_tail,
        )))
    }

    fn check_password_capability(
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
        let _process_group = ProbeProcessGroup {
            root_pid: child.id(),
        };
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

fn wait_for_stream(
    receiver: &Receiver<io::Result<Vec<u8>>>,
    cancel: Option<&AtomicBool>,
    deadline: Instant,
) -> StreamOutcome {
    loop {
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed)) {
            return StreamOutcome::Cancelled;
        }
        match receiver.try_recv() {
            Ok(result) => return StreamOutcome::Ready(result),
            Err(TryRecvError::Disconnected) => return StreamOutcome::Panicked,
            Err(TryRecvError::Empty) => {}
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return StreamOutcome::TimedOut;
        }
        match receiver.recv_timeout(remaining.min(Duration::from_millis(25))) {
            Ok(result) => return StreamOutcome::Ready(result),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return StreamOutcome::Panicked,
        }
    }
}

fn classify_health_result(result: &SessionResult) -> HealthStatus {
    if result.success() {
        return HealthStatus::Healthy;
    }
    let diagnostics = result.stderr_tail.to_ascii_lowercase();
    if is_host_key_changed(result) || diagnostics.contains("host key verification failed") {
        return HealthStatus::HostKeyChanged;
    }
    if contains_any(&diagnostics, AUTH_FAILURE_DIAGNOSTICS) {
        return HealthStatus::AuthenticationFailed;
    }
    if contains_any(&diagnostics, TIMEOUT_DIAGNOSTICS) {
        return HealthStatus::TimedOut;
    }
    if contains_any(&diagnostics, UNREACHABLE_DIAGNOSTICS) {
        return HealthStatus::Unreachable;
    }
    HealthStatus::Failed
}

fn contains_any(diagnostics: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|pattern| diagnostics.contains(pattern))
}

const AUTH_FAILURE_DIAGNOSTICS: &[&str] = &[
    "permission denied",
    "authentication failed",
    "too many authentication failures",
    "no more authentication methods to try",
    "no supported authentication methods available",
    "incorrect passphrase",
];

const TIMEOUT_DIAGNOSTICS: &[&str] = &["timed out", "operation timeout", "timeout, server"];

const UNREACHABLE_DIAGNOSTICS: &[&str] = &[
    "could not resolve hostname",
    "name or service not known",
    "temporary failure in name resolution",
    "no address associated with hostname",
    "nodename nor servname provided",
    "connection refused",
    "actively refused it",
    "connection reset",
    "connection closed",
    "no route to host",
    "network is unreachable",
    "host is unreachable",
    "broken pipe",
    "stdio forwarding failed",
    "kex_exchange_identification",
    "connection failed",
    "cannot assign requested address",
    "administratively prohibited",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(stderr: &str) -> SessionResult {
        SessionResult {
            exit_code: Some(255),
            signal: None,
            stderr_tail: stderr.into(),
        }
    }

    #[test]
    fn authentication_failure_wins_over_a_closed_connection_from_the_jump() {
        let result = failure("Permission denied (publickey).\n");
        assert_eq!(
            classify_health_result(&result),
            HealthStatus::AuthenticationFailed
        );

        let result = failure(
            "Permission denied (publickey).\nkex_exchange_identification: Connection closed by remote host\n",
        );
        assert_eq!(
            classify_health_result(&result),
            HealthStatus::AuthenticationFailed
        );
    }

    #[test]
    fn changed_host_key_is_not_reported_as_an_authentication_failure() {
        let result = failure(
            "@@@@@@@@@@@@@@@@@@@@@@\n@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\nHost key verification failed.\n",
        );
        assert_eq!(
            classify_health_result(&result),
            HealthStatus::HostKeyChanged
        );
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use std::{
        collections::HashSet,
        fs,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    use tempfile::TempDir;

    use crate::config::{AuthMethod, PortForward, Profile};

    use super::super::{
        HEALTH_CHECK_MAX_CONCURRENCY, HealthStatus, SshRunner,
        test_support::{fake_program, fake_ssh, profile},
    };

    fn key_profile(id: &str) -> Profile {
        let key_dir = std::path::PathBuf::from("keys").join(id);
        let mut target = profile(AuthMethod::Key {
            private_key: key_dir.join("key"),
            public_key: key_dir.join("key.pub"),
        });
        target.id = id.into();
        target.name = id.into();
        target
    }

    fn read_pids(path: &std::path::Path) -> Vec<i32> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.parse().ok())
            .collect()
    }

    fn wait_for_pids(path: &std::path::Path, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while read_pids(path).len() < count && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            read_pids(path).len() >= count,
            "fake ssh did not record {count} pids"
        );
    }

    fn assert_processes_exit(pids: &[i32]) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let alive: Vec<i32> = pids
                .iter()
                .copied()
                .filter(|pid| unsafe { libc::kill(*pid, 0) } == 0)
                .collect();
            if alive.is_empty() {
                return;
            }
            if Instant::now() >= deadline {
                panic!("health check left processes alive: {alive:?}");
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn health_check_probes_without_session_only_options() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("args");
        let fake = fake_ssh(&dir, &record, r#"printf '%s\n' "$@" > "$RECORD"; exit 0"#);
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");
        let mut target = key_profile("target");
        target.forwards = vec![PortForward::dynamic(Some("127.0.0.1".into()), 1080)];
        target.forward_only = true;

        assert_eq!(runner.check_health(&target).unwrap(), HealthStatus::Healthy);

        let args: Vec<String> = fs::read_to_string(&record)
            .expect("recorded args")
            .lines()
            .map(str::to_owned)
            .collect();
        assert!(args.contains(&"-T".to_owned()), "{args:?}");
        assert_eq!(&args[args.len() - 2..], ["exit", "0"], "{args:?}");
        for forbidden in ["-tt", "-N", "-L", "-R", "-D", "ExitOnForwardFailure=yes"] {
            assert!(!args.iter().any(|arg| arg == forbidden), "{args:?}");
        }
    }

    #[test]
    fn health_check_classifies_remote_outcomes() {
        let dir = TempDir::new().expect("temp dir");
        let cases = [
            ("exit 0", HealthStatus::Healthy),
            (
                "printf 'Permission denied (publickey).\\n' >&2; exit 255",
                HealthStatus::AuthenticationFailed,
            ),
            (
                "printf 'ssh: connect to host example.com port 22: Connection timed out\\n' >&2; exit 255",
                HealthStatus::TimedOut,
            ),
            (
                "printf 'ssh: connect to host example.com port 22: Connection refused\\n' >&2; exit 255",
                HealthStatus::Unreachable,
            ),
            (
                "printf 'Host key verification failed.\\n' >&2; exit 255",
                HealthStatus::HostKeyChanged,
            ),
            (
                "printf 'remote command failed\\n' >&2; exit 1",
                HealthStatus::Failed,
            ),
        ];

        for (index, (body, expected)) in cases.into_iter().enumerate() {
            let fake = fake_program(&dir, &format!("fake-ssh-{index}"), body);
            let runner =
                SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");
            assert_eq!(
                runner.check_health(&key_profile("target")).unwrap(),
                expected,
                "case {index}"
            );
        }
    }

    #[test]
    fn health_check_honors_its_hard_deadline_and_stops_the_process_tree() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("pids");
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
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");

        let started = Instant::now();
        let status = runner
            .check_health_inner(&key_profile("target"), None, Duration::from_millis(150))
            .unwrap();

        assert_eq!(status, HealthStatus::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
        wait_for_pids(&record, 2);
        assert_processes_exit(&read_pids(&record));
    }

    #[test]
    fn health_check_deadline_covers_a_descendant_holding_stderr() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("pids");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            sleep 5 &
            printf '%s\n' "$!" > "$RECORD"
            exit 0
            "#,
        );
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");

        let started = Instant::now();
        let status = runner
            .check_health_inner(&key_profile("target"), None, Duration::from_millis(200))
            .unwrap();

        assert_eq!(status, HealthStatus::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "stderr holder kept the probe past its deadline"
        );
        wait_for_pids(&record, 1);
        assert_processes_exit(&read_pids(&record));
    }

    #[test]
    fn health_check_deadline_covers_the_password_version_probe() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("pids");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            if [ "$1" = "-V" ]; then
                printf '%s\n' "$$" > "$RECORD"
                sleep 30 &
                printf '%s\n' "$!" >> "$RECORD"
                wait
            fi
            exit 0
            "#,
        );
        let mut runner =
            SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");
        runner.probe_version = true;
        let target = profile(AuthMethod::Password {
            password: "secret".into(),
        });

        let started = Instant::now();
        let status = runner
            .check_health_inner(&target, None, Duration::from_millis(150))
            .unwrap();

        assert_eq!(status, HealthStatus::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
        wait_for_pids(&record, 2);
        assert_processes_exit(&read_pids(&record));
    }

    #[test]
    fn health_check_observes_cancellation_and_stops_the_process_tree() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("pids");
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
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let worker_runner = runner.clone();
        let worker = thread::spawn(move || {
            worker_runner.check_health_with_cancel(&key_profile("target"), &worker_cancel)
        });

        wait_for_pids(&record, 2);
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            worker.join().expect("health worker").unwrap(),
            HealthStatus::Cancelled
        );
        assert_processes_exit(&read_pids(&record));
    }

    #[test]
    fn health_batch_bounds_concurrency_and_reports_every_profile() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("pids");
        let slow = fake_ssh(
            &dir,
            &record,
            r#"
            printf '%s\n' "$$" >> "$RECORD"
            sleep 30
            "#,
        );
        let runner = SshRunner::for_test(dir.path().join("line"), slow, "ssh-keygen", "/bin/false");
        let profiles = (0..8)
            .map(|index| key_profile(&format!("profile-{index}")))
            .collect();
        let mut batch = runner.start_health_checks(profiles);

        wait_for_pids(&record, 1);
        thread::sleep(Duration::from_millis(150));
        let pids = read_pids(&record);
        assert!(!pids.is_empty());
        assert!(
            pids.len() <= HEALTH_CHECK_MAX_CONCURRENCY,
            "started {} checks concurrently: {pids:?}",
            pids.len()
        );
        batch.cancel();
        assert_processes_exit(&pids);

        let quick_record = dir.path().join("quick");
        let quick = fake_ssh(&dir, &quick_record, "exit 0");
        let runner =
            SshRunner::for_test(dir.path().join("line"), quick, "ssh-keygen", "/bin/false");
        let profiles: Vec<Profile> = (0..6)
            .map(|index| key_profile(&format!("quick-{index}")))
            .collect();
        let mut batch = runner.start_health_checks(profiles);
        let mut completed = HashSet::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !batch.is_finished() && Instant::now() < deadline {
            while let Some(update) = batch.try_recv() {
                assert_eq!(update.status, HealthStatus::Healthy);
                completed.insert(update.profile_id);
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(batch.is_finished(), "health batch did not finish");
        let expected: HashSet<String> = (0..6).map(|index| format!("quick-{index}")).collect();
        assert_eq!(completed, expected);
    }
}
