use super::*;
use wallpaperengine_runtime::settings::{Change, GeneralPatch};

fn paired() -> (Fixture, Fixture) {
    let first = Fixture::new();
    let second = Fixture::with_shared(None, Some(&first.temp.0.join("settings")));
    (first, second)
}

fn drive_for(f: &mut Fixture, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        f.server.tick().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn select_path(path: &str) -> Operation {
    let Operation::Select {
        target,
        mut wallpaper,
    } = select()
    else {
        unreachable!()
    };
    wallpaper.source = WallpaperSource::Path {
        path: FilePath::new(path).unwrap(),
    };
    Operation::Select { target, wallpaper }
}

fn displayed_path(snapshot: &Snapshot) -> Option<&str> {
    let a = snapshot.outputs.first()?.displayed.as_ref()?;
    match &a.wallpaper.source {
        WallpaperSource::Path { path } => Some(path.as_str()),
        _ => None,
    }
}

fn wait_displayed(f: &mut Fixture, path: &str) {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        if displayed_path(&f.snapshot()) == Some(path) {
            return;
        }
        assert!(
            Instant::now() < until,
            "displayed {path} did not become current"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn first_selection(f: &mut Fixture, path: &str) -> NativeId {
    let key = f.submit("first", select_path(path));
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    id
}

#[test]
fn two_desktops_follow_later_save_once_without_rewriting_shared_settings() {
    let (mut writer, mut follower) = paired();
    first_selection(&mut writer, "/one");
    let first_saved = writer.store.read().unwrap();
    let id = follower.prepared();
    follower.finish(id);
    wait_displayed(&mut follower, "/one");
    drive_for(&mut writer, Duration::from_millis(300));
    drive_for(&mut follower, Duration::from_millis(300));
    assert_eq!(writer.store.read().unwrap(), first_saved);
    assert!(
        !writer
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
}

#[test]
fn failed_follow_keeps_old_display_and_does_not_retry_same_generation() {
    let (mut writer, mut follower) = paired();
    let old_writer = first_selection(&mut writer, "/old");
    let old_follower = follower.prepared();
    follower.finish(old_follower);
    wait_displayed(&mut follower, "/old");
    let next = writer.submit("next", select_path("/new"));
    let new_writer = writer.prepared();
    writer.finish(new_writer);
    writer.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop {session} if *session == old_writer))
    });
    writer.event(BackendEvent::Released {
        session: old_writer,
    });
    assert!(matches!(
        writer.terminal(&next),
        TerminalOutcome::Success { .. }
    ));
    let saved = writer.store.read().unwrap();
    let failed = follower.prepared();
    follower.event(BackendEvent::Failed {
        session: failed,
        reason: "test render failure".into(),
    });
    follower.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop {session} if *session == failed))
    });
    follower.event(BackendEvent::Released { session: failed });
    drive_for(&mut follower, Duration::from_millis(350));
    assert_eq!(displayed_path(&follower.snapshot()), Some("/old"));
    assert_eq!(writer.store.read().unwrap(), saved);
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop {session} if *session == old_follower))
    );
}

#[test]
fn unrelated_settings_and_other_output_do_not_reapply() {
    let (mut writer, mut follower) = paired();
    first_selection(&mut writer, "/keep");
    let id = follower.prepared();
    follower.finish(id);
    wait_displayed(&mut follower, "/keep");
    writer
        .store
        .update_general(GeneralPatch {
            autostart: Some(true),
            ..Default::default()
        })
        .unwrap();
    let Operation::Select { wallpaper, .. } = select_path("/other") else {
        unreachable!()
    };
    let token = writer
        .store
        .accept(Change::Switch {
            target: SelectionTarget::Independent {
                outputs: vec![OutputId::new("other").unwrap()],
            },
            wallpaper: Box::new(wallpaper),
        })
        .unwrap();
    let saved = writer.store.persist(&token).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if follower.snapshot().config_generation == saved.generation {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    drive_for(&mut follower, Duration::from_millis(250));
    assert_eq!(displayed_path(&follower.snapshot()), Some("/keep"));
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(
                c,
                BackendCommand::Prepare { .. } | BackendCommand::Stop { .. }
            ))
    );
}

#[test]
fn external_stop_interrupts_an_unresponsive_local_prepare() {
    let (mut writer, mut follower) = paired();
    let pending = follower.submit("loading", select_path("/loading"));
    let id = follower.prepared();
    let stop = writer.submit("external-stop", super::stop());
    assert!(matches!(
        writer.terminal(&stop),
        TerminalOutcome::Success { .. }
    ));
    follower.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop {session} if *session == id))
    });
    follower.event(BackendEvent::Released { session: id });
    assert!(matches!(
        follower.terminal(&pending),
        TerminalOutcome::Cancelled { .. }
    ));
    assert_eq!(
        follower.snapshot().outputs[0].saved_intent,
        PlaybackIntent::Stopped
    );
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Present {session} if *session == id))
    );
}

#[test]
fn oversized_watched_snapshot_makes_status_and_resync_unavailable() {
    let (writer, mut follower) = paired();
    let Operation::Select { target, .. } = select() else {
        unreachable!()
    };
    let token = writer
        .store
        .accept(Change::Switch {
            target,
            wallpaper: Box::new(wallpaper_with_text(600 * 1024)),
        })
        .unwrap();
    let saved = writer.store.persist(&token).unwrap();
    for op in [Operation::Status {}, Operation::Resync {}] {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let reply = follower.exchange(op.clone(), None);
            if matches!(
                reply,
                Message::Rejected {
                    error: ProtocolError {
                        code: ErrorCode::CapacityExceeded,
                        ..
                    },
                    ..
                }
            ) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "oversized settings did not invalidate state: {reply:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    assert_eq!(writer.store.read().unwrap(), saved);
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
}

#[test]
fn blocked_watch_read_does_not_block_backend_tick() {
    use std::os::fd::AsRawFd;
    let mut f = Fixture::new();
    let lock = std::fs::File::open(f.temp.0.join("settings/settings.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    // Allow the polling deadline to elapse and the worker to block in flock.
    drive_for(&mut f, Duration::from_millis(160));
    let before = f.native.lock().unwrap().ticks;
    let now = Instant::now();
    for _ in 0..100 {
        f.server.tick().unwrap();
    }
    assert!(now.elapsed() < Duration::from_millis(100));
    assert!(f.native.lock().unwrap().ticks >= before + 100);
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
}

#[test]
fn retry_save_for_an_older_request_cannot_save_or_disrupt_newer_work() {
    let mut f = Fixture::new();
    let old = f.submit("old", select_path("/old"));
    let old_id = f.prepared();
    f.event(BackendEvent::Ready { session: old_id });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Present {session} if *session==old_id))
    });
    std::fs::create_dir(f.temp.0.join("settings/settings.pending")).unwrap();
    f.event(BackendEvent::Presented { session: old_id });
    assert!(matches!(
        f.terminal(&old),
        TerminalOutcome::Failed {
            effect: FailureEffect::AppliedNotSaved,
            ..
        }
    ));
    std::fs::remove_dir(f.temp.0.join("settings/settings.pending")).unwrap();
    let next = f.submit("new", select_path("/new"));
    let next_id = f.prepared();
    let before = f.store.read().unwrap();
    let stale = f.exchange(
        Operation::RetrySave {
            target: old,
            generation: RequestGeneration(1),
        },
        Some(f.scope.clone()),
    );
    if let Message::Accepted { key } = stale {
        assert!(matches!(f.terminal(&key), TerminalOutcome::Failed { .. }));
    } else {
        assert!(matches!(stale, Message::Rejected { .. }));
    }
    assert_eq!(f.store.read().unwrap(), before);
    f.finish(next_id);
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop {session} if *session == old_id))
    });
    f.event(BackendEvent::Released { session: old_id });
    assert!(matches!(f.terminal(&next), TerminalOutcome::Success { .. }));
    assert_eq!(displayed_path(&f.snapshot()), Some("/new"));
}

#[test]
fn watch_read_failure_invalidates_state_until_a_successful_reread() {
    let mut f = Fixture::with_clock(None, None, FixtureClock::manual());
    let _ = first_selection(&mut f, "/visible");
    let previous = f.store.read().unwrap();
    let path = f.temp.0.join("settings/state.json");
    let original = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"invalid settings").unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        // An earlier read can still be in flight; advance only the test clock
        // until the next completed read observes the file state.
        f.clock.advance(100);
        let result = f.exchange(Operation::Status {}, None);
        if matches!(result, Message::Rejected { .. }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "old snapshot was returned while the settings could not be read"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(
        f.exchange(Operation::Resync {}, None),
        Message::Rejected { .. }
    ));
    std::fs::write(&path, original).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        // An earlier read can still be in flight; advance only the test clock
        // until the next completed read observes the file state.
        f.clock.advance(100);
        let result = f.exchange(Operation::Resync {}, None);
        if let Message::Reply {
            result: QueryResult::Resynced { snapshot },
            ..
        } = result
        {
            assert_eq!(snapshot.config_generation, previous.generation);
            assert_eq!(displayed_path(&snapshot), Some("/visible"));
            break;
        }
        assert!(Instant::now() < deadline, "read error did not recover");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn retry_save_rejects_an_external_newer_request_even_before_it_is_saved() {
    let (mut f, other) = paired();
    let old = f.submit("old", select_path("/old"));
    let id = f.prepared();
    f.event(BackendEvent::Ready { session: id });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Present {session} if *session == id))
    });
    std::fs::create_dir(f.temp.0.join("settings/settings.pending")).unwrap();
    f.event(BackendEvent::Presented { session: id });
    assert!(matches!(
        f.terminal(&old),
        TerminalOutcome::Failed {
            effect: FailureEffect::AppliedNotSaved,
            ..
        }
    ));
    std::fs::remove_dir(f.temp.0.join("settings/settings.pending")).unwrap();
    let _external = other
        .store
        .accept(Change::Stop {
            outputs: vec![output()],
        })
        .unwrap();
    let before = f.store.read().unwrap();
    let response = f.exchange(
        Operation::RetrySave {
            target: old,
            generation: RequestGeneration(1),
        },
        Some(f.scope.clone()),
    );
    if let Message::Accepted { key } = response {
        assert!(matches!(f.terminal(&key), TerminalOutcome::Failed { .. }));
    } else {
        assert!(matches!(response, Message::Rejected { .. }));
    }
    assert_eq!(f.store.read().unwrap(), before);
    assert_eq!(displayed_path(&f.snapshot()), Some("/old"));
    assert!(!f.native.lock().unwrap().commands.iter().any(|c| matches!(
        c,
        BackendCommand::Prepare { .. } | BackendCommand::Stop { .. }
    )));
}

#[test]
fn older_saved_snapshot_does_not_supersede_newer_local_reservation() {
    let (mut writer, mut follower) = paired();
    first_selection(&mut writer, "/old-saved");
    let old_snapshot = writer.store.read().unwrap();
    // The follower has not ticked since the other desktop saved. Its new
    // request is reserved before its next settings poll completes.
    let local = follower.submit("new-local", select_path("/new-local"));
    let native = follower.prepared();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if follower.snapshot().config_generation == old_snapshot.generation {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "follower did not observe older saved snapshot"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    drive_for(&mut follower, Duration::from_millis(200));
    assert_eq!(follower.result(&local), ResultState::Pending {});
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop {session} if *session==native))
    );
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
    follower.finish(native);
    assert!(matches!(
        follower.terminal(&local),
        TerminalOutcome::Success { .. }
    ));
    assert_eq!(displayed_path(&follower.snapshot()), Some("/new-local"));
}

#[test]
fn unrelated_update_during_explicit_retry_does_not_restart_it() {
    let (mut writer, mut follower) = paired();
    first_selection(&mut writer, "/retry-target");
    let failed = follower.prepared();
    follower.event(BackendEvent::Failed {
        session: failed,
        reason: "test render failure".into(),
    });
    follower.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop {session} if *session==failed))
    });
    follower.event(BackendEvent::Released { session: failed });
    follower
        .native
        .lock()
        .unwrap()
        .commands
        .retain(|c| !matches!(c, BackendCommand::Stop {session} if *session == failed));
    let retry = follower.submit(
        "retry-latest",
        Operation::Retry {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
        },
    );
    // Prepare proves that the worker's explicit latest-read was processed.
    let native = follower.prepared();
    let update = writer
        .store
        .update_general(GeneralPatch {
            autostart: Some(true),
            ..Default::default()
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if follower.snapshot().config_generation == update.generation {
            break;
        }
        assert!(Instant::now() < deadline, "general update was not observed");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(follower.result(&retry), ResultState::Pending {});
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(
                c,
                BackendCommand::Prepare { .. } | BackendCommand::Stop { .. }
            ))
    );
    follower.finish(native);
    assert!(matches!(
        follower.terminal(&retry),
        TerminalOutcome::Success { .. }
    ));
    assert_eq!(displayed_path(&follower.snapshot()), Some("/retry-target"));
}

#[test]
fn repeated_reconnect_during_blocked_read_only_prepares_once() {
    use std::os::fd::AsRawFd;
    let mut f = Fixture::new();
    let id = first_selection(&mut f, "/reconnect");
    f.server.notify_outputs_lost();
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==id))
    });
    f.event(BackendEvent::Released { session: id });
    // Status reports the disconnection only after the loss event has been handled.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if !f.snapshot().outputs[0].connected {
            break;
        }
        assert!(Instant::now() < deadline);
    }
    let lock = std::fs::File::open(f.temp.0.join("settings/settings.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    f.server.notify_outputs_reconnected();
    f.server.tick().unwrap();
    f.server.notify_outputs_lost();
    f.server.tick().unwrap();
    f.server.notify_outputs_reconnected();
    for _ in 0..100 {
        f.server.tick().unwrap();
    }
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    let fresh = f.prepared();
    // Permit pending reads and repeated polls to settle while the new session
    // deliberately remains unready; neither a second prepare nor a stop is valid.
    drive_for(&mut f, Duration::from_millis(350));
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. })
                || matches!(c,BackendCommand::Stop{session} if *session==fresh))
    );
    f.finish(fresh);
    wait_displayed(&mut f, "/reconnect");
}

#[test]
fn older_external_stop_observed_during_newer_fade_does_not_block_reconnect() {
    let writer = Fixture::new();
    let mut follower = Fixture::with_clock(
        None,
        Some(&writer.temp.0.join("settings")),
        FixtureClock::manual(),
    );
    let stop = writer
        .store
        .accept(Change::Stop {
            outputs: vec![output()],
        })
        .unwrap();
    let stopped = writer.store.persist(&stop).unwrap();
    let local = follower.submit("newer-playing", select_path("/after-stop"));
    let native = follower.prepared();
    assert!(
        follower.snapshot().config_generation < stopped.generation,
        "test setup: old Stop was observed before the fade began"
    );
    follower.event(BackendEvent::Ready { session: native });
    // Pause is the backend acknowledgment of the start of the fade.
    follower.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Pause{session,..} if *session==native))
    });
    assert!(
        follower.snapshot().config_generation < stopped.generation,
        "test setup: old Stop was observed before fade start"
    );
    // Start the watch only after the backend has entered the fade.
    follower.clock.advance(100);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if follower.snapshot().config_generation == stopped.generation {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "older external Stop was not observed"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(follower.result(&local), ResultState::Pending {});
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==native))
    );
    follower.clock.advance(200);
    follower.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Present{session} if *session==native))
    });
    follower.event(BackendEvent::Presented { session: native });
    assert!(matches!(
        follower.terminal(&local),
        TerminalOutcome::Success { .. }
    ));
    assert_eq!(displayed_path(&follower.snapshot()), Some("/after-stop"));
    follower.server.notify_outputs_lost();
    follower.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==native))
    });
    follower.event(BackendEvent::Released { session: native });
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if !follower.snapshot().outputs[0].connected {
            break;
        }
        assert!(Instant::now() < deadline);
    }
    follower.server.notify_outputs_reconnected();
    let reconnected = follower.prepared();
    follower.finish(reconnected);
    wait_displayed(&mut follower, "/after-stop");
}

#[test]
fn pending_external_follow_survives_unrelated_update_during_retry() {
    let (mut writer, mut follower) = paired();
    first_selection(&mut writer, "/retry-old");
    let failed = follower.prepared();
    follower.event(BackendEvent::Failed {
        session: failed,
        reason: "test render failure".into(),
    });
    follower.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==failed))
    });
    follower.event(BackendEvent::Released { session: failed });
    let retry = follower.submit(
        "retry-while-new",
        Operation::Retry {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
        },
    );
    let retry_native = follower.prepared();
    let Operation::Select { target, wallpaper } = select_path("/external-new") else {
        unreachable!()
    };
    let external = writer
        .store
        .accept(Change::Switch {
            target,
            wallpaper: Box::new(wallpaper),
        })
        .unwrap();
    let new = writer.store.persist(&external).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if follower.snapshot().config_generation == new.generation {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "external target was not observed"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(follower.result(&retry), ResultState::Pending {});
    let latest = writer
        .store
        .update_general(GeneralPatch {
            autostart: Some(true),
            ..Default::default()
        })
        .unwrap();
    loop {
        if follower.snapshot().config_generation == latest.generation {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "unrelated update was not observed"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // Fail the in-progress retry; it cannot mask the newer saved target.
    follower.event(BackendEvent::Failed {
        reason: "test render failure".into(),
        session: retry_native,
    });
    follower.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==retry_native))
    });
    follower.event(BackendEvent::Released {
        session: retry_native,
    });
    assert!(matches!(
        follower.terminal(&retry),
        TerminalOutcome::Failed { .. }
    ));
    let follow = follower.prepared();
    follower.finish(follow);
    wait_displayed(&mut follower, "/external-new");
    assert_eq!(writer.store.read().unwrap(), latest);
}

#[test]
fn newly_saved_identical_target_retries_a_failed_follow_once() {
    let (mut writer, mut follower) = paired();
    first_selection(&mut writer, "/same");
    let failed = follower.prepared();
    follower.event(BackendEvent::Failed {
        session: failed,
        reason: "test render failure".into(),
    });
    follower.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==failed))
    });
    follower.event(BackendEvent::Released { session: failed });
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if follower.snapshot().outputs[0].error.is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "follow failure was not published"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    drive_for(&mut follower, Duration::from_millis(250));
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
    let Operation::Select { target, wallpaper } = select_path("/same") else {
        unreachable!()
    };
    let external = writer
        .store
        .accept(Change::Switch {
            target,
            wallpaper: Box::new(wallpaper),
        })
        .unwrap();
    let later = writer.store.persist(&external).unwrap();
    let new = follower.prepared();
    follower.finish(new);
    wait_displayed(&mut follower, "/same");
    drive_for(&mut follower, Duration::from_millis(250));
    assert_eq!(writer.store.read().unwrap(), later);
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
}

#[test]
fn accepted_local_reservation_fences_older_follow_ready_in_same_drain() {
    use std::os::fd::AsRawFd;
    let (mut writer, mut follower) = paired();
    first_selection(&mut writer, "/external-old");
    let external = follower.prepared();
    let lock = std::fs::File::open(writer.temp.0.join("settings/settings.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let local = follower.submit("local-newer", select_path("/local-newer"));
    follower.event(BackendEvent::Ready { session: external });
    follower.server.tick().unwrap();
    assert_eq!(follower.result(&local), ResultState::Pending {});
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    let deadline = Instant::now() + Duration::from_secs(3);
    let settings_path = writer.temp.0.join("settings/state.json");
    loop {
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
        if value["next_request"].as_u64() == Some(2) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "new local reservation was not persisted"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // Both worker jobs are FIFO, and the read-only check follows acceptance.
    // Leave the control loop idle to allow the replies to be queued together.
    std::thread::sleep(Duration::from_millis(100));
    follower.server.tick().unwrap();
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Pause{session,..} if *session==external)),
        "older external session began its fade after the later local reservation"
    );
    follower.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==external))
    });
    follower.event(BackendEvent::Released { session: external });
    let next = follower.prepared();
    follower.finish(next);
    assert!(matches!(
        follower.terminal(&local),
        TerminalOutcome::Success { .. }
    ));
    assert_eq!(displayed_path(&follower.snapshot()), Some("/local-newer"));
}

fn apply_shared_batch(f: &mut Fixture, session: NativeId, raw: &[RawProperty], typed: &[Property]) {
    let is_batch = |c: &BackendCommand| matches!(c, BackendCommand::SetProperties { .. });
    f.until(|n| n.commands.iter().any(is_batch));
    let batch = {
        let mut native = f.native.lock().unwrap();
        let index = native.commands.iter().position(is_batch).unwrap();
        native.commands.remove(index)
    };
    let BackendCommand::SetProperties {
        session: target,
        request,
        raw_properties,
        properties,
    } = batch
    else {
        unreachable!()
    };
    assert_eq!(target, session);
    assert_eq!(raw_properties, raw);
    assert_eq!(properties, typed);
    f.event(BackendEvent::PropertyUpdated {
        request,
        result: Ok(()),
    });
    f.server.tick().unwrap();
    let snapshot = f.snapshot();
    let displayed = &snapshot.outputs[0].displayed.as_ref().unwrap().wallpaper;
    assert_eq!(displayed.raw_properties, raw);
    assert_eq!(displayed.properties, typed);
}

#[test]
fn shared_property_sync_waits_for_an_in_flight_live_update() {
    let mut f = Fixture::new();
    let session = first_selection(&mut f, "/shared-project");
    let wallpaper = f.store.read().unwrap().assignments[&output()]
        .wallpaper
        .clone();
    let local = f.submit(
        "local",
        Operation::SetProperty {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
            property: RawProperty {
                name: PropertyName::new("clock").unwrap(),
                value: "false".into(),
            },
        },
    );
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::SetProperty { request, .. } if *request == local))
    });
    let shared = [RawProperty {
        name: PropertyName::new("particles").unwrap(),
        value: "false".into(),
    }];
    f.store.save_properties(&wallpaper, &shared, &[]).unwrap();
    // Hold the render receipt across multiple settings polls.
    drive_for(&mut f, Duration::from_millis(300));
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::SetProperties { .. }))
    );

    f.event(BackendEvent::PropertyUpdated {
        request: local.clone(),
        result: Err(ProtocolError {
            code: ErrorCode::InvalidArgument,
            message: "invalid local edit".into(),
        }),
    });
    assert!(matches!(f.terminal(&local), TerminalOutcome::Failed { .. }));
    apply_shared_batch(&mut f, session, &shared, &[]);
}

#[test]
fn shared_property_changes_update_other_display_without_restarting_wallpaper() {
    let mut writer = Fixture::new();
    let other_output = OutputId::new("other-screen").unwrap();
    let mut follower = Fixture::with_clock_output(
        None,
        Some(&writer.temp.0.join("settings")),
        FixtureClock::Realtime(Instant::now()),
        other_output.clone(),
    );
    let writer_session = first_selection(&mut writer, "/shared-project");
    let Operation::Select { wallpaper, .. } = select_path("/shared-project") else {
        unreachable!()
    };
    let selected = follower.submit(
        "select-other",
        Operation::Select {
            target: SelectionTarget::Independent {
                outputs: vec![other_output],
            },
            wallpaper,
        },
    );
    let follower_session = follower.prepared();
    follower.finish(follower_session);
    assert!(matches!(
        follower.terminal(&selected),
        TerminalOutcome::Success { .. }
    ));
    wait_displayed(&mut follower, "/shared-project");
    let property = RawProperty {
        name: PropertyName::new("tint").unwrap(),
        value: "1 0 0".into(),
    };
    let key = writer.submit(
        "property",
        Operation::SetProperty {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
            property: property.clone(),
        },
    );
    writer.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::SetProperty { request, .. } if request == &key))
    });
    writer.event(BackendEvent::PropertyUpdated {
        request: key.clone(),
        result: Ok(()),
    });
    assert!(matches!(
        writer.terminal(&key),
        TerminalOutcome::Success { .. }
    ));
    apply_shared_batch(
        &mut follower,
        follower_session,
        std::slice::from_ref(&property),
        &[],
    );
    let next_property = RawProperty {
        name: property.name.clone(),
        value: "0 0 1".into(),
    };
    let Operation::Select {
        target,
        mut wallpaper,
    } = select_path("/shared-project")
    else {
        unreachable!()
    };
    let typed = Property {
        name: PropertyName::new("enabled").unwrap(),
        value: PropertyValue::Bool { value: false },
    };
    wallpaper.raw_properties.push(next_property.clone());
    wallpaper.properties.push(typed.clone());
    let next = writer.submit(
        "apply-with-property",
        Operation::Select { target, wallpaper },
    );
    let replacement = writer.prepared();
    writer.finish(replacement);
    writer.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop { session } if *session == writer_session))
    });
    writer.event(BackendEvent::Released {
        session: writer_session,
    });
    assert!(matches!(
        writer.terminal(&next),
        TerminalOutcome::Success { .. }
    ));
    apply_shared_batch(&mut follower, follower_session, &[next_property], &[typed]);
    assert!(
        !follower
            .native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
}
