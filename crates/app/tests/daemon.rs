mod support;
use std::time::{Duration, Instant};
use support::TempDir;
use wallpaperengine_app::daemon::{Endpoint, Server};
use wallpaperengine_protocol::{client::Client, *};
#[test]
fn real_socket_status_and_mutation_refusal() {
    let temp = TempDir::new();
    std::fs::set_permissions(&temp.0, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let endpoint = Endpoint::new(&temp.0, "test-desktop").unwrap();
    let mut server = Server::bind(&endpoint).unwrap();
    let mut client = Client::connect(endpoint.socket(), Duration::from_secs(1)).unwrap();
    client
        .send(
            RequestId::new("status").unwrap(),
            None,
            Operation::Status {},
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        client.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Status { .. },
            ..
        }
    ));
    client
        .send(
            RequestId::new("lease").unwrap(),
            None,
            Operation::AcquireClient {},
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let Message::Reply {
        result: QueryResult::Client { lease, .. },
        ..
    } = client.receive().unwrap()
    else {
        panic!()
    };
    client
        .send(
            RequestId::new("stop").unwrap(),
            Some(lease.scope),
            Operation::Stop {
                targets: Targets::All {},
            },
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        client.receive().unwrap(),
        Message::Rejected {
            error: ProtocolError {
                code: ErrorCode::UnsupportedOperation,
                ..
            },
            ..
        }
    ));
}

fn isolated_command(temp: &TempDir, desktop: &str) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_wallpaperengine-app"));
    command
        .env("XDG_RUNTIME_DIR", &temp.0)
        .env("WAYLAND_DISPLAY", desktop)
        .env("XDG_SESSION_ID", "isolated-tests")
        .env_remove("DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env("XDG_CONFIG_HOME", temp.0.join("config"))
        .env("XDG_STATE_HOME", temp.0.join("state"));
    command
}
fn private_temp() -> TempDir {
    let temp = TempDir::new();
    std::fs::set_permissions(&temp.0, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    // Test compositor socket inodes only; never use the real desktop.
    for display in ["wayland-a", "wayland-b"] {
        let _ = std::os::unix::net::UnixListener::bind(temp.0.join(display)).unwrap();
    }
    temp
}
fn boot_from_output(output: std::process::Output) -> BootId {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let message: Message = serde_json::from_slice(&output.stdout).unwrap();
    let Message::Reply {
        result: QueryResult::Status { snapshot },
        ..
    } = message
    else {
        panic!()
    };
    snapshot.cursor.boot_id
}
struct OwnedDaemon(std::os::fd::OwnedFd);
impl OwnedDaemon {
    fn for_desktop(temp: &TempDir, desktop: &str) -> Self {
        use std::os::fd::{AsRawFd, FromRawFd};
        let endpoint = Endpoint::for_wayland(&temp.0, std::path::Path::new(desktop)).unwrap();
        let socket = std::os::unix::net::UnixStream::connect(endpoint.socket()).unwrap();
        let mut fd: libc::c_int = -1;
        let mut size = std::mem::size_of_val(&fd) as libc::socklen_t;
        let result = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERPIDFD,
                (&mut fd as *mut libc::c_int).cast(),
                &mut size,
            )
        };
        assert_eq!(
            result,
            0,
            "SO_PEERPIDFD: {}",
            std::io::Error::last_os_error()
        );
        assert!(fd >= 0);
        Self(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
    }
}
impl Drop for OwnedDaemon {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.0.as_raw_fd(),
                libc::SIGKILL,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            );
        }
    }
}
#[test]
fn simultaneous_cli_start_is_singleton_separate_desktop_is_distinct_and_stale_recovers() {
    let temp = private_temp();
    let mut children = vec![];
    for _ in 0..8 {
        children.push(
            isolated_command(&temp, "wayland-a")
                .arg("--status")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    let mut boots = vec![];
    let mut first = None;
    for child in children {
        let boot = boot_from_output(child.wait_with_output().unwrap());
        if first.is_none() {
            first = Some(OwnedDaemon::for_desktop(&temp, "wayland-a"));
        }
        boots.push(boot);
    }
    assert!(boots.iter().all(|boot| boot == &boots[0]));
    let other = boot_from_output(
        isolated_command(&temp, "wayland-b")
            .arg("--status")
            .output()
            .unwrap(),
    );
    let _other = OwnedDaemon::for_desktop(&temp, "wayland-b");
    assert_ne!(other, boots[0]);
    drop(first);
    // Wait for the old process to exit before testing lock/socket recovery.
    std::thread::sleep(Duration::from_millis(100));
    let recovered = boot_from_output(
        isolated_command(&temp, "wayland-a")
            .arg("--status")
            .output()
            .unwrap(),
    );
    let _recovered = OwnedDaemon::for_desktop(&temp, "wayland-a");
    assert_ne!(recovered, boots[0]);
    let config = temp.0.join("state/linux-wallpaperengine");
    assert!(config.is_dir());
    assert!(
        !config.join("state.json").exists(),
        "query-only startup must not save playback"
    );
}
#[test]
fn unsupported_cli_input_does_not_create_configuration() {
    let temp = private_temp();
    // A span can be parsed, but playback supports at most 16 outputs.
    let span = (1..=17)
        .map(|index| format!("HEADLESS-{index}"))
        .collect::<Vec<_>>()
        .join(",");
    let select_unsupported_span = || {
        isolated_command(&temp, "wayland-a")
            .args(["--screen-span", &span, "--bg", "/fixture/wallpaper"])
            .arg("--assets-dir")
            .arg(&temp.0)
            .output()
            .unwrap()
    };
    let output = select_unsupported_span();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("unsupported_operation"), "{stderr}");
    assert!(!temp.0.join("config").exists());
    let config = temp.dir("config").join("existing.json");
    std::fs::write(&config, b"existing configuration").unwrap();
    let output = select_unsupported_span();
    assert!(!output.status.success());
    assert_eq!(std::fs::read(&config).unwrap(), b"existing configuration");
}
#[test]
fn refuses_unrelated_files_and_insecure_runtime_directory() {
    let temp = private_temp();
    let endpoint = Endpoint::new(&temp.0, "one").unwrap();
    std::fs::write(endpoint.socket(), "keep").unwrap();
    assert!(Server::bind(&endpoint).is_err());
    assert_eq!(std::fs::read(endpoint.socket()).unwrap(), b"keep");
    std::fs::set_permissions(&temp.0, std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
    assert!(Endpoint::new(&temp.0, "two").is_err());
}
#[test]
fn partial_frames_and_invalid_peers_do_not_block_other_clients() {
    use std::io::Write;
    let temp = private_temp();
    let endpoint = Endpoint::new(&temp.0, "one").unwrap();
    let mut server = Server::bind(&endpoint).unwrap();
    let mut partial = std::os::unix::net::UnixStream::connect(endpoint.socket()).unwrap();
    partial.write_all(&[0, 1]).unwrap();
    let mut invalid = std::os::unix::net::UnixStream::connect(endpoint.socket()).unwrap();
    invalid
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let body = br#"{"version":999,"message":{"type":"request","id":"x","scope":null,"operation":{"op":"status"}}}"#;
    invalid
        .write_all(&(body.len() as u32).to_be_bytes())
        .unwrap();
    invalid.write_all(body).unwrap();
    let mut client = Client::connect(endpoint.socket(), Duration::from_secs(1)).unwrap();
    client
        .send(RequestId::new("s").unwrap(), None, Operation::Status {})
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        read_message(&mut invalid).unwrap().unwrap().into_message(),
        Message::Rejected {
            error: ProtocolError {
                code: ErrorCode::UnsupportedVersion,
                ..
            },
            ..
        }
    ));
    assert!(matches!(
        client.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Status { .. },
            ..
        }
    ));
    let mut reverse = std::os::unix::net::UnixStream::connect(endpoint.socket()).unwrap();
    reverse
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    reverse
        .write_all(
            &encode(
                &validate(Message::Rejected {
                    id: None,
                    error: ProtocolError {
                        code: ErrorCode::Io,
                        message: "wrong direction".into(),
                    },
                })
                .unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        read_message(&mut reverse).unwrap().unwrap().into_message(),
        Message::Rejected {
            error: ProtocolError {
                code: ErrorCode::InvalidMessage,
                ..
            },
            ..
        }
    ));
}

#[test]
fn accepted_execution_survives_disconnect_and_live_completion_comes_from_ledger() {
    use std::sync::{Arc, Mutex};
    use wallpaperengine_app::daemon::Execution;
    use wallpaperengine_runtime::{CompletionToken, Dispatch};
    #[derive(Default)]
    struct Work {
        dispatches: Vec<Dispatch>,
        completed: std::collections::VecDeque<(CompletionToken, TerminalOutcome)>,
    }
    struct Boundary(Arc<Mutex<Work>>);
    impl Execution for Boundary {
        fn supports(&self, operation: &Operation) -> bool {
            matches!(operation, Operation::Stop { .. })
        }
        fn admission(&self, _: &Operation) -> Result<(), ErrorCode> {
            Ok(())
        }
        fn state_error(&self) -> Option<ProtocolError> {
            None
        }
        fn admitted(&mut self, _: RequestKey, _: Operation) {}
        fn start(&mut self, dispatch: Dispatch) {
            self.0.lock().unwrap().dispatches.push(dispatch);
        }
        fn tick(
            &mut self,
            ledger: &mut wallpaperengine_runtime::Ledger<wallpaperengine_app::daemon::Clock>,
            _: &mut wallpaperengine_runtime::StateHub,
        ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .completed
                .drain(..)
                .filter_map(|(token, outcome)| ledger.complete(&token, outcome))
                .collect())
        }
    }
    let temp = private_temp();
    let endpoint = Endpoint::new(&temp.0, "execution").unwrap();
    let work = Arc::new(Mutex::new(Work::default()));
    let mut server = Server::with_execution(&endpoint, Boundary(work.clone())).unwrap();
    let mut client = endpoint.connect().unwrap();
    client
        .send(
            RequestId::new("lease").unwrap(),
            None,
            Operation::AcquireClient {},
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let Message::Reply {
        result: QueryResult::Client { lease, .. },
        ..
    } = client.receive().unwrap()
    else {
        panic!()
    };
    client
        .send(
            RequestId::new("stop").unwrap(),
            Some(lease.scope.clone()),
            Operation::Stop {
                targets: Targets::All {},
            },
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let Message::Accepted { key } = client.receive().unwrap() else {
        panic!()
    };
    assert_eq!(work.lock().unwrap().dispatches.len(), 1);
    drop(client);
    let dispatch = work.lock().unwrap().dispatches.pop().unwrap();
    let outcome = TerminalOutcome::Failed {
        error: ProtocolError {
            code: ErrorCode::LoadFailed,
            message: "controlled boundary completed".into(),
        },
        effect: FailureEffect::Unchanged,
    };
    work.lock()
        .unwrap()
        .completed
        .push_back((dispatch.token, outcome.clone()));
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let mut observer = endpoint.connect().unwrap();
    observer
        .send(
            RequestId::new("result").unwrap(),
            None,
            Operation::Result {
                target: key.clone(),
            },
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(
        matches!(observer.receive().unwrap(), Message::Reply { result: QueryResult::Result { result: ResultState::Terminal { outcome: got }, .. }, .. } if got == outcome)
    );
    // Same scoped request reconnects without dispatching another operation.
    observer
        .send(
            key.request_id.clone(),
            Some(lease.scope.clone()),
            Operation::Stop {
                targets: Targets::All {},
            },
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        observer.receive().unwrap(),
        Message::Accepted { .. }
    ));
    assert!(work.lock().unwrap().dispatches.is_empty());
    assert!(
        matches!(observer.receive().unwrap(), Message::Completed { outcome: got, .. } if got == outcome)
    );
    observer
        .send(
            RequestId::new("live").unwrap(),
            Some(lease.scope),
            Operation::Stop {
                targets: Targets::All {},
            },
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        observer.receive().unwrap(),
        Message::Accepted { .. }
    ));
    let dispatch = work.lock().unwrap().dispatches.pop().unwrap();
    work.lock()
        .unwrap()
        .completed
        .push_back((dispatch.token, outcome.clone()));
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(
        matches!(observer.receive().unwrap(), Message::Completed { outcome: got, .. } if got == outcome)
    );
}
#[test]
fn resync_is_atomic_and_overflow_is_reported_over_socket() {
    let temp = private_temp();
    let endpoint = Endpoint::new(&temp.0, "resync").unwrap();
    let mut server = Server::bind(&endpoint).unwrap();
    let mut client = endpoint.connect().unwrap();
    client
        .send(
            RequestId::new("status").unwrap(),
            None,
            Operation::Status {},
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(
        matches!(client.receive().unwrap(), Message::Reply { result: QueryResult::Status { snapshot }, .. } if snapshot.cursor.revision == Revision(0))
    );
    server.publish(ConfigGeneration(1), vec![], vec![]).unwrap();
    client
        .send(
            RequestId::new("resync").unwrap(),
            None,
            Operation::Resync {},
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(
        matches!(client.receive().unwrap(), Message::Reply { result: QueryResult::Resynced { snapshot }, .. } if snapshot.cursor.revision == Revision(1))
    );
    for generation in 2..=70 {
        server
            .publish(ConfigGeneration(generation), vec![], vec![])
            .unwrap();
    }
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        client.receive().unwrap(),
        Message::ResyncRequired {
            reason: ResyncReason::NotificationOverflow,
            ..
        }
    ));
    client
        .send(
            RequestId::new("resync-again").unwrap(),
            None,
            Operation::Resync {},
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(
        matches!(client.receive().unwrap(), Message::Reply { result: QueryResult::Resynced { snapshot }, .. } if snapshot.cursor.revision == Revision(70))
    );
}

#[test]
fn exact_one_mib_frame_is_accepted_and_larger_prefix_is_rejected() {
    use std::io::Write;
    let temp = private_temp();
    let endpoint = Endpoint::new(&temp.0, "sizes").unwrap();
    let mut server = Server::bind(&endpoint).unwrap();
    let mut socket = std::os::unix::net::UnixStream::connect(endpoint.socket()).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut body = br#"{"version":1,"message":{"type":"request","id":"size","scope":null,"operation":{"op":"status"}}}"#.to_vec();
        body.resize(MAX_BODY_BYTES, b' ');
        socket
            .write_all(&(body.len() as u32).to_be_bytes())
            .unwrap();
        socket.write_all(&body).unwrap();
        let reply = read_message(&mut socket).unwrap().unwrap().into_message();
        send.send(reply).unwrap();
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        server.tick().unwrap();
        if let Ok(reply) = receive.try_recv() {
            assert!(matches!(
                reply,
                Message::Reply {
                    result: QueryResult::Status { .. },
                    ..
                }
            ));
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    reader.join().unwrap();
    let mut oversized = std::os::unix::net::UnixStream::connect(endpoint.socket()).unwrap();
    oversized
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    oversized
        .write_all(&((MAX_BODY_BYTES + 1) as u32).to_be_bytes())
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        read_message(&mut oversized)
            .unwrap()
            .unwrap()
            .into_message(),
        Message::Rejected {
            error: ProtocolError {
                code: ErrorCode::InvalidMessage,
                ..
            },
            ..
        }
    ));
}
#[test]
fn slow_socket_reader_does_not_block_other_clients_and_receives_resync() {
    let temp = private_temp();
    let endpoint = Endpoint::new(&temp.0, "slow").unwrap();
    let mut server = Server::bind(&endpoint).unwrap();
    let mut slow = endpoint.connect().unwrap();
    slow.send(
        RequestId::new("subscribe").unwrap(),
        None,
        Operation::Resync {},
    )
    .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        slow.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Resynced { .. },
            ..
        }
    ));
    let session = SessionState {
        session_id: SessionId::new("fixture").unwrap(),
        purpose: SessionPurpose::Production,
        outputs: vec![],
        lifecycle: Lifecycle::Failed,
        error: Some(ProtocolError {
            code: ErrorCode::LoadFailed,
            message: "x".repeat(128 * 1024),
        }),
    };
    for generation in 1..=150 {
        server
            .publish(ConfigGeneration(generation), vec![], vec![session.clone()])
            .unwrap();
        server.tick().unwrap();
    }
    let mut observer = endpoint.connect().unwrap();
    observer
        .send(
            RequestId::new("lease").unwrap(),
            None,
            Operation::AcquireClient {},
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let Message::Reply {
        result: QueryResult::Client { lease, .. },
        ..
    } = observer.receive().unwrap()
    else {
        panic!()
    };
    observer
        .send(
            RequestId::new("stop").unwrap(),
            Some(lease.scope),
            Operation::Stop {
                targets: Targets::All {},
            },
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        observer.receive().unwrap(),
        Message::Rejected {
            error: ProtocolError {
                code: ErrorCode::UnsupportedOperation,
                ..
            },
            ..
        }
    ));
    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        loop {
            match slow.receive().unwrap() {
                Message::ResyncRequired {
                    reason: ResyncReason::NotificationOverflow,
                    ..
                } => {
                    send.send(()).unwrap();
                    break;
                }
                Message::StateChanged { .. } => {}
                other => panic!("{other:?}"),
            }
        }
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        server.tick().unwrap();
        if receive.try_recv().is_ok() {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    reader.join().unwrap();
}

#[test]
fn socket_symlink_and_replaced_stale_socket_are_preserved() {
    let temp = private_temp();
    let one = Endpoint::new(&temp.0, "one").unwrap();
    let two = Endpoint::new(&temp.0, "two").unwrap();
    let server = Server::bind(&one).unwrap();
    std::os::unix::fs::symlink(one.socket(), two.socket()).unwrap();
    assert!(two.connect().is_err());
    assert!(Server::bind(&two).is_err());
    assert!(
        std::fs::symlink_metadata(two.socket())
            .unwrap()
            .file_type()
            .is_symlink()
    );
    drop(server);
    std::fs::remove_file(one.socket()).unwrap();
    let unrelated = std::os::unix::net::UnixListener::bind(one.socket()).unwrap();
    drop(unrelated);
    assert!(Server::bind(&one).is_err());
    assert!(one.socket().exists());
}

#[test]
fn reused_wayland_display_name_starts_a_new_desktop_daemon() {
    let temp = private_temp();
    let display = temp.0.join("wayland-a");
    std::fs::remove_file(&display).unwrap();
    let first_compositor = std::os::unix::net::UnixListener::bind(&display).unwrap();
    let first = boot_from_output(
        isolated_command(&temp, "wayland-a")
            .arg("--status")
            .output()
            .unwrap(),
    );
    let _first_daemon = OwnedDaemon::for_desktop(&temp, "wayland-a");
    use std::os::unix::fs::MetadataExt;
    let original = std::fs::metadata(&display).unwrap();
    std::fs::remove_file(&display).unwrap();
    drop(first_compositor);
    let pid = first.as_str().split('-').next().unwrap();
    let retained = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .any(|entry| {
            entry
                .ok()
                .and_then(|entry| std::fs::metadata(entry.path()).ok())
                .is_some_and(|meta| meta.dev() == original.dev() && meta.ino() == original.ino())
        });
    assert!(
        retained,
        "daemon must retain the compositor inode after unlink and compositor exit"
    );
    // Only the old daemon retains the first compositor inode now.
    let _second_compositor = std::os::unix::net::UnixListener::bind(&display).unwrap();
    let second = boot_from_output(
        isolated_command(&temp, "wayland-a")
            .arg("--status")
            .output()
            .unwrap(),
    );
    let _second_daemon = OwnedDaemon::for_desktop(&temp, "wayland-a");
    assert_ne!(first, second);
}
#[test]
fn fifo_ownership_record_is_rejected_without_blocking() {
    use std::os::unix::ffi::OsStrExt;
    let temp = private_temp();
    let endpoint = Endpoint::new(&temp.0, "fifo").unwrap();
    let fifo = endpoint.socket().parent().unwrap().join("socket.owner");
    let path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let start = std::time::Instant::now();
    assert!(Server::bind(&endpoint).is_err());
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn missing_compositor_and_changed_startup_identity_do_not_create_daemon() {
    let temp = private_temp();
    std::fs::remove_file(temp.0.join("wayland-a")).unwrap();
    let missing = isolated_command(&temp, "wayland-a")
        .arg("--status")
        .output()
        .unwrap();
    assert!(!missing.status.success());
    let wrong = isolated_command(&temp, "wayland-b")
        .args(["--daemon", "--expected-socket", "/does-not-match"])
        .output()
        .unwrap();
    assert!(!wrong.status.success());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("identity changed"));
}

#[test]
fn interrupting_waiting_cli_does_not_terminate_daemon() {
    use std::os::fd::{AsRawFd, FromRawFd};
    let temp = private_temp();
    let boot = boot_from_output(
        isolated_command(&temp, "wayland-a")
            .arg("--status")
            .output()
            .unwrap(),
    );
    let daemon = OwnedDaemon::for_desktop(&temp, "wayland-a");
    let daemon_pid: i32 = boot.as_str().split('-').next().unwrap().parse().unwrap();
    // Read-only PGID observation while the exact daemon is pinned by peer pidfd.
    assert_eq!(unsafe { libc::getpgid(daemon_pid) }, daemon_pid);
    assert_ne!(unsafe { libc::getpgid(daemon_pid) }, unsafe {
        libc::getpgrp()
    });
    let signal = |fd: i32, signal: i32| unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd,
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    // Pause only the test-owned daemon so its real CLI waits for a reply.
    assert_eq!(signal(daemon.0.as_raw_fd(), libc::SIGSTOP), 0);
    let mut child = isolated_command(&temp, "wayland-a")
        .arg("--status")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // The unreaped direct Child prevents PID reuse before pidfd_open.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as i32, 0) } as i32;
    assert!(raw >= 0);
    let child_fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw) };
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(signal(child_fd.as_raw_fd(), libc::SIGINT), 0);
    assert!(!child.wait().unwrap().success());
    assert_eq!(signal(daemon.0.as_raw_fd(), libc::SIGCONT), 0);
    let after = boot_from_output(
        isolated_command(&temp, "wayland-a")
            .arg("--status")
            .output()
            .unwrap(),
    );
    assert_eq!(after, boot);
}

#[test]
fn same_wayland_socket_is_singleton_despite_login_environment_or_path_spelling() {
    let temp = private_temp();
    let first = boot_from_output(
        isolated_command(&temp, "wayland-a")
            .arg("--status")
            .output()
            .unwrap(),
    );
    let _daemon = OwnedDaemon::for_desktop(&temp, "wayland-a");
    let absent = boot_from_output(
        isolated_command(&temp, "wayland-a")
            .env_remove("XDG_SESSION_ID")
            .arg("--status")
            .output()
            .unwrap(),
    );
    let absolute = boot_from_output(
        isolated_command(&temp, "wayland-a")
            .env("WAYLAND_DISPLAY", temp.0.join("wayland-a"))
            .arg("--status")
            .output()
            .unwrap(),
    );
    assert_eq!(first, absent);
    assert_eq!(first, absolute);
}

#[test]
fn losing_daemon_does_not_construct_execution() {
    let temp = TempDir::new();
    std::fs::set_permissions(&temp.0, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let endpoint = Endpoint::new(&temp.0, "factory-lock").unwrap();
    let _winner = Server::bind(&endpoint).unwrap();
    let loser = Server::with_execution_factory(
        &endpoint,
        || -> std::io::Result<wallpaperengine_app::daemon::Unavailable> {
            panic!("loser must not initialize settings or native resources")
        },
    );
    assert!(matches!(loser, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
}

#[test]
fn product_autostart_with_saved_playing_remains_native_free() {
    use wallpaperengine_runtime::settings::{Change, SettingsStore};
    let temp = private_temp();
    std::fs::create_dir_all(temp.0.join("state")).unwrap();
    let store = SettingsStore::open(temp.0.join("state/linux-wallpaperengine")).unwrap();
    let output = OutputId::new("fixture-only").unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/rewrite/fixtures/authored-size");
    let mut wallpaper = Wallpaper::new(WallpaperSource::Path {
        path: FilePath::new(fixture.to_str().unwrap()).unwrap(),
    });
    wallpaper.assets_override = Some(FilePath::new(fixture.to_str().unwrap()).unwrap());
    wallpaper.presentation.scaling = Scaling::Stretch;
    wallpaper.playback.layer = Layer::Background;
    wallpaper.playback.pause_on_fullscreen = false;
    wallpaper.playback.automute = false;
    wallpaper.playback.audio_processing = false;
    wallpaper.playback.mouse_enabled = false;
    wallpaper.playback.audio_enabled = false;
    let token = store
        .accept(Change::Switch {
            target: SelectionTarget::Independent {
                outputs: vec![output],
            },
            wallpaper: Box::new(wallpaper),
        })
        .unwrap();
    let saved = store.persist(&token).unwrap();
    let mut children = vec![];
    for _ in 0..4 {
        children.push(
            isolated_command(&temp, "wayland-a")
                .arg("--status")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    let mut boots = vec![];
    let mut owner = None;
    for child in children {
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let Message::Reply {
            result: QueryResult::Status { snapshot },
            ..
        } = serde_json::from_slice(&result.stdout).unwrap()
        else {
            panic!()
        };
        assert_eq!(snapshot.config_generation, saved.generation);
        assert_eq!(snapshot.outputs[0].saved_intent, PlaybackIntent::Playing);
        assert!(
            snapshot.outputs[0].displayed.is_none()
                && !snapshot.outputs[0].connected
                && snapshot.sessions.is_empty()
        );
        boots.push(snapshot.cursor.boot_id);
        owner.get_or_insert_with(|| OwnedDaemon::for_desktop(&temp, "wayland-a"));
    }
    assert!(boots.iter().all(|boot| *boot == boots[0]));
    let result = isolated_command(&temp, "wayland-a")
        .args([
            "--list-properties",
            "--assets-dir",
            fixture.to_str().unwrap(),
            fixture.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let pid = boots[0].as_str().split('-').next().unwrap();
    for entry in std::fs::read_dir(format!("/proc/{pid}/task")).unwrap() {
        let name = std::fs::read_to_string(entry.unwrap().path().join("comm")).unwrap();
        assert_ne!(
            name.trim(),
            "render-owner",
            "query-only boot created render owner"
        );
    }
    for entry in std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap() {
        if let Ok(path) = std::fs::read_link(entry.unwrap().path()) {
            let value = path.to_string_lossy();
            assert!(
                !value.starts_with("/dev/dri/")
                    && !value.starts_with("/dev/nvidia")
                    && !value.starts_with("/dev/snd/"),
                "query opened native device {value}"
            );
        }
    }
    assert_eq!(store.read().unwrap(), saved);
    // OwnedDaemon kills only this fixture daemon. This is not a normal-shutdown receipt test.
    drop(owner);
}

#[test]
fn singleton_lock_is_held_until_execution_drop_finishes() {
    use wallpaperengine_app::daemon::{Clock, Execution, Unavailable};
    use wallpaperengine_runtime::{Dispatch, Ledger, StateHub};
    struct HeldDrop {
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    }
    impl Drop for HeldDrop {
        fn drop(&mut self) {
            self.entered.send(()).unwrap();
            self.release.recv().unwrap();
        }
    }
    impl Execution for HeldDrop {
        fn supports(&self, _: &Operation) -> bool {
            false
        }
        fn admission(&self, _: &Operation) -> Result<(), ErrorCode> {
            Err(ErrorCode::UnsupportedOperation)
        }
        fn state_error(&self) -> Option<ProtocolError> {
            None
        }
        fn admitted(&mut self, _: RequestKey, _: Operation) {
            unreachable!()
        }
        fn start(&mut self, _: Dispatch) {
            unreachable!()
        }
        fn tick(
            &mut self,
            l: &mut Ledger<Clock>,
            h: &mut StateHub,
        ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
            Unavailable.tick(l, h)
        }
    }
    let temp = private_temp();
    let endpoint = Endpoint::new(&temp.0, "drop-order").unwrap();
    let (entered, at_drop) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let server = Server::with_execution_factory(&endpoint, || {
        Ok(HeldDrop {
            entered,
            release: wait,
        })
    })
    .unwrap();
    let task = std::thread::spawn(move || drop(server));
    at_drop.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(
        matches!(Server::bind(&endpoint), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
    );
    release.send(()).unwrap();
    task.join().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match Server::bind(&endpoint) {
            Ok(_) => break,
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("singleton lock was not released: {error}"),
        }
    }
}

#[test]
fn product_cli_audio_select_reaches_execution_and_reports_open_failure() {
    use wallpaperengine_runtime::settings::{PlaybackIntent as SavedIntent, SettingsStore};
    let temp = private_temp();
    let args = [
        "--screen-root",
        "fixture-only",
        "--bg",
        "/missing/scene",
        "--assets-dir",
        "/missing/assets",
        "--scaling",
        "stretch",
        "--layer",
        "background",
        "--no-fullscreen-pause",
        "--noautomute",
        "--no-audio-processing",
        "--disable-mouse",
    ];
    let failed = isolated_command(&temp, "wayland-a")
        .args(args)
        .output()
        .unwrap();
    let _owner = OwnedDaemon::for_desktop(&temp, "wayland-a");
    assert!(!failed.status.success());
    let error = String::from_utf8_lossy(&failed.stderr);
    assert!(
        error.contains("load_failed"),
        "supported Select never reached its terminal load failure: {error}"
    );
    assert!(!error.contains("unsupported_operation"));
    let endpoint = Endpoint::for_wayland(&temp.0, std::path::Path::new("wayland-a")).unwrap();
    let mut client = endpoint.connect().unwrap();
    let reply = wallpaperengine_app::cli_client::execute(
        &mut client,
        Operation::Stop {
            targets: Targets::Outputs {
                outputs: vec![OutputId::new("fixture-only").unwrap()],
            },
        },
        || endpoint.connect(),
    )
    .unwrap();
    assert!(matches!(
        reply,
        Message::Completed {
            outcome: TerminalOutcome::Success { .. },
            ..
        }
    ));
    let saved = SettingsStore::open(temp.0.join("state/linux-wallpaperengine"))
        .unwrap()
        .read()
        .unwrap();
    assert!(saved.assignments.is_empty());
    assert_eq!(
        saved.intents[&OutputId::new("fixture-only").unwrap()],
        SavedIntent::Stopped
    );
}

#[test]
fn connection_owned_execution_receives_distinct_owners_and_disconnects() {
    use std::sync::{Arc, Mutex};
    use wallpaperengine_app::daemon::{Clock, Execution};
    use wallpaperengine_runtime::{Dispatch, Ledger, StateHub};
    #[derive(Default)]
    struct Owners {
        admitted: Vec<u64>,
        closed: Vec<u64>,
    }
    struct Boundary(Arc<Mutex<Owners>>);
    impl Execution for Boundary {
        fn authorize_connection(&self, connection: u64, _: &Operation) -> Result<(), ErrorCode> {
            if self.0.lock().unwrap().admitted.contains(&connection) {
                Err(ErrorCode::NotFound)
            } else {
                Ok(())
            }
        }
        fn supports(&self, _: &Operation) -> bool {
            true
        }
        fn admission(&self, _: &Operation) -> Result<(), ErrorCode> {
            Ok(())
        }
        fn state_error(&self) -> Option<ProtocolError> {
            None
        }
        fn admitted(&mut self, _: RequestKey, _: Operation) {
            panic!("connection identity required");
        }
        fn admitted_on_connection(&mut self, connection: u64, _: RequestKey, _: Operation) {
            self.0.lock().unwrap().admitted.push(connection);
        }
        fn connection_closed(&mut self, connection: u64) {
            self.0.lock().unwrap().closed.push(connection);
        }
        fn start(&mut self, _: Dispatch) {}
        fn tick(
            &mut self,
            _: &mut Ledger<Clock>,
            _: &mut StateHub,
        ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
            Ok(vec![])
        }
    }
    let temp = private_temp();
    let endpoint = Endpoint::new(&temp.0, "connection-owners").unwrap();
    let owners = Arc::new(Mutex::new(Owners::default()));
    let mut server = Server::with_execution(&endpoint, Boundary(owners.clone())).unwrap();
    let mut first = endpoint.connect().unwrap();
    let mut second = endpoint.connect().unwrap();
    let mut accepted = Vec::new();
    for client in [&mut first, &mut second] {
        client
            .send(
                RequestId::new("lease").unwrap(),
                None,
                Operation::AcquireClient {},
            )
            .unwrap();
        for _ in 0..4 {
            server.tick().unwrap();
        }
        let Message::Reply {
            result: QueryResult::Client { lease, .. },
            ..
        } = client.receive().unwrap()
        else {
            panic!();
        };
        client
            .send(
                RequestId::new("work").unwrap(),
                Some(lease.scope),
                Operation::Stop {
                    targets: Targets::All {},
                },
            )
            .unwrap();
        for _ in 0..4 {
            server.tick().unwrap();
        }
        let Message::Accepted { key } = client.receive().unwrap() else {
            panic!();
        };
        accepted.push(key);
    }
    // Accepted requests remain replayable after their connection-owned session
    // can no longer authorize a fresh mutation.
    first
        .send(
            RequestId::new("work").unwrap(),
            Some(accepted[0].scope.clone()),
            Operation::Stop {
                targets: Targets::All {},
            },
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(first.receive().unwrap(), Message::Accepted { .. }));
    let ids = owners.lock().unwrap().admitted.clone();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    drop(first);
    let deadline = Instant::now() + Duration::from_secs(3);
    while owners.lock().unwrap().closed.is_empty() {
        assert!(Instant::now() < deadline, "disconnect was not observed");
        server.tick().unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(owners.lock().unwrap().closed, [ids[0]]);
    second
        .send(
            RequestId::new("status").unwrap(),
            None,
            Operation::Status {},
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        second.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Status { .. },
            ..
        }
    ));
}

#[test]
fn dynamic_control_limit_keeps_partial_requests_and_accepted_completions() {
    use std::{
        io::Write,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };
    use wallpaperengine_app::daemon::{Clock, Execution, PropertyQueries};
    use wallpaperengine_runtime::{CompletionToken, Dispatch, Ledger, StateHub};
    struct Boundary {
        limit: Arc<AtomicUsize>,
        release: Arc<AtomicBool>,
        active: Vec<CompletionToken>,
    }
    impl Execution for Boundary {
        fn control_message_limit(&self) -> usize {
            self.limit.load(Ordering::Acquire)
        }
        fn supports(&self, operation: &Operation) -> bool {
            matches!(operation, Operation::Stop { .. })
        }
        fn admission(&self, _: &Operation) -> Result<(), ErrorCode> {
            Ok(())
        }
        fn state_error(&self) -> Option<ProtocolError> {
            None
        }
        fn admitted(&mut self, _: RequestKey, _: Operation) {}
        fn start(&mut self, work: Dispatch) {
            self.active.push(work.token);
        }
        fn tick(
            &mut self,
            ledger: &mut Ledger<Clock>,
            _: &mut StateHub,
        ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
            if !self.release.load(Ordering::Acquire) {
                return Ok(vec![]);
            }
            Ok(self
                .active
                .drain(..)
                .filter_map(|token| {
                    ledger.complete(
                        &token,
                        TerminalOutcome::Failed {
                            error: ProtocolError {
                                code: ErrorCode::LoadFailed,
                                message: "diagnostic".repeat(64),
                            },
                            effect: FailureEffect::Unchanged,
                        },
                    )
                })
                .collect())
        }
    }
    let temp = private_temp();
    let endpoint = Endpoint::new(&temp.0, "dynamic-control-limit").unwrap();
    let limit = Arc::new(AtomicUsize::new(MAX_BODY_BYTES));
    let release = Arc::new(AtomicBool::new(false));
    let boundary = Boundary {
        limit: limit.clone(),
        release: release.clone(),
        active: vec![],
    };
    let execution = PropertyQueries::new(boundary, None).unwrap();
    let mut server = Server::with_execution(&endpoint, execution).unwrap();
    let mut socket = std::os::unix::net::UnixStream::connect(endpoint.socket()).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let request = |id: &str, scope, operation| {
        encode(
            &validate(Message::Request {
                id: RequestId::new(id).unwrap(),
                scope,
                operation: Box::new(operation),
            })
            .unwrap(),
        )
        .unwrap()
    };
    socket
        .write_all(&request("lease", None, Operation::AcquireClient {}))
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let Message::Reply {
        result: QueryResult::Client { lease, .. },
        ..
    } = read_message(&mut socket).unwrap().unwrap().into_message()
    else {
        panic!()
    };
    socket
        .write_all(&request(
            "stop",
            Some(lease.scope),
            Operation::Stop {
                targets: Targets::All {},
            },
        ))
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let accepted = read_message(&mut socket).unwrap().unwrap().into_message();
    let Message::Accepted { key } = accepted else {
        panic!()
    };
    let mut partial = request("partial", None, Operation::Status {});
    partial.resize(1028, b' ');
    partial[..4].copy_from_slice(&1024u32.to_be_bytes());
    socket.write_all(&partial[..1]).unwrap();
    server.tick().unwrap();
    limit.store(128, Ordering::Release);
    release.store(true, Ordering::Release);
    socket.write_all(&partial[1..]).unwrap();
    for _ in 0..8 {
        server.tick().unwrap();
    }
    let mut completed = false;
    let mut replied = false;
    for _ in 0..2 {
        let message = read_message(&mut socket).unwrap().unwrap();
        assert!(encode(&message).unwrap().len() > 132);
        match message.into_message() {
            Message::Completed { key: actual, .. } => {
                assert_eq!(actual, key);
                completed = true;
            }
            Message::Reply {
                id,
                result: QueryResult::Status { .. },
            } => {
                assert_eq!(id.as_str(), "partial");
                replied = true;
            }
            _ => panic!("unexpected response"),
        }
    }
    assert!(completed && replied);
    socket.write_all(&256u32.to_be_bytes()).unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        read_message(&mut socket).unwrap().unwrap().into_message(),
        Message::Rejected { .. }
    ));
    let mut healthy = endpoint.connect().unwrap();
    healthy
        .send(RequestId::new("small").unwrap(), None, Operation::Status {})
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        healthy.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Status { .. },
            ..
        }
    ));
}
