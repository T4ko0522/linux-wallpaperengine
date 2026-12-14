#[allow(dead_code)]
mod support;
use std::{
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};
use wallpaperengine_app::daemon::{Endpoint, Server, playback::Playback};
use wallpaperengine_protocol::{client::Client, *};
use wallpaperengine_runtime::settings::{Change, SettingsStore};

fn wallpaper() -> Wallpaper {
    let mut w = Wallpaper::new(WallpaperSource::Path {
        path: FilePath::new("/missing/scene").unwrap(),
    });
    w.assets_override = Some(FilePath::new("/missing/assets").unwrap());
    w.playback.layer = Layer::Background;
    w.playback.pause_on_fullscreen = false;
    w.playback.automute = false;
    w.playback.audio_processing = false;
    w.playback.mouse_enabled = false;
    w.playback.audio_enabled = false;
    w.presentation.scaling = Scaling::Stretch;
    w
}
fn output() -> OutputId {
    OutputId::new("nonexistent-cli-fixture").unwrap()
}
#[test]
fn playback_capability_accepts_one_to_sixty_fps_for_desktop_window_and_capture() {
    use wallpaperengine_app::daemon::playback::supported;
    assert_eq!(wallpaper().playback.fps.get(), 30);
    for (fps, expected) in [
        (1, true),
        (15, true),
        (24, true),
        (30, true),
        (60, true),
        (59, true),
        (61, false),
        (360, false),
    ] {
        let mut wallpaper = wallpaper();
        wallpaper.playback.fps = FrameRate::new(fps).unwrap();
        for operation in [
            Operation::Select {
                target: SelectionTarget::Independent {
                    outputs: vec![output()],
                },
                wallpaper: wallpaper.clone(),
            },
            Operation::Window {
                wallpaper: wallpaper.clone(),
                geometry: WindowGeometry {
                    position: None,
                    size: Dimensions {
                        width: 160.try_into().unwrap(),
                        height: 96.try_into().unwrap(),
                    },
                },
            },
            Operation::Screenshot {
                wallpaper,
                at_ms: Milliseconds(0),
                output_path: FilePath::new("/tmp/low-fps.png").unwrap(),
                size: Dimensions {
                    width: 160.try_into().unwrap(),
                    height: 96.try_into().unwrap(),
                },
            },
        ] {
            assert_eq!(
                supported(&operation),
                expected,
                "capability at {fps} FPS: {operation:?}"
            );
        }
    }
}

#[test]
fn invalid_desktop_fps_still_fails_during_cli_parsing() {
    use wallpaperengine_app::cli;
    for value in ["0", "2147483648", "-1"] {
        let error = cli::parse_args(["--fps", value, "--bg", "/missing/scene"]).unwrap_err();
        assert!(error.to_string().contains("fps"), "{error}");
    }
    for fps in [1, 15, 24, 30, 59, 60] {
        let value = fps.to_string();
        let cli::Command::Run(options) =
            cli::parse_args(["--fps", &value, "--bg", "/missing/scene"]).unwrap()
        else {
            panic!("{fps} FPS must parse as a playback option");
        };
        assert_eq!(options.playback.fps, fps);
    }
}

#[test]
fn window_accepts_a_playlist_while_capture_still_requires_one_project() {
    use wallpaperengine_app::daemon::playback::supported;
    let mut wallpaper = wallpaper();
    wallpaper.source = WallpaperSource::Playlist {
        name: PlaylistName::new("P").unwrap(),
        catalog_path: FilePath::new("/steam/config.json").unwrap(),
        initial_project: None,
    };
    let size = Dimensions {
        width: 160.try_into().unwrap(),
        height: 96.try_into().unwrap(),
    };
    assert!(supported(&Operation::Window {
        wallpaper: wallpaper.clone(),
        geometry: WindowGeometry {
            position: None,
            size
        },
    }));
    assert!(!supported(&Operation::Screenshot {
        wallpaper,
        at_ms: Milliseconds(0),
        output_path: FilePath::new("/tmp/playlist.png").unwrap(),
        size,
    }));
}
fn ticks(server: &mut Server<Playback>) {
    for _ in 0..5 {
        server.tick().unwrap();
    }
}
fn lease(server: &mut Server<Playback>, client: &mut Client) -> ClientScope {
    client
        .send(
            RequestId::new("lease").unwrap(),
            None,
            Operation::AcquireClient {},
        )
        .unwrap();
    ticks(server);
    let Message::Reply {
        result: QueryResult::Client { lease, .. },
        ..
    } = client.receive().unwrap()
    else {
        panic!()
    };
    lease.scope
}
fn status(server: &mut Server<Playback>, client: &mut Client) -> Snapshot {
    client
        .send(
            RequestId::new("status").unwrap(),
            None,
            Operation::Status {},
        )
        .unwrap();
    ticks(server);
    let Message::Reply {
        result: QueryResult::Status { snapshot },
        ..
    } = client.receive().unwrap()
    else {
        panic!()
    };
    snapshot
}
#[test]
fn query_only_keeps_saved_playing_dormant_and_stop_saves_without_rendering() {
    let temp = support::TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let dir = temp.0.join("settings");
    let store = SettingsStore::open(&dir).unwrap();
    let accepted = store
        .accept(Change::Switch {
            target: SelectionTarget::Independent {
                outputs: vec![output()],
            },
            wallpaper: Box::new(wallpaper()),
        })
        .unwrap();
    store.persist(&accepted).unwrap();
    let endpoint = Endpoint::new(&temp.0, "dormant").unwrap();
    let mut server =
        Server::with_execution_factory(&endpoint, || Playback::open(&dir, false)).unwrap();
    let mut client = Client::connect(endpoint.socket(), Duration::from_secs(1)).unwrap();
    let state = status(&mut server, &mut client);
    let scope = lease(&mut server, &mut client);
    assert_eq!(state.outputs.len(), 1);
    assert_eq!(state.outputs[0].saved_intent, PlaybackIntent::Playing);
    assert_eq!(state.outputs[0].current_intent, PlaybackIntent::Stopped);
    assert!(!state.outputs[0].connected);
    assert!(state.outputs[0].displayed.is_none() && state.sessions.is_empty());
    client
        .send(
            RequestId::new("stop").unwrap(),
            Some(scope),
            Operation::Stop {
                targets: Targets::Outputs {
                    outputs: vec![output()],
                },
            },
        )
        .unwrap();
    ticks(&mut server);
    assert!(matches!(
        client.receive().unwrap(),
        Message::Accepted { .. }
    ));
    let until = Instant::now() + Duration::from_secs(2);
    while store.read().unwrap().intents.get(&output())
        != Some(&wallpaperengine_runtime::settings::PlaybackIntent::Stopped)
    {
        server.tick().unwrap();
        assert!(Instant::now() < until, "Stop did not persist");
        std::thread::sleep(Duration::from_millis(2));
    }
    ticks(&mut server);
    assert!(matches!(
        client.receive().unwrap(),
        Message::Completed {
            outcome: TerminalOutcome::Success { .. },
            ..
        }
    ));
    let state = status(&mut server, &mut client);
    assert!(state.sessions.is_empty());
    assert_eq!(state.outputs[0].saved_intent, PlaybackIntent::Stopped);
}
#[test]
fn unsupported_select_is_rejected_before_settings_reservation() {
    let temp = support::TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let dir = temp.0.join("settings");
    let endpoint = Endpoint::new(&temp.0, "unsupported").unwrap();
    let mut server =
        Server::with_execution_factory(&endpoint, || Playback::open(&dir, false)).unwrap();
    let store = SettingsStore::open(&dir).unwrap();
    let before = store.read().unwrap();
    let mut client = Client::connect(endpoint.socket(), Duration::from_secs(1)).unwrap();
    let scope = lease(&mut server, &mut client);
    let mut unsupported = wallpaper();
    unsupported.playback = PlaybackOptions::default();
    client
        .send(
            RequestId::new("select").unwrap(),
            Some(scope),
            Operation::Select {
                target: SelectionTarget::Independent {
                    outputs: vec![output()],
                },
                wallpaper: unsupported,
            },
        )
        .unwrap();
    ticks(&mut server);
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
    assert_eq!(store.read().unwrap(), before);
}

#[test]
fn independent_outputs_admit_separate_requests_and_release_failed_loads() {
    let temp = support::TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let dir = temp.0.join("settings");
    let endpoint = Endpoint::new(&temp.0, "pin").unwrap();
    let mut server =
        Server::with_execution_factory(&endpoint, || Playback::open(&dir, false)).unwrap();
    let socket = std::os::unix::net::UnixStream::connect(endpoint.socket()).unwrap();
    let probe = socket.try_clone().unwrap();
    let mut client = Client::from_stream(socket, Duration::from_secs(1)).unwrap();
    let scope = lease(&mut server, &mut client);
    client
        .send(
            RequestId::new("stop").unwrap(),
            Some(scope.clone()),
            Operation::Stop {
                targets: Targets::Outputs {
                    outputs: vec![output()],
                },
            },
        )
        .unwrap();
    ticks(&mut server);
    assert!(matches!(
        client.receive().unwrap(),
        Message::Accepted { .. }
    ));
    fn complete(
        server: &mut Server<Playback>,
        client: &mut Client,
        probe: &std::os::unix::net::UnixStream,
    ) -> TerminalOutcome {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            ticks(server);
            use std::os::fd::AsRawFd;
            let mut descriptor = libc::pollfd {
                fd: probe.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // Poll only the private test socket; no reads or mutation of its frame stream.
            if unsafe { libc::poll(&mut descriptor, 1, 0) } == 0 {
                assert!(Instant::now() < until, "terminal timeout");
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            match client.receive() {
                Ok(Message::Completed { outcome, .. }) => return outcome,
                Err(Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                other => panic!("unexpected {other:?}"),
            }
            assert!(Instant::now() < until, "terminal timeout");
        }
    }
    assert!(matches!(
        complete(&mut server, &mut client, &probe),
        TerminalOutcome::Success { .. }
    ));
    let b = OutputId::new("nonexistent-cli-fixture-B").unwrap();
    client
        .send(
            RequestId::new("select-b").unwrap(),
            Some(scope.clone()),
            Operation::Select {
                target: SelectionTarget::Independent {
                    outputs: vec![b.clone()],
                },
                wallpaper: wallpaper(),
            },
        )
        .unwrap();
    ticks(&mut server);
    assert!(matches!(
        client.receive().unwrap(),
        Message::Accepted { .. }
    ));
    assert!(matches!(
        complete(&mut server, &mut client, &probe),
        TerminalOutcome::Failed {
            effect: FailureEffect::Unchanged,
            ..
        }
    ));
    let state = status(&mut server, &mut client);
    assert_eq!(state.outputs.len(), 2);
    assert!(state.outputs.iter().any(|output| output.output_id == b));
    assert!(state.outputs.iter().all(|output| !output.connected));
    assert!(state.sessions.is_empty());
    client
        .send(
            RequestId::new("select-c").unwrap(),
            Some(scope),
            Operation::Select {
                target: SelectionTarget::Independent {
                    outputs: vec![OutputId::new("nonexistent-cli-fixture-C").unwrap()],
                },
                wallpaper: wallpaper(),
            },
        )
        .unwrap();
    ticks(&mut server);
    assert!(matches!(
        client.receive().unwrap(),
        Message::Accepted { .. }
    ));
    assert!(matches!(
        complete(&mut server, &mut client, &probe),
        TerminalOutcome::Failed {
            effect: FailureEffect::Unchanged,
            ..
        }
    ));
}

#[test]
fn dormant_metadata_tracks_external_stop_without_an_assignment() {
    let temp = support::TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let dir = temp.0.join("settings");
    let endpoint = Endpoint::new(&temp.0, "metadata").unwrap();
    let mut server =
        Server::with_execution_factory(&endpoint, || Playback::open(&dir, false)).unwrap();
    let mut client = Client::connect(endpoint.socket(), Duration::from_secs(1)).unwrap();
    assert!(status(&mut server, &mut client).outputs.is_empty());
    let store = SettingsStore::open(&dir).unwrap();
    let token = store
        .accept(Change::Stop {
            outputs: vec![output()],
        })
        .unwrap();
    let saved = store.persist(&token).unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let state = status(&mut server, &mut client);
        if state.config_generation == saved.generation {
            assert_eq!(state.outputs[0].saved_intent, PlaybackIntent::Stopped);
            assert!(state.outputs[0].saved.is_none() && state.sessions.is_empty());
            break;
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn dormant_saved_stopped_assignment_supports_resume_without_pinning_a_stopped_retry() {
    use wallpaperengine_app::daemon::Execution;
    let temp = support::TempDir::new();
    let dir = temp.0.join("settings");
    let store = SettingsStore::open(&dir).unwrap();
    // This fixture resumes without an audio service, including after restart.
    store
        .save_playback(&wallpaper().playback, &wallpaper().presentation)
        .unwrap();
    let accepted = store
        .accept(Change::Switch {
            target: SelectionTarget::Independent {
                outputs: vec![output()],
            },
            wallpaper: Box::new(wallpaper()),
        })
        .unwrap();
    store.persist(&accepted).unwrap();
    let stopped = store
        .accept(Change::Stop {
            outputs: vec![output()],
        })
        .unwrap();
    store.persist(&stopped).unwrap();
    let playback = Playback::open(&dir, false).unwrap();
    let operation = Operation::Resume {
        targets: Targets::Outputs {
            outputs: vec![output()],
        },
    };
    assert!(playback.supports(&operation));
    assert!(playback.admission(&operation).is_ok());
    assert!(!playback.supports(&Operation::Retry {
        targets: Targets::Outputs {
            outputs: vec![output()]
        }
    }));
    assert!(!playback.supports(&Operation::Resume {
        targets: Targets::Outputs {
            outputs: vec![OutputId::new("other").unwrap()]
        }
    }));
}

#[test]
fn audio_without_managed_client_rejects_select_resume_and_saved_restore() {
    use wallpaperengine_app::daemon::Execution;
    let temp = support::TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let dir = temp.0.join("settings");
    let mut audible = wallpaper();
    audible.playback.audio_enabled = true;
    let select = Operation::Select {
        target: SelectionTarget::Independent {
            outputs: vec![output()],
        },
        wallpaper: audible.clone(),
    };
    let store = SettingsStore::open(&dir).unwrap();
    let accepted = store
        .accept(Change::Switch {
            target: SelectionTarget::Independent {
                outputs: vec![output()],
            },
            wallpaper: Box::new(audible),
        })
        .unwrap();
    store.persist(&accepted).unwrap();
    let playback = Playback::open(&dir, true).unwrap();
    assert!(!playback.supports(&select));
    assert_eq!(
        playback.admission(&select),
        Err(ErrorCode::UnsupportedOperation)
    );
    let resume = Operation::Resume {
        targets: Targets::Outputs {
            outputs: vec![output()],
        },
    };
    assert!(!playback.supports(&resume));
    assert_eq!(
        playback.admission(&resume),
        Err(ErrorCode::UnsupportedOperation)
    );
    let endpoint = Endpoint::new(&temp.0, "no-audio-owner").unwrap();
    let mut server = Server::with_execution(&endpoint, playback).unwrap();
    let mut client = endpoint.connect().unwrap();
    let state = status(&mut server, &mut client);
    assert!(state.sessions.is_empty());
    assert_eq!(state.outputs[0].current_intent, PlaybackIntent::Stopped);
    assert_eq!(state.outputs[0].saved_intent, PlaybackIntent::Playing);
}
