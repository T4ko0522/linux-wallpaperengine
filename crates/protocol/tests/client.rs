use std::{
    io::ErrorKind,
    net::Shutdown,
    os::unix::net::{UnixListener, UnixStream},
    thread,
    time::{Duration, Instant},
};
use wallpaperengine_protocol::*;
#[test]
fn client_round_trip_over_unix_socket() {
    let path = std::env::temp_dir().join(format!("we-client-{}.sock", std::process::id()));
    let listener = UnixListener::bind(&path).unwrap();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let request = read_message(&mut socket).unwrap().unwrap();
        let Message::Request { id, operation, .. } = request.into_message() else {
            panic!()
        };
        let Operation::Status {} = *operation else {
            panic!("unexpected operation")
        };
        FrameWriter::new(
            &validate(Message::Rejected {
                id: Some(id),
                error: ProtocolError {
                    code: ErrorCode::UnsupportedOperation,
                    message: "fixture".into(),
                },
            })
            .unwrap(),
        )
        .unwrap()
        .write_to(&mut socket)
        .unwrap();
    });
    let mut client = client::Client::connect(&path, Duration::from_secs(2)).unwrap();
    client
        .send(
            RequestId::new("status").unwrap(),
            None,
            Operation::Status {},
        )
        .unwrap();
    assert!(matches!(
        client.receive().unwrap(),
        Message::Rejected { .. }
    ));
    server.join().unwrap();
    std::fs::remove_file(path).unwrap();
}
#[test]
fn dropped_revision_requires_explicit_resync_and_never_replays() {
    let (socket, mut server) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut client = client::Client::from_stream(socket, Duration::from_secs(1)).unwrap();
    let snapshot = Snapshot {
        cursor: StateCursor {
            boot_id: BootId::new("boot").unwrap(),
            revision: Revision(0),
        },
        config_generation: ConfigGeneration(0),
        outputs: vec![],
        sessions: vec![],
    };
    FrameWriter::new(
        &validate(Message::Reply {
            id: RequestId::new("r").unwrap(),
            result: QueryResult::Resynced {
                snapshot: snapshot.clone(),
            },
        })
        .unwrap(),
    )
    .unwrap()
    .write_to(&mut server)
    .unwrap();
    client.receive().unwrap();
    assert!(!client.needs_resync());
    let mut missed = snapshot.clone();
    missed.cursor.revision = Revision(2);
    let mut previous = snapshot.cursor;
    previous.revision = Revision(1);
    FrameWriter::new(
        &validate(Message::StateChanged {
            previous,
            snapshot: missed,
        })
        .unwrap(),
    )
    .unwrap()
    .write_to(&mut server)
    .unwrap();
    assert!(matches!(
        client.receive().unwrap(),
        Message::ResyncRequired {
            reason: ResyncReason::RevisionGap,
            ..
        }
    ));
    assert!(client.needs_resync());
}

#[test]
fn startup_timeout_reaps_only_its_owned_child() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let Some(directory) = std::env::var_os("LWE_TEST_TIMEOUT_ROOT") else {
        let directory = std::env::temp_dir().join(format!("we-timeout-{}", std::process::id()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "startup_timeout_reaps_only_its_owned_child",
                "--nocapture",
            ])
            .env("LWE_TEST_TIMEOUT_ROOT", &directory)
            .env("XDG_STATE_HOME", directory.join("state"))
            .status()
            .unwrap();
        std::fs::remove_dir_all(directory).unwrap();
        assert!(status.success());
        return;
    };
    let directory = std::path::PathBuf::from(directory);
    let endpoint = client::Endpoint::new(&directory, "isolated-timeout").unwrap();
    let executable = directory.join("stall");
    std::fs::write(
        &executable,
        "#!/bin/sh\nprintf '%s' \"$$\" > \"$(dirname \"$0\")/child.pid\"\nexec sleep 60\n",
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let start = std::time::Instant::now();
    assert!(endpoint.connect_or_start(&executable).is_err());
    assert!(start.elapsed() < Duration::from_secs(8));
    let pid = std::fs::read_to_string(directory.join("child.pid")).unwrap();
    // Observation only: termination used the still-owned Child, never this PID.
    assert!(!std::path::Path::new("/proc").join(pid).exists());
}

#[test]
fn publication_failure_requires_successful_explicit_resync_after_status_and_rejection() {
    use std::os::unix::net::UnixStream;

    fn request(
        client: &mut client::Client,
        server: &mut UnixStream,
        id: &str,
        operation: Operation,
    ) {
        client
            .send(RequestId::new(id).unwrap(), None, operation.clone())
            .unwrap();
        assert!(
            matches!(read_message(server).unwrap().unwrap().into_message(),
            Message::Request { operation: received, .. } if *received == operation)
        );
    }
    fn reply(server: &mut UnixStream, message: Message) {
        FrameWriter::new(&validate(message).unwrap())
            .unwrap()
            .write_to(server)
            .unwrap();
    }

    let (socket, mut server) = UnixStream::pair().unwrap();
    let mut client = client::Client::from_stream(socket, Duration::from_secs(1)).unwrap();
    let mut snapshot = Snapshot {
        cursor: StateCursor {
            boot_id: BootId::new("boot").unwrap(),
            revision: Revision(0),
        },
        config_generation: ConfigGeneration(0),
        outputs: vec![],
        sessions: vec![],
    };
    assert!(client.needs_resync());
    request(&mut client, &mut server, "initial", Operation::Resync {});
    reply(
        &mut server,
        Message::Reply {
            id: RequestId::new("initial").unwrap(),
            result: QueryResult::Resynced {
                snapshot: snapshot.clone(),
            },
        },
    );
    assert!(matches!(
        client.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Resynced { .. },
            ..
        }
    ));
    assert!(!client.needs_resync());

    reply(
        &mut server,
        Message::ResyncRequired {
            boot_id: snapshot.cursor.boot_id.clone(),
            reason: ResyncReason::RevisionGap,
        },
    );
    assert!(matches!(
        client.receive().unwrap(),
        Message::ResyncRequired {
            reason: ResyncReason::RevisionGap,
            ..
        }
    ));
    assert!(client.needs_resync());

    request(
        &mut client,
        &mut server,
        "unavailable",
        Operation::Resync {},
    );
    reply(
        &mut server,
        Message::Rejected {
            id: Some(RequestId::new("unavailable").unwrap()),
            error: ProtocolError {
                code: ErrorCode::CapacityExceeded,
                message: "state unavailable".into(),
            },
        },
    );
    assert!(matches!(
        client.receive().unwrap(),
        Message::Rejected {
            error: ProtocolError {
                code: ErrorCode::CapacityExceeded,
                ..
            },
            ..
        }
    ));
    assert!(client.needs_resync());

    snapshot.cursor.revision = Revision(1);
    snapshot.config_generation = ConfigGeneration(1);
    request(&mut client, &mut server, "status", Operation::Status {});
    reply(
        &mut server,
        Message::Reply {
            id: RequestId::new("status").unwrap(),
            result: QueryResult::Status {
                snapshot: snapshot.clone(),
            },
        },
    );
    assert!(matches!(
        client.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Status { .. },
            ..
        }
    ));
    assert!(client.needs_resync());

    request(&mut client, &mut server, "recovered", Operation::Resync {});
    reply(
        &mut server,
        Message::Reply {
            id: RequestId::new("recovered").unwrap(),
            result: QueryResult::Resynced { snapshot },
        },
    );
    assert!(matches!(
        client.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Resynced { .. },
            ..
        }
    ));
    assert!(!client.needs_resync());
}

#[test]
fn daemon_startup_failure_reports_status_and_persists_stderr() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if let Some(root) = std::env::var_os("LWE_TEST_STARTUP_ROOT") {
        let root = std::path::PathBuf::from(root);
        let endpoint = client::Endpoint::new(&root, "startup-failure").unwrap();
        let executable = root.join("fail");
        std::fs::write(
            &executable,
            "#!/bin/sh\necho 'fixture startup failure' >&2\nexit 23\n",
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let error = match endpoint.connect_or_start(&executable) {
            Ok(_) => panic!("failed daemon unexpectedly connected"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("23"), "{error}");
        let log = root.join("state/linux-wallpaperengine/daemon.log");
        assert!(error.contains(log.to_str().unwrap()), "{error}");
        assert_eq!(
            std::fs::metadata(log.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&log).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(endpoint.connect_or_start(&executable).is_err());
        assert_eq!(
            std::fs::read_to_string(log)
                .unwrap()
                .matches("fixture startup failure")
                .count(),
            2
        );
        return;
    }
    let root = std::env::temp_dir().join(format!("we-startup-failure-{}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "daemon_startup_failure_reports_status_and_persists_stderr",
            "--nocapture",
        ])
        .env("LWE_TEST_STARTUP_ROOT", &root)
        .env("XDG_STATE_HOME", root.join("state"))
        .status()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert!(status.success());
}

#[test]
fn daemon_startup_rejects_an_unsafe_log_file() {
    use std::os::unix::fs::{DirBuilderExt, symlink};
    if let Some(root) = std::env::var_os("LWE_TEST_UNSAFE_LOG_ROOT") {
        let root = std::path::PathBuf::from(root);
        let endpoint = client::Endpoint::new(&root, "unsafe-log").unwrap();
        let log_dir = root.join("state/linux-wallpaperengine");
        std::fs::create_dir_all(&log_dir).unwrap();
        std::fs::set_permissions(
            &log_dir,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        let target = root.join("target");
        std::fs::write(&target, "untouched").unwrap();
        symlink(&target, log_dir.join("daemon.log")).unwrap();
        let error = match endpoint.connect_or_start(std::path::Path::new("/unused")) {
            Ok(_) => panic!("unsafe log unexpectedly accepted"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("could not open daemon log"), "{error}");
        assert_eq!(std::fs::read_to_string(target).unwrap(), "untouched");
        return;
    }
    let root = std::env::temp_dir().join(format!("we-unsafe-log-{}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "daemon_startup_rejects_an_unsafe_log_file",
            "--nocapture",
        ])
        .env("LWE_TEST_UNSAFE_LOG_ROOT", &root)
        .env("XDG_STATE_HOME", root.join("state"))
        .status()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert!(status.success());
}

fn subscribed_client() -> (client::Client, UnixStream, Snapshot) {
    let (socket, mut server) = UnixStream::pair().unwrap();
    let mut client = client::Client::from_stream(socket, Duration::from_secs(1)).unwrap();
    let snapshot = Snapshot {
        cursor: StateCursor {
            boot_id: BootId::new("boot").unwrap(),
            revision: Revision(0),
        },
        config_generation: ConfigGeneration(0),
        outputs: vec![],
        sessions: vec![],
    };
    write_message(
        &mut server,
        Message::Reply {
            id: RequestId::new("resync").unwrap(),
            result: QueryResult::Resynced {
                snapshot: snapshot.clone(),
            },
        },
    );
    client.receive().unwrap();
    assert!(!client.needs_resync());
    (client, server, snapshot)
}

fn write_message(socket: &mut UnixStream, message: Message) {
    FrameWriter::new(&validate(message).unwrap())
        .unwrap()
        .write_to(socket)
        .unwrap();
}

#[test]
fn consecutive_notifications_advance_the_cursor() {
    let (mut client, mut server, mut snapshot) = subscribed_client();
    for revision in [Revision(1), Revision(2)] {
        let previous = snapshot.cursor.clone();
        snapshot.cursor.revision = revision;
        write_message(
            &mut server,
            Message::StateChanged {
                previous,
                snapshot: snapshot.clone(),
            },
        );
        assert!(matches!(
            client.receive().unwrap(),
            Message::StateChanged { snapshot: received, .. } if received == snapshot
        ));
        assert!(!client.needs_resync());
    }
}

#[test]
fn request_from_server_invalidates_the_connection() {
    let (mut client, mut server, _) = subscribed_client();
    write_message(
        &mut server,
        Message::Request {
            id: RequestId::new("unexpected").unwrap(),
            scope: None,
            operation: Box::new(Operation::Status {}),
        },
    );
    assert!(matches!(client.receive(), Err(Error::Invalid(_))));
    assert!(client.needs_resync());
    assert!(matches!(client.receive(), Err(Error::Poisoned)));
}

#[test]
fn failed_write_invalidates_the_connection_and_cursor() {
    let (mut client, server, _) = subscribed_client();
    server.shutdown(Shutdown::Read).unwrap();
    let send_status = |client: &mut client::Client| {
        client.send(
            RequestId::new("status").unwrap(),
            None,
            Operation::Status {},
        )
    };
    assert!(
        matches!(send_status(&mut client), Err(Error::Io(error)) if error.kind() == ErrorKind::BrokenPipe)
    );
    assert!(client.needs_resync());
    assert!(matches!(send_status(&mut client), Err(Error::Poisoned)));
}

#[test]
fn blocking_receive_disables_the_timeout_then_restores_it_after_eof() {
    let (socket, server) = UnixStream::pair().unwrap();
    let socket_options = socket.try_clone().unwrap();
    let timeout = Duration::from_secs(1);
    let mut client = client::Client::from_stream(socket, timeout).unwrap();

    let (disabled, result) = thread::scope(|scope| {
        let receiver = scope.spawn(|| client.receive_blocking());
        let deadline = Instant::now() + Duration::from_secs(2);
        let disabled = loop {
            if socket_options.read_timeout().unwrap().is_none() {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            thread::sleep(Duration::from_millis(1));
        };
        server.shutdown(Shutdown::Write).unwrap();
        (disabled, receiver.join().unwrap())
    });

    assert!(disabled);
    assert!(matches!(result, Err(Error::Truncated)));
    assert_eq!(socket_options.read_timeout().unwrap(), Some(timeout));
    assert!(matches!(client.receive(), Err(Error::Poisoned)));
}
