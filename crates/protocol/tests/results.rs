use wallpaperengine_protocol::*;

fn body(message: &str) -> Vec<u8> {
    format!(r#"{{"version":1,"message":{message}}}"#).into_bytes()
}

#[test]
fn unknown_result_is_not_a_terminal_failure() {
    let bytes = body(
        r#"{"type":"reply","id":"lookup","result":{"kind":"result","target":{"scope":{"boot_id":"old","client_id":"c"},"request_id":"r"},"result":{"state":"unknown","reason":"boot_changed"}}}"#,
    );
    let decoded = decode(&bytes).unwrap();
    assert!(matches!(
        decoded.message(),
        Message::Reply {
            result: QueryResult::Result {
                result: ResultState::Unknown {
                    reason: UnknownReason::BootChanged
                },
                ..
            },
            ..
        }
    ));
}

#[test]
fn terminal_outcomes_and_acceptance_are_distinct() {
    for outcome in [
        r#"{"status":"success","result":{"kind":"applied","generation":4}}"#,
        r#"{"status":"failed","error":{"code":"save_failed","message":"disk full"},"effect":"applied_not_saved"}"#,
        r#"{"status":"cancelled","reason":"superseded"}"#,
    ] {
        let bytes = body(&format!(
            r#"{{"type":"completed","key":{{"scope":{{"boot_id":"b","client_id":"c"}},"request_id":"r"}},"outcome":{outcome}}}"#
        ));
        let validated = decode(&bytes).unwrap();
        assert!(matches!(validated.message(), Message::Completed { .. }));
        assert_eq!(
            decode(&encode(&validated).unwrap()[4..]).unwrap(),
            validated
        );
    }
    assert!(decode(&body(r#"{"type":"completed","key":{"scope":{"boot_id":"b","client_id":"c"},"request_id":"r"},"outcome":{"status":"unknown"}}"#)).is_err());
}

#[test]
fn durability_unknown_preserves_whether_playback_was_applied() {
    for (effect, expected) in [
        (
            "applied_durability_unknown",
            FailureEffect::AppliedDurabilityUnknown,
        ),
        ("unchanged", FailureEffect::Unchanged),
    ] {
        let bytes = body(&format!(
            r#"{{"type":"completed","key":{{"scope":{{"boot_id":"b","client_id":"c"}},"request_id":"r"}},"outcome":{{"status":"failed","error":{{"code":"durability_unknown","message":"directory fsync failed"}},"effect":"{effect}"}}}}"#
        ));
        let decoded = decode(&bytes).unwrap();
        assert!(matches!(
            decoded.message(),
            Message::Completed {
                outcome: TerminalOutcome::Failed {
                    error: ProtocolError {
                        code: ErrorCode::DurabilityUnknown,
                        ..
                    },
                    effect,
                },
                ..
            } if *effect == expected
        ));
        assert_eq!(&encode(&decoded).unwrap()[4..], bytes);
    }
}

#[test]
fn reconnect_can_read_status_and_old_result_without_new_lease() {
    for operation in [
        r#"{"op":"status"}"#,
        r#"{"op":"resync"}"#,
        r#"{"op":"result","target":{"scope":{"boot_id":"old","client_id":"expired"},"request_id":"r"}}"#,
    ] {
        assert!(
            decode(&body(&format!(
                r#"{{"type":"request","id":"lookup","scope":null,"operation":{operation}}}"#
            )))
            .is_ok()
        );
    }
}

#[test]
fn continuity_requires_matching_boot_and_previous_revision() {
    let cursor = StateCursor {
        boot_id: BootId::new("b").unwrap(),
        revision: Revision(5),
    };
    let next = StateCursor {
        boot_id: BootId::new("b").unwrap(),
        revision: Revision(6),
    };
    assert!(next.follows(&cursor));
    assert!(!cursor.follows(&cursor));
    assert!(
        !StateCursor {
            boot_id: BootId::new("other").unwrap(),
            revision: Revision(6)
        }
        .follows(&cursor)
    );
    assert!(
        !StateCursor {
            boot_id: BootId::new("b").unwrap(),
            revision: Revision(7)
        }
        .follows(&cursor)
    );
}

#[test]
fn snapshot_preserves_saved_displayed_state_and_unsaved_stop_separately() {
    let bytes = body(
        r#"{"type":"reply","id":"status","result":{"kind":"status","snapshot":{"cursor":{"boot_id":"b","revision":4},"config_generation":2,"outputs":[{"output_id":"DP-1","connected":true,"saved":{"target":{"kind":"span","outputs":["DP-1","DP-2"]},"wallpaper":{"source":{"kind":"path","path":"/saved"},"properties":[]}},"displayed":null,"saved_intent":"playing","current_intent":"stopped","request_generation":5,"error":{"code":"save_failed","message":"read only"}}],"sessions":[]}}}"#,
    );
    let validated = decode(&bytes).unwrap();
    let Message::Reply {
        result: QueryResult::Status { snapshot },
        ..
    } = validated.message()
    else {
        panic!("expected status")
    };
    assert!(matches!(
        snapshot.outputs[0].saved.as_ref().unwrap().target,
        SelectionTarget::Span { .. }
    ));
    assert!(snapshot.outputs[0].displayed.is_none());
    assert_eq!(snapshot.outputs[0].saved_intent, PlaybackIntent::Playing);
    assert_eq!(snapshot.outputs[0].current_intent, PlaybackIntent::Stopped);
    assert_eq!(
        decode(&encode(&validated).unwrap()[4..]).unwrap(),
        validated
    );
}

#[test]
fn notification_gap_is_rejected_and_lease_carries_boot_relative_expiry() {
    let changed = r#"{"type":"state_changed","previous":{"boot_id":"b","revision":3},"snapshot":{"cursor":{"boot_id":"b","revision":4},"config_generation":1,"outputs":[],"sessions":[]}}"#;
    assert!(decode(&body(changed)).is_ok());
    assert!(decode(&body(&changed.replace("\"revision\":4", "\"revision\":5"))).is_err());
    let lease = decode(&body(r#"{"type":"reply","id":"hello","result":{"kind":"client","lease":{"scope":{"boot_id":"b","client_id":"c"},"expires_at":600100},"server_time":100}}"#)).unwrap();
    assert!(matches!(
        lease.message(),
        Message::Reply {
            result: QueryResult::Client {
                lease: ClientLease {
                    expires_at: BootTimeMs(600100),
                    ..
                },
                server_time: BootTimeMs(100)
            },
            ..
        }
    ));
}

#[test]
fn omitted_success_details_preserve_terminal_success_on_wire() {
    let bytes = body(
        r#"{"type":"completed","key":{"scope":{"boot_id":"b","client_id":"c"},"request_id":"r"},"outcome":{"status":"success","result":{"kind":"details_omitted"}}}"#,
    );
    let decoded = decode(&bytes).unwrap();
    assert!(matches!(
        decoded.message(),
        Message::Completed {
            outcome: TerminalOutcome::Success { .. },
            ..
        }
    ));
    let encoded = encode(&decoded).unwrap();
    assert_eq!(&encoded[4..], bytes);
    assert_eq!(decode(&encoded[4..]).unwrap(), decoded);
}
