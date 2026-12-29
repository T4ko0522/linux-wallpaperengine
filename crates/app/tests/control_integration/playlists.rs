use super::*;

fn playlist(f: &Fixture, unit: &str) -> (Operation, Vec<std::path::PathBuf>) {
    let items: Vec<_> = ["first", "second", "third"]
        .map(|s| f.temp.0.join(s))
        .into();
    for path in &items {
        std::fs::create_dir(path).unwrap();
    }
    let catalog = f.temp.0.join("catalog.json");
    std::fs::write(
        &catalog,
        serde_json::to_vec(&serde_json::json!({
            "steamuser": {"general": {"playlists": [{"name": "timer", "items": items,
                "settings": {"delay": 1, "timeunit": unit}}]}}
        }))
        .unwrap(),
    )
    .unwrap();
    let Operation::Select {
        target,
        mut wallpaper,
    } = select()
    else {
        unreachable!()
    };
    wallpaper.source = WallpaperSource::Playlist {
        name: PlaylistName::new("timer").unwrap(),
        catalog_path: FilePath::new(catalog.to_str().unwrap()).unwrap(),
        initial_project: None,
    };
    (Operation::Select { target, wallpaper }, items)
}

fn prepared_project(f: &mut Fixture) -> (NativeId, Wallpaper) {
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    });
    let mut n = f.native.lock().unwrap();
    let index = n
        .commands
        .iter()
        .position(|c| matches!(c, BackendCommand::Prepare { .. }))
        .unwrap();
    let BackendCommand::Prepare {
        session, wallpaper, ..
    } = n.commands.remove(index)
    else {
        unreachable!()
    };
    (session, *wallpaper)
}

#[test]
fn timer_resolves_each_item_without_replacing_the_saved_playlist() {
    let clock = FixtureClock::manual();
    let mut f = Fixture::with_clock(None, None, clock.clone());
    let (selection, items) = playlist(&f, "seconds");
    let Operation::Select {
        wallpaper: requested,
        ..
    } = &selection
    else {
        unreachable!()
    };
    let requested = requested.clone();
    let key = f.submit("playlist", selection);
    let (first, concrete) = prepared_project(&mut f);
    assert_eq!(
        concrete.source,
        WallpaperSource::Path {
            path: FilePath::new(items[0].to_str().unwrap()).unwrap()
        }
    );
    f.finish(first);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    let saved = f.store.read().unwrap();
    assert_eq!(saved.assignments[&output()].wallpaper, requested);
    assert_eq!(
        f.snapshot().outputs[0]
            .displayed
            .as_ref()
            .unwrap()
            .wallpaper
            .source,
        concrete.source
    );
    clock.advance(999);
    for _ in 0..10 {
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
    clock.advance(1);
    let (second, concrete) = prepared_project(&mut f);
    assert_eq!(
        concrete.source,
        WallpaperSource::Path {
            path: FilePath::new(items[1].to_str().unwrap()).unwrap()
        }
    );
    assert_eq!(f.store.read().unwrap(), saved);
    assert_eq!(
        f.snapshot().outputs[0]
            .displayed
            .as_ref()
            .unwrap()
            .wallpaper
            .source,
        WallpaperSource::Path {
            path: FilePath::new(items[0].to_str().unwrap()).unwrap()
        }
    );
    f.finish(second);
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop { session } if *session == first))
    });
    assert_eq!(
        f.snapshot().outputs[0]
            .displayed
            .as_ref()
            .unwrap()
            .wallpaper
            .source,
        concrete.source
    );
    f.event(BackendEvent::Released { session: first });
    for _ in 0..10 {
        f.server.tick().unwrap();
    }
    assert_eq!(f.store.read().unwrap(), saved);
}

#[test]
fn minute_and_hour_timers_do_not_advance_at_the_seconds_boundary() {
    for (unit, milliseconds) in [("minutes", 60_000), ("hours", 3_600_000)] {
        let clock = FixtureClock::manual();
        let mut f = Fixture::with_clock(None, None, clock.clone());
        let (selection, items) = playlist(&f, unit);
        let key = f.submit("playlist", selection);
        let (first, _) = prepared_project(&mut f);
        f.finish(first);
        assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
        clock.advance(milliseconds - 1);
        for _ in 0..10 {
            f.server.tick().unwrap();
        }
        assert!(
            !f.native
                .lock()
                .unwrap()
                .commands
                .iter()
                .any(|c| matches!(c, BackendCommand::Prepare { .. })),
            "{unit}"
        );
        clock.advance(1);
        let (_, next) = prepared_project(&mut f);
        assert_eq!(
            next.source,
            WallpaperSource::Path {
                path: FilePath::new(items[1].to_str().unwrap()).unwrap()
            }
        );
    }
}

#[test]
fn failed_item_preserves_saved_selection_and_old_session_then_advances_to_the_following_item() {
    let clock = FixtureClock::manual();
    let mut f = Fixture::with_clock(None, None, clock.clone());
    let (selection, items) = playlist(&f, "seconds");
    let key = f.submit("playlist", selection);
    let (first, _) = prepared_project(&mut f);
    f.finish(first);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    let saved = f.store.read().unwrap();
    clock.advance(1000);
    let (second, _) = prepared_project(&mut f);
    f.event(BackendEvent::Failed {
        session: second,
        reason: "test render failure".into(),
    });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop { session } if *session == second))
    });
    f.event(BackendEvent::Released { session: second });
    for _ in 0..10 {
        f.server.tick().unwrap();
    }
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop { session } if *session == first))
    );
    assert_eq!(f.store.read().unwrap(), saved);
    assert_eq!(
        f.snapshot().outputs[0]
            .displayed
            .as_ref()
            .unwrap()
            .wallpaper
            .source,
        WallpaperSource::Path {
            path: FilePath::new(items[0].to_str().unwrap()).unwrap()
        }
    );
    clock.advance(1000);
    let (_, next) = prepared_project(&mut f);
    assert_eq!(
        next.source,
        WallpaperSource::Path {
            path: FilePath::new(items[2].to_str().unwrap()).unwrap()
        }
    );
}

#[test]
fn stopping_a_playlist_disarms_its_timer_and_resume_starts_from_its_initial_item() {
    let clock = FixtureClock::manual();
    let mut f = Fixture::with_clock(None, None, clock.clone());
    let (selection, items) = playlist(&f, "seconds");
    let key = f.submit("playlist", selection);
    let (first, _) = prepared_project(&mut f);
    f.finish(first);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    let stopped = f.submit("stop", stop());
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop { session } if *session == first))
    });
    f.event(BackendEvent::Released { session: first });
    assert!(matches!(
        f.terminal(&stopped),
        TerminalOutcome::Success { .. }
    ));
    clock.advance(10_000);
    for _ in 0..10 {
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
    f.submit(
        "resume",
        Operation::Resume {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
        },
    );
    let (_, next) = prepared_project(&mut f);
    assert_eq!(
        next.source,
        WallpaperSource::Path {
            path: FilePath::new(items[0].to_str().unwrap()).unwrap()
        }
    );
}

#[test]
fn an_invalid_catalog_fails_without_replacing_the_displayed_wallpaper() {
    let mut f = Fixture::new();
    let key = f.submit("plain", select());
    let first = f.prepared();
    f.finish(first);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    let saved = f.store.read().unwrap();
    let (selection, _) = playlist(&f, "seconds");
    std::fs::write(f.temp.0.join("catalog.json"), "{").unwrap();
    let key = f.submit("invalid-playlist", selection);
    assert!(matches!(
        f.terminal(&key),
        TerminalOutcome::Failed {
            error: ProtocolError {
                code: ErrorCode::LoadFailed,
                ..
            },
            effect: FailureEffect::Unchanged
        }
    ));
    assert_eq!(f.store.read().unwrap().assignments, saved.assignments);
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop { session } if *session == first))
    );
}

#[test]
fn a_new_selection_invalidates_an_automatic_item_before_it_can_apply() {
    let clock = FixtureClock::manual();
    let mut f = Fixture::with_clock(None, None, clock.clone());
    let (selection, _) = playlist(&f, "seconds");
    let key = f.submit("playlist", selection);
    let (first, _) = prepared_project(&mut f);
    f.finish(first);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    clock.advance(1000);
    let (second, _) = prepared_project(&mut f);
    let explicit = f.submit("plain", select());
    f.event(BackendEvent::Ready { session: second });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop { session } if *session == second))
    });
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Present { session } if *session == second))
    );
    f.event(BackendEvent::Released { session: second });
    let (third, wallpaper) = prepared_project(&mut f);
    assert_eq!(
        wallpaper.source,
        WallpaperSource::Path {
            path: FilePath::new("/fixture").unwrap()
        }
    );
    f.finish(third);
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop { session } if *session == first))
    });
    f.event(BackendEvent::Released { session: first });
    assert!(matches!(
        f.terminal(&explicit),
        TerminalOutcome::Success { .. }
    ));
    clock.advance(10_000);
    for _ in 0..10 {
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
}

#[test]
fn reconnect_reloads_the_playlist_from_the_initial_item() {
    let clock = FixtureClock::manual();
    let mut f = Fixture::with_clock(None, None, clock.clone());
    let (selection, items) = playlist(&f, "seconds");
    let key = f.submit("playlist", selection);
    let (first, _) = prepared_project(&mut f);
    f.finish(first);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    clock.advance(1000);
    let (second, _) = prepared_project(&mut f);
    f.finish(second);
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop { session } if *session == first))
    });
    f.event(BackendEvent::Released { session: first });
    for _ in 0..10 {
        f.server.tick().unwrap();
    }
    f.server.notify_outputs_lost();
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Stop { session } if *session == second))
    });
    f.event(BackendEvent::Released { session: second });
    f.server.notify_outputs_reconnected();
    let (_, wallpaper) = prepared_project(&mut f);
    assert_eq!(
        wallpaper.source,
        WallpaperSource::Path {
            path: FilePath::new(items[0].to_str().unwrap()).unwrap()
        }
    );
}

#[test]
fn a_saved_playlist_is_resolved_when_the_execution_starts() {
    let source = Fixture::new();
    let (selection, items) = playlist(&source, "seconds");
    let Operation::Select { wallpaper, .. } = selection else {
        unreachable!()
    };
    let mut restored = Fixture::with_initial(Some(wallpaper.clone()));
    let (_, concrete) = prepared_project(&mut restored);
    assert_eq!(
        concrete.source,
        WallpaperSource::Path {
            path: FilePath::new(items[0].to_str().unwrap()).unwrap()
        }
    );
    assert_eq!(
        restored.store.read().unwrap().assignments[&output()].wallpaper,
        wallpaper
    );
}

#[test]
fn fullscreen_pause_preserves_playlist_remaining_time() {
    let clock = FixtureClock::manual();
    let mut f = Fixture::with_clock(None, None, clock.clone());
    let (selection, _) = playlist(&f, "seconds");
    let key = f.submit("playlist", selection);
    let (first, _) = prepared_project(&mut f);
    f.finish(first);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    clock.advance(400);
    f.event(BackendEvent::PauseChanged {
        fullscreen: true,
        low_vram: false,
    });
    f.until(|native| {
        native.commands.iter().any(|command|
        matches!(command, BackendCommand::Pause { session, paused: true } if *session == first))
    });
    clock.advance(5000);
    for _ in 0..10 {
        f.server.tick().unwrap();
    }
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|command| matches!(command, BackendCommand::Prepare { .. }))
    );
    f.event(BackendEvent::PauseChanged {
        fullscreen: false,
        low_vram: false,
    });
    f.server.tick().unwrap();
    clock.advance(599);
    for _ in 0..10 {
        f.server.tick().unwrap();
    }
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|command| matches!(command, BackendCommand::Prepare { .. }))
    );
    clock.advance(1);
    let (next, _) = prepared_project(&mut f);
    assert_ne!(first, next);
}

fn update_on_pause_playlist(f: &Fixture) -> Operation {
    let (selection, _) = playlist(f, "seconds");
    let Operation::Select { wallpaper, .. } = &selection else {
        unreachable!()
    };
    let WallpaperSource::Playlist { catalog_path, .. } = &wallpaper.source else {
        unreachable!()
    };
    let mut catalog: serde_json::Value =
        serde_json::from_slice(&std::fs::read(catalog_path.as_str()).unwrap()).unwrap();
    catalog["steamuser"]["general"]["playlists"][0]["settings"]["updateonpause"] = true.into();
    std::fs::write(catalog_path.as_str(), serde_json::to_vec(&catalog).unwrap()).unwrap();
    selection
}

#[test]
fn low_vram_freezes_update_on_pause_playlist_until_only_fullscreen_remains() {
    let clock = FixtureClock::manual();
    let mut f = Fixture::with_clock(None, None, clock.clone());
    let selection = update_on_pause_playlist(&f);
    let key = f.submit("playlist", selection);
    let (first, _) = prepared_project(&mut f);
    f.finish(first);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));

    clock.advance(400);
    for (fullscreen, low_vram) in [(false, true), (true, true), (true, false)] {
        f.event(BackendEvent::PauseChanged {
            fullscreen,
            low_vram,
        });
        f.server.tick().unwrap();
        clock.advance(if low_vram { 5000 } else { 599 });
        f.server.tick().unwrap();
        let sessions = f.snapshot().sessions;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].lifecycle, Lifecycle::Paused);
        if low_vram {
            // The next tick must account for this time under the old pause reasons.
            clock.advance(1000);
        }
    }
    clock.advance(1);
    let (next, _) = prepared_project(&mut f);
    assert_ne!(first, next);
}

#[test]
fn fullscreen_pause_keeps_update_on_pause_playlist_timers_running() {
    let clock = FixtureClock::manual();
    let mut f = Fixture::with_clock(None, None, clock.clone());
    let selection = update_on_pause_playlist(&f);
    let key = f.submit("playlist", selection);
    let (first, _) = prepared_project(&mut f);
    f.finish(first);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    f.event(BackendEvent::PauseChanged {
        fullscreen: true,
        low_vram: false,
    });
    f.until(|native| {
        native.commands.iter().any(|command|
        matches!(command, BackendCommand::Pause { session, paused: true } if *session == first))
    });
    clock.advance(1000);
    let (next, _) = prepared_project(&mut f);
    assert_ne!(first, next);
}

#[test]
fn playlist_restores_each_projects_saved_properties_on_initial_load_and_advance() {
    let clock = FixtureClock::manual();
    let mut f = Fixture::with_clock(None, None, clock.clone());
    let (selection, items) = playlist(&f, "seconds");
    let changes: Vec<_> = ["1 0 0", "0 0 1"]
        .into_iter()
        .map(|value| RawProperty {
            name: PropertyName::new("tint").unwrap(),
            value: value.into(),
        })
        .collect();
    for (path, property) in items.iter().zip(&changes) {
        let wallpaper = Wallpaper::new(WallpaperSource::Path {
            path: FilePath::new(path.to_str().unwrap()).unwrap(),
        });
        f.store
            .save_properties(&wallpaper, std::slice::from_ref(property), &[])
            .unwrap();
    }
    let key = f.submit("playlist", selection);
    let (first, concrete) = prepared_project(&mut f);
    assert_eq!(concrete.raw_properties, vec![changes[0].clone()]);
    f.finish(first);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    let changed = RawProperty {
        name: changes[0].name.clone(),
        value: "0 1 0".into(),
    };
    let change = f.submit(
        "live-playlist-property",
        Operation::SetProperty {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
            property: changed.clone(),
        },
    );
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::SetProperty { request, .. } if request == &change))
    });
    f.event(BackendEvent::PropertyUpdated {
        request: change.clone(),
        result: Ok(()),
    });
    assert!(matches!(
        f.terminal(&change),
        TerminalOutcome::Success { .. }
    ));
    let mut first_project = Wallpaper::new(WallpaperSource::Path {
        path: FilePath::new(items[0].to_str().unwrap()).unwrap(),
    });
    f.store.restore_properties(&mut first_project).unwrap();
    assert_eq!(first_project.raw_properties, vec![changed]);
    clock.advance(1000);
    let (_, next) = prepared_project(&mut f);
    assert_eq!(next.raw_properties, vec![changes[1].clone()]);
}
