#[test]
fn help_describes_a_cross_platform_manager() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_line"))
        .arg("--help")
        .output()
        .expect("run line --help");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Lightweight TUI SSH connection manager"),
        "help output: {stdout}"
    );
    assert!(!stdout.contains("Linux TUI"), "help output: {stdout}");
    assert!(stdout.contains("line upload"), "help output: {stdout}");
    assert!(stdout.contains("line download"), "help output: {stdout}");
    assert!(stdout.contains("Ctrl+H"), "help output: {stdout}");
    assert!(stdout.contains("Ctrl+R"), "help output: {stdout}");
    assert!(stdout.contains("Ctrl+B"), "help output: {stdout}");
}

#[cfg(unix)]
mod unix {
    use std::env;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;

    use tempfile::TempDir;

    fn write_profile(root: &Path) {
        fs::write(
            root.join("profiles.json"),
            r#"{
                "schema_version": 1,
                "profiles": [
                    {
                        "id": "example",
                        "name": "Example",
                        "host": "example.com",
                        "port": 22,
                        "username": "root",
                        "auth": {
                            "type": "key",
                            "private_key": "keys/Example/key",
                            "public_key": "keys/Example/key.pub"
                        }
                    }
                ]
            }"#,
        )
        .expect("write profiles");
    }

    fn fake_ssh(root: &TempDir) -> std::path::PathBuf {
        let path = root.path().join("fake-bin/ssh");
        fs::create_dir_all(path.parent().expect("fake bin parent")).expect("create fake bin");
        fs::write(&path, "#!/bin/sh\nprintf 'ssh diagnostic\\n' >&2\nexit 7\n")
            .expect("write fake ssh");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod fake ssh");
        path
    }

    #[test]
    fn list_returns_failure_when_profiles_cannot_be_loaded() {
        let root = TempDir::new().expect("temp dir");
        fs::write(root.path().join("profiles.json"), b"not json")
            .expect("write malformed profiles");

        let output = Command::new(env!("CARGO_BIN_EXE_line"))
            .env("LINE_CONFIG_DIR", root.path())
            .arg("--list")
            .output()
            .expect("run line --list");

        assert_eq!(output.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("failed to load profiles"),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn direct_connect_names_a_failed_forward_rule() {
        let root = TempDir::new().expect("temp dir");
        fs::write(
            root.path().join("profiles.json"),
            r#"{
                "schema_version": 1,
                "profiles": [
                    {
                        "id": "example",
                        "name": "Example",
                        "host": "example.com",
                        "port": 22,
                        "username": "root",
                        "forwards": [
                            {
                                "type": "local",
                                "bind": "127.0.0.1",
                                "port": 8080,
                                "target_host": "localhost",
                                "target_port": 80
                            }
                        ],
                        "forward_only": true,
                        "auth": {
                            "type": "key",
                            "private_key": "keys/Example/key",
                            "public_key": "keys/Example/key.pub"
                        }
                    }
                ]
            }"#,
        )
        .expect("write profiles");
        let path = root.path().join("fake-bin/ssh");
        fs::create_dir_all(path.parent().expect("fake bin")).expect("create fake bin");
        fs::write(
            &path,
            "#!/bin/sh\nprintf 'bind [127.0.0.1]:8080: Address already in use\\nchannel_setup_fwd_listener_tcpip: cannot listen to port: 8080\\n' >&2\nexit 255\n",
        )
        .expect("write fake ssh");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod fake ssh");

        let search_path = env::join_paths(
            std::iter::once(root.path().join("fake-bin"))
                .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
        )
        .expect("join PATH");
        let output = Command::new(env!("CARGO_BIN_EXE_line"))
            .env("LINE_CONFIG_DIR", root.path())
            .env("PATH", search_path)
            .arg("Example")
            .output()
            .expect("run line Example");

        assert_eq!(output.status.code(), Some(255));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("line: port forward 1/1 -L 127.0.0.1:8080:localhost:80 failed"),
            "stderr: {stderr}"
        );
        assert!(
            stderr.contains("cannot listen to port: 8080"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn upload_and_download_commands_drive_scp() {
        let root = TempDir::new().expect("temp dir");
        write_profile(root.path());
        let path = root.path().join("fake-bin/scp");
        fs::create_dir_all(path.parent().expect("fake bin")).expect("create fake bin");
        fs::write(
            &path,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$SCP_RECORD\"\nexit 0\n",
        )
        .expect("write fake scp");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod fake scp");
        let record = root.path().join("scp-args");
        let search_path = env::join_paths(
            std::iter::once(root.path().join("fake-bin"))
                .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
        )
        .expect("join PATH");

        let run = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_line"))
                .env("LINE_CONFIG_DIR", root.path())
                .env("PATH", &search_path)
                .env("SCP_RECORD", &record)
                .args(args)
                .output()
                .expect("run line")
        };

        let upload = run(&["upload", "Example", "local.txt", "/tmp/remote.txt"]);
        assert!(upload.status.success(), "upload failed");
        let args = fs::read_to_string(&record).expect("upload args");
        let args: Vec<&str> = args.lines().collect();
        assert!(args.windows(2).any(|pair| pair == ["-P", "22"]));
        assert!(args.contains(&"-r"));
        assert_eq!(
            &args[args.len() - 2..],
            ["local.txt", "root@example.com:/tmp/remote.txt"]
        );

        let download = run(&["download", "Example", "/tmp/remote.txt", "local.txt"]);
        assert!(download.status.success(), "download failed");
        let args = fs::read_to_string(&record).expect("download args");
        let args: Vec<&str> = args.lines().collect();
        assert_eq!(
            &args[args.len() - 2..],
            ["root@example.com:/tmp/remote.txt", "local.txt"]
        );
    }

    #[test]
    fn direct_connect_forwards_ssh_stderr_through_a_pipe() {
        let root = TempDir::new().expect("temp dir");
        write_profile(root.path());
        fake_ssh(&root);

        let path = env::join_paths(
            std::iter::once(root.path().join("fake-bin"))
                .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
        )
        .expect("join PATH");
        let output = Command::new(env!("CARGO_BIN_EXE_line"))
            .env("LINE_CONFIG_DIR", root.path())
            .env("PATH", path)
            .arg("Example")
            .output()
            .expect("run line Example");

        assert_eq!(output.status.code(), Some(7));
        assert_eq!(String::from_utf8_lossy(&output.stderr), "ssh diagnostic\n");
    }
}
