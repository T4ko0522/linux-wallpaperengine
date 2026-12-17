use std::{os::unix::net::UnixStream, thread, time::Duration};
use wallpaperengine_app::cli_client;
use wallpaperengine_protocol::{client::Client, *};

fn send(peer: &mut UnixStream, message: Message) {
    FrameWriter::new(&validate(message).unwrap())
        .unwrap()
        .write_to(peer)
        .unwrap();
}
fn request(peer: &mut UnixStream) -> (RequestId, Option<ClientScope>, Operation) {
    match read_message(peer).unwrap().unwrap().into_message() {
        Message::Request {
            id,
            scope,
            operation,
        } => (id, scope, *operation),
        _ => panic!("expected request"),
    }
}
fn acquire(peer: &mut UnixStream) {
    let (id, scope, operation) = request(peer);
    assert_eq!(operation, Operation::AcquireClient {});
    assert_eq!(scope, None);
    send(
        peer,
        Message::Reply {
            id,
            result: QueryResult::Client {
                lease: ClientLease {
                    scope: ClientScope {
                        boot_id: BootId::new("boot").unwrap(),
                        client_id: ClientId::new("client").unwrap(),
                    },
                    expires_at: BootTimeMs(600_000),
                },
                server_time: BootTimeMs(0),
            },
        },
    );
}
fn success() -> TerminalOutcome {
    TerminalOutcome::Success {
        result: SuccessResult::SessionClosed {},
    }
}
#[test]
fn acquires_scope_and_waits_for_matching_completion() {
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let server = thread::spawn(move || {
        acquire(&mut peer);
        let (id, scope, operation) = request(&mut peer);
        assert_eq!(
            operation,
            Operation::Stop {
                targets: Targets::All {}
            }
        );
        let key = RequestKey {
            scope: scope.unwrap(),
            request_id: id,
        };
        send(&mut peer, Message::Accepted { key: key.clone() });
        send(
            &mut peer,
            Message::Completed {
                key: key.clone(),
                outcome: success(),
            },
        );
        assert!(
            read_message(&mut peer).unwrap().is_none(),
            "CLI must not send cancel/stop on drop"
        );
        key
    });
    let mut client = Client::from_stream(socket, Duration::from_secs(1)).unwrap();
    let result = cli_client::execute(
        &mut client,
        Operation::Stop {
            targets: Targets::All {},
        },
        || panic!("no reconnect needed"),
    )
    .unwrap();
    drop(client);
    assert_eq!(
        result,
        Message::Completed {
            key: server.join().unwrap(),
            outcome: success()
        }
    );
}

#[test]
fn accepted_screenshot_waits_on_its_live_connection() {
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let output = FilePath::new("/tmp/frame.png").unwrap();
    let path = output.clone();
    let server = thread::spawn(move || {
        let key = mutation(&mut peer);
        send(&mut peer, Message::Accepted { key: key.clone() });
        thread::sleep(Duration::from_millis(300));
        send(
            &mut peer,
            Message::Completed {
                key,
                outcome: TerminalOutcome::Success {
                    result: SuccessResult::ScreenshotSaved { path },
                },
            },
        );
    });
    let mut client = Client::from_stream(socket, Duration::from_millis(100)).unwrap();
    let operation = Operation::Screenshot {
        wallpaper: Wallpaper::new(WallpaperSource::Path {
            path: FilePath::new("/tmp/project").unwrap(),
        }),
        at_ms: Milliseconds(300),
        output_path: output,
        size: Dimensions {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        },
    };
    let reply = cli_client::execute(&mut client, operation, || {
        panic!("keep the accepted socket")
    });
    server.join().unwrap();
    assert!(reply.is_ok());
}

fn run_peer(
    script: impl FnOnce(&mut UnixStream) + Send + 'static,
) -> Result<Message, Box<cli_client::Failure>> {
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let server = thread::spawn(move || script(&mut peer));
    let mut client = Client::from_stream(socket, Duration::from_secs(1)).unwrap();
    let result = cli_client::execute(
        &mut client,
        Operation::Stop {
            targets: Targets::All {},
        },
        || panic!("unexpected reconnect"),
    );
    drop(client);
    server.join().unwrap();
    result
}
fn mutation(peer: &mut UnixStream) -> RequestKey {
    acquire(peer);
    let (id, scope, _) = request(peer);
    RequestKey {
        scope: scope.unwrap(),
        request_id: id,
    }
}
fn protocol_error() -> ProtocolError {
    ProtocolError {
        code: ErrorCode::LoadFailed,
        message: "fixture failed".into(),
    }
}
#[test]
fn rejects_without_claiming_success() {
    let error = run_peer(|peer| {
        let key = mutation(peer);
        send(
            peer,
            Message::Rejected {
                id: Some(key.request_id),
                error: protocol_error(),
            },
        );
    })
    .unwrap_err();
    assert!(matches!(
        error.reason,
        cli_client::FailureReason::Rejected(_)
    ));
    assert!(error.key.is_some());
}
#[test]
fn failed_and_cancelled_are_not_success() {
    for outcome in [
        TerminalOutcome::Failed {
            error: protocol_error(),
            effect: FailureEffect::AppliedNotSaved,
        },
        TerminalOutcome::Cancelled {
            reason: CancellationReason::Superseded,
        },
    ] {
        let expected = outcome.clone();
        let error = run_peer(move |peer| {
            let key = mutation(peer);
            send(peer, Message::Accepted { key: key.clone() });
            send(peer, Message::Completed { key, outcome });
        })
        .unwrap_err();
        assert!(
            matches!(error.reason, cli_client::FailureReason::Terminal(actual) if actual == expected)
        );
    }
}
#[test]
fn unrelated_messages_do_not_complete_the_operation() {
    let result = run_peer(|peer| {
        let key = mutation(peer);
        let other = RequestKey {
            request_id: RequestId::new("other").unwrap(),
            ..key.clone()
        };
        send(peer, Message::Accepted { key: other.clone() });
        send(
            peer,
            Message::Completed {
                key: other,
                outcome: success(),
            },
        );
        send(
            peer,
            Message::StateChanged {
                previous: StateCursor {
                    boot_id: key.scope.boot_id.clone(),
                    revision: Revision(0),
                },
                snapshot: Snapshot {
                    cursor: StateCursor {
                        boot_id: key.scope.boot_id.clone(),
                        revision: Revision(1),
                    },
                    config_generation: ConfigGeneration(0),
                    outputs: vec![],
                    sessions: vec![],
                },
            },
        );
        send(peer, Message::Accepted { key: key.clone() });
        send(
            peer,
            Message::Completed {
                key,
                outcome: TerminalOutcome::Cancelled {
                    reason: CancellationReason::Stopped,
                },
            },
        );
    });
    assert!(matches!(
        result.unwrap_err().reason,
        cli_client::FailureReason::Terminal(TerminalOutcome::Cancelled { .. })
    ));
}
#[test]
fn wrong_scope_acceptance_is_not_our_acceptance() {
    let error = run_peer(|peer| {
        let key = mutation(peer);
        let mut other = key.clone();
        other.scope.client_id = ClientId::new("different").unwrap();
        send(peer, Message::Accepted { key: other });
        send(
            peer,
            Message::Completed {
                key,
                outcome: success(),
            },
        );
    })
    .unwrap_err();
    assert!(matches!(
        error.reason,
        cli_client::FailureReason::Protocol(_)
    ));
}
#[test]
fn disconnect_after_acceptance_keeps_key_without_replaying() {
    let error = run_peer(|peer| {
        let key = mutation(peer);
        send(peer, Message::Accepted { key });
    })
    .unwrap_err();
    assert!(matches!(
        error.reason,
        cli_client::FailureReason::Transport(_)
    ));
    assert!(error.to_string().contains("request_key="));
    assert!(error.to_string().contains("unconfirmed"));
}
fn key() -> RequestKey {
    RequestKey {
        scope: ClientScope {
            boot_id: BootId::new("boot").unwrap(),
            client_id: ClientId::new("client").unwrap(),
        },
        request_id: RequestId::new("prior").unwrap(),
    }
}
#[test]
fn result_unknown_reasons_are_distinct_and_never_success() {
    for reason in [
        UnknownReason::NotFound,
        UnknownReason::NotRetained,
        UnknownReason::LeaseExpired,
        UnknownReason::BootChanged,
    ] {
        let (socket, mut peer) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let (id, scope, operation) = request(&mut peer);
            assert_eq!(scope, None);
            assert_eq!(operation, Operation::Result { target: key() });
            send(
                &mut peer,
                Message::Reply {
                    id,
                    result: QueryResult::Result {
                        target: key(),
                        result: ResultState::Unknown { reason },
                    },
                },
            );
        });
        let mut client = Client::from_stream(socket, Duration::from_secs(1)).unwrap();
        let error = cli_client::execute(
            &mut client,
            Operation::Result { target: key() },
            || panic!(),
        )
        .unwrap_err();
        assert!(
            matches!(error.reason, cli_client::FailureReason::Unknown(actual) if actual == reason)
        );
        assert_eq!(error.key, Some(key()));
        server.join().unwrap();
    }
}
#[test]
fn result_reply_checks_id_and_target() {
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let server = thread::spawn(move || {
        let (id, _, _) = request(&mut peer);
        send(
            &mut peer,
            Message::Reply {
                id: RequestId::new("wrong").unwrap(),
                result: QueryResult::Result {
                    target: key(),
                    result: ResultState::Terminal { outcome: success() },
                },
            },
        );
        let mut other = key();
        other.request_id = RequestId::new("other").unwrap();
        send(
            &mut peer,
            Message::Reply {
                id,
                result: QueryResult::Result {
                    target: other,
                    result: ResultState::Terminal { outcome: success() },
                },
            },
        );
    });
    let mut client = Client::from_stream(socket, Duration::from_secs(1)).unwrap();
    let error = cli_client::execute(
        &mut client,
        Operation::Result { target: key() },
        || panic!(),
    )
    .unwrap_err();
    assert!(matches!(
        error.reason,
        cli_client::FailureReason::Protocol(_)
    ));
    server.join().unwrap();
}
#[test]
fn timeout_after_partial_frame_queries_result_instead_of_replaying() {
    use std::io::Write;
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let (reconnected, mut query_peer) = UnixStream::pair().unwrap();
    let server = thread::spawn(move || {
        let key = mutation(&mut peer);
        send(&mut peer, Message::Accepted { key: key.clone() });
        peer.write_all(&[0, 0]).unwrap(); // poison the first framing reader on timeout
        let (id, scope, operation) = request(&mut query_peer);
        assert_eq!(scope, None);
        assert_eq!(
            operation,
            Operation::Result {
                target: key.clone()
            }
        );
        send(
            &mut query_peer,
            Message::Reply {
                id,
                result: QueryResult::Result {
                    target: key.clone(),
                    result: ResultState::Pending {},
                },
            },
        );
        let (id, _, operation) = request(&mut query_peer);
        assert_eq!(
            operation,
            Operation::Result {
                target: key.clone()
            }
        );
        send(
            &mut query_peer,
            Message::Reply {
                id,
                result: QueryResult::Result {
                    target: key.clone(),
                    result: ResultState::Terminal { outcome: success() },
                },
            },
        );
        key
    });
    let mut client = Client::from_stream(socket, Duration::from_millis(30)).unwrap();
    let mut reconnected = Some(reconnected);
    let result = cli_client::execute(
        &mut client,
        Operation::Stop {
            targets: Targets::All {},
        },
        || {
            Client::from_stream(
                reconnected.take().expect("only one reconnect"),
                Duration::from_secs(1),
            )
        },
    )
    .unwrap();
    assert_eq!(
        result,
        Message::Completed {
            key: server.join().unwrap(),
            outcome: success()
        }
    );
}

#[test]
fn real_daemon_execution_boundary_completes_after_transport_deadline() {
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        time::Instant,
    };
    use wallpaperengine_app::daemon::{Clock, Endpoint, Execution, Server};
    use wallpaperengine_runtime::{Dispatch, Ledger, StateHub};
    struct Boundary {
        work: Option<(Instant, Dispatch)>,
        count: Arc<AtomicUsize>,
    }
    impl Execution for Boundary {
        fn supports(&self, op: &Operation) -> bool {
            matches!(op, Operation::Stop { .. } | Operation::Resume { .. })
        }
        fn admission(&self, _: &Operation) -> Result<(), ErrorCode> {
            Ok(())
        }
        fn state_error(&self) -> Option<ProtocolError> {
            None
        }
        fn admitted(&mut self, _: RequestKey, _: Operation) {
            self.count.fetch_add(1, Ordering::Relaxed);
        }
        fn start(&mut self, dispatch: Dispatch) {
            self.work = Some((Instant::now(), dispatch));
        }
        fn tick(
            &mut self,
            ledger: &mut Ledger<Clock>,
            _: &mut StateHub,
        ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
            if self
                .work
                .as_ref()
                .is_some_and(|(at, _)| at.elapsed() >= Duration::from_millis(5200))
            {
                let (_, dispatch) = self.work.take().unwrap();
                let outcome = if matches!(dispatch.operation, Operation::Resume { .. }) {
                    TerminalOutcome::Failed {
                        error: protocol_error(),
                        effect: FailureEffect::Unchanged,
                    }
                } else {
                    success()
                };
                return Ok(ledger
                    .complete(&dispatch.token, outcome)
                    .into_iter()
                    .collect());
            }
            Ok(vec![])
        }
    }
    let path = std::env::temp_dir().join(format!("we-cli-delay-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let endpoint = Endpoint::new(&path, "delayed-fixture").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let mut server = Server::with_execution(
        &endpoint,
        Boundary {
            work: None,
            count: count.clone(),
        },
    )
    .unwrap();
    let running = Arc::new(AtomicBool::new(true));
    let run = running.clone();
    let worker = thread::spawn(move || {
        while run.load(Ordering::Relaxed) {
            server.tick().unwrap();
            thread::sleep(Duration::from_millis(1));
        }
    });
    let mut client = endpoint.connect().unwrap();
    let result = cli_client::execute(
        &mut client,
        Operation::Stop {
            targets: Targets::All {},
        },
        || endpoint.connect(),
    );
    let failed = cli_client::execute(
        &mut client,
        Operation::Resume {
            targets: Targets::All {},
        },
        || endpoint.connect(),
    );
    let rejected = cli_client::execute(
        &mut client,
        Operation::Retry {
            targets: Targets::All {},
        },
        || endpoint.connect(),
    );
    drop(client);
    running.store(false, Ordering::Relaxed);
    worker.join().unwrap();
    fs::remove_dir_all(path).unwrap();
    assert!(matches!(
        result.unwrap(),
        Message::Completed {
            outcome: TerminalOutcome::Success { .. },
            ..
        }
    ));
    assert!(matches!(
        failed.unwrap_err().reason,
        cli_client::FailureReason::Terminal(TerminalOutcome::Failed { .. })
    ));
    assert!(matches!(
        rejected.unwrap_err().reason,
        cli_client::FailureReason::Rejected(ProtocolError {
            code: ErrorCode::UnsupportedOperation,
            ..
        })
    ));
    assert_eq!(
        count.load(Ordering::Relaxed),
        2,
        "must not replay mutations after 5 seconds"
    );
}

#[test]
fn expired_acquired_lease_does_not_send_a_mutation() {
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let worker = thread::spawn(move || {
        let (id, _, _) = request(&mut peer);
        send(
            &mut peer,
            Message::Reply {
                id,
                result: QueryResult::Client {
                    lease: ClientLease {
                        scope: key().scope,
                        expires_at: BootTimeMs(10),
                    },
                    server_time: BootTimeMs(10),
                },
            },
        );
        assert!(read_message(&mut peer).unwrap().is_none());
    });
    let mut client = Client::from_stream(socket, Duration::from_secs(1)).unwrap();
    let result = cli_client::execute(
        &mut client,
        Operation::Stop {
            targets: Targets::All {},
        },
        || panic!(),
    );
    drop(client);
    worker.join().unwrap();
    assert!(matches!(
        result.unwrap_err().reason,
        cli_client::FailureReason::Protocol(_)
    ));
}
#[test]
fn result_pending_failed_and_cancelled_are_not_success() {
    for state in [
        ResultState::Pending {},
        ResultState::Terminal {
            outcome: TerminalOutcome::Failed {
                error: protocol_error(),
                effect: FailureEffect::Unchanged,
            },
        },
        ResultState::Terminal {
            outcome: TerminalOutcome::Cancelled {
                reason: CancellationReason::Requested,
            },
        },
    ] {
        let (socket, mut peer) = UnixStream::pair().unwrap();
        let worker = thread::spawn(move || {
            let (id, _, _) = request(&mut peer);
            send(
                &mut peer,
                Message::Reply {
                    id,
                    result: QueryResult::Result {
                        target: key(),
                        result: state,
                    },
                },
            );
        });
        let mut client = Client::from_stream(socket, Duration::from_secs(1)).unwrap();
        let error = cli_client::execute(
            &mut client,
            Operation::Result { target: key() },
            || panic!(),
        )
        .unwrap_err();
        assert!(matches!(
            error.reason,
            cli_client::FailureReason::Pending | cli_client::FailureReason::Terminal(_)
        ));
        worker.join().unwrap();
    }
}

#[test]
fn rejection_after_acceptance_is_unconfirmed_protocol_failure() {
    for include_id in [true, false] {
        let error = run_peer(move |peer| {
            let key = mutation(peer);
            send(peer, Message::Accepted { key: key.clone() });
            send(
                peer,
                Message::Rejected {
                    id: include_id.then_some(key.request_id),
                    error: protocol_error(),
                },
            );
            assert!(
                read_message(peer).unwrap().is_none(),
                "must not replay or cancel after contradictory response"
            );
        })
        .unwrap_err();
        assert!(matches!(
            error.reason,
            cli_client::FailureReason::Protocol(_)
        ));
        let key = error.key.as_ref().expect("accepted request key retained");
        assert_eq!(key.scope.boot_id.as_str(), "boot");
        assert_eq!(key.scope.client_id.as_str(), "client");
        let diagnostic = error.to_string();
        assert!(diagnostic.contains("outcome unconfirmed"), "{diagnostic}");
        assert!(
            diagnostic.contains(&serde_json::to_string(key).unwrap()),
            "{diagnostic}"
        );
        assert!(!diagnostic.contains("request rejected"), "{diagnostic}");
    }
}
