use std::cell::Cell;
use std::rc::Rc;
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::*;

#[derive(Clone, Default)]
struct Clock(Rc<Cell<u64>>);
impl MonotonicClock for Clock {
    fn now(&self) -> BootTimeMs {
        BootTimeMs(self.0.get())
    }
}
fn stop() -> Operation {
    Operation::Stop {
        targets: Targets::All {},
    }
}
fn resume() -> Operation {
    Operation::Resume {
        targets: Targets::All {},
    }
}
fn request(lease: &ClientLease, id: &str, operation: Operation) -> ValidatedMessage {
    validate(Message::Request {
        id: RequestId::new(id).unwrap(),
        scope: Some(lease.scope.clone()),
        operation: Box::new(operation),
    })
    .unwrap()
}
fn success() -> TerminalOutcome {
    TerminalOutcome::Success {
        result: SuccessResult::Applied {
            generation: ConfigGeneration(1),
        },
    }
}

#[test]
fn dynamic_admission_limits_keep_pending_work_results_and_execution_marks() {
    let clock = Clock::default();
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), clock.clone());
    let lease = runtime.acquire_client().unwrap();
    let first = request(&lease, "first", resume());
    let second = request(&lease, "second", resume());
    let first_key = runtime.submit(first.clone()).unwrap();
    let second_key = runtime.submit(second.clone()).unwrap();
    runtime.configure_admission(1, 1, 100).unwrap();

    assert_eq!(runtime.submit(first.clone()).unwrap(), first_key);
    assert_eq!(runtime.submit(second.clone()).unwrap(), second_key);
    assert_eq!(
        runtime.submit(request(&lease, "third", resume())),
        Err(ErrorCode::CapacityExceeded)
    );
    for expected in [&first_key, &second_key] {
        let work = runtime.next_dispatch().unwrap();
        assert_eq!(&work.key, expected);
        assert!(runtime.complete(&work.token, success()).is_some());
        assert_eq!(
            runtime.result(expected),
            ResultState::Terminal { outcome: success() }
        );
    }
    assert!(runtime.next_dispatch().is_none());
    assert_eq!(runtime.submit(first).unwrap(), first_key);
    assert_eq!(runtime.submit(second).unwrap(), second_key);
    assert!(runtime.next_dispatch().is_none());

    runtime.configure_admission(1, 4, 100).unwrap();
    runtime.submit(request(&lease, "third", resume())).unwrap();
    assert_eq!(
        runtime.submit(request(&lease, "fourth", resume())),
        Err(ErrorCode::CapacityExceeded)
    );
}

#[test]
fn lease_duration_changes_apply_only_to_newly_issued_clients() {
    let clock = Clock::default();
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), clock.clone());
    let original = runtime.acquire_client().unwrap();
    runtime.configure_admission(64, 4096, 100).unwrap();
    let short = runtime.acquire_client().unwrap();
    assert_eq!(short.expires_at, BootTimeMs(100));
    assert_eq!(original.expires_at, BootTimeMs(600_000));
    clock.0.set(101);
    assert_eq!(
        runtime.submit(request(&short, "expired", resume())),
        Err(ErrorCode::ClientExpired)
    );
    assert!(
        runtime
            .submit(request(&original, "existing", resume()))
            .is_ok()
    );
}

#[test]
fn retransmission_dispatches_once_and_completion_is_final() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    let req = request(&lease, "1", resume());
    let key = runtime.submit(req.clone()).unwrap();
    assert_eq!(runtime.submit(req.clone()).unwrap(), key);
    assert_eq!(runtime.result(&key), ResultState::Pending {});
    let work = runtime.next_dispatch().unwrap();
    assert_eq!(work.operation, resume());
    assert!(runtime.next_dispatch().is_none());
    assert!(runtime.complete(&work.token, success()).is_some());
    assert!(
        runtime
            .complete(
                &work.token,
                TerminalOutcome::Cancelled {
                    reason: CancellationReason::Requested
                }
            )
            .is_none()
    );
    assert_eq!(runtime.submit(req).unwrap(), key);
    assert!(runtime.next_dispatch().is_none());
    assert_eq!(
        runtime.result(&key),
        ResultState::Terminal { outcome: success() }
    );
    assert_eq!(
        runtime.submit(request(&lease, "1", stop())),
        Err(ErrorCode::RequestConflict)
    );
}

#[test]
fn snapshot_and_subscription_are_atomic_and_overflow_requires_resync() {
    let mut state = StateHub::new(
        BootId::new("boot").unwrap(),
        Limits {
            notifications: 2,
            ..Limits::default()
        },
    );
    let (snapshot, subscriber) = state.subscribe().unwrap();
    assert_eq!(snapshot.cursor.revision, Revision(0));
    state.publish(ConfigGeneration(1), vec![], vec![]).unwrap();
    match state.poll(subscriber).unwrap() {
        StateNotification::Changed {
            previous,
            snapshot: next,
        } => {
            assert_eq!(previous, snapshot.cursor);
            assert!(next.cursor.follows(&previous));
        }
        _ => panic!("expected a contiguous update"),
    }
    for generation in 2..5 {
        state
            .publish(ConfigGeneration(generation), vec![], vec![])
            .unwrap();
    }
    assert!(matches!(
        state.poll(subscriber),
        Some(StateNotification::ResyncRequired {
            reason: ResyncReason::NotificationOverflow,
            ..
        })
    ));
    assert!(state.poll(subscriber).is_none());
    let snapshot = state.resync(subscriber).unwrap();
    assert_eq!(snapshot.config_generation, ConfigGeneration(4));
    state.publish(ConfigGeneration(5), vec![], vec![]).unwrap();
    assert!(
        matches!(state.poll(subscriber), Some(StateNotification::Changed { previous, .. }) if previous == snapshot.cursor)
    );
}

#[test]
fn expired_and_previous_boot_requests_never_execute_and_pending_is_retained() {
    let clock = Clock::default();
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), clock.clone());
    let lease = runtime.acquire_client().unwrap();
    let key = runtime
        .submit(request(&lease, "pending", resume()))
        .unwrap();
    let work = runtime.next_dispatch().unwrap();
    clock.0.set(599_999);
    assert!(runtime.submit(request(&lease, "before", resume())).is_ok());
    clock.0.set(600_000);
    assert_eq!(
        runtime.submit(request(&lease, "expired", resume())),
        Err(ErrorCode::ClientExpired)
    );
    let fresh = runtime.acquire_client().unwrap();
    assert_ne!(fresh.scope, lease.scope);
    assert_eq!(runtime.result(&key), ResultState::Pending {});
    assert!(runtime.complete(&work.token, success()).is_some());
    assert!(matches!(runtime.result(&key), ResultState::Unknown { .. }));
    assert!(
        runtime
            .submit(request(&lease, "pending", resume()))
            .is_err()
    );
    let mut restarted = Ledger::new(BootId::new("new-boot").unwrap(), clock);
    assert_eq!(
        restarted.submit(request(&lease, "pending", resume())),
        Err(ErrorCode::BootChanged)
    );
    assert!(restarted.complete(&work.token, success()).is_none());
    assert!(restarted.next_dispatch().is_none());
    assert_eq!(
        restarted.result(&key),
        ResultState::Unknown {
            reason: UnknownReason::BootChanged
        }
    );
}

#[test]
fn history_limit_preserves_all_unexpired_execution_marks() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    for id in 0..4096 {
        runtime
            .submit(request(&lease, &id.to_string(), resume()))
            .unwrap();
        let work = runtime.next_dispatch().unwrap();
        assert!(runtime.complete(&work.token, success()).is_some());
    }
    assert_eq!(
        runtime.submit(request(&lease, "4096", resume())),
        Err(ErrorCode::CapacityExceeded)
    );
    assert!(runtime.submit(request(&lease, "0", resume())).is_ok());
    assert!(runtime.next_dispatch().is_none());
    assert_eq!(
        runtime.submit(request(&lease, "0", stop())),
        Err(ErrorCode::RequestConflict)
    );
}

#[test]
fn stop_has_bounded_reserved_capacity_and_priority_over_64_normal_requests() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    for id in 0..64 {
        runtime
            .submit(request(&lease, &id.to_string(), resume()))
            .unwrap();
    }
    assert_eq!(
        runtime.submit(request(&lease, "full", resume())),
        Err(ErrorCode::CapacityExceeded)
    );
    for id in 0..8 {
        runtime
            .submit(request(&lease, &format!("stop-{id}"), stop()))
            .unwrap();
    }
    assert_eq!(
        runtime.submit(request(&lease, "stop-full", stop())),
        Err(ErrorCode::CapacityExceeded)
    );
    for _ in 0..8 {
        assert_eq!(runtime.next_dispatch().unwrap().operation, stop());
    }
    assert_eq!(runtime.next_dispatch().unwrap().operation, resume());
    // Once stop execution capacity is full, at most another reserved queue can wait.
    for id in 8..16 {
        runtime
            .submit(request(&lease, &format!("stop-{id}"), stop()))
            .unwrap();
    }
    assert_eq!(
        runtime.submit(request(&lease, "stop-full", stop())),
        Err(ErrorCode::CapacityExceeded)
    );
}

#[test]
fn cancellation_waits_for_cleanup_and_applying_rejects_it() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    let key = runtime.submit(request(&lease, "1", resume())).unwrap();
    let work = runtime.next_dispatch().unwrap();
    assert_eq!(
        runtime.request_cancel(&key).map(|decision| decision.status),
        Ok(CancelStatus::Requested)
    );
    assert_eq!(runtime.result(&key), ResultState::Pending {});
    assert!(!runtime.begin_apply(&work.token));
    assert!(runtime.complete(&work.token, success()).is_none());
    assert!(
        runtime
            .complete(
                &work.token,
                TerminalOutcome::Cancelled {
                    reason: CancellationReason::Requested
                }
            )
            .is_some()
    );
    assert_eq!(
        runtime.request_cancel(&key).map(|decision| decision.status),
        Ok(CancelStatus::AlreadyCompleted)
    );
    let key = runtime.submit(request(&lease, "2", resume())).unwrap();
    let work = runtime.next_dispatch().unwrap();
    assert!(runtime.begin_apply(&work.token));
    assert_eq!(
        runtime.request_cancel(&key).map(|decision| decision.status),
        Err(ErrorCode::ApplyStarted)
    );
    assert!(runtime.complete(&work.token, success()).is_some());
}

#[test]
fn leases_and_subscriptions_are_bounded_and_disconnect_does_not_cancel_work() {
    let clock = Clock::default();
    let limits = Limits {
        clients: 2,
        subscribers: 1,
        ..Limits::default()
    };
    let mut runtime =
        Ledger::with_limits(BootId::new("boot").unwrap(), clock.clone(), limits.clone());
    let lease = runtime.acquire_client().unwrap();
    runtime.acquire_client().unwrap();
    assert_eq!(runtime.acquire_client(), Err(ErrorCode::CapacityExceeded));
    let mut state = StateHub::new(lease.scope.boot_id.clone(), limits);
    let (_, subscriber) = state.subscribe().unwrap();
    assert_eq!(state.subscribe().unwrap_err(), ErrorCode::CapacityExceeded);
    let key = runtime.submit(request(&lease, "1", resume())).unwrap();
    state.unsubscribe(subscriber); // transport disconnect removes its subscription only
    assert!(state.subscribe().is_ok());
    let work = runtime.next_dispatch().unwrap();
    assert_eq!(runtime.result(&key), ResultState::Pending {});
    clock.0.set(600_000);
    assert!(runtime.acquire_client().is_ok());
    assert!(runtime.complete(&work.token, success()).is_some());
}

#[test]
fn server_boundary_rejects_reverse_direction_messages_and_queries() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    let key = RequestKey {
        scope: lease.scope.clone(),
        request_id: RequestId::new("1").unwrap(),
    };
    for message in [
        Message::Accepted { key: key.clone() },
        Message::Completed {
            key,
            outcome: success(),
        },
        Message::Reply {
            id: RequestId::new("2").unwrap(),
            result: QueryResult::Client {
                lease: lease.clone(),
                server_time: BootTimeMs(0),
            },
        },
    ] {
        assert_eq!(
            runtime.submit(validate(message).unwrap()),
            Err(ErrorCode::InvalidMessage)
        );
    }
    assert_eq!(
        runtime.submit(request(&lease, "status", Operation::Status {})),
        Err(ErrorCode::UnsupportedOperation)
    );
    assert!(runtime.next_dispatch().is_none());
}

#[test]
fn cancelling_operation_completes_separately_from_target_cleanup() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    let original = runtime
        .submit(request(&lease, "original", resume()))
        .unwrap();
    let original_work = runtime.next_dispatch().unwrap();
    let cancellation = runtime
        .submit(request(
            &lease,
            "cancel",
            Operation::Cancel {
                target: original.clone(),
            },
        ))
        .unwrap();
    let cancellation_work = runtime.next_dispatch().unwrap();
    // Controlled execution handler: acknowledge cancellation, defer target cleanup.
    let Operation::Cancel { target } = cancellation_work.operation else {
        panic!("expected cancel dispatch")
    };
    assert_eq!(
        runtime
            .request_cancel(&target)
            .map(|decision| decision.status),
        Ok(CancelStatus::Requested)
    );
    assert!(
        runtime
            .complete(
                &cancellation_work.token,
                TerminalOutcome::Success {
                    result: SuccessResult::CancelRequested { target }
                }
            )
            .is_some()
    );
    assert!(matches!(
        runtime.result(&cancellation),
        ResultState::Terminal { .. }
    ));
    assert_eq!(runtime.result(&original), ResultState::Pending {});
    assert!(
        runtime
            .complete(
                &original_work.token,
                TerminalOutcome::Cancelled {
                    reason: CancellationReason::Requested
                }
            )
            .is_some()
    );
    assert!(runtime.complete(&original_work.token, success()).is_none());
}

#[test]
fn result_budget_keeps_execution_marks_without_retaining_large_results() {
    let mut runtime = Ledger::with_limits(
        BootId::new("boot").unwrap(),
        Clock::default(),
        Limits {
            result_bytes: 1,
            ..Limits::default()
        },
    );
    let lease = runtime.acquire_client().unwrap();
    let key = runtime.submit(request(&lease, "1", resume())).unwrap();
    let work = runtime.next_dispatch().unwrap();
    assert!(runtime.complete(&work.token, success()).is_some());
    assert_eq!(
        runtime.result(&key),
        ResultState::Unknown {
            reason: UnknownReason::NotRetained
        }
    );
    assert!(runtime.submit(request(&lease, "1", resume())).is_ok());
    assert!(runtime.next_dispatch().is_none());
    assert!(runtime.complete(&work.token, success()).is_none());
    assert_eq!(
        runtime.submit(request(&lease, "1", stop())),
        Err(ErrorCode::RequestConflict)
    );
}

#[test]
fn expired_pending_requests_still_consume_capacity_until_real_completion() {
    let clock = Clock::default();
    let mut runtime = Ledger::with_limits(
        BootId::new("boot").unwrap(),
        clock.clone(),
        Limits {
            history: 1,
            ..Limits::default()
        },
    );
    let old = runtime.acquire_client().unwrap();
    let key = runtime.submit(request(&old, "old", resume())).unwrap();
    clock.0.set(600_000);
    let fresh = runtime.acquire_client().unwrap();
    assert_eq!(
        runtime.submit(request(&fresh, "new", resume())),
        Err(ErrorCode::CapacityExceeded)
    );
    // Accepted but not yet dispatched is also preserved across expiry.
    let work = runtime.next_dispatch().unwrap();
    assert_eq!(work.key, key);
    assert!(runtime.complete(&work.token, success()).is_some());
    assert!(runtime.submit(request(&fresh, "new", resume())).is_ok());
    assert!(runtime.submit(request(&old, "old", resume())).is_err());
    assert!(runtime.complete(&work.token, success()).is_none());
}

#[test]
fn fast_reader_continues_while_slow_reader_overflows() {
    let mut state = StateHub::new(
        BootId::new("boot").unwrap(),
        Limits {
            notifications: 2,
            ..Limits::default()
        },
    );
    let (_, fast) = state.subscribe().unwrap();
    let (_, slow) = state.subscribe().unwrap();
    for generation in 1..=64 {
        state
            .publish(ConfigGeneration(generation), vec![], vec![])
            .unwrap();
        assert!(
            matches!(state.poll(fast), Some(StateNotification::Changed { snapshot, .. }) if snapshot.cursor.revision == Revision(generation))
        );
    }
    assert!(matches!(
        state.poll(slow),
        Some(StateNotification::ResyncRequired { .. })
    ));
}

#[test]
fn cancel_dispatches_with_normal_queue_and_execution_capacity_saturated() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    let mut active = Vec::new();
    for id in 0..64 {
        runtime
            .submit(request(&lease, &format!("active-{id}"), resume()))
            .unwrap();
        active.push(runtime.next_dispatch().unwrap());
    }
    for id in 0..64 {
        runtime
            .submit(request(&lease, &format!("queued-{id}"), resume()))
            .unwrap();
    }
    let target = active[0].key.clone();
    let cancel = request(
        &lease,
        "cancel",
        Operation::Cancel {
            target: target.clone(),
        },
    );
    runtime.submit(cancel.clone()).unwrap();
    runtime.submit(cancel.clone()).unwrap();
    let work = runtime
        .next_dispatch()
        .expect("cancel has reserved execution capacity");
    assert!(matches!(work.operation, Operation::Cancel { .. }));
    assert_eq!(
        runtime
            .request_cancel(&target)
            .map(|decision| decision.status),
        Ok(CancelStatus::Requested)
    );
    assert!(
        runtime
            .complete(
                &work.token,
                TerminalOutcome::Success {
                    result: SuccessResult::CancelRequested { target }
                }
            )
            .is_some()
    );
    runtime.submit(cancel).unwrap();
    assert!(runtime.next_dispatch().is_none());
    assert_eq!(runtime.result(&active[0].key), ResultState::Pending {});
}

#[test]
fn cancelling_waiting_work_never_dispatches_its_operation() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    let key = runtime.submit(request(&lease, "queued", resume())).unwrap();
    assert_eq!(
        runtime.request_cancel(&key).map(|decision| decision.status),
        Ok(CancelStatus::Requested)
    );
    assert!(runtime.next_dispatch().is_none());
    assert_eq!(
        runtime.result(&key),
        ResultState::Terminal {
            outcome: TerminalOutcome::Cancelled {
                reason: CancellationReason::Requested
            }
        }
    );
    runtime.submit(request(&lease, "queued", resume())).unwrap();
    assert!(runtime.next_dispatch().is_none());
}

fn error_outcome(length: usize) -> TerminalOutcome {
    TerminalOutcome::Failed {
        error: ProtocolError {
            code: ErrorCode::LoadFailed,
            message: "x".repeat(length),
        },
        effect: FailureEffect::Unchanged,
    }
}
fn result_reply(key: &RequestKey, outcome: TerminalOutcome) -> ValidatedMessage {
    validate(Message::Reply {
        id: RequestId::new("\u{0001}".repeat(MAX_OPAQUE_ID_BYTES)).unwrap(),
        result: QueryResult::Result {
            target: key.clone(),
            result: ResultState::Terminal { outcome },
        },
    })
    .unwrap()
}
#[test]
fn terminal_result_must_fit_both_completed_and_worst_case_result_reply() {
    for extra in [0, 1] {
        let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
        let lease = runtime.acquire_client().unwrap();
        let key = runtime.submit(request(&lease, "key", resume())).unwrap();
        let work = runtime.next_dispatch().unwrap();
        let overhead = encode(&result_reply(&key, error_outcome(0))).unwrap().len() - 4;
        let outcome = error_outcome(MAX_BODY_BYTES - overhead + extra);
        assert!(
            encode(
                &validate(Message::Completed {
                    key: key.clone(),
                    outcome: outcome.clone()
                })
                .unwrap()
            )
            .is_ok()
        );
        assert_eq!(
            encode(&result_reply(&key, outcome.clone())).is_ok(),
            extra == 0
        );
        assert!(runtime.complete(&work.token, outcome.clone()).is_some());
        if extra == 0 {
            assert_eq!(runtime.result(&key), ResultState::Terminal { outcome });
        } else {
            assert!(matches!(
                runtime.result(&key),
                ResultState::Terminal {
                    outcome: TerminalOutcome::Failed {
                        error: ProtocolError {
                            code: ErrorCode::LoadFailed,
                            ..
                        },
                        effect: FailureEffect::Unchanged
                    }
                }
            ));
        }
        assert!(runtime.complete(&work.token, success()).is_none());
        runtime.submit(request(&lease, "key", resume())).unwrap();
        assert!(runtime.next_dispatch().is_none());
    }
}
#[test]
fn completion_reclaims_expired_results_before_deciding_retention_capacity() {
    let clock = Clock::default();
    let mut runtime = Ledger::with_limits(
        BootId::new("boot").unwrap(),
        clock.clone(),
        Limits {
            result_bytes: 200,
            ..Limits::default()
        },
    );
    let first = runtime.acquire_client().unwrap();
    runtime.submit(request(&first, "a", resume())).unwrap();
    let a = runtime.next_dispatch().unwrap();
    assert!(runtime.complete(&a.token, error_outcome(70)).is_some());
    assert!(matches!(
        runtime.result(&a.key),
        ResultState::Terminal { .. }
    ));
    clock.0.set(599_999);
    let fresh = runtime.acquire_client().unwrap();
    let key = runtime.submit(request(&fresh, "b", resume())).unwrap();
    let b = runtime.next_dispatch().unwrap();
    clock.0.set(600_000);
    assert!(runtime.complete(&b.token, error_outcome(70)).is_some());
    assert_eq!(
        runtime.result(&key),
        ResultState::Terminal {
            outcome: error_outcome(70)
        }
    );
}

#[test]
fn cancel_reserved_queue_and_execution_slots_are_finite() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    let target = runtime.submit(request(&lease, "target", resume())).unwrap();
    let cancel = || Operation::Cancel {
        target: target.clone(),
    };
    for id in 0..8 {
        runtime
            .submit(request(&lease, &format!("cancel-{id}"), cancel()))
            .unwrap();
    }
    assert_eq!(
        runtime.submit(request(&lease, "overflow", cancel())),
        Err(ErrorCode::CapacityExceeded)
    );
    for _ in 0..8 {
        assert!(matches!(
            runtime.next_dispatch().unwrap().operation,
            Operation::Cancel { .. }
        ));
    }
    for id in 8..16 {
        runtime
            .submit(request(&lease, &format!("cancel-{id}"), cancel()))
            .unwrap();
    }
    assert_eq!(
        runtime.submit(request(&lease, "overflow", cancel())),
        Err(ErrorCode::CapacityExceeded)
    );
    assert_eq!(runtime.next_dispatch().unwrap().operation, resume());
    assert!(runtime.next_dispatch().is_none());
}

#[test]
fn completed_envelope_overflow_preserves_failure_in_a_bounded_live_terminal() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    let key = runtime.submit(request(&lease, "key", resume())).unwrap();
    let work = runtime.next_dispatch().unwrap();
    let envelope = |outcome| {
        validate(Message::Completed {
            key: key.clone(),
            outcome,
        })
        .unwrap()
    };
    let overhead = encode(&envelope(error_outcome(0))).unwrap().len() - 4;
    let outcome = error_outcome(MAX_BODY_BYTES - overhead + 1);
    assert!(serde_json::to_vec(&outcome).unwrap().len() < MAX_BODY_BYTES);
    assert!(matches!(
        encode(&envelope(outcome.clone())),
        Err(Error::Oversized(_))
    ));
    assert!(runtime.complete(&work.token, outcome).is_some());
    let result = runtime.result(&key);
    assert!(matches!(
        result,
        ResultState::Terminal {
            outcome: TerminalOutcome::Failed { .. }
        }
    ));
    assert!(
        encode(
            &validate(Message::Reply {
                id: RequestId::new("query").unwrap(),
                result: QueryResult::Result {
                    target: key.clone(),
                    result
                }
            })
            .unwrap()
        )
        .is_ok()
    );
    assert!(runtime.complete(&work.token, success()).is_none());
    runtime.submit(request(&lease, "key", resume())).unwrap();
    assert!(runtime.next_dispatch().is_none());
}

#[test]
fn live_completion_survives_lease_expiry_and_result_budget_exhaustion() {
    for (expire, result_bytes) in [(false, 1), (true, 16 * 1024 * 1024), (true, 1)] {
        let clock = Clock::default();
        let mut runtime = Ledger::with_limits(
            BootId::new("boot").unwrap(),
            clock.clone(),
            Limits {
                result_bytes,
                ..Limits::default()
            },
        );
        let lease = runtime.acquire_client().unwrap();
        let key = runtime.submit(request(&lease, "live", resume())).unwrap();
        let work = runtime.next_dispatch().unwrap();
        if expire {
            clock.0.set(600_000);
        }
        let completion = runtime
            .complete(&work.token, success())
            .expect("live terminal notification");
        assert_eq!(
            completion.message(),
            &Message::Completed {
                key: key.clone(),
                outcome: success()
            }
        );
        assert!(encode(&completion).is_ok());
        assert!(matches!(runtime.result(&key), ResultState::Unknown { .. }));
        assert!(runtime.complete(&work.token, success()).is_none());
    }
}

#[test]
fn waiting_cancel_returns_one_live_terminal_without_history_capacity() {
    let mut runtime = Ledger::with_limits(
        BootId::new("boot").unwrap(),
        Clock::default(),
        Limits {
            result_bytes: 0,
            ..Limits::default()
        },
    );
    let lease = runtime.acquire_client().unwrap();
    let key = runtime
        .submit(request(&lease, "waiting", resume()))
        .unwrap();
    let decision = runtime.request_cancel(&key).unwrap();
    assert_eq!(decision.status, CancelStatus::Requested);
    let completion = decision.completion.expect("live cancellation notification");
    assert_eq!(
        completion.message(),
        &Message::Completed {
            key: key.clone(),
            outcome: TerminalOutcome::Cancelled {
                reason: CancellationReason::Requested
            }
        }
    );
    assert!(encode(&completion).is_ok());
    assert!(runtime.next_dispatch().is_none());
    let replay = runtime.request_cancel(&key).unwrap();
    assert_eq!(replay.status, CancelStatus::AlreadyCompleted);
    assert!(replay.completion.is_none());
    assert_eq!(
        runtime.result(&key),
        ResultState::Unknown {
            reason: UnknownReason::NotRetained
        }
    );
}

#[test]
fn oversized_failure_preserves_code_and_applied_effect_in_live_terminal() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    runtime.submit(request(&lease, "large", resume())).unwrap();
    let work = runtime.next_dispatch().unwrap();
    let completion = runtime
        .complete(
            &work.token,
            TerminalOutcome::Failed {
                error: ProtocolError {
                    code: ErrorCode::SaveFailed,
                    message: "保存失敗".repeat(MAX_BODY_BYTES / 10),
                },
                effect: FailureEffect::AppliedNotSaved,
            },
        )
        .unwrap();
    assert!(encode(&completion).is_ok());
    assert!(matches!(
        completion.message(),
        Message::Completed {
            outcome: TerminalOutcome::Failed {
                error: ProtocolError {
                    code: ErrorCode::SaveFailed,
                    ..
                },
                effect: FailureEffect::AppliedNotSaved
            },
            ..
        }
    ));
    assert!(runtime.complete(&work.token, success()).is_none());
}

#[test]
fn oversized_success_preserves_success_with_explicitly_omitted_details() {
    let mut runtime = Ledger::new(BootId::new("boot").unwrap(), Clock::default());
    let lease = runtime.acquire_client().unwrap();
    runtime.submit(request(&lease, "large", resume())).unwrap();
    let work = runtime.next_dispatch().unwrap();
    let completion = runtime
        .complete(
            &work.token,
            TerminalOutcome::Success {
                result: SuccessResult::ScreenshotSaved {
                    path: FilePath::new("x".repeat(MAX_BODY_BYTES)).unwrap(),
                },
            },
        )
        .unwrap();
    assert!(encode(&completion).is_ok());
    assert!(matches!(
        completion.message(),
        Message::Completed {
            outcome: TerminalOutcome::Success {
                result: SuccessResult::DetailsOmitted {}
            },
            ..
        }
    ));
    assert!(runtime.complete(&work.token, success()).is_none());
}
