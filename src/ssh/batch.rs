use std::{
    collections::VecDeque,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::{
    config::{AuthMethod, Profile},
    platform,
};

use super::{
    SshError, SshRunner,
    probe::{IsolatedProcessGroup, StreamOutcome, VersionGate, wait_for_stream},
    process::{
        TailStream, exit_status_parts, prepare_line_directory, spawn_tail_stream,
        wait_for_child_until,
    },
    runner::spawn_openssh,
};

/// Maximum number of saved profiles receiving one batch command at a time.
pub const BATCH_COMMAND_MAX_CONCURRENCY: usize = 4;

/// Hard wall-clock deadline for one host's command, including authentication,
/// the remote process, and bounded output collection.
pub const BATCH_COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

/// The observable outcome of one non-interactive remote command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandResult {
    pub profile_id: String,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    /// The last [`super::OUTPUT_TAIL_LIMIT`] bytes of stdout, decoded lossily.
    pub stdout: String,
    /// The last [`super::OUTPUT_TAIL_LIMIT`] bytes of stderr, decoded lossily.
    pub stderr: String,
}

impl CommandResult {
    #[must_use]
    pub fn success(&self) -> bool {
        self.exit_code == Some(0) && self.signal.is_none() && !self.timed_out && !self.cancelled
    }

    fn cancelled(profile_id: &str, stdout: String, stderr: String) -> Self {
        Self::empty(profile_id, |result| {
            result.cancelled = true;
            result.stdout = stdout;
            result.stderr = stderr;
        })
    }

    fn timed_out(profile_id: &str, stdout: String, stderr: String) -> Self {
        Self::empty(profile_id, |result| {
            result.timed_out = true;
            result.stdout = stdout;
            result.stderr = stderr;
        })
    }

    fn failed(profile_id: &str, error: impl ToString) -> Self {
        Self::empty(profile_id, |result| {
            result.stderr = error.to_string();
        })
    }

    fn empty(profile_id: &str, configure: impl FnOnce(&mut Self)) -> Self {
        let mut result = Self {
            profile_id: profile_id.to_owned(),
            exit_code: None,
            signal: None,
            timed_out: false,
            cancelled: false,
            stdout: String::new(),
            stderr: String::new(),
        };
        configure(&mut result);
        result
    }
}

/// A bounded set of background commands started for one explicit TUI action.
pub struct BatchCommandRun {
    cancel: Arc<AtomicBool>,
    updates: Receiver<CommandResult>,
    workers: Vec<JoinHandle<()>>,
    finished: bool,
}

impl BatchCommandRun {
    pub fn try_recv(&mut self) -> Option<CommandResult> {
        if self.finished {
            return None;
        }
        match self.updates.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.finished = true;
                None
            }
        }
    }

    #[must_use]
    pub const fn is_finished(&self) -> bool {
        self.finished
    }

    /// Stop every in-flight command and wait for its process group to exit.
    pub fn cancel(&mut self) {
        self.finished = true;
        self.cancel.store(true, Ordering::Relaxed);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

impl Drop for BatchCommandRun {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl SshRunner {
    /// Run one non-interactive command and capture its bounded output.
    pub fn run_command(&self, profile: &Profile, command: &str) -> Result<CommandResult, SshError> {
        self.run_command_inner(profile, command, None, BATCH_COMMAND_TIMEOUT)
    }

    /// Run a command while observing a shutdown/cancellation flag.
    pub fn run_command_with_cancel(
        &self,
        profile: &Profile,
        command: &str,
        cancel: &AtomicBool,
    ) -> Result<CommandResult, SshError> {
        self.run_command_inner(profile, command, Some(cancel), BATCH_COMMAND_TIMEOUT)
    }

    /// Run a command with an explicit hard deadline.
    pub fn run_command_with_timeout(
        &self,
        profile: &Profile,
        command: &str,
        timeout: Duration,
    ) -> Result<CommandResult, SshError> {
        self.run_command_inner(profile, command, None, timeout)
    }

    /// Start running one command against a list of profiles without blocking.
    #[must_use]
    pub fn start_command_batch(&self, profiles: Vec<Profile>, command: &str) -> BatchCommandRun {
        self.start_command_batch_inner(profiles, command, BATCH_COMMAND_TIMEOUT)
    }

    fn start_command_batch_inner(
        &self,
        profiles: Vec<Profile>,
        command: &str,
        timeout: Duration,
    ) -> BatchCommandRun {
        let (sender, updates) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        if profiles.is_empty() {
            return BatchCommandRun {
                cancel,
                updates,
                workers: Vec::new(),
                finished: true,
            };
        }

        let worker_count = profiles.len().min(BATCH_COMMAND_MAX_CONCURRENCY);
        let queue = Arc::new(Mutex::new(VecDeque::from(profiles)));
        let command: Arc<str> = Arc::from(command.to_owned());
        let mut workers = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let queue = Arc::clone(&queue);
            let cancel = Arc::clone(&cancel);
            let command = Arc::clone(&command);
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
                    let result = runner
                        .run_command_inner(&profile, &command, Some(&cancel), timeout)
                        .unwrap_or_else(|error| CommandResult::failed(&profile_id, error));
                    let cancelled = result.cancelled;
                    if sender.send(result).is_err() || cancelled {
                        break;
                    }
                }
            }));
        }
        drop(sender);

        BatchCommandRun {
            cancel,
            updates,
            workers,
            finished: false,
        }
    }

    fn run_command_inner(
        &self,
        profile: &Profile,
        command_text: &str,
        cancel: Option<&AtomicBool>,
        timeout: Duration,
    ) -> Result<CommandResult, SshError> {
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed)) {
            return Ok(CommandResult::cancelled(
                &profile.id,
                String::new(),
                String::new(),
            ));
        }
        let deadline = Instant::now() + timeout;
        profile.validate()?;
        let remote_command = validate_remote_command(command_text)?;
        if matches!(profile.auth, AuthMethod::Password { .. })
            && !platform::current().supports_saved_passwords()
        {
            return Err(SshError::SavedPasswordsUnsupported);
        }
        if self.probe_version && matches!(profile.auth, AuthMethod::Password { .. }) {
            match self.check_password_capability(cancel, deadline)? {
                VersionGate::Supported => {}
                VersionGate::Cancelled => {
                    return Ok(CommandResult::cancelled(
                        &profile.id,
                        String::new(),
                        String::new(),
                    ));
                }
                VersionGate::TimedOut => {
                    return Ok(CommandResult::timed_out(
                        &profile.id,
                        String::new(),
                        String::new(),
                    ));
                }
            }
        }
        if Instant::now() >= deadline {
            return Ok(CommandResult::timed_out(
                &profile.id,
                String::new(),
                String::new(),
            ));
        }
        prepare_line_directory(&self.line_dir)?;
        if Instant::now() >= deadline {
            return Ok(CommandResult::timed_out(
                &profile.id,
                String::new(),
                String::new(),
            ));
        }

        let mut command = Command::new(&self.ssh_program);
        self.configure_batch_command(&mut command, profile, remote_command)?;
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        platform::current().isolate_probe_process_group(&mut command);
        platform::current().reset_child_signals(&mut command);

        let mut child = spawn_openssh(&mut command)?;
        let process_group = IsolatedProcessGroup::new(child.id());
        let stdout = spawn_tail_stream(
            child
                .stdout
                .take()
                .expect("stdout was configured as piped before spawning ssh"),
            false,
        );
        let stderr = spawn_tail_stream(
            child
                .stderr
                .take()
                .expect("stderr was configured as piped before spawning ssh"),
            false,
        );
        let remaining = deadline.saturating_duration_since(Instant::now());
        let outcome = wait_for_child_until(&mut child, cancel, Some(remaining))?;
        if outcome.cancelled || outcome.timed_out {
            process_group.terminate();
            let stdout = drain_after_stop(&stdout);
            let stderr = drain_after_stop(&stderr);
            return Ok(if outcome.cancelled {
                CommandResult::cancelled(&profile.id, stdout, stderr)
            } else {
                CommandResult::timed_out(&profile.id, stdout, stderr)
            });
        }

        let stdout = match wait_for_stream(&stdout, cancel, deadline) {
            StreamOutcome::Ready(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
            StreamOutcome::Ready(Err(error)) => return Err(SshError::ReadCommandOutput(error)),
            StreamOutcome::Cancelled => {
                return Ok(CommandResult::cancelled(
                    &profile.id,
                    output_text(&stdout.snapshot()),
                    output_text(&stderr.snapshot()),
                ));
            }
            StreamOutcome::TimedOut => {
                return Ok(CommandResult::timed_out(
                    &profile.id,
                    output_text(&stdout.snapshot()),
                    output_text(&stderr.snapshot()),
                ));
            }
            StreamOutcome::Panicked => return Err(SshError::CommandOutputReaderPanicked),
        };
        let stderr = match wait_for_stream(&stderr, cancel, deadline) {
            StreamOutcome::Ready(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
            StreamOutcome::Ready(Err(error)) => return Err(SshError::ReadCommandOutput(error)),
            StreamOutcome::Cancelled => {
                return Ok(CommandResult::cancelled(
                    &profile.id,
                    stdout,
                    output_text(&stderr.snapshot()),
                ));
            }
            StreamOutcome::TimedOut => {
                return Ok(CommandResult::timed_out(
                    &profile.id,
                    stdout,
                    output_text(&stderr.snapshot()),
                ));
            }
            StreamOutcome::Panicked => return Err(SshError::CommandOutputReaderPanicked),
        };
        let (exit_code, signal) = exit_status_parts(outcome.status);

        Ok(CommandResult {
            profile_id: profile.id.clone(),
            exit_code,
            signal,
            timed_out: false,
            cancelled: false,
            stdout,
            stderr,
        })
    }
}

fn validate_remote_command(command: &str) -> Result<&str, SshError> {
    if command.trim().is_empty() {
        return Err(SshError::InvalidCommand("command cannot be empty".into()));
    }
    if command.chars().any(char::is_control) {
        return Err(SshError::InvalidCommand(
            "command cannot contain control characters".into(),
        ));
    }
    Ok(command)
}

fn output_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn drain_after_stop(stream: &TailStream) -> String {
    let deadline = Instant::now() + Duration::from_millis(100);
    match wait_for_stream(stream, None, deadline) {
        StreamOutcome::Ready(Ok(bytes)) => output_text(&bytes),
        _ => output_text(&stream.snapshot()),
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use std::{
        collections::HashSet,
        fs,
        path::Path,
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
        BATCH_COMMAND_MAX_CONCURRENCY, OUTPUT_TAIL_LIMIT, SshError, SshRunner,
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

    fn read_pids(path: &Path) -> Vec<i32> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.parse().ok())
            .collect()
    }

    fn wait_for_pids(path: &Path, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while read_pids(path).len() < count && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(read_pids(path).len() >= count, "missing recorded pids");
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
            assert!(
                Instant::now() < deadline,
                "batch command left processes alive: {alive:?}"
            );
            thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn command_captures_output_exit_status_and_omits_session_only_options() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("args");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            printf '%s\n' "$@" > "$RECORD"
            printf 'hello\n'
            printf 'warning\n' >&2
            exit 7
            "#,
        );
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");
        let mut target = key_profile("target");
        target.forwards = vec![PortForward::dynamic(Some("127.0.0.1".into()), 1080)];
        target.forward_only = true;

        let result = runner
            .run_command(&target, "printf hello && exit 7")
            .expect("command invocation");

        assert!(!result.success());
        assert_eq!(result.exit_code, Some(7));
        assert_eq!(result.signal, None);
        assert!(!result.timed_out);
        assert!(!result.cancelled);
        assert_eq!(result.stdout, "hello\n");
        assert_eq!(result.stderr, "warning\n");

        let args: Vec<String> = fs::read_to_string(&record)
            .expect("recorded args")
            .lines()
            .map(str::to_owned)
            .collect();
        assert!(args.contains(&"-T".to_owned()), "{args:?}");
        assert_eq!(
            args[args.len() - 3..],
            ["--", "alice@example.com", "printf hello && exit 7"],
            "{args:?}"
        );
        for forbidden in ["-tt", "-N", "-L", "-R", "-D", "ExitOnForwardFailure=yes"] {
            assert!(!args.iter().any(|arg| arg == forbidden), "{args:?}");
        }
    }

    #[test]
    fn command_rejects_empty_or_control_character_input_before_spawning() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("args");
        let fake = fake_ssh(&dir, &record, "exit 0");
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");
        let target = key_profile("target");

        for command in ["", "   ", "echo ok\nnext", "echo ok\n", "echo\0hidden"] {
            let error = runner
                .run_command(&target, command)
                .expect_err("invalid command");
            assert!(matches!(error, SshError::InvalidCommand(_)), "{error:?}");
        }
        assert!(!record.exists(), "ssh must not run for invalid commands");
    }

    #[test]
    fn command_output_is_bounded_to_the_tail() {
        let dir = TempDir::new().expect("temp dir");
        let fake = fake_ssh(
            &dir,
            &dir.path().join("unused"),
            "yes x | head -c 20000\nexit 0",
        );
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");

        let result = runner
            .run_command(&key_profile("target"), "yes x | head -c 20000")
            .expect("command invocation");
        assert!(result.success());
        assert_eq!(result.stdout.len(), OUTPUT_TAIL_LIMIT);
    }

    #[test]
    fn command_timeout_and_cancellation_stop_their_process_groups() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("pids");
        let fake = fake_ssh(
            &dir,
            &record,
            r#"
            printf 'started\n'
            printf 'started-err\n' >&2
            printf '%s\n' "$$" > "$RECORD"
            sleep 30 &
            printf '%s\n' "$!" >> "$RECORD"
            wait
            "#,
        );
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");

        let started = Instant::now();
        let timed_out = runner
            .run_command_with_timeout(
                &key_profile("target"),
                "sleep 30",
                Duration::from_millis(300),
            )
            .expect("timeout invocation");
        assert!(timed_out.timed_out);
        assert_eq!(timed_out.stdout, "started\n");
        assert_eq!(timed_out.stderr, "started-err\n");
        assert!(started.elapsed() < Duration::from_secs(2));
        wait_for_pids(&record, 2);
        assert_processes_exit(&read_pids(&record));

        fs::write(&record, "").expect("clear pid record");
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let worker_runner = runner.clone();
        let worker = thread::spawn(move || {
            worker_runner.run_command_with_cancel(
                &key_profile("target"),
                "sleep 30",
                &worker_cancel,
            )
        });
        wait_for_pids(&record, 2);
        cancel.store(true, Ordering::Relaxed);
        let cancelled = worker
            .join()
            .expect("command worker")
            .expect("cancelled invocation");
        assert!(cancelled.cancelled);
        assert_eq!(cancelled.stdout, "started\n");
        assert_eq!(cancelled.stderr, "started-err\n");
        assert_processes_exit(&read_pids(&record));
    }

    #[test]
    fn mixed_batch_keeps_failure_and_timeout_isolated_and_preserves_partial_output() {
        let dir = TempDir::new().expect("temp dir");
        let script = fake_program(
            &dir,
            "mixed-ssh",
            r#"
            case "$*" in
                *slow.example.com*)
                    printf 'partial-out\n'
                    printf 'partial-err\n' >&2
                    sleep 30
                    ;;
                *fail.example.com*)
                    printf 'failed-out\n'
                    printf 'failed-err\n' >&2
                    exit 7
                    ;;
                *)
                    printf 'ok-out\n'
                    exit 0
                    ;;
            esac
            "#,
        );
        let runner =
            SshRunner::for_test(dir.path().join("line"), script, "ssh-keygen", "/bin/false");
        let mut slow = key_profile("slow");
        slow.host = "slow.example.com".into();
        let mut failing = key_profile("failing");
        failing.host = "fail.example.com".into();
        let mut healthy = key_profile("healthy");
        healthy.host = "ok.example.com".into();

        let mut batch = runner.start_command_batch_inner(
            vec![slow, failing, healthy],
            "run",
            Duration::from_millis(300),
        );
        let mut results = std::collections::HashMap::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !batch.is_finished() && Instant::now() < deadline {
            while let Some(result) = batch.try_recv() {
                results.insert(result.profile_id.clone(), result);
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(batch.is_finished(), "mixed batch did not finish");
        assert_eq!(results.len(), 3);

        let slow = &results["slow"];
        assert!(slow.timed_out, "{slow:?}");
        assert_eq!(slow.stdout, "partial-out\n");
        assert_eq!(slow.stderr, "partial-err\n");

        let failing = &results["failing"];
        assert_eq!(failing.exit_code, Some(7), "{failing:?}");
        assert_eq!(failing.stdout, "failed-out\n");
        assert_eq!(failing.stderr, "failed-err\n");

        let healthy = &results["healthy"];
        assert!(healthy.success(), "{healthy:?}");
        assert_eq!(healthy.stdout, "ok-out\n");
    }

    #[test]
    fn command_batch_bounds_concurrency_and_reports_every_profile() {
        let dir = TempDir::new().expect("temp dir");
        let record = dir.path().join("pids");
        let slow = fake_program(
            &dir,
            "slow-ssh",
            &format!(
                "printf '%s\\n' \"$$\" >> '{}'\nsleep 30\n",
                record.display()
            ),
        );
        let runner = SshRunner::for_test(dir.path().join("line"), slow, "ssh-keygen", "/bin/false");
        let profiles = (0..8)
            .map(|index| key_profile(&format!("slow-{index}")))
            .collect();
        let mut batch = runner.start_command_batch(profiles, "sleep 30");

        wait_for_pids(&record, 1);
        thread::sleep(Duration::from_millis(150));
        let pids = read_pids(&record);
        assert!(!pids.is_empty());
        assert!(
            pids.len() <= BATCH_COMMAND_MAX_CONCURRENCY,
            "started {} commands concurrently: {pids:?}",
            pids.len()
        );
        batch.cancel();
        assert_processes_exit(&pids);

        let quick = fake_program(&dir, "quick-ssh", "exit 0");
        let runner =
            SshRunner::for_test(dir.path().join("line"), quick, "ssh-keygen", "/bin/false");
        let profiles: Vec<Profile> = (0..6)
            .map(|index| key_profile(&format!("quick-{index}")))
            .collect();
        let mut batch = runner.start_command_batch(profiles, "exit 0");
        let mut completed = HashSet::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !batch.is_finished() && Instant::now() < deadline {
            while let Some(result) = batch.try_recv() {
                assert!(result.success(), "{result:?}");
                completed.insert(result.profile_id);
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(batch.is_finished(), "command batch did not finish");
        let expected: HashSet<String> = (0..6).map(|index| format!("quick-{index}")).collect();
        assert_eq!(completed, expected);
    }

    #[test]
    fn command_uses_saved_password_askpass_without_exposing_it_in_arguments() {
        let dir = TempDir::new().expect("temp dir");
        let fake = fake_ssh(
            &dir,
            &dir.path().join("unused"),
            r#"
            if [ "$SSH_ASKPASS_REQUIRE" = force ] && [ -n "$SSH_ASKPASS" ]; then
                exit 0
            fi
            exit 1
            "#,
        );
        let runner = SshRunner::for_test(dir.path().join("line"), fake, "ssh-keygen", "/bin/false");
        let target = profile(AuthMethod::Password {
            password: "secret".into(),
        });

        let result = runner
            .run_command(&target, "exit 0")
            .expect("password command");
        assert!(result.success(), "{result:?}");
    }
}
