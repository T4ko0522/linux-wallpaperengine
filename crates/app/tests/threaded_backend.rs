use std::{
    sync::{Arc, mpsc},
    time::Duration,
};
use wallpaperengine_app::daemon::{
    Backend, BackendCommand, BackendEvent, threaded_backend::ThreadedBackend,
};
use wallpaperengine_protocol::Operation;

struct Blocked {
    entered: mpsc::Sender<()>,
    leave: mpsc::Receiver<()>,
    once: bool,
}
impl Backend for Blocked {
    fn supports(&self, _: &Operation) -> bool {
        true
    }
    fn command(&mut self, _: BackendCommand) {}
    fn tick(&mut self) {
        if !self.once {
            self.once = true;
            self.entered.send(()).unwrap();
            self.leave.recv_timeout(Duration::from_secs(3)).unwrap();
        }
    }
    fn poll(&mut self) -> Option<BackendEvent> {
        None
    }
}
#[test]
fn blocked_native_tick_does_not_block_control_or_drop() {
    let (a, entered) = mpsc::channel();
    let (leave, b) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let mut backend = ThreadedBackend::spawn(
        |_| true,
        move |worker| {
            let mut native = Blocked {
                entered: a,
                leave: b,
                once: false,
            };
            worker.run(&mut native);
            done.send(()).unwrap();
        },
    )
    .unwrap();
    entered.recv_timeout(Duration::from_secs(3)).unwrap();
    for _ in 0..1000 {
        backend.tick();
        backend.flush();
        assert!(backend.poll().is_none());
    }
    drop(backend);
    assert!(finished.try_recv().is_err());
    leave.send(()).unwrap();
    finished.recv_timeout(Duration::from_secs(3)).unwrap();
}

use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
    time::Instant,
};
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::session::{
    Action, AttemptGeneration, Mix, Persistence, Request, SessionId, SessionLease, Transition,
};
struct Clock;
impl wallpaperengine_runtime::MonotonicClock for Clock {
    fn now(&self) -> BootTimeMs {
        BootTimeMs(0)
    }
}
fn lease() -> SessionLease {
    Transition::new(Clock)
        .replace(Request {
            ticket: (),
            generation: AttemptGeneration(1),
            persistence: Persistence::Save,
        })
        .unwrap()
        .into_iter()
        .find_map(|a| match a {
            Action::Prepare { lease, .. } => Some(lease),
            _ => None,
        })
        .unwrap()
}
fn prepare(session: SessionId) -> BackendCommand {
    BackendCommand::Prepare {
        session,
        generation: RequestGeneration(1),
        wallpaper: Box::new(Wallpaper::new(WallpaperSource::Path {
            path: FilePath::new("/fixture").unwrap(),
        })),
    }
}
fn next(backend: &mut impl Backend) -> BackendEvent {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(e) = backend.poll() {
            return e;
        }
        assert!(Instant::now() < deadline, "event deadline");
        std::thread::yield_now();
    }
}
#[derive(Default)]
struct State {
    mixes: BTreeMap<SessionId, Mix>,
    presented: Vec<Vec<Mix>>,
    stopped: Vec<SessionId>,
    prepared: Vec<SessionId>,
}
struct Fake {
    state: Arc<Mutex<State>>,
    events: VecDeque<BackendEvent>,
    cleanup: Option<mpsc::Receiver<()>>,
    deferred: Vec<SessionId>,
}
impl Backend for Fake {
    fn supports(&self, _: &Operation) -> bool {
        true
    }
    fn command(&mut self, command: BackendCommand) {
        let mut state = self.state.lock().unwrap();
        match command {
            BackendCommand::Prepare { session, .. } => {
                state.prepared.push(session);
                state.mixes.insert(
                    session,
                    Mix {
                        gain: 0.,
                        opacity: 0.,
                    },
                );
                self.events.push_back(BackendEvent::Ready { session });
            }
            BackendCommand::Mix { session, mix } => {
                state.mixes.insert(session, mix);
            }
            BackendCommand::Present { session } => {
                let frame = state.mixes.values().copied().collect();
                state.presented.push(frame);
                self.events.push_back(BackendEvent::Presented { session });
            }
            BackendCommand::Stop { session } => {
                if !self.deferred.contains(&session) {
                    self.deferred.push(session);
                }
            }
            BackendCommand::Pause { .. } => {}
            BackendCommand::SetProperty { .. } | BackendCommand::SetProperties { .. } => {
                panic!("unexpected property update")
            }
        }
    }
    fn flush(&mut self) {
        if self.deferred.is_empty() {
            return;
        }
        if let Some(cleanup) = self.cleanup.take() {
            cleanup.recv_timeout(Duration::from_secs(3)).unwrap();
        }
        for session in self.deferred.drain(..) {
            self.state.lock().unwrap().stopped.push(session);
            self.state.lock().unwrap().mixes.remove(&session);
            self.events.push_back(BackendEvent::Released { session });
        }
    }
    fn tick(&mut self) {}
    fn poll(&mut self) -> Option<BackendEvent> {
        self.events.pop_front()
    }
}
fn fake(state: Arc<Mutex<State>>) -> Fake {
    Fake {
        state,
        events: VecDeque::new(),
        cleanup: None,
        deferred: vec![],
    }
}
#[test]
fn both_mixes_are_visible_before_any_present() {
    let state = Arc::new(Mutex::new(State::default()));
    let worker_state = state.clone();
    let mut backend =
        ThreadedBackend::spawn(|_| true, move |worker| worker.run(&mut fake(worker_state)))
            .unwrap();
    let a = lease();
    let b = lease();
    backend.command(prepare(a.id()));
    backend.command(prepare(b.id()));
    backend.flush();
    assert!(matches!(next(&mut backend), BackendEvent::Ready { .. }));
    assert!(matches!(next(&mut backend), BackendEvent::Ready { .. }));
    backend.command(BackendCommand::Mix {
        session: a.id(),
        mix: Mix {
            gain: 0.25,
            opacity: 0.25,
        },
    });
    backend.command(BackendCommand::Present { session: a.id() });
    backend.command(BackendCommand::Mix {
        session: b.id(),
        mix: Mix {
            gain: 0.75,
            opacity: 0.75,
        },
    });
    backend.flush();
    assert!(matches!(next(&mut backend), BackendEvent::Presented { .. }));
    assert_eq!(
        state.lock().unwrap().presented[0]
            .iter()
            .map(|m| m.gain)
            .collect::<Vec<_>>(),
        [0.25, 0.75]
    );
}
#[test]
fn drop_flushes_stop_and_waits_for_real_cleanup_on_owner() {
    let state = Arc::new(Mutex::new(State::default()));
    let worker_state = state.clone();
    let (clean, cleanup) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let mut backend = ThreadedBackend::spawn(
        |_| true,
        move |worker| {
            let mut native = fake(worker_state);
            native.cleanup = Some(cleanup);
            worker.run(&mut native);
            done.send(()).unwrap();
        },
    )
    .unwrap();
    let a = lease();
    backend.command(prepare(a.id()));
    backend.flush();
    assert!(matches!(next(&mut backend), BackendEvent::Ready { .. }));
    let shutdown = backend.shutdown();
    use wallpaperengine_app::daemon::threaded_backend::ShutdownState;
    assert_eq!(shutdown.state(), ShutdownState::Draining);
    assert!(finished.try_recv().is_err());
    clean.send(()).unwrap();
    finished.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(state.lock().unwrap().stopped, [a.id()]);
    let deadline = Instant::now() + Duration::from_secs(3);
    while shutdown.state() == ShutdownState::Draining {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(shutdown.state(), ShutdownState::Complete);
}
#[test]
fn stop_has_a_reserved_slot_during_snapshot_burst_and_stale_ids_do_not_revive() {
    let (start, gate) = mpsc::channel();
    let state = Arc::new(Mutex::new(State::default()));
    let worker_state = state.clone();
    let mut backend = ThreadedBackend::spawn(
        |_| true,
        move |worker| {
            gate.recv_timeout(Duration::from_secs(3)).unwrap();
            worker.run(&mut fake(worker_state));
        },
    )
    .unwrap();
    let a = lease();
    let b = lease();
    backend.command(prepare(a.id()));
    backend.command(prepare(b.id()));
    backend.flush();
    for _ in 0..10000 {
        for id in [a.id(), b.id()] {
            backend.command(BackendCommand::Mix {
                session: id,
                mix: Mix {
                    gain: 0.5,
                    opacity: 0.5,
                },
            });
        }
        backend.flush();
    }
    backend.command(BackendCommand::Stop { session: a.id() });
    backend.command(BackendCommand::Stop { session: b.id() });
    backend.flush();
    start.send(()).unwrap();
    for _ in 0..2 {
        assert!(matches!(next(&mut backend), BackendEvent::Ready { .. }));
    }
    for _ in 0..2 {
        assert!(matches!(next(&mut backend), BackendEvent::Released { .. }));
    }
    backend.command(prepare(a.id()));
    backend.command(BackendCommand::Present { session: a.id() });
    backend.flush();
    let c = lease();
    backend.command(prepare(c.id()));
    backend.flush();
    assert!(matches!(next(&mut backend), BackendEvent::Ready { session } if session == c.id()));
    assert_eq!(state.lock().unwrap().prepared, [a.id(), b.id(), c.id()]);
}
#[test]
fn third_live_session_reports_owner_contract_failure_without_release() {
    let (start, gate) = mpsc::channel();
    let mut backend = ThreadedBackend::spawn(
        |_| true,
        move |worker| {
            gate.recv_timeout(Duration::from_secs(3)).unwrap();
            worker.run(&mut fake(Arc::new(Mutex::new(State::default()))));
        },
    )
    .unwrap();
    let a = lease();
    let b = lease();
    let c = lease();
    for id in [a.id(), b.id(), c.id()] {
        backend.command(prepare(id));
    }
    assert!(matches!(next(&mut backend), BackendEvent::OwnerLost));
    assert!(backend.poll().is_none());
    drop(backend);
    start.send(()).unwrap();
}

#[test]
fn queued_receipts_precede_worker_panic_without_fabricated_release() {
    struct PanicAfterReceipt {
        event: Option<BackendEvent>,
    }
    impl Backend for PanicAfterReceipt {
        fn supports(&self, _: &Operation) -> bool {
            true
        }
        fn command(&mut self, _: BackendCommand) {}
        fn tick(&mut self) {
            panic!("injected owner failure")
        }
        fn poll(&mut self) -> Option<BackendEvent> {
            self.event.take()
        }
    }
    let id = lease().id();
    let mut backend = ThreadedBackend::spawn(
        |_| true,
        move |worker| {
            worker.run(&mut PanicAfterReceipt {
                event: Some(BackendEvent::Ready { session: id }),
            })
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !backend.restart_required() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(matches!(next(&mut backend), BackendEvent::Ready {session} if session==id));
    assert!(matches!(next(&mut backend), BackendEvent::OwnerLost));
    assert!(backend.poll().is_none());
}
#[test]
fn finite_event_queue_keeps_order_and_all_receipts_under_backpressure() {
    let id = lease().id();
    let (polled, observed) = mpsc::channel();
    struct Events {
        queue: VecDeque<BackendEvent>,
        polled: mpsc::Sender<()>,
    }
    impl Backend for Events {
        fn restart_required(&self) -> bool {
            true
        }
        fn supports(&self, _: &Operation) -> bool {
            true
        }
        fn command(&mut self, _: BackendCommand) {}
        fn tick(&mut self) {}
        fn poll(&mut self) -> Option<BackendEvent> {
            let event = self.queue.pop_front();
            if event.is_some() {
                self.polled.send(()).unwrap();
            }
            event
        }
    }
    let mut queue = VecDeque::from([BackendEvent::OutputsLost]);
    for _ in 0..24 {
        queue.push_back(BackendEvent::Ready { session: id });
    }
    queue.extend([
        BackendEvent::Failed {
            session: id,
            reason: "test render failure".into(),
        },
        BackendEvent::Released { session: id },
        BackendEvent::OutputsReconnected,
    ]);
    let mut backend = ThreadedBackend::spawn(
        |_| true,
        move |worker| worker.run(&mut Events { queue, polled }),
    )
    .unwrap();
    for _ in 0..=wallpaperengine_app::daemon::threaded_backend::EVENT_CAPACITY {
        observed.recv_timeout(Duration::from_secs(3)).unwrap();
    }
    // At most the channel's 16 receipts plus one retained in the worker are consumed.
    assert!(observed.try_recv().is_err());
    assert!(backend.restart_required());
    assert!(matches!(next(&mut backend), BackendEvent::OutputsLost));
    for _ in 0..24 {
        assert!(matches!(next(&mut backend), BackendEvent::Ready {session} if session==id));
    }
    assert!(matches!(next(&mut backend), BackendEvent::Failed {session, ..} if session==id));
    assert!(matches!(next(&mut backend), BackendEvent::Released {session} if session==id));
    assert!(matches!(
        next(&mut backend),
        BackendEvent::OutputsReconnected
    ));
    assert!(matches!(next(&mut backend), BackendEvent::OwnerLost));
    assert!(backend.poll().is_none());
}

#[allow(dead_code)]
mod support;
use wallpaperengine_app::daemon::{Endpoint, Server, SettingsExecution};
use wallpaperengine_protocol::client::Client;
use wallpaperengine_runtime::settings::{Change, SettingsStore};
#[test]
fn independent_socket_status_and_acquire_respond_while_native_is_blocked_and_stop_stays_pending() {
    use std::os::unix::{fs::PermissionsExt, net::UnixStream};
    let temp = support::TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let output = OutputId::new("thread-test").unwrap();
    let store = SettingsStore::open(temp.0.join("settings")).unwrap();
    let token = store
        .accept(Change::Switch {
            target: SelectionTarget::Independent {
                outputs: vec![output.clone()],
            },
            wallpaper: Box::new(Wallpaper::new(WallpaperSource::Path {
                path: FilePath::new("/fixture").unwrap(),
            })),
        })
        .unwrap();
    store.persist(&token).unwrap();
    let (entered, blocked) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    struct Slow {
        inner: Fake,
        entered: mpsc::Sender<()>,
        gate: Option<mpsc::Receiver<()>>,
    }
    impl Backend for Slow {
        fn supports(&self, _: &Operation) -> bool {
            true
        }
        fn command(&mut self, c: BackendCommand) {
            if matches!(c, BackendCommand::Prepare { .. }) {
                self.entered.send(()).unwrap();
                self.gate
                    .take()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            }
            self.inner.command(c);
        }
        fn flush(&mut self) {
            self.inner.flush();
        }
        fn tick(&mut self) {
            self.inner.tick();
        }
        fn poll(&mut self) -> Option<BackendEvent> {
            self.inner.poll()
        }
    }
    let state = Arc::new(Mutex::new(State::default()));
    let worker_state = state.clone();
    let backend = ThreadedBackend::spawn(
        |_| true,
        move |worker| {
            worker.run(&mut Slow {
                inner: fake(worker_state),
                entered,
                gate: Some(gate),
            })
        },
    )
    .unwrap();
    let execution = SettingsExecution::new(output.clone(), store, backend).unwrap();
    let endpoint = Endpoint::new(&temp.0, "thread-test").unwrap();
    let mut server = Server::with_execution(&endpoint, execution).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        server.tick().unwrap();
        if blocked.try_recv().is_ok() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let mut a = Client::from_stream(
        UnixStream::connect(endpoint.socket()).unwrap(),
        Duration::from_secs(2),
    )
    .unwrap();
    let mut b = Client::from_stream(
        UnixStream::connect(endpoint.socket()).unwrap(),
        Duration::from_secs(2),
    )
    .unwrap();
    a.send(
        RequestId::new("lease").unwrap(),
        None,
        Operation::AcquireClient {},
    )
    .unwrap();
    b.send(
        RequestId::new("status").unwrap(),
        None,
        Operation::Status {},
    )
    .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let Message::Reply {
        result: QueryResult::Client { lease, .. },
        ..
    } = a.receive().unwrap()
    else {
        panic!("acquire must respond")
    };
    assert!(matches!(
        b.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Status { .. },
            ..
        }
    ));
    a.send(
        RequestId::new("stop").unwrap(),
        Some(lease.scope),
        Operation::Stop {
            targets: Targets::Outputs {
                outputs: vec![output],
            },
        },
    )
    .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let Message::Accepted { key } = a.receive().unwrap() else {
        panic!("stop must be accepted")
    };
    for _ in 0..1000 {
        server.tick().unwrap();
        std::thread::yield_now();
    }
    b.send(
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
    assert!(matches!(
        b.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Result {
                result: ResultState::Pending {},
                ..
            },
            ..
        }
    ));
    assert!(state.lock().unwrap().stopped.is_empty());
    release.send(()).unwrap();
    // Drive until the actual cleanup and persistence produce a terminal outcome.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        server.tick().unwrap();
        b.send(
            RequestId::new("completion").unwrap(),
            None,
            Operation::Result {
                target: key.clone(),
            },
        )
        .unwrap();
        for _ in 0..2 {
            server.tick().unwrap();
        }
        match b.receive().unwrap() {
            Message::Reply {
                result:
                    QueryResult::Result {
                        result:
                            ResultState::Terminal {
                                outcome: TerminalOutcome::Success { .. },
                            },
                        ..
                    },
                ..
            } => break,
            Message::Reply {
                result:
                    QueryResult::Result {
                        result: ResultState::Pending {},
                        ..
                    },
                ..
            } => {}
            other => panic!("unexpected completion {other:?}"),
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(state.lock().unwrap().stopped.len(), 1);
}

#[test]
fn owner_loss_retires_server_boot_in_isolated_process() {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "owner_loss_socket_child", "--nocapture"])
        .env("LWE_THREADED_CHILD", "1")
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("child deadline");
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
#[test]
fn owner_loss_socket_child() {
    if std::env::var_os("LWE_THREADED_CHILD").is_none() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    use wallpaperengine_app::daemon::PropertyQueries;
    let temp = support::TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let endpoint = Endpoint::new(&temp.0, "owner-loss").unwrap();
    let (trigger, gate) = mpsc::channel();
    let (entered, blocked) = mpsc::channel();
    struct PanicOwner {
        gate: mpsc::Receiver<()>,
        entered: mpsc::Sender<()>,
    }
    impl Backend for PanicOwner {
        fn supports(&self, _: &Operation) -> bool {
            true
        }
        fn command(&mut self, c: BackendCommand) {
            if matches!(c, BackendCommand::Prepare { .. }) {
                self.entered.send(()).unwrap();
                self.gate.recv_timeout(Duration::from_secs(3)).unwrap();
                panic!("injected native owner panic");
            }
        }
        fn tick(&mut self) {}
        fn poll(&mut self) -> Option<BackendEvent> {
            None
        }
    }
    let backend = ThreadedBackend::spawn(
        |_| true,
        move |worker| worker.run(&mut PanicOwner { gate, entered }),
    )
    .unwrap();
    let output = OutputId::new("owner-loss").unwrap();
    let execution = SettingsExecution::new(
        output.clone(),
        SettingsStore::open(temp.0.join("settings")).unwrap(),
        backend,
    )
    .unwrap();
    let mut server =
        Server::with_execution(&endpoint, PropertyQueries::new(execution, None).unwrap()).unwrap();
    let mut client = Client::connect(endpoint.socket(), Duration::from_secs(2)).unwrap();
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
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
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
        if matches!(
            client.receive().unwrap(),
            Message::Reply {
                result: QueryResult::Status { .. },
                ..
            }
        ) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    client
        .send(
            RequestId::new("select").unwrap(),
            Some(lease.scope),
            Operation::Select {
                target: SelectionTarget::Independent {
                    outputs: vec![output],
                },
                wallpaper: Wallpaper::new(WallpaperSource::Path {
                    path: FilePath::new("/fixture").unwrap(),
                }),
            },
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let Message::Accepted { key } = client.receive().unwrap() else {
        panic!()
    };
    loop {
        server.tick().unwrap();
        if blocked.try_recv().is_ok() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    client
        .send(
            RequestId::new("pending").unwrap(),
            None,
            Operation::Result {
                target: key.clone(),
            },
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    assert!(matches!(
        client.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Result {
                result: ResultState::Pending {},
                ..
            },
            ..
        }
    ));
    trigger.send(()).unwrap();
    loop {
        if let Err(error) = server.tick() {
            assert!(error.to_string().contains("new boot ID"));
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    // The fatal error is sticky, not a one-tick state publication failure.
    assert!(server.tick().is_err());
    drop(server);
    assert!(
        client.receive().is_err(),
        "no fabricated terminal completion"
    );
    let mut restarted = Server::bind(&endpoint).unwrap();
    let mut client = Client::connect(endpoint.socket(), Duration::from_secs(2)).unwrap();
    client
        .send(
            RequestId::new("old-result").unwrap(),
            None,
            Operation::Result { target: key },
        )
        .unwrap();
    for _ in 0..4 {
        restarted.tick().unwrap();
    }
    assert!(matches!(
        client.receive().unwrap(),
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
#[ignore = "requires dedicated Wayland smoke surface and LWE_SCENE_OUTPUT"]
fn real_scene_owner_constructs_renders_reconnects_and_drops_on_worker() {
    use wallpaperengine_app::render::scene_backend::{SceneBackend, SceneCatalog, SceneMonitor};
    use wallpaperengine_scene::{Budget, Preparation};
    enum Probe {
        Close,
        Reopen,
    }
    struct Observed<'a> {
        native: SceneBackend<'a>,
        monitor: SceneMonitor,
        commands: mpsc::Receiver<Probe>,
        owner: std::thread::ThreadId,
    }
    impl Backend for Observed<'_> {
        fn supports(&self, op: &Operation) -> bool {
            self.native.supports(op)
        }
        fn command(&mut self, c: BackendCommand) {
            assert_eq!(std::thread::current().id(), self.owner);
            self.native.command(c);
        }
        fn tick(&mut self) {
            assert_eq!(std::thread::current().id(), self.owner);
            while let Ok(c) = self.commands.try_recv() {
                match c {
                    Probe::Close => self.monitor.close_surface(),
                    Probe::Reopen => self.monitor.reopen_surface(),
                }
            }
            self.native.tick();
        }
        fn poll(&mut self) -> Option<BackendEvent> {
            self.native.poll()
        }
    }
    let project = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/rewrite/fixtures/authored-size")
        .canonicalize()
        .unwrap();
    let mut wallpaper = Wallpaper::new(WallpaperSource::Path {
        path: FilePath::new(project.to_str().unwrap()).unwrap(),
    });
    wallpaper.playback.fps = FrameRate::new(60).unwrap();
    wallpaper.playback.layer = Layer::Background;
    wallpaper.playback.pause_on_fullscreen = false;
    wallpaper.playback.automute = false;
    wallpaper.playback.audio_processing = false;
    wallpaper.playback.mouse_enabled = false;
    wallpaper.playback.audio_enabled = false;
    wallpaper.presentation.scaling = Scaling::Stretch;
    let output = OutputId::new(std::env::var("LWE_SCENE_OUTPUT").unwrap()).unwrap();
    let (probe, commands) = mpsc::sync_channel(2);
    let (done, finished) = mpsc::channel();
    let mut backend = ThreadedBackend::spawn(
        |_| true,
        move |worker| {
            let cpu = Budget::default();
            let gpu = Budget::new(1 << 30).unwrap();
            let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
            let catalog = SceneCatalog::load(vec![(project.clone(), project)], 60).unwrap();
            let (native, monitor) = SceneBackend::connect(
                &service,
                catalog,
                output,
                cpu.clone(),
                gpu.clone(),
                Some((64, 64)),
            )
            .unwrap();
            let mut owner = Observed {
                native,
                monitor,
                commands,
                owner: std::thread::current().id(),
            };
            worker.run(&mut owner);
            drop(owner);
            drop(service);
            done.send((cpu.used(), gpu.used())).unwrap();
        },
    )
    .unwrap();
    let a = lease();
    backend.command(BackendCommand::Prepare {
        session: a.id(),
        generation: RequestGeneration(1),
        wallpaper: Box::new(wallpaper.clone()),
    });
    backend.flush();
    assert!(matches!(next(&mut backend),BackendEvent::Ready{session} if session==a.id()));
    backend.command(BackendCommand::Mix {
        session: a.id(),
        mix: Mix {
            gain: 1.,
            opacity: 1.,
        },
    });
    backend.command(BackendCommand::Present { session: a.id() });
    backend.flush();
    assert!(matches!(next(&mut backend),BackendEvent::Presented{session} if session==a.id()));
    probe.send(Probe::Close).unwrap();
    assert!(matches!(next(&mut backend), BackendEvent::OutputsLost));
    assert!(matches!(next(&mut backend),BackendEvent::Released{session} if session==a.id()));
    probe.send(Probe::Reopen).unwrap();
    assert!(matches!(
        next(&mut backend),
        BackendEvent::OutputsReconnected
    ));
    let b = lease();
    backend.command(BackendCommand::Prepare {
        session: b.id(),
        generation: RequestGeneration(2),
        wallpaper: Box::new(wallpaper),
    });
    backend.flush();
    assert!(matches!(next(&mut backend),BackendEvent::Ready{session} if session==b.id()));
    drop(backend);
    assert_eq!(
        finished.recv_timeout(Duration::from_secs(5)).unwrap(),
        (0, 0)
    );
}

#[test]
fn shutdown_never_reports_complete_when_owner_panics_during_teardown() {
    use wallpaperengine_app::daemon::threaded_backend::ShutdownState;
    let (started, ready) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let backend = ThreadedBackend::spawn(
        |_| true,
        move |worker| {
            started.send(()).unwrap();
            gate.recv_timeout(Duration::from_secs(3)).unwrap();
            drop(worker);
            panic!("injected teardown panic");
        },
    )
    .unwrap();
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    let receipt = backend.shutdown();
    assert_eq!(receipt.state(), ShutdownState::Draining);
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match receipt.state() {
            ShutdownState::Complete => panic!("failed teardown is never complete"),
            ShutdownState::OwnerLost => break,
            ShutdownState::Draining => {}
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}

#[test]
fn known_owner_loss_with_queued_presented_and_released_cannot_start_save() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Health {
        lost: Arc<AtomicBool>,
        events: Arc<Mutex<VecDeque<BackendEvent>>>,
        present: mpsc::Sender<SessionId>,
    }
    impl Backend for Health {
        fn restart_required(&self) -> bool {
            self.lost.load(Ordering::Acquire)
        }
        fn supports(&self, _: &Operation) -> bool {
            true
        }
        fn command(&mut self, c: BackendCommand) {
            match c {
                BackendCommand::Prepare { session, .. } => self
                    .events
                    .lock()
                    .unwrap()
                    .push_back(BackendEvent::Ready { session }),
                BackendCommand::Present { session } => self.present.send(session).unwrap(),
                _ => {}
            }
        }
        fn tick(&mut self) {}
        fn poll(&mut self) -> Option<BackendEvent> {
            self.events.lock().unwrap().pop_front()
        }
    }
    let temp = support::TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = SettingsStore::open(temp.0.join("settings")).unwrap();
    let reader = SettingsStore::open(temp.0.join("settings")).unwrap();
    let output = OutputId::new("health").unwrap();
    let lost = Arc::new(AtomicBool::new(false));
    let events = Arc::new(Mutex::new(VecDeque::new()));
    let (present, presented) = mpsc::channel();
    let execution = SettingsExecution::new(
        output.clone(),
        store,
        Health {
            lost: lost.clone(),
            events: events.clone(),
            present,
        },
    )
    .unwrap();
    let endpoint = Endpoint::new(&temp.0, "health").unwrap();
    let mut server = Server::with_execution(&endpoint, execution).unwrap();
    let mut client = Client::connect(endpoint.socket(), Duration::from_secs(2)).unwrap();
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
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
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
        if matches!(
            client.receive().unwrap(),
            Message::Reply {
                result: QueryResult::Status { .. },
                ..
            }
        ) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    client
        .send(
            RequestId::new("select").unwrap(),
            Some(lease.scope),
            Operation::Select {
                target: SelectionTarget::Independent {
                    outputs: vec![output],
                },
                wallpaper: Wallpaper::new(WallpaperSource::Path {
                    path: FilePath::new("/fixture").unwrap(),
                }),
            },
        )
        .unwrap();
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let Message::Accepted { key } = client.receive().unwrap() else {
        panic!()
    };
    let session = loop {
        server.tick().unwrap();
        if let Ok(id) = presented.try_recv() {
            break id;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    };
    let before = reader.read().unwrap();
    events.lock().unwrap().extend([
        BackendEvent::Presented { session },
        BackendEvent::Released { session },
    ]);
    lost.store(true, Ordering::Release);
    assert!(server.tick().is_err());
    drop(server);
    assert!(client.receive().is_err());
    assert_eq!(reader.read().unwrap(), before);
    let mut restarted = Server::bind(&endpoint).unwrap();
    let mut client = Client::connect(endpoint.socket(), Duration::from_secs(2)).unwrap();
    client
        .send(
            RequestId::new("old").unwrap(),
            None,
            Operation::Result { target: key },
        )
        .unwrap();
    for _ in 0..4 {
        restarted.tick().unwrap();
    }
    assert!(matches!(
        client.receive().unwrap(),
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
fn owner_loss_is_not_closure_destruction_completion() {
    use wallpaperengine_app::daemon::threaded_backend::ShutdownState;
    struct Lost;
    impl Backend for Lost {
        fn restart_required(&self) -> bool {
            true
        }
        fn supports(&self, _: &Operation) -> bool {
            false
        }
        fn command(&mut self, _: BackendCommand) {}
        fn tick(&mut self) {}
        fn poll(&mut self) -> Option<BackendEvent> {
            None
        }
    }
    let (entered, waiting) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let backend = ThreadedBackend::spawn(
        |_| false,
        move |worker| {
            worker.run(&mut Lost);
            entered.send(()).unwrap();
            gate.recv_timeout(Duration::from_secs(3)).unwrap();
        },
    )
    .unwrap();
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    let receipt = backend.shutdown();
    assert_eq!(receipt.state(), ShutdownState::OwnerLost);
    assert!(
        !receipt.is_finished(),
        "failed owner still has destructors running"
    );
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !receipt.is_finished() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(receipt.state(), ShutdownState::OwnerLost);
}
