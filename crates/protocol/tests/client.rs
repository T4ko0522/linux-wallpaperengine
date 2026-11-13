use std::{os::unix::net::UnixListener, thread, time::Duration};
use wallpaperengine_protocol::*;
#[test]
fn client_round_trip_over_unix_socket() {
    let path = std::env::temp_dir().join(format!("we-client-{}.sock", std::process::id()));
    let listener = UnixListener::bind(&path).unwrap();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let request = read_message(&mut socket).unwrap().unwrap();
        let Message::Request {
            id,
            operation: Operation::Status {},
            ..
        } = request.into_message()
        else {
            panic!()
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
    let directory = std::env::temp_dir().join(format!("we-timeout-{}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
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
    std::fs::remove_dir_all(directory).unwrap();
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
            Message::Request { operation: received, .. } if received == operation)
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
