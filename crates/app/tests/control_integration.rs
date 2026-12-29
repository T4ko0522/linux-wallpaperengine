#[allow(dead_code)]
mod support;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use support::TempDir;
use wallpaperengine_app::daemon::{
    Backend, BackendCommand, BackendEvent, Endpoint, Server, SettingsExecution,
};
use wallpaperengine_protocol::{client::Client, *};
use wallpaperengine_runtime::{session::SessionId as NativeId, settings::SettingsStore};
#[derive(Default)]
struct Native {
    commands: Vec<BackendCommand>,
    events: std::collections::VecDeque<BackendEvent>,
    ticks: usize,
    settings: Vec<wallpaperengine_runtime::settings::GeneralSettings>,
}
struct Delayed(Arc<Mutex<Native>>);
impl Backend for Delayed {
    fn configure(&mut self, settings: &wallpaperengine_runtime::settings::GeneralSettings) {
        self.0.lock().unwrap().settings.push(settings.clone());
    }
    fn supports(&self, _: &Operation) -> bool {
        true
    }
    fn command(&mut self, command: BackendCommand) {
        self.0.lock().unwrap().commands.push(command);
    }
    fn tick(&mut self) {
        self.0.lock().unwrap().ticks += 1;
    }
    fn poll(&mut self) -> Option<BackendEvent> {
        self.0.lock().unwrap().events.pop_front()
    }
}
#[derive(Clone)]
enum FixtureClock {
    Realtime(Instant),
    Manual(Arc<std::sync::atomic::AtomicU64>),
}
impl wallpaperengine_runtime::MonotonicClock for FixtureClock {
    fn now(&self) -> BootTimeMs {
        match self {
            Self::Realtime(start) => BootTimeMs(start.elapsed().as_millis() as u64),
            Self::Manual(time) => BootTimeMs(time.load(std::sync::atomic::Ordering::Relaxed)),
        }
    }
}
impl FixtureClock {
    fn manual() -> Self {
        Self::Manual(Arc::new(std::sync::atomic::AtomicU64::new(0)))
    }
    fn advance(&self, ms: u64) {
        if let Self::Manual(time) = self {
            time.fetch_add(ms, std::sync::atomic::Ordering::Relaxed);
        }
    }
}
struct Fixture {
    server: Server<SettingsExecution<Delayed, FixtureClock>>,
    clock: FixtureClock,
    client: Client,
    probe: std::os::unix::net::UnixStream,
    scope: ClientScope,
    native: Arc<Mutex<Native>>,
    store: SettingsStore,
    endpoint: Endpoint,
    temp: TempDir,
    inbox: std::collections::VecDeque<Message>,
}
impl Fixture {
    fn new() -> Self {
        Self::with_initial(None)
    }
    fn with_initial(initial: Option<Wallpaper>) -> Self {
        Self::with_shared(initial, None)
    }
    fn with_shared(initial: Option<Wallpaper>, shared: Option<&std::path::Path>) -> Self {
        Self::with_clock(initial, shared, FixtureClock::Realtime(Instant::now()))
    }
    fn with_clock(
        initial: Option<Wallpaper>,
        shared: Option<&std::path::Path>,
        clock: FixtureClock,
    ) -> Self {
        Self::with_clock_output(initial, shared, clock, output())
    }
    fn with_clock_output(
        initial: Option<Wallpaper>,
        shared: Option<&std::path::Path>,
        clock: FixtureClock,
        output_id: OutputId,
    ) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let temp = TempDir::new();
        std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = shared
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| temp.0.join("settings"));
        if let Some(wallpaper) = initial {
            let store = SettingsStore::open(&path).unwrap();
            let token = store
                .accept(wallpaperengine_runtime::settings::Change::Switch {
                    target: SelectionTarget::Independent {
                        outputs: vec![output()],
                    },
                    wallpaper: Box::new(wallpaper),
                })
                .unwrap();
            store.persist(&token).unwrap();
        }
        let native = Arc::new(Mutex::new(Native::default()));
        let execution = SettingsExecution::with_clock(
            output_id,
            SettingsStore::open(&path).unwrap(),
            Delayed(native.clone()),
            clock.clone(),
        )
        .unwrap();
        let store = SettingsStore::open(&path).unwrap();
        let endpoint = Endpoint::new(&temp.0, "integration").unwrap();
        let mut server = Server::with_execution(&endpoint, execution).unwrap();
        let probe = std::os::unix::net::UnixStream::connect(endpoint.socket()).unwrap();
        let mut client =
            Client::from_stream(probe.try_clone().unwrap(), Duration::from_secs(3)).unwrap();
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
        let mut fixture = Self {
            server,
            clock,
            client,
            probe,
            scope: lease.scope,
            native,
            store,
            endpoint,
            temp,
            inbox: std::collections::VecDeque::new(),
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match fixture.exchange(Operation::Status {}, None) {
                Message::Reply {
                    result: QueryResult::Status { snapshot },
                    ..
                } if snapshot.outputs.is_empty() => {}
                Message::Reply {
                    result: QueryResult::Status { .. },
                    ..
                }
                | Message::Rejected {
                    error:
                        ProtocolError {
                            code: ErrorCode::CapacityExceeded,
                            ..
                        },
                    ..
                } => break,
                Message::Rejected { .. } => {}
                other => panic!("unexpected initialization reply {other:?}"),
            }
            assert!(Instant::now() < deadline);
        }
        fixture
    }
    fn submit(&mut self, id: &str, op: Operation) -> RequestKey {
        self.client
            .send(RequestId::new(id).unwrap(), Some(self.scope.clone()), op)
            .unwrap();
        for _ in 0..4 {
            self.server.tick().unwrap();
        }
        loop {
            match self.client.receive().unwrap() {
                Message::Accepted { key } => return key,
                msg @ Message::Completed { .. } => self.inbox.push_back(msg),
                other => panic!("not accepted: {other:?}"),
            }
        }
    }
    fn until(&mut self, condition: impl Fn(&Native) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            self.server.tick().unwrap();
            if condition(&self.native.lock().unwrap()) {
                break;
            }
            assert!(Instant::now() < deadline, "backend condition timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn prepared(&mut self) -> NativeId {
        self.until(|n| {
            n.commands
                .iter()
                .any(|c| matches!(c, BackendCommand::Prepare { .. }))
        });
        let mut n = self.native.lock().unwrap();
        let i = n
            .commands
            .iter()
            .position(|c| matches!(c, BackendCommand::Prepare { .. }))
            .unwrap();
        let BackendCommand::Prepare { session, .. } = n.commands.remove(i) else {
            panic!()
        };
        session
    }
    fn event(&mut self, e: BackendEvent) {
        self.native.lock().unwrap().events.push_back(e);
    }
    fn finish(&mut self, id: NativeId) {
        self.event(BackendEvent::Ready { session: id });
        if matches!(self.clock, FixtureClock::Manual(_)) {
            self.until(|n| {
                n.commands
                    .iter()
                    .any(|c| matches!(c, BackendCommand::Pause { session, .. } if *session == id))
            });
            self.clock.advance(300);
        }
        self.until(|n| {
            n.commands
                .iter()
                .any(|c| matches!(c, BackendCommand::Present{session} if *session==id))
        });
        self.event(BackendEvent::Presented { session: id });
    }
    fn result(&mut self, key: &RequestKey) -> ResultState {
        let mut observer = self.endpoint.connect().unwrap();
        observer
            .send(
                RequestId::new("query").unwrap(),
                None,
                Operation::Result {
                    target: key.clone(),
                },
            )
            .unwrap();
        for _ in 0..4 {
            self.server.tick().unwrap();
        }
        let Message::Reply {
            result: QueryResult::Result { result, .. },
            ..
        } = observer.receive().unwrap()
        else {
            panic!()
        };
        result
    }
    fn terminal(&mut self, key: &RequestKey) -> TerminalOutcome {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let ResultState::Terminal { outcome } = self.result(key) {
                return outcome;
            }
            assert!(Instant::now() < deadline, "result timed out for {key:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn completed(&mut self) -> TerminalOutcome {
        // A query is a bounded, synchronous barrier and does not rely on sleeps
        // to decide whether the asynchronous save has finished.
        if let Some(Message::Completed { outcome, .. }) = self.inbox.pop_front() {
            return outcome;
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            self.server.tick().unwrap();
            let readable = unsafe {
                let mut p = libc::pollfd {
                    fd: std::os::fd::AsRawFd::as_raw_fd(&self.probe),
                    events: libc::POLLIN,
                    revents: 0,
                };
                libc::poll(&mut p, 1, 0) > 0
            };
            if readable {
                if let Message::Completed { outcome, .. } = self.client.receive().unwrap() {
                    return outcome;
                }
            }
            assert!(Instant::now() < deadline, "completion timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
fn output() -> OutputId {
    OutputId::new("screen").unwrap()
}
fn select() -> Operation {
    Operation::Select {
        target: SelectionTarget::Independent {
            outputs: vec![output()],
        },
        wallpaper: Wallpaper {
            workshop_id: None,
            source: WallpaperSource::Path {
                path: FilePath::new("/fixture").unwrap(),
            },
            properties: vec![],
            overrides: Default::default(),
            raw_properties: vec![],
            playback: Default::default(),
            presentation: Default::default(),
            assets_override: None,
        },
    }
}
#[test]
fn selection_requires_real_present_before_saving() {
    let mut f = Fixture::new();
    f.submit("select", select());
    let id = f.prepared();
    assert!(f.store.read().unwrap().assignments.is_empty());
    f.event(BackendEvent::Ready { session: id });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Present{session} if *session==id))
    });
    assert!(f.store.read().unwrap().assignments.is_empty());
    f.event(BackendEvent::Presented { session: id });
    assert!(matches!(f.completed(), TerminalOutcome::Success { .. }));
    assert!(f.store.read().unwrap().assignments.contains_key(&output()));
}
fn stop() -> Operation {
    Operation::Stop {
        targets: Targets::Outputs {
            outputs: vec![output()],
        },
    }
}
#[test]
fn stop_cannot_complete_until_native_release() {
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(
        f.terminal(&selected),
        TerminalOutcome::Success { .. }
    ));
    let stop = f.submit("stop", stop());
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==id))
    });
    assert_eq!(f.result(&stop), ResultState::Pending {});
    assert_eq!(
        f.store.read().unwrap().intents[&output()],
        wallpaperengine_runtime::settings::PlaybackIntent::Playing
    );
    f.event(BackendEvent::Released { session: id });
    assert!(matches!(f.terminal(&stop), TerminalOutcome::Success { .. }));
    assert_eq!(
        f.store.read().unwrap().intents[&output()],
        wallpaperengine_runtime::settings::PlaybackIntent::Stopped
    );
}
#[test]
fn cancel_preparation_waits_for_release_and_stale_ready_cannot_apply() {
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    let cancel = f.submit(
        "cancel",
        Operation::Cancel {
            target: selected.clone(),
        },
    );
    assert!(matches!(
        f.terminal(&cancel),
        TerminalOutcome::Success {
            result: SuccessResult::CancelRequested { .. }
        }
    ));
    assert_eq!(f.result(&selected), ResultState::Pending {});
    f.event(BackendEvent::Ready { session: id });
    f.event(BackendEvent::Released { session: id });
    assert_eq!(
        f.terminal(&selected),
        TerminalOutcome::Cancelled {
            reason: CancellationReason::Requested
        }
    );
    assert!(f.store.read().unwrap().assignments.is_empty());
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Present { .. }))
    );
}
#[test]
fn cancellation_after_apply_started_is_rejected() {
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    f.event(BackendEvent::Ready { session: id });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Pause{session,..} if *session==id))
    });
    let cancel = f.submit(
        "cancel",
        Operation::Cancel {
            target: selected.clone(),
        },
    );
    assert!(matches!(
        f.terminal(&cancel),
        TerminalOutcome::Failed {
            error: ProtocolError {
                code: ErrorCode::ApplyStarted,
                ..
            },
            ..
        }
    ));
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Present{session} if *session==id))
    });
    f.event(BackendEvent::Presented { session: id });
    assert!(matches!(
        f.terminal(&selected),
        TerminalOutcome::Success { .. }
    ));
}
#[test]
fn save_failure_preserves_applied_state_and_old_saved_settings() {
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    f.event(BackendEvent::Ready { session: id });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Present{session} if *session==id))
    });
    // Real filesystem failure at the atomic-save boundary, after acceptance.
    std::fs::create_dir(f.temp.0.join("settings/settings.pending")).unwrap();
    f.event(BackendEvent::Presented { session: id });
    assert!(matches!(
        f.terminal(&selected),
        TerminalOutcome::Failed {
            error: ProtocolError {
                code: ErrorCode::SaveFailed,
                ..
            },
            effect: FailureEffect::AppliedNotSaved
        }
    ));
    assert!(f.store.read().unwrap().assignments.is_empty());
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==id))
    );
}
#[test]
fn external_generation_fences_prepared_result() {
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    let _external = f
        .store
        .accept(wallpaperengine_runtime::settings::Change::Stop {
            outputs: vec![output()],
        })
        .unwrap();
    f.event(BackendEvent::Ready { session: id });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==id))
    });
    assert_eq!(f.result(&selected), ResultState::Pending {});
    f.event(BackendEvent::Released { session: id });
    assert_eq!(
        f.terminal(&selected),
        TerminalOutcome::Cancelled {
            reason: CancellationReason::Superseded
        }
    );
    assert!(f.store.read().unwrap().assignments.is_empty());
}
#[test]
fn accepted_work_survives_client_disconnect_and_replay_does_not_prepare_again() {
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    // Both handles share this socket; shutdown severs the actual connection.
    f.probe.shutdown(std::net::Shutdown::Both).unwrap();
    f.finish(id);
    assert!(matches!(
        f.terminal(&selected),
        TerminalOutcome::Success { .. }
    ));
    let mut replay = f.endpoint.connect().unwrap();
    replay
        .send(
            selected.request_id.clone(),
            Some(selected.scope.clone()),
            select(),
        )
        .unwrap();
    for _ in 0..4 {
        f.server.tick().unwrap();
    }
    assert!(matches!(
        replay.receive().unwrap(),
        Message::Accepted { .. }
    ));
    assert!(matches!(
        replay.receive().unwrap(),
        Message::Completed {
            outcome: TerminalOutcome::Success { .. },
            ..
        }
    ));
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
fn held_settings_lock_does_not_block_ticks_or_reverse_stop_order() {
    use std::os::fd::AsRawFd;
    let mut f = Fixture::new();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.temp.0.join("settings/settings.lock"))
        .unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let selected = f.submit("select", select());
    let stopped = f.submit("stop", stop());
    let before = f.native.lock().unwrap().ticks;
    let start = Instant::now();
    for _ in 0..100 {
        f.server.tick().unwrap();
    }
    assert!(start.elapsed() < Duration::from_millis(100));
    assert!(f.native.lock().unwrap().ticks >= before + 100);
    assert_eq!(f.result(&stopped), ResultState::Pending {});
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    assert_eq!(
        f.terminal(&selected),
        TerminalOutcome::Cancelled {
            reason: CancellationReason::Superseded
        }
    );
    assert!(matches!(
        f.terminal(&stopped),
        TerminalOutcome::Success { .. }
    ));
    let saved = f.store.read().unwrap();
    assert!(saved.assignments.is_empty());
    assert_eq!(
        saved.intents[&output()],
        wallpaperengine_runtime::settings::PlaybackIntent::Stopped
    );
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
fn replacement_waits_for_old_native_release_before_save() {
    let mut f = Fixture::new();
    let first = f.submit("first", select());
    let old = f.prepared();
    f.finish(old);
    assert!(matches!(
        f.terminal(&first),
        TerminalOutcome::Success { .. }
    ));
    let before = f.store.read().unwrap().generation;
    let next = f.submit("second", select());
    let new = f.prepared();
    f.finish(new);
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==old))
    });
    assert_eq!(f.result(&next), ResultState::Pending {});
    assert_eq!(f.store.read().unwrap().generation, before);
    f.event(BackendEvent::Released { session: old });
    assert!(matches!(f.terminal(&next), TerminalOutcome::Success { .. }));
    assert!(f.store.read().unwrap().generation > before);
}
#[test]
fn newer_external_request_during_fade_blocks_save() {
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    f.event(BackendEvent::Ready { session: id });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Pause{session,..} if *session==id))
    });
    let _external = f
        .store
        .accept(wallpaperengine_runtime::settings::Change::Stop {
            outputs: vec![output()],
        })
        .unwrap();
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Present{session} if *session==id))
    });
    f.event(BackendEvent::Presented { session: id });
    assert_eq!(
        f.terminal(&selected),
        TerminalOutcome::Cancelled {
            reason: CancellationReason::Superseded
        }
    );
    assert!(f.store.read().unwrap().assignments.is_empty());
}
#[test]
fn delayed_failure_restores_old_wallpaper_without_saving() {
    let mut f = Fixture::new();
    let first = f.submit("first", select());
    let old = f.prepared();
    f.finish(old);
    assert!(matches!(
        f.terminal(&first),
        TerminalOutcome::Success { .. }
    ));
    let before = f.store.read().unwrap();
    let next = f.submit("second", select());
    let new = f.prepared();
    f.event(BackendEvent::Ready { session: new });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Pause{session,..} if *session==new))
    });
    f.event(BackendEvent::Failed {
        session: new,
        reason: "test render failure".into(),
    });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==new))
    });
    assert_eq!(f.result(&next), ResultState::Pending {});
    f.event(BackendEvent::Released { session: new });
    assert!(matches!(
        f.terminal(&next),
        TerminalOutcome::Failed {
            effect: FailureEffect::Unchanged,
            ..
        }
    ));
    assert_eq!(f.store.read().unwrap(), before);
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==old))
    );
}
#[test]
fn unsupported_backend_and_multi_output_operations_are_not_admitted() {
    use wallpaperengine_app::daemon::Execution;
    struct Unsupported;
    impl Backend for Unsupported {
        fn supports(&self, _: &Operation) -> bool {
            false
        }
        fn command(&mut self, _: BackendCommand) {
            panic!("unsupported backend must never execute")
        }
        fn tick(&mut self) {}
        fn poll(&mut self) -> Option<BackendEvent> {
            None
        }
    }
    let temp = TempDir::new();
    let execution = SettingsExecution::new(
        output(),
        SettingsStore::open(temp.0.join("settings")).unwrap(),
        Unsupported,
    )
    .unwrap();
    assert!(!execution.supports(&select()));
    assert!(!execution.supports(&stop()));
    let f = Fixture::new();
    let available = SettingsExecution::new(
        output(),
        SettingsStore::open(f.temp.0.join("settings")).unwrap(),
        Delayed(f.native.clone()),
    )
    .unwrap();
    assert!(!available.supports(&Operation::Stop {
        targets: Targets::All {}
    }));
    let Operation::Select { wallpaper, .. } = select() else {
        panic!()
    };
    assert!(!available.supports(&Operation::Select {
        target: SelectionTarget::Span {
            outputs: vec![output(), OutputId::new("other").unwrap()]
        },
        wallpaper
    }));
}
#[test]
fn cancellation_wins_while_ready_generation_check_is_blocked() {
    use std::os::fd::AsRawFd;
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    let lock = std::fs::File::open(f.temp.0.join("settings/settings.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    f.event(BackendEvent::Ready { session: id });
    for _ in 0..4 {
        f.server.tick().unwrap();
    }
    let cancel = f.submit(
        "cancel",
        Operation::Cancel {
            target: selected.clone(),
        },
    );
    assert!(matches!(
        f.terminal(&cancel),
        TerminalOutcome::Success {
            result: SuccessResult::CancelRequested { .. }
        }
    ));
    f.event(BackendEvent::Released { session: id });
    assert_eq!(
        f.terminal(&selected),
        TerminalOutcome::Cancelled {
            reason: CancellationReason::Requested
        }
    );
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    // A subsequent save drains all earlier worker replies, including stale Check.
    let stopped = f.submit("stop", stop());
    assert!(matches!(
        f.terminal(&stopped),
        TerminalOutcome::Success { .. }
    ));
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Present { .. }))
    );
}
#[test]
fn cancelling_waiting_ledger_work_delivers_target_completion() {
    use std::os::fd::AsRawFd;
    let mut f = Fixture::new();
    let lock = std::fs::File::open(f.temp.0.join("settings/settings.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let mut keys = vec![];
    for i in 0..65 {
        keys.push(f.submit(&format!("select-{i}"), select()));
    }
    let target = keys.last().unwrap().clone();
    let cancel = f.submit(
        "cancel",
        Operation::Cancel {
            target: target.clone(),
        },
    );
    assert_eq!(f.result(&target), ResultState::Pending {});
    assert_eq!(f.result(&cancel), ResultState::Pending {});
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    // The 65 ordered fsync operations are not a three-second performance test.
    // Observe the published request frontier before waiting for cancellation.
    // Final operation results still require the worker reply after fsync.
    let mut frontier = 0;
    let mut progress_deadline = Instant::now() + Duration::from_secs(3);
    while frontier < keys.len() as u64 {
        f.server.tick().unwrap();
        let current = std::fs::read(f.temp.0.join("settings/state.json"))
            .ok()
            .map(|bytes| {
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["next_request"]
                    .as_u64()
                    .unwrap()
            })
            .unwrap_or(0);
        if current > frontier {
            frontier = current;
            progress_deadline = Instant::now() + Duration::from_secs(3);
        }
        assert!(
            Instant::now() < progress_deadline,
            "reservation worker stopped making progress at {frontier}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(
        f.terminal(&cancel),
        TerminalOutcome::Success {
            result: SuccessResult::CancelRequested { .. }
        }
    ));
    assert_eq!(
        f.terminal(&target),
        TerminalOutcome::Cancelled {
            reason: CancellationReason::Requested
        }
    );
    for key in &keys[..64] {
        assert_eq!(
            f.terminal(key),
            TerminalOutcome::Cancelled {
                reason: CancellationReason::Superseded
            }
        );
    }
    let stopped = f.submit("stop", stop());
    assert!(matches!(
        f.terminal(&stopped),
        TerminalOutcome::Success { .. }
    ));
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
}

impl Fixture {
    fn snapshot(&mut self) -> Snapshot {
        let mut observer = self.endpoint.connect().unwrap();
        observer
            .send(
                RequestId::new("status").unwrap(),
                None,
                Operation::Status {},
            )
            .unwrap();
        for _ in 0..4 {
            self.server.tick().unwrap();
        }
        let Message::Reply {
            result: QueryResult::Status { snapshot },
            ..
        } = observer.receive().unwrap()
        else {
            panic!()
        };
        snapshot
    }
}
#[test]
fn success_and_unsaved_application_are_visible_in_status() {
    let mut f = Fixture::new();
    let first = f.submit("first", select());
    let old = f.prepared();
    f.finish(old);
    assert!(matches!(
        f.terminal(&first),
        TerminalOutcome::Success { .. }
    ));
    let saved = f.snapshot();
    assert_eq!(saved.config_generation, f.store.read().unwrap().generation);
    assert_eq!(saved.outputs.len(), 1);
    assert!(saved.outputs[0].displayed.is_some());
    assert_eq!(saved.outputs[0].displayed, saved.outputs[0].saved);
    assert!(
        saved
            .sessions
            .iter()
            .any(|s| s.lifecycle == Lifecycle::Running)
    );
    let stopped = f.submit("stop", stop());
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==old))
    });
    std::fs::create_dir(f.temp.0.join("settings/settings.pending")).unwrap();
    f.event(BackendEvent::Released { session: old });
    assert!(matches!(
        f.terminal(&stopped),
        TerminalOutcome::Failed {
            effect: FailureEffect::AppliedNotSaved,
            ..
        }
    ));
    let now = f.snapshot();
    assert_eq!(now.config_generation, saved.config_generation);
    assert_eq!(now.outputs[0].saved, saved.outputs[0].saved);
    assert!(now.outputs[0].displayed.is_none());
    assert_eq!(now.outputs[0].saved_intent, PlaybackIntent::Playing);
    assert_eq!(now.outputs[0].current_intent, PlaybackIntent::Stopped);
    assert_eq!(
        now.outputs[0].error.as_ref().unwrap().code,
        ErrorCode::SaveFailed
    );
    assert!(now.sessions.is_empty());
}
#[test]
fn cancel_waits_for_ordering_reservation_before_reporting_terminal() {
    use std::os::fd::AsRawFd;
    let mut f = Fixture::new();
    let lock = std::fs::File::open(f.temp.0.join("settings/settings.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let selected = f.submit("select", select());
    let cancelled = f.submit(
        "cancel",
        Operation::Cancel {
            target: selected.clone(),
        },
    );
    assert_eq!(f.result(&selected), ResultState::Pending {});
    assert_eq!(f.result(&cancelled), ResultState::Pending {});
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    assert_eq!(
        f.terminal(&selected),
        TerminalOutcome::Cancelled {
            reason: CancellationReason::Requested
        }
    );
    assert!(matches!(
        f.terminal(&cancelled),
        TerminalOutcome::Success { .. }
    ));
    let newer = f
        .store
        .accept(wallpaperengine_runtime::settings::Change::Stop {
            outputs: vec![output()],
        })
        .unwrap();
    for _ in 0..20 {
        f.server.tick().unwrap();
    }
    assert!(f.store.is_current(&newer).unwrap());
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
fn unsupported_saved_span_does_not_change_sibling_request_generation() {
    use wallpaperengine_runtime::settings::Change;
    let mut f = Fixture::new();
    let Operation::Select { wallpaper, .. } = select() else {
        panic!()
    };
    let change = Change::Switch {
        target: SelectionTarget::Span {
            outputs: vec![output(), OutputId::new("sibling").unwrap()],
        },
        wallpaper: Box::new(wallpaper),
    };
    let span = f.store.accept(change.clone()).unwrap();
    f.store.persist(&span).unwrap();
    let pending = f.store.accept(change).unwrap();
    let before = std::fs::read(f.temp.0.join("settings/state.json")).unwrap();
    let selected = f.submit("unsupported", select());
    assert!(matches!(
        f.terminal(&selected),
        TerminalOutcome::Failed {
            error: ProtocolError {
                code: ErrorCode::UnsupportedOperation,
                ..
            },
            effect: FailureEffect::Unchanged
        }
    ));
    assert!(f.store.is_current(&pending).unwrap());
    assert_eq!(
        std::fs::read(f.temp.0.join("settings/state.json")).unwrap(),
        before
    );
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
fn subscriber_receives_saved_state_before_completed_and_resync_matches() {
    let mut f = Fixture::new();
    let mut subscribed = f.endpoint.connect().unwrap();
    subscribed
        .send(
            RequestId::new("resync").unwrap(),
            None,
            Operation::Resync {},
        )
        .unwrap();
    for _ in 0..4 {
        f.server.tick().unwrap();
    }
    let Message::Reply {
        result: QueryResult::Resynced { snapshot },
        ..
    } = subscribed.receive().unwrap()
    else {
        panic!()
    };
    let mut cursor = snapshot.cursor;
    let key = RequestKey {
        scope: f.scope.clone(),
        request_id: RequestId::new("subscribed-select").unwrap(),
    };
    subscribed
        .send(key.request_id.clone(), Some(key.scope.clone()), select())
        .unwrap();
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    for _ in 0..30 {
        f.server.tick().unwrap();
    }
    let mut latest = None;
    loop {
        match subscribed.receive().unwrap() {
            Message::Accepted { .. } => {}
            Message::StateChanged { previous, snapshot } => {
                assert_eq!(previous, cursor);
                assert!(snapshot.cursor.follows(&previous));
                cursor = snapshot.cursor.clone();
                latest = Some(snapshot);
            }
            Message::Completed { outcome, .. } => {
                assert!(matches!(outcome, TerminalOutcome::Success { .. }));
                break;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    let latest = latest.expect("state revision must precede completion");
    assert_eq!(latest.config_generation, f.store.read().unwrap().generation);
    assert!(latest.outputs[0].displayed.is_some());
    assert_eq!(latest.outputs[0].displayed, latest.outputs[0].saved);
    subscribed
        .send(RequestId::new("again").unwrap(), None, Operation::Resync {})
        .unwrap();
    for _ in 0..4 {
        f.server.tick().unwrap();
    }
    let Message::Reply {
        result: QueryResult::Resynced { snapshot },
        ..
    } = subscribed.receive().unwrap()
    else {
        panic!()
    };
    assert_eq!(snapshot, latest);
    assert_eq!(f.snapshot(), latest);
}
#[test]
#[ignore = "requires directory-fsync LD_PRELOAD fault injector; see RESULTS.md"]
fn postrename_save_failure_publishes_readback_without_durable_success() {
    assert_eq!(std::env::var("LWE_FSYNC_FAULT").as_deref(), Ok("1"));
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    f.event(BackendEvent::Ready { session: id });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Present{session} if *session==id))
    });
    std::fs::write(f.temp.0.join("settings/fail-directory-sync"), b"inject").unwrap();
    f.event(BackendEvent::Presented { session: id });
    let TerminalOutcome::Failed { error, effect } = f.terminal(&selected) else {
        panic!("must not report durable success")
    };
    assert_eq!(effect, FailureEffect::AppliedDurabilityUnknown);
    assert_eq!(error.code, ErrorCode::DurabilityUnknown);
    assert!(error.message.contains("durability unknown"));
    let visible = f.store.read().unwrap();
    assert!(visible.assignments.contains_key(&output()));
    let status = f.snapshot();
    assert_eq!(status.config_generation, visible.generation);
    assert_eq!(status.outputs[0].saved, status.outputs[0].displayed);
    assert!(status.outputs[0].saved.is_some());
    assert_eq!(status.outputs[0].error, Some(error));
}
#[test]
#[ignore = "requires directory-fsync LD_PRELOAD fault injector; see RESULTS.md"]
fn postrename_accept_failure_reports_uncertain_ordering_without_prepare() {
    assert_eq!(std::env::var("LWE_FSYNC_FAULT").as_deref(), Ok("1"));
    let mut f = Fixture::new();
    let prior = f
        .store
        .accept(wallpaperengine_runtime::settings::Change::Stop {
            outputs: vec![output()],
        })
        .unwrap();
    std::fs::write(f.temp.0.join("settings/fail-directory-sync"), b"inject").unwrap();
    let selected = f.submit("select", select());
    let TerminalOutcome::Failed { error, effect } = f.terminal(&selected) else {
        panic!()
    };
    assert_eq!(effect, FailureEffect::Unchanged);
    assert_eq!(error.code, ErrorCode::DurabilityUnknown);
    assert!(error.message.contains("durability unknown"));
    assert!(!f.store.is_current(&prior).unwrap());
    let status = f.snapshot();
    assert_eq!(status.config_generation, f.store.read().unwrap().generation);
    assert_eq!(status.outputs[0].error, Some(error));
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
fn cancel_requests_do_not_deadlock_when_targeting_each_other() {
    let mut f = Fixture::new();
    let a = RequestKey {
        scope: f.scope.clone(),
        request_id: RequestId::new("cancel-a").unwrap(),
    };
    let b = RequestKey {
        scope: f.scope.clone(),
        request_id: RequestId::new("cancel-b").unwrap(),
    };
    f.client
        .send(
            a.request_id.clone(),
            Some(f.scope.clone()),
            Operation::Cancel { target: b.clone() },
        )
        .unwrap();
    f.client
        .send(
            b.request_id.clone(),
            Some(f.scope.clone()),
            Operation::Cancel { target: a.clone() },
        )
        .unwrap();
    assert!(matches!(
        f.terminal(&a),
        TerminalOutcome::Success {
            result: SuccessResult::CancelRequested { .. }
        }
    ));
    assert_eq!(
        f.terminal(&b),
        TerminalOutcome::Cancelled {
            reason: CancellationReason::Requested
        }
    );
}
fn wallpaper_with_text(bytes: usize) -> Wallpaper {
    let Operation::Select { mut wallpaper, .. } = select() else {
        panic!()
    };
    wallpaper.properties.push(Property {
        name: PropertyName::new("large").unwrap(),
        value: PropertyValue::Text {
            value: "x".repeat(bytes),
        },
    });
    wallpaper
}
impl Fixture {
    fn exchange(&mut self, operation: Operation, scope: Option<ClientScope>) -> Message {
        let endpoint = self.endpoint.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut client = endpoint.connect().unwrap();
            client
                .send(RequestId::new("exchange").unwrap(), scope, operation)
                .unwrap();
            tx.send(client.receive().unwrap()).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            self.server.tick().unwrap();
            if let Ok(reply) = rx.try_recv() {
                reader.join().unwrap();
                return reply;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
#[test]
fn legal_large_selection_is_refused_before_reservation() {
    let mut f = Fixture::new();
    let op = Operation::Select {
        target: SelectionTarget::Independent {
            outputs: vec![output()],
        },
        wallpaper: wallpaper_with_text(600 * 1024),
    };
    let frame = encode(
        &validate(Message::Request {
            id: RequestId::new("exchange").unwrap(),
            scope: Some(f.scope.clone()),
            operation: Box::new(op.clone()),
        })
        .unwrap(),
    )
    .unwrap();
    assert!(frame.len() < MAX_BODY_BYTES);
    let before = std::fs::read(f.temp.0.join("settings/state.json")).ok();
    let reply = f.exchange(op, Some(f.scope.clone()));
    assert!(matches!(
        reply,
        Message::Rejected {
            error: ProtocolError {
                code: ErrorCode::CapacityExceeded,
                ..
            },
            ..
        }
    ));
    assert_eq!(
        std::fs::read(f.temp.0.join("settings/state.json")).ok(),
        before
    );
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
    let normal = f.submit("normal", select());
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(
        f.terminal(&normal),
        TerminalOutcome::Success { .. }
    ));
}
#[test]
fn oversized_initial_settings_report_capacity_without_ending_daemon() {
    let mut f = Fixture::with_initial(Some(wallpaper_with_text(1200 * 1024)));
    let before = std::fs::read(f.temp.0.join("settings/state.json")).unwrap();
    for op in [Operation::Status {}, Operation::Resync {}] {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let reply = f.exchange(op.clone(), None);
            if let Message::Rejected {
                error:
                    ProtocolError {
                        code: ErrorCode::CapacityExceeded,
                        message,
                    },
                ..
            } = reply
            {
                assert!(message.contains("state"));
                break;
            }
            assert!(Instant::now() < deadline);
        }
    }
    assert!(matches!(
        f.exchange(Operation::AcquireClient {}, None),
        Message::Reply {
            result: QueryResult::Client { .. },
            ..
        }
    ));
    assert_eq!(
        std::fs::read(f.temp.0.join("settings/state.json")).unwrap(),
        before
    );
}
#[test]
fn two_full_assignment_budgets_fit_status_and_preserve_completion() {
    let mut f = Fixture::new();
    let budget = (MAX_BODY_BYTES - 64 * 1024) / 2;
    let mut wallpaper = wallpaper_with_text(0);
    let target = SelectionTarget::Independent {
        outputs: vec![output()],
    };
    let overhead = serde_json::to_vec(&Assignment {
        target: target.clone(),
        wallpaper: wallpaper.clone(),
    })
    .unwrap()
    .len();
    wallpaper.properties[0].value = PropertyValue::Text {
        value: "a".repeat(budget - overhead),
    };
    assert_eq!(
        serde_json::to_vec(&Assignment {
            target: target.clone(),
            wallpaper: wallpaper.clone()
        })
        .unwrap()
        .len(),
        budget
    );
    let reply = f.exchange(
        Operation::Select { target, wallpaper },
        Some(f.scope.clone()),
    );
    let Message::Accepted { key } = reply else {
        panic!("budget boundary rejected: {reply:?}")
    };
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    let Message::Reply {
        result: QueryResult::Status { snapshot },
        ..
    } = f.exchange(Operation::Status {}, None)
    else {
        panic!()
    };
    assert!(snapshot.outputs[0].saved.is_some());
    assert_eq!(snapshot.outputs[0].saved, snapshot.outputs[0].displayed);
    let envelope = validate(Message::Reply {
        id: RequestId::new("\u{0001}".repeat(MAX_OPAQUE_ID_BYTES)).unwrap(),
        result: QueryResult::Status { snapshot },
    })
    .unwrap();
    assert!(encode(&envelope).unwrap().len() <= MAX_BODY_BYTES + 4);
}
#[test]
fn execution_publication_error_keeps_transport_and_diagnostics_available() {
    use wallpaperengine_app::daemon::{Clock, Execution};
    use wallpaperengine_runtime::{Dispatch, Ledger, StateHub};
    struct Broken;
    impl Execution for Broken {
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
            _: &mut Ledger<Clock>,
            _: &mut StateHub,
        ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
            Err(ErrorCode::CapacityExceeded)
        }
    }
    use std::os::unix::fs::PermissionsExt;
    let temp = TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let endpoint = Endpoint::new(&temp.0, "publication-error").unwrap();
    let mut server = Server::with_execution(&endpoint, Broken).unwrap();
    server.tick().unwrap();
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
    assert!(matches!(
        client.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Client { .. },
            ..
        }
    ));
}

fn small_query<E: wallpaperengine_app::daemon::Execution>(
    server: &mut Server<E>,
    client: &mut Client,
    op: Operation,
) -> Message {
    client
        .send(RequestId::new("state-query").unwrap(), None, op)
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    client.receive().unwrap()
}
#[test]
fn initial_state_is_unavailable_until_successful_read_and_recovers_after_read_failure() {
    use std::os::{fd::AsRawFd, unix::fs::PermissionsExt};
    let temp = TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = SettingsStore::open(temp.0.join("settings")).unwrap();
    let Operation::Select { target, wallpaper } = select() else {
        panic!()
    };
    let token = store
        .accept(wallpaperengine_runtime::settings::Change::Switch {
            target,
            wallpaper: Box::new(wallpaper),
        })
        .unwrap();
    let saved = store.persist(&token).unwrap();
    let path = temp.0.join("settings/state.json");
    let original = std::fs::read(&path).unwrap();
    let lock = std::fs::File::open(temp.0.join("settings/settings.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let native = Arc::new(Mutex::new(Native::default()));
    let execution = SettingsExecution::new(output(), store, Delayed(native)).unwrap();
    let endpoint = Endpoint::new(&temp.0, "initial-pending").unwrap();
    let mut server = Server::with_execution(&endpoint, execution).unwrap();
    let mut client = endpoint.connect().unwrap();
    for op in [Operation::Status {}, Operation::Resync {}] {
        assert!(
            matches!(
                small_query(&mut server, &mut client, op),
                Message::Rejected { .. }
            ),
            "pending initial IO must not produce a definitive empty snapshot"
        );
    }
    assert!(client.needs_resync());
    std::fs::write(&path, b"corrupted settings").unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let reply = small_query(&mut server, &mut client, Operation::Status {});
        if matches!(reply,Message::Rejected{error:ProtocolError{ref message,..},..} if message.contains("failed"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "read failure not diagnosed: {reply:?}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    std::fs::write(&path, original).unwrap();
    loop {
        let reply = small_query(&mut server, &mut client, Operation::Resync {});
        if let Message::Reply {
            result: QueryResult::Resynced { snapshot },
            ..
        } = reply
        {
            assert_eq!(snapshot.config_generation, saved.generation);
            assert!(snapshot.outputs[0].saved.is_some());
            break;
        }
        assert!(Instant::now() < deadline, "initial read did not recover");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!client.needs_resync());
}

#[test]
fn retry_reports_the_settings_read_error_in_its_terminal_result() {
    use std::os::unix::fs::PermissionsExt;
    let mut fixture = Fixture::with_clock(None, None, FixtureClock::manual());
    let path = fixture.temp.0.join("settings/state.json");
    std::fs::write(&path, b"broken-json").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let key = fixture.submit(
        "retry-corrupt-settings",
        Operation::Retry {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
        },
    );
    let TerminalOutcome::Failed { error, effect } = fixture.terminal(&key) else {
        panic!("a failed settings read must not report successful retry");
    };
    assert_eq!(error.code, ErrorCode::Io);
    assert_eq!(effect, FailureEffect::Unchanged);
    assert!(
        error.message.contains("could not read saved playback"),
        "{error:?}"
    );
    assert!(error.message.contains("expected value"), "{error:?}");
}
#[test]
fn publication_failure_invalidates_client_until_explicit_successful_resync() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use wallpaperengine_app::daemon::{Clock, Execution};
    use wallpaperengine_runtime::{Dispatch, Ledger, StateHub};
    struct Toggle(Arc<AtomicBool>);
    impl Execution for Toggle {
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
            _: &mut Ledger<Clock>,
            _: &mut StateHub,
        ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
            if self.0.load(Ordering::SeqCst) {
                Err(ErrorCode::CapacityExceeded)
            } else {
                Ok(vec![])
            }
        }
    }
    let temp = TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let fail = Arc::new(AtomicBool::new(false));
    let endpoint = Endpoint::new(&temp.0, "publication-recovery").unwrap();
    let mut server = Server::with_execution(&endpoint, Toggle(fail.clone())).unwrap();
    let mut client = endpoint.connect().unwrap();
    assert!(matches!(
        small_query(&mut server, &mut client, Operation::Resync {}),
        Message::Reply {
            result: QueryResult::Resynced { .. },
            ..
        }
    ));
    assert!(!client.needs_resync());
    fail.store(true, Ordering::SeqCst);
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        client.receive().unwrap(),
        Message::ResyncRequired { .. }
    ));
    assert!(client.needs_resync());
    assert!(matches!(
        small_query(&mut server, &mut client, Operation::Resync {}),
        Message::Rejected { .. }
    ));
    assert!(client.needs_resync());
    fail.store(false, Ordering::SeqCst);
    server.tick().unwrap();
    server.publish(ConfigGeneration(1), vec![], vec![]).unwrap();
    // Recovery does not restart the old subscription or validate its cursor.
    assert!(matches!(
        small_query(&mut server, &mut client, Operation::Status {}),
        Message::Reply {
            result: QueryResult::Status { .. },
            ..
        }
    ));
    assert!(client.needs_resync());
    assert!(
        matches!(small_query(&mut server,&mut client,Operation::Resync{}),Message::Reply{result:QueryResult::Resynced{snapshot},..} if snapshot.config_generation==ConfigGeneration(1))
    );
    assert!(!client.needs_resync());
}

#[test]
fn shared_saved_change_is_followed_once_without_resaving() {
    let mut f = Fixture::new();
    let Operation::Select { target, wallpaper } = select() else {
        unreachable!()
    };
    let token = f
        .store
        .accept(wallpaperengine_runtime::settings::Change::Switch {
            target,
            wallpaper: Box::new(wallpaper),
        })
        .unwrap();
    let saved = f.store.persist(&token).unwrap();
    let id = f.prepared();
    f.finish(id);
    let deadline = Instant::now() + Duration::from_millis(450);
    while Instant::now() < deadline {
        f.server.tick().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(f.store.read().unwrap(), saved);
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
fn explicit_retry_uses_latest_saved_after_failed_follow() {
    let mut f = Fixture::new();
    let Operation::Select { target, wallpaper } = select() else {
        unreachable!()
    };
    let t = f
        .store
        .accept(wallpaperengine_runtime::settings::Change::Switch {
            target,
            wallpaper: Box::new(wallpaper),
        })
        .unwrap();
    f.store.persist(&t).unwrap();
    let failed = f.prepared();
    f.event(BackendEvent::Failed {
        session: failed,
        reason: "test render failure".into(),
    });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==failed))
    });
    f.event(BackendEvent::Released { session: failed });
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        f.server.tick().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
    let retry = f.submit(
        "retry",
        Operation::Retry {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
        },
    );
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(
        f.terminal(&retry),
        TerminalOutcome::Success { .. }
    ));
    assert_eq!(f.store.read().unwrap().generation, ConfigGeneration(1));
}

#[test]
fn resume_persists_playing_after_real_presentation() {
    let mut f = Fixture::new();
    let k = f.submit("select", select());
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(f.terminal(&k), TerminalOutcome::Success { .. }));
    let k = f.submit("stop", stop());
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==id))
    });
    f.event(BackendEvent::Released { session: id });
    assert!(matches!(f.terminal(&k), TerminalOutcome::Success { .. }));
    let k = f.submit(
        "resume",
        Operation::Resume {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
        },
    );
    let id = f.prepared();
    assert_eq!(
        f.store.read().unwrap().intents[&output()],
        wallpaperengine_runtime::settings::PlaybackIntent::Stopped
    );
    f.finish(id);
    assert!(matches!(f.terminal(&k), TerminalOutcome::Success { .. }));
    assert_eq!(
        f.store.read().unwrap().intents[&output()],
        wallpaperengine_runtime::settings::PlaybackIntent::Playing
    );
}

#[test]
fn retry_save_reuses_applied_native_and_only_latest_request() {
    let mut f = Fixture::new();
    let k = f.submit("select", select());
    let id = f.prepared();
    f.event(BackendEvent::Ready { session: id });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Present{session} if *session==id))
    });
    std::fs::create_dir(f.temp.0.join("settings/settings.pending")).unwrap();
    f.event(BackendEvent::Presented { session: id });
    assert!(matches!(
        f.terminal(&k),
        TerminalOutcome::Failed {
            effect: FailureEffect::AppliedNotSaved,
            ..
        }
    ));
    std::fs::remove_dir(f.temp.0.join("settings/settings.pending")).unwrap();
    let retry = f.submit(
        "retry-save",
        Operation::RetrySave {
            target: k,
            generation: RequestGeneration(1),
        },
    );
    assert!(matches!(
        f.terminal(&retry),
        TerminalOutcome::Success { .. }
    ));
    assert_eq!(f.store.read().unwrap().generation, ConfigGeneration(1));
    assert!(
        !f.native
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| matches!(c, BackendCommand::Prepare { .. }))
    );
}

#[path = "control_integration/follow.rs"]
mod follow;

#[path = "control_integration/playlists.rs"]
mod playlists;

#[test]
fn reconnect_reloads_saved_but_never_undoes_explicit_stop() {
    let mut f = Fixture::new();
    let k = f.submit("select", select());
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(f.terminal(&k), TerminalOutcome::Success { .. }));
    f.server.notify_outputs_lost();
    f.server.tick().unwrap();
    f.event(BackendEvent::Released { session: id });
    f.server.notify_outputs_reconnected();
    let restored = f.prepared();
    f.finish(restored);
    let deadline = Instant::now() + Duration::from_millis(150);
    while Instant::now() < deadline {
        f.server.tick().unwrap();
    }
    let k = f.submit("stop", stop());
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==restored))
    });
    f.event(BackendEvent::Released { session: restored });
    assert!(matches!(f.terminal(&k), TerminalOutcome::Success { .. }));
    f.server.notify_outputs_lost();
    f.server.tick().unwrap();
    f.server.notify_outputs_reconnected();
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        f.server.tick().unwrap();
        std::thread::sleep(Duration::from_millis(1));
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
#[ignore = "requires fsync-readback-fault.so; see follow-retry RESULTS.md"]
fn postrename_readback_recovery_does_not_reapply_own_commit() {
    assert_eq!(std::env::var("LWE_READBACK_FAULT").as_deref(), Ok("1"));
    let mut f = Fixture::new();
    let k = f.submit("select", select());
    let id = f.prepared();
    f.event(BackendEvent::Ready { session: id });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Present{session} if *session==id))
    });
    std::fs::write(f.temp.0.join("settings/fail-sync-and-readback"), b"inject").unwrap();
    f.event(BackendEvent::Presented { session: id });
    assert!(matches!(
        f.terminal(&k),
        TerminalOutcome::Failed {
            error: ProtocolError {
                code: ErrorCode::DurabilityUnknown,
                ..
            },
            effect: FailureEffect::AppliedDurabilityUnknown
        }
    ));
    assert!(matches!(
        f.exchange(Operation::Status {}, None),
        Message::Rejected { .. }
    ));
    std::fs::remove_file(f.temp.0.join("settings/state.json")).unwrap();
    std::fs::rename(
        f.temp.0.join("settings/settings.committed"),
        f.temp.0.join("settings/state.json"),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Message::Reply {
            result: QueryResult::Status { snapshot },
            ..
        } = f.exchange(Operation::Status {}, None)
        {
            assert_eq!(snapshot.config_generation, ConfigGeneration(1));
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        f.server.tick().unwrap();
        std::thread::sleep(Duration::from_millis(1));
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
#[ignore = "requires fsync-readback-fault.so; see follow-retry RESULTS.md"]
fn postrename_stop_readback_recovery_allows_external_resume_on_reconnect() {
    assert_eq!(std::env::var("LWE_READBACK_FAULT").as_deref(), Ok("1"));
    let mut f = Fixture::new();
    let k = f.submit("select", select());
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(f.terminal(&k), TerminalOutcome::Success { .. }));
    let stop = f.submit("stop", stop());
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==id))
    });
    std::fs::write(f.temp.0.join("settings/fail-sync-and-readback"), b"inject").unwrap();
    f.event(BackendEvent::Released { session: id });
    assert!(matches!(
        f.terminal(&stop),
        TerminalOutcome::Failed {
            effect: FailureEffect::AppliedDurabilityUnknown,
            ..
        }
    ));
    std::fs::remove_file(f.temp.0.join("settings/state.json")).unwrap();
    std::fs::rename(
        f.temp.0.join("settings/settings.committed"),
        f.temp.0.join("settings/state.json"),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Message::Reply {
            result: QueryResult::Status { snapshot },
            ..
        } = f.exchange(Operation::Status {}, None)
        {
            assert_eq!(snapshot.config_generation, ConfigGeneration(2));
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    f.server.notify_outputs_lost();
    f.server.tick().unwrap();
    let t = f
        .store
        .accept(wallpaperengine_runtime::settings::Change::Resume {
            outputs: vec![output()],
        })
        .unwrap();
    let saved = f.store.persist(&t).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while f.snapshot().config_generation != saved.generation {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    f.server.notify_outputs_reconnected();
    let new = f.prepared();
    f.finish(new);
    let deadline = Instant::now() + Duration::from_secs(3);
    while f.snapshot().outputs[0].current_intent != PlaybackIntent::Playing {
        assert!(Instant::now() < deadline);
    }
    assert_eq!(f.store.read().unwrap(), saved);
}

#[test]
#[ignore = "requires fsync-interleaved-writer.so; see follow-retry RESULTS.md"]
fn postrename_same_content_other_writer_is_not_owned_readback() {
    assert_eq!(std::env::var("LWE_INTERLEAVED_FAULT").as_deref(), Ok("1"));
    let mut f = Fixture::new();
    let k = f.submit("select", select());
    let old = f.prepared();
    f.event(BackendEvent::Ready { session: old });
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Present{session} if *session==old))
    });
    let dir = f.temp.0.join("settings");
    std::fs::write(dir.join("pause-uncertain-readback"), b"inject").unwrap();
    f.event(BackendEvent::Presented { session: old });
    let deadline = Instant::now() + Duration::from_secs(3);
    while !dir.join("uncertain-unlocked").exists() {
        f.server.tick().unwrap();
        assert!(
            Instant::now() < deadline,
            "interposer did not reach post-rename unlock"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // A has renamed but its worker has not performed readback. B commits the
    // identical target under a distinct request while A is paused outside flock.
    std::fs::remove_file(dir.join("pause-uncertain-readback")).unwrap();
    let Operation::Select { target, wallpaper } = select() else {
        unreachable!()
    };
    let b = f
        .store
        .accept(wallpaperengine_runtime::settings::Change::Switch {
            target,
            wallpaper: Box::new(wallpaper),
        })
        .unwrap();
    let saved = f.store.persist(&b).unwrap();
    assert_eq!(saved.saved_requests[&output()], RequestGeneration(2));
    std::fs::write(dir.join("continue-readback"), b"go").unwrap();
    assert!(matches!(
        f.terminal(&k),
        TerminalOutcome::Failed {
            effect: FailureEffect::AppliedDurabilityUnknown,
            ..
        }
    ));
    let new = f.prepared();
    assert_ne!(new, old);
    f.finish(new);
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c,BackendCommand::Stop{session} if *session==old))
    });
    f.event(BackendEvent::Released { session: old });
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        f.server.tick().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(f.store.read().unwrap(), saved);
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
fn first_prepare_receives_latest_observed_budget_after_stop_only() {
    let mut f = Fixture::new();
    let stopped = f.submit("stop-first", stop());
    assert!(matches!(
        f.terminal(&stopped),
        TerminalOutcome::Success { .. }
    ));
    let updated = f
        .store
        .update_general(wallpaperengine_runtime::settings::GeneralPatch {
            cpu_active_bytes: Some(256 << 20),
            gpu_active_bytes: Some(128 << 20),
            ..Default::default()
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if matches!(f.exchange(Operation::Status {}, None), Message::Reply { result: QueryResult::Status { snapshot }, .. } if snapshot.config_generation == updated.generation)
        {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    f.submit("select", select());
    f.prepared();
    let native = f.native.lock().unwrap();
    let settings = native
        .settings
        .last()
        .expect("Prepare must receive current settings");
    assert_eq!(settings.cpu_active_bytes, 256 << 20);
    assert_eq!(settings.gpu_active_bytes, 128 << 20);
}

#[path = "control_integration/shutdown.rs"]
mod shutdown;

#[test]
fn fullscreen_pause_freezes_an_in_progress_fade_and_restores_gain() {
    let clock = FixtureClock::manual();
    let mut f = Fixture::with_clock(None, None, clock.clone());
    let first = f.submit("first", select());
    let old = f.prepared();
    f.finish(old);
    assert!(matches!(
        f.terminal(&first),
        TerminalOutcome::Success { .. }
    ));
    let second = f.submit("second", select());
    let new = f.prepared();
    f.event(BackendEvent::Ready { session: new });
    f.until(|native| {
        native.commands.iter().any(|command|
        matches!(command, BackendCommand::Pause { session, paused: false } if *session == new))
    });
    clock.advance(150);
    f.server.tick().unwrap();
    f.event(BackendEvent::PauseChanged {
        fullscreen: true,
        low_vram: false,
    });
    f.until(|native| {
        native.commands.iter().any(|command|
        matches!(command, BackendCommand::Pause { session, paused: true } if *session == new))
    });
    clock.advance(5000);
    for _ in 0..10 {
        f.server.tick().unwrap();
    }
    {
        let native = f.native.lock().unwrap();
        let mix = native
            .commands
            .iter()
            .rev()
            .find_map(|command| match command {
                BackendCommand::Mix { session, mix } if *session == new => Some(*mix),
                _ => None,
            })
            .unwrap();
        assert_eq!(mix.opacity, 0.5);
        assert_eq!(mix.gain, 0.0);
        assert!(!native.commands.iter().any(
            |command| matches!(command, BackendCommand::Present { session } if *session == new)
        ));
    }
    f.event(BackendEvent::PauseChanged {
        fullscreen: false,
        low_vram: false,
    });
    f.server.tick().unwrap();
    clock.advance(150);
    f.until(|native| {
        native.commands.iter().any(
            |command| matches!(command, BackendCommand::Present { session } if *session == new),
        )
    });
    f.event(BackendEvent::Presented { session: new });
    f.until(|native| {
        native
            .commands
            .iter()
            .any(|command| matches!(command, BackendCommand::Stop { session } if *session == old))
    });
    f.event(BackendEvent::Released { session: old });
    assert!(matches!(
        f.terminal(&second),
        TerminalOutcome::Success { .. }
    ));
}

#[test]
fn live_property_is_saved_only_after_backend_success() {
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(
        f.terminal(&selected),
        TerminalOutcome::Success { .. }
    ));
    let property = RawProperty {
        name: PropertyName::new("tint").unwrap(),
        value: "1 0 0".into(),
    };
    let key = f.submit(
        "property",
        Operation::SetProperty {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
            property: property.clone(),
        },
    );
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::SetProperty { request, .. } if request == &key))
    });
    assert!(
        f.store.read().unwrap().assignments[&output()]
            .wallpaper
            .raw_properties
            .is_empty()
    );
    f.event(BackendEvent::PropertyUpdated {
        request: key.clone(),
        result: Ok(()),
    });
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    assert_eq!(
        f.store.read().unwrap().assignments[&output()]
            .wallpaper
            .raw_properties,
        vec![property]
    );
}

#[test]
fn failed_live_property_does_not_change_saved_properties() {
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(
        f.terminal(&selected),
        TerminalOutcome::Success { .. }
    ));
    let key = f.submit(
        "property",
        Operation::SetProperty {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
            property: RawProperty {
                name: PropertyName::new("tint").unwrap(),
                value: "invalid".into(),
            },
        },
    );
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::SetProperty { request, .. } if request == &key))
    });
    f.event(BackendEvent::PropertyUpdated {
        request: key.clone(),
        result: Err(ProtocolError {
            code: ErrorCode::InvalidArgument,
            message: "invalid property".into(),
        }),
    });
    assert!(matches!(
        f.terminal(&key),
        TerminalOutcome::Failed {
            effect: FailureEffect::Unchanged,
            ..
        }
    ));
    assert!(
        f.store.read().unwrap().assignments[&output()]
            .wallpaper
            .raw_properties
            .is_empty()
    );
}

#[test]
fn typed_live_properties_preserve_their_values_when_saved() {
    let mut f = Fixture::new();
    let selected = f.submit("select", select());
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(
        f.terminal(&selected),
        TerminalOutcome::Success { .. }
    ));
    let properties = vec![Property {
        name: PropertyName::new("enabled").unwrap(),
        value: PropertyValue::Bool { value: false },
    }];
    let key = f.submit(
        "properties",
        Operation::SetProperties {
            targets: Targets::Outputs {
                outputs: vec![output()],
            },
            properties: properties.clone(),
        },
    );
    f.until(|n| {
        n.commands
            .iter()
            .any(|c| matches!(c, BackendCommand::SetProperties { request, .. } if request == &key))
    });
    f.event(BackendEvent::PropertyUpdated {
        request: key.clone(),
        result: Ok(()),
    });
    assert!(matches!(f.terminal(&key), TerminalOutcome::Success { .. }));
    assert_eq!(
        f.store.read().unwrap().assignments[&output()]
            .wallpaper
            .properties,
        properties
    );
}

#[test]
fn temporary_playback_options_remain_displayed_without_being_saved_or_reloaded() {
    let mut f = Fixture::new();
    let Operation::Select {
        target,
        mut wallpaper,
    } = select()
    else {
        unreachable!()
    };
    wallpaper.playback.fps = FrameRate::new(17).unwrap();
    wallpaper.overrides.explicit_options.insert("fps".into());
    let selected = f.submit("temporary", Operation::Select { target, wallpaper });
    let id = f.prepared();
    f.finish(id);
    assert!(matches!(
        f.terminal(&selected),
        TerminalOutcome::Success { .. }
    ));
    assert_eq!(
        f.store.read().unwrap().assignments[&output()]
            .wallpaper
            .playback
            .fps
            .get(),
        30
    );
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        let snapshot = f.snapshot();
        assert_eq!(
            snapshot.outputs[0]
                .displayed
                .as_ref()
                .unwrap()
                .wallpaper
                .playback
                .fps
                .get(),
            17
        );
        std::thread::sleep(Duration::from_millis(1));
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
