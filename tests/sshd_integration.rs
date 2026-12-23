#[cfg(target_os = "linux")]
mod linux {
    use std::{
        fs,
        io::{self, Read, Write},
        net::{Ipv4Addr, TcpListener, TcpStream},
        os::unix::process::CommandExt,
        path::{Path, PathBuf},
        process::{Child, Command, Output, Stdio},
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
        },
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    use line::config::{
        AuthMethod, ConfigStore, JumpHop, PortForward, Profile, ProfileHop, Profiles,
    };
    use line::ssh::{HealthStatus, SshRunner, TransferDirection};
    use tempfile::TempDir;

    const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);

    #[test]
    fn line_connects_through_a_single_containerized_jump_host() {
        let Some(fixture) = Fixture::start(&workspace(), 1) else {
            return;
        };

        assert_success(&fixture.run_line());
    }

    #[test]
    fn line_connects_through_two_containerized_jump_hosts() {
        let Some(fixture) = Fixture::start(&workspace(), 2) else {
            return;
        };

        assert_success(&fixture.run_line());
    }

    #[test]
    fn line_connects_through_three_containerized_jump_hosts() {
        let Some(fixture) = Fixture::start(&workspace(), 3) else {
            return;
        };

        // Three hops nest the command three deep, so the innermost tokens are
        // escaped once per level.
        assert_success(&fixture.run_line());
    }

    #[test]
    fn line_connects_through_a_saved_profile_jump_host() {
        let Some(mut fixture) = Fixture::start(&workspace(), 1) else {
            return;
        };
        fixture.use_saved_profile_hop();

        assert_success(&fixture.run_line());
    }

    #[test]
    fn line_reports_rejected_credentials() {
        let Some(fixture) = Fixture::start(&workspace(), 1) else {
            return;
        };
        fixture.use_unauthorized_identity();

        let output = fixture.run_line();
        assert_failed(&output, "Permission denied");
        fixture.assert_no_lingering_ssh();
    }

    #[test]
    fn line_reports_an_unavailable_hop() {
        let Some(fixture) = Fixture::start(&workspace(), 2) else {
            return;
        };
        fixture.stop_hop(1);
        let unavailable = fixture.hop_host(1);

        let output = fixture.run_line();
        // A hop that is down is noticed by the hop before it, so OpenSSH
        // reports the failed forward rather than naming the unreachable host.
        assert_failed_with_any(
            &output,
            &[
                "stdio forwarding failed",
                "Connection refused",
                &unavailable,
            ],
        );
        fixture.assert_no_lingering_ssh();
    }

    #[test]
    fn line_reports_a_reversed_chain() {
        let Some(mut fixture) = Fixture::start(&workspace(), 2) else {
            return;
        };
        fixture.reverse_chain();
        // The second hop is only reachable through the first, so reversing the
        // chain makes it the first thing the client tries to resolve.
        let unreachable = fixture.hop_host(1);

        let output = fixture.run_line();
        assert_failed(&output, &unreachable);
        fixture.assert_no_lingering_ssh();
    }

    #[test]
    fn line_supports_local_remote_and_socks_forwards() {
        let Some(mut fixture) = Fixture::start(&workspace(), 1) else {
            return;
        };
        let local_port = free_port();
        let dynamic_port = free_port();
        let remote_port = free_port();
        let (host_target_port, target_server) = spawn_remote_echo_target();
        fixture.install_forwards(
            vec![
                PortForward::local(Some("127.0.0.1".into()), local_port, "127.0.0.1", 22),
                PortForward::dynamic(Some("127.0.0.1".into()), dynamic_port),
                PortForward::remote(
                    Some("127.0.0.1".into()),
                    remote_port,
                    "127.0.0.1",
                    host_target_port,
                ),
            ],
            true,
        );

        let mut running = fixture.spawn_line();
        let local_banner = read_ssh_banner(local_port);
        assert!(
            local_banner.starts_with("SSH-2.0-"),
            "local forward banner: {local_banner:?}"
        );
        running.assert_running();

        let mut socks = socks5_connect(dynamic_port, "127.0.0.1", 22);
        let mut banner = [0_u8; 128];
        let read = socks.read(&mut banner).expect("read SOCKS SSH banner");
        assert!(
            String::from_utf8_lossy(&banner[..read]).starts_with("SSH-2.0-"),
            "SOCKS forward did not reach the target sshd"
        );
        running.assert_running();

        let remote = wait_for_remote_forward(&fixture.target_name, remote_port);
        assert!(remote.contains("remote-forward-ok"), "{remote}");
        running.assert_running();
        running.stop();
        target_server.join().expect("remote target thread");
        fixture.assert_no_lingering_ssh();
    }

    #[test]
    fn line_transfers_files_both_directions_through_a_jump_host() {
        let Some(fixture) = Fixture::start_with_target_command(&workspace(), 1, false) else {
            return;
        };
        let runner = SshRunner::new(&fixture.line_root).expect("runner");
        let profiles = ConfigStore::at(&fixture.line_root)
            .load()
            .expect("load profiles");
        let profile = profiles.by_id("target").expect("target profile").clone();
        let remote_path = "/tmp/line-upload.txt";

        let upload_path = fixture._temp.path().join("upload.txt");
        fs::write(&upload_path, b"uploaded through jump\n").expect("write upload");
        let upload = runner
            .transfer(
                &profile,
                TransferDirection::Upload,
                &upload_path,
                remote_path,
            )
            .expect("upload invocation");
        assert!(
            upload.success(),
            "upload failed: {:?}\n{}",
            upload.exit_code,
            upload.stderr_tail
        );

        let remote = Command::new("docker")
            .args(["exec", &fixture.target_name, "cat", remote_path])
            .output()
            .expect("read remote file");
        assert!(remote.status.success());
        assert_eq!(remote.stdout, b"uploaded through jump\n");

        let download_path = fixture._temp.path().join("download.txt");
        let download = runner
            .transfer(
                &profile,
                TransferDirection::Download,
                &download_path,
                remote_path,
            )
            .expect("download invocation");
        assert!(
            download.success(),
            "download failed: {:?}\n{}",
            download.exit_code,
            download.stderr_tail
        );
        assert_eq!(
            fs::read(&download_path).expect("read download"),
            b"uploaded through jump\n"
        );
    }

    #[test]
    fn line_checks_health_through_a_jump_host_and_reports_rejected_credentials() {
        let Some(mut fixture) = Fixture::start(&workspace(), 1) else {
            return;
        };
        fixture.use_saved_profile_hop();
        let runner = SshRunner::new(&fixture.line_root).expect("runner");
        let store = ConfigStore::at(&fixture.line_root);

        let profile = store
            .load()
            .expect("load profiles")
            .by_id("target")
            .expect("target profile")
            .clone();
        assert_eq!(
            runner.check_health(&profile).expect("health invocation"),
            HealthStatus::Healthy
        );

        fixture.use_unauthorized_identity();
        let profile = store
            .load()
            .expect("reload profiles")
            .by_id("target")
            .expect("target profile")
            .clone();
        assert_eq!(
            runner.check_health(&profile).expect("health invocation"),
            HealthStatus::AuthenticationFailed
        );
        fixture.assert_no_lingering_ssh();
    }

    #[test]
    fn line_runs_batch_commands_with_success_failure_and_timeout_through_a_jump_host() {
        let Some(fixture) = Fixture::start_with_target_command(&workspace(), 1, false) else {
            return;
        };
        let runner = SshRunner::new(&fixture.line_root).expect("runner");
        let store = ConfigStore::at(&fixture.line_root);
        let profile = store
            .load()
            .expect("load profiles")
            .by_id("target")
            .expect("target profile")
            .clone();

        let succeeded = runner
            .run_command(&profile, "printf batch-ok")
            .expect("success command");
        assert!(succeeded.success(), "{succeeded:?}");
        assert_eq!(succeeded.stdout, "batch-ok");

        let failed = runner
            .run_command(&profile, "printf batch-error >&2; exit 7")
            .expect("failing command");
        assert_eq!(failed.exit_code, Some(7));
        assert!(failed.stderr.contains("batch-error"), "{failed:?}");

        let timed_out = runner
            .run_command_with_timeout(&profile, "sleep 30", Duration::from_millis(500))
            .expect("timeout command");
        assert!(timed_out.timed_out, "{timed_out:?}");

        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let worker_runner = runner.clone();
        let worker_profile = profile.clone();
        let worker = thread::spawn(move || {
            worker_runner.run_command_with_cancel(&worker_profile, "sleep 30", &worker_cancel)
        });
        thread::sleep(Duration::from_millis(300));
        cancel.store(true, Ordering::Relaxed);
        let cancelled = worker
            .join()
            .expect("cancel worker")
            .expect("cancel command");
        assert!(cancelled.cancelled, "{cancelled:?}");
        fixture.assert_no_lingering_ssh();
    }

    #[test]
    fn line_names_a_local_forward_that_cannot_bind() {
        let Some(mut fixture) = Fixture::start(&workspace(), 1) else {
            return;
        };
        let occupied = TcpListener::bind(("127.0.0.1", 0)).expect("bind occupied port");
        let port = occupied.local_addr().expect("occupied address").port();
        fixture.install_forwards(
            vec![PortForward::local(
                Some("127.0.0.1".into()),
                port,
                "127.0.0.1",
                22,
            )],
            true,
        );

        let output = fixture.run_line();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(255), "stderr:\n{stderr}");
        assert!(
            stderr.contains(&format!(
                "line: port forward 1/1 -L 127.0.0.1:{port}:127.0.0.1:22 failed"
            )),
            "stderr:\n{stderr}"
        );
        assert!(
            stderr.contains("Address already in use") || stderr.contains("cannot listen to port"),
            "stderr:\n{stderr}"
        );
        drop(occupied);
        fixture.assert_no_lingering_ssh();
    }

    #[test]
    fn line_names_a_remote_forward_that_the_server_refuses() {
        let Some(mut fixture) = Fixture::start(&workspace(), 1) else {
            return;
        };
        fixture.install_forwards(
            vec![PortForward::remote(
                Some("127.0.0.1".into()),
                22,
                "127.0.0.1",
                8080,
            )],
            true,
        );

        let output = fixture.run_line();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(255), "stderr:\n{stderr}");
        assert!(
            stderr.contains("line: port forward 1/1 -R 127.0.0.1:22:127.0.0.1:8080 failed"),
            "stderr:\n{stderr}"
        );
        assert!(
            stderr.contains("remote port forwarding failed") || stderr.contains("listen port 22"),
            "stderr:\n{stderr}"
        );
        fixture.assert_no_lingering_ssh();
    }

    fn workspace() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }

    fn assert_success(output: &Output) {
        assert!(
            output.status.success(),
            "line failed with {:?}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn assert_failed_with_any(output: &Output, expected: &[&str]) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(255),
            "expected the ssh exit code, got {:?}\nstderr:\n{stderr}",
            output.status
        );
        assert!(
            expected.iter().any(|needle| stderr.contains(needle)),
            "expected one of {expected:?} in the diagnostics:\n{stderr}"
        );
    }

    fn assert_failed(output: &Output, expected: &str) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(255),
            "expected the ssh exit code, got {:?}\nstderr:\n{stderr}",
            output.status
        );
        assert!(
            stderr.contains(expected),
            "expected {expected:?} in the diagnostics:\n{stderr}"
        );
    }

    /// sshd containers plus the Line configuration that reaches them.
    ///
    /// The first jump is published on the host, so Line can only start the
    /// chain there. Every later hop and the target are reachable strictly
    /// through the hop before them, resolved by Docker's network DNS.
    struct Fixture {
        _temp: TempDir,
        cleanup: Cleanup,
        line_root: PathBuf,
        jump_names: Vec<String>,
        target_name: String,
        host_port: u16,
        client_key: PathBuf,
        authorized_keys: PathBuf,
    }

    impl Fixture {
        fn start(workspace: &Path, hops: usize) -> Option<Self> {
            Self::start_with_target_command(workspace, hops, true)
        }

        fn start_with_target_command(
            workspace: &Path,
            hops: usize,
            target_force_command: bool,
        ) -> Option<Self> {
            if !docker_usable() {
                eprintln!("skipping containerized ProxyJump test: Docker is unavailable");
                return None;
            }
            assert!(hops >= 1, "a jump chain needs at least one hop");

            let fixture = workspace.join("tests/fixtures/sshd");
            let suffix = unique_suffix();
            let image = format!("line-sshd-test:{suffix}");
            let network = format!("line-proxyjump-net-{suffix}");
            let jump_names: Vec<String> = (1..=hops)
                .map(|index| format!("line-proxyjump-j{index}-{suffix}"))
                .collect();
            let target_name = format!("line-proxyjump-target-{suffix}");

            let temp = TempDir::new().expect("temp dir");
            let client_key = temp.path().join("client_key");
            let authorized_keys = temp.path().join("authorized_keys");
            create_client_identity(&client_key, &authorized_keys);

            run(Command::new("docker").args([
                "build",
                "-t",
                &image,
                "-f",
                fixture
                    .join("Dockerfile")
                    .to_str()
                    .expect("dockerfile path"),
                fixture.to_str().expect("fixture path"),
            ]));

            let mut containers = jump_names.clone();
            containers.push(target_name.clone());
            let cleanup = Cleanup::new(network.clone(), image.clone(), containers);
            run(Command::new("docker").args(["network", "create", &network]));

            let host_port = free_port();
            run(&mut docker_run(
                &jump_names[0],
                &network,
                &image,
                Some(host_port),
                &authorized_keys,
                false,
            ));
            for name in jump_names.iter().skip(1) {
                run(&mut docker_run(
                    name,
                    &network,
                    &image,
                    None,
                    &authorized_keys,
                    false,
                ));
            }
            run(&mut docker_run(
                &target_name,
                &network,
                &image,
                None,
                &authorized_keys,
                target_force_command,
            ));
            wait_for_port(host_port);

            let line_root = temp.path().join("line");
            let mut this = Self {
                _temp: temp,
                cleanup,
                line_root,
                jump_names,
                target_name,
                host_port,
                client_key,
                authorized_keys,
            };
            this.install_target(this.endpoint_chain());
            Some(this)
        }

        /// The chain in connection order, all hops written as endpoints.
        fn endpoint_chain(&self) -> Vec<JumpHop> {
            let mut chain = vec![JumpHop::endpoint(
                Some("root".into()),
                "127.0.0.1",
                self.host_port,
            )];
            for name in self.jump_names.iter().skip(1) {
                chain.push(JumpHop::endpoint(Some("root".into()), name.clone(), 22));
            }
            chain
        }

        fn hop_host(&self, index: usize) -> String {
            if index == 0 {
                "127.0.0.1".to_owned()
            } else {
                self.jump_names[index].clone()
            }
        }

        /// Replace the saved target profile with one that uses `chain`.
        fn install_target(&mut self, chain: Vec<JumpHop>) {
            self.write_key_pair(
                "Target",
                &self.client_key.clone(),
                &self.authorized_keys.clone(),
            );
            self.save_target(chain, "Target");
        }

        /// Replace the saved target profile with one that carries `forwards`.
        fn install_forwards(&mut self, forwards: Vec<PortForward>, forward_only: bool) {
            self.write_key_pair(
                "Target",
                &self.client_key.clone(),
                &self.authorized_keys.clone(),
            );
            self.save_profiles(vec![Profile {
                id: "target".into(),
                name: "Target".into(),
                host: self.target_name.clone(),
                port: 22,
                username: "root".into(),
                jump_chain: self.endpoint_chain(),
                forwards,
                forward_only,
                auth: AuthMethod::Key {
                    private_key: PathBuf::from("keys/Target/key"),
                    public_key: PathBuf::from("keys/Target/key.pub"),
                },
            }]);
        }

        fn spawn_line(&self) -> RunningLine {
            let mut command = Command::new(env!("CARGO_BIN_EXE_line"));
            command
                .env("LINE_CONFIG_DIR", &self.line_root)
                .arg("Target")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0);
            RunningLine {
                child: command.spawn().expect("spawn line"),
                finished: false,
            }
        }

        fn save_target(&self, chain: Vec<JumpHop>, key_name: &str) {
            self.save_profiles(vec![Profile {
                id: "target".into(),
                name: "Target".into(),
                host: self.target_name.clone(),
                port: 22,
                username: "root".into(),
                jump_chain: chain,
                forwards: Vec::new(),
                forward_only: false,
                auth: AuthMethod::Key {
                    private_key: PathBuf::from(format!("keys/{key_name}/key")),
                    public_key: PathBuf::from(format!("keys/{key_name}/key.pub")),
                },
            }]);
        }

        fn save_profiles(&self, profiles: Vec<Profile>) {
            ConfigStore::at(&self.line_root)
                .save(&Profiles {
                    profiles,
                    ..Profiles::default()
                })
                .expect("save test profiles");
        }

        fn write_key_pair(&self, name: &str, private: &Path, public: &Path) {
            let key_dir = self.line_root.join("keys").join(name);
            fs::create_dir_all(&key_dir).expect("key dir");
            let private_key = key_dir.join("key");
            let public_key = key_dir.join("key.pub");
            fs::copy(private, &private_key).expect("private key copy");
            fs::copy(public, &public_key).expect("public key copy");
            set_private_file_mode(&private_key);
            set_private_file_mode(&public_key);
        }

        /// Point the target at a saved profile instead of a raw endpoint.
        fn use_saved_profile_hop(&mut self) {
            self.write_key_pair(
                "Bastion",
                &self.client_key.clone(),
                &self.authorized_keys.clone(),
            );
            let bastion = Profile {
                id: "bastion".into(),
                name: "Bastion".into(),
                host: "127.0.0.1".into(),
                port: self.host_port,
                username: "root".into(),
                jump_chain: Vec::new(),
                forwards: Vec::new(),
                forward_only: false,
                auth: AuthMethod::Key {
                    private_key: PathBuf::from("keys/Bastion/key"),
                    public_key: PathBuf::from("keys/Bastion/key.pub"),
                },
            };
            let mut target = Profile {
                id: "target".into(),
                name: "Target".into(),
                host: self.target_name.clone(),
                port: 22,
                username: "root".into(),
                jump_chain: vec![JumpHop::Profile(ProfileHop {
                    profile_id: "bastion".into(),
                })],
                forwards: Vec::new(),
                forward_only: false,
                auth: AuthMethod::Key {
                    private_key: PathBuf::from("keys/Target/key"),
                    public_key: PathBuf::from("keys/Target/key.pub"),
                },
            };
            target.jump_chain = vec![JumpHop::Profile(ProfileHop {
                profile_id: bastion.id.clone(),
            })];
            self.save_profiles(vec![bastion, target]);
        }

        /// Swap the identity saved in Line for one the containers reject.
        fn use_unauthorized_identity(&self) {
            let rejected = self._temp.path().join("rejected_key");
            let rejected_public = self._temp.path().join("rejected_authorized");
            create_client_identity(&rejected, &rejected_public);
            self.write_key_pair("Target", &rejected, &rejected_public);
        }

        fn reverse_chain(&mut self) {
            let mut chain = self.endpoint_chain();
            chain.reverse();
            self.install_target(chain);
        }

        fn stop_hop(&self, index: usize) {
            run(Command::new("docker").args(["stop", &self.jump_names[index]]));
        }

        fn run_line(&self) -> Output {
            let mut child = Command::new(env!("CARGO_BIN_EXE_line"))
                .env("LINE_CONFIG_DIR", &self.line_root)
                .arg("Target")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn line");
            wait_for_child(&mut child, STARTUP_TIMEOUT);
            child.wait_with_output().expect("collect line output")
        }

        /// A failed chain must not leave its ProxyCommand `ssh` processes
        /// behind, holding the terminal or the forwarded connection.
        fn assert_no_lingering_ssh(&self) {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let listing = Command::new("pgrep")
                    .args(["-af", "ssh"])
                    .output()
                    .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
                    .unwrap_or_default();
                let lingering: Vec<&String> = self
                    .jump_names
                    .iter()
                    .filter(|name| listing.contains(name.as_str()))
                    .collect();
                if lingering.is_empty() {
                    return;
                }
                if Instant::now() >= deadline {
                    panic!("ssh processes outlived the failed chain: {lingering:?}\n{listing}");
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.cleanup.finish();
        }
    }

    struct RunningLine {
        child: Child,
        finished: bool,
    }

    impl RunningLine {
        fn assert_running(&mut self) {
            if let Some(status) = self.child.try_wait().expect("poll line process") {
                self.finished = true;
                let mut stdout = String::new();
                let mut stderr = String::new();
                if let Some(mut pipe) = self.child.stdout.take() {
                    let _ = pipe.read_to_string(&mut stdout);
                }
                if let Some(mut pipe) = self.child.stderr.take() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                panic!(
                    "line exited unexpectedly with {status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
                );
            }
        }

        fn stop(&mut self) {
            if self.finished {
                return;
            }
            // The test starts line as its own process group so stopping it
            // also stops the ssh child that owns the forwarding listeners.
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
            let _ = wait_for_child(&mut self.child, STARTUP_TIMEOUT);
            self.finished = true;
        }
    }

    impl Drop for RunningLine {
        fn drop(&mut self) {
            self.stop();
        }
    }

    fn read_ssh_banner(port: u16) -> String {
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        loop {
            if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let mut banner = [0_u8; 128];
                if let Ok(read) = stream.read(&mut banner)
                    && read > 0
                {
                    return String::from_utf8_lossy(&banner[..read]).into_owned();
                }
            }
            if Instant::now() >= deadline {
                panic!("forwarded port {port} did not produce an SSH banner");
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn socks5_connect(proxy_port: u16, target_host: &str, target_port: u16) -> TcpStream {
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        loop {
            match try_socks5_connect(proxy_port, target_host, target_port) {
                Ok(stream) => return stream,
                Err(error) => {
                    if Instant::now() >= deadline {
                        panic!("SOCKS proxy on port {proxy_port} failed: {error}");
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }

    fn try_socks5_connect(
        proxy_port: u16,
        target_host: &str,
        target_port: u16,
    ) -> io::Result<TcpStream> {
        let mut stream = TcpStream::connect(("127.0.0.1", proxy_port))?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;

        stream.write_all(&[0x05, 0x01, 0x00])?;
        let mut greeting = [0_u8; 2];
        stream.read_exact(&mut greeting)?;
        if greeting != [0x05, 0x00] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "SOCKS5 greeting was rejected",
            ));
        }

        let mut request = vec![0x05, 0x01, 0x00];
        if let Ok(address) = target_host.parse::<Ipv4Addr>() {
            request.push(0x01);
            request.extend_from_slice(&address.octets());
        } else {
            let bytes = target_host.as_bytes();
            request.push(0x03);
            request.push(u8::try_from(bytes.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "target host name is too long")
            })?);
            request.extend_from_slice(bytes);
        }
        request.extend_from_slice(&target_port.to_be_bytes());
        stream.write_all(&request)?;

        let mut reply = [0_u8; 4];
        stream.read_exact(&mut reply)?;
        if reply[0] != 0x05 || reply[1] != 0x00 {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                "SOCKS5 connect request was refused",
            ));
        }
        let address_length = match reply[3] {
            0x01 => 4,
            0x03 => {
                let mut length = [0_u8; 1];
                stream.read_exact(&mut length)?;
                usize::from(length[0])
            }
            0x04 => 16,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "SOCKS5 reply used an unknown address type",
                ));
            }
        };
        let mut discard = vec![0_u8; address_length + 2];
        stream.read_exact(&mut discard)?;
        Ok(stream)
    }

    fn spawn_remote_echo_target() -> (u16, thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind remote target");
        let port = listener.local_addr().expect("remote address").port();
        listener.set_nonblocking(true).expect("non-blocking target");
        let handle = thread::spawn(move || {
            let deadline = Instant::now() + STARTUP_TIMEOUT;
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.write_all(b"remote-forward-ok\n");
                        let _ = stream.flush();
                        return;
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            panic!("remote-forward target never received a connection");
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                    Err(error) => panic!("remote-forward target failed: {error}"),
                }
            }
        });
        (port, handle)
    }

    fn wait_for_remote_forward(container: &str, port: u16) -> String {
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        loop {
            let output = Command::new("docker")
                .args([
                    "exec",
                    container,
                    "sh",
                    "-c",
                    &format!("nc -w 2 127.0.0.1 {port}"),
                ])
                .output()
                .expect("connect inside target container");
            if output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("remote-forward-ok")
            {
                return String::from_utf8_lossy(&output.stdout).into_owned();
            }
            if Instant::now() >= deadline {
                panic!(
                    "remote forward on port {port} did not deliver data\nstdout:\n{}\nstderr:\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn create_client_identity(client_key: &Path, authorized_keys: &Path) {
        run(Command::new("ssh-keygen").args([
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-f",
            client_key.to_str().expect("client key path"),
        ]));
        fs::copy(client_key.with_extension("pub"), authorized_keys).expect("authorized key copy");
        fs::set_permissions(
            authorized_keys,
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )
        .expect("authorized key mode");
    }

    struct Cleanup {
        network: String,
        image: String,
        containers: Vec<String>,
        finished: bool,
    }

    impl Cleanup {
        fn new(network: String, image: String, containers: Vec<String>) -> Self {
            Self {
                network,
                image,
                containers,
                finished: false,
            }
        }

        fn finish(&mut self) {
            if self.finished {
                return;
            }
            for container in &self.containers {
                let _ = Command::new("docker")
                    .args(["rm", "-f", container])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            let _ = Command::new("docker")
                .args(["network", "rm", &self.network])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = Command::new("docker")
                .args(["image", "rm", &self.image])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            self.finished = true;
        }
    }

    fn docker_run(
        name: &str,
        network: &str,
        image: &str,
        host_port: Option<u16>,
        authorized_keys: &Path,
        force_command: bool,
    ) -> Command {
        let mut command = Command::new("docker");
        command.args(["run", "-d", "--name", name, "--network", network]);
        if let Some(host_port) = host_port {
            command.arg("-p").arg(format!("127.0.0.1:{host_port}:22"));
        }
        command
            .arg("-v")
            .arg(format!("{}:/authorized_keys:ro", authorized_keys.display()))
            .arg(image)
            .arg("sh")
            .arg("-c");
        let mut script = String::from(
            "mkdir -p /root/.ssh \
             && cp /authorized_keys /root/.ssh/authorized_keys \
             && chmod 700 /root/.ssh \
             && chmod 600 /root/.ssh/authorized_keys \
             && exec /usr/sbin/sshd -D -e \
                -o PermitRootLogin=yes \
                -o PasswordAuthentication=no \
                -o KbdInteractiveAuthentication=no \
                -o PubkeyAuthentication=yes \
                -o AllowTcpForwarding=yes \
                -o UsePAM=no",
        );
        if force_command {
            script.push_str(" -o ForceCommand=/bin/true");
        }
        command.arg(script);
        command
    }

    fn wait_for_child(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait().expect("poll line process") {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                panic!("line did not finish within {timeout:?}");
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn docker_usable() -> bool {
        Command::new("docker")
            .arg("info")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn free_port() -> u16 {
        TcpListener::bind(("127.0.0.1", 0))
            .expect("bind free port")
            .local_addr()
            .expect("free port address")
            .port()
    }

    fn wait_for_port(port: u16) {
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        while Instant::now() < deadline {
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
        panic!("sshd did not listen on port {port}");
    }

    fn run(command: &mut Command) {
        let output = command.output().expect("run command");
        assert!(
            output.status.success(),
            "command failed: {:?}\nstdout:\n{}\nstderr:\n{}",
            command,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn set_private_file_mode(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).expect("private file mode");
    }

    fn unique_suffix() -> String {
        static NEXT_SUFFIX: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let sequence = NEXT_SUFFIX.fetch_add(1, Ordering::Relaxed);
        format!("{}-{nanos}-{sequence}", std::process::id())
    }

    #[test]
    fn fixture_suffixes_are_unique_within_one_process() {
        let suffixes: std::collections::HashSet<String> =
            (0..64).map(|_| unique_suffix()).collect();
        assert_eq!(suffixes.len(), 64);
    }
}
