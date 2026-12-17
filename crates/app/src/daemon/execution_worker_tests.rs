use super::*;
use std::{
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    time::Duration,
};

#[test]
fn reassigning_one_span_member_prepares_without_changing_saved_assignments() {
    #[derive(Default)]
    struct RenderBoundary {
        prepared: Option<NativeId>,
        events: VecDeque<BackendEvent>,
    }
    impl Backend for RenderBoundary {
        fn supports(&self, _: &Operation) -> bool {
            true
        }
        fn command(&mut self, command: BackendCommand) {
            if let BackendCommand::Prepare { session, .. } = command {
                self.prepared = Some(session);
            }
        }
        fn tick(&mut self) {}
        fn poll(&mut self) -> Option<BackendEvent> {
            self.events.pop_front()
        }
    }

    let path =
        std::env::temp_dir().join(format!("lwe-settings-reassignment-{}", std::process::id()));
    let store = SettingsStore::open(&path).unwrap();
    let first = OutputId::new("first").unwrap();
    let second = OutputId::new("second").unwrap();
    let old = Wallpaper {
        workshop_id: None,
        source: WallpaperSource::Path {
            path: FilePath::new("/old").unwrap(),
        },
        properties: vec![],
        overrides: Default::default(),
        raw_properties: vec![],
        playback: Default::default(),
        presentation: Default::default(),
        assets_override: None,
    };
    let outputs = vec![first.clone(), second];
    let existing = store
        .accept(Change::Switch {
            target: SelectionTarget::Span {
                outputs: outputs.clone(),
            },
            wallpaper: Box::new(old.clone()),
        })
        .unwrap();
    let before = store.persist(&existing).unwrap();
    let target = SelectionTarget::Independent {
        outputs: vec![first],
    };
    let mut execution = SettingsExecution::group(
        target.clone(),
        store.clone(),
        RenderBoundary::default(),
        before.clone(),
        false,
    )
    .unwrap();
    let boot = BootId::new("reassignment").unwrap();
    let mut ledger = Ledger::new(boot.clone(), Clock(Instant::now()));
    let mut hub = StateHub::new(boot, Default::default());
    let mut replacement = old;
    replacement.source = WallpaperSource::Path {
        path: FilePath::new("/new").unwrap(),
    };
    let operation = Operation::Select {
        target,
        wallpaper: replacement,
    };
    let scope = ledger.acquire_client().unwrap().scope;
    let key = ledger
        .submit(
            validate(Message::Request {
                id: RequestId::new("new").unwrap(),
                scope: Some(scope),
                operation: Box::new(operation.clone()),
            })
            .unwrap(),
        )
        .unwrap();
    execution.admit_reassignment(key.clone(), operation, outputs.into_iter().collect());
    execution.start(ledger.next_dispatch().unwrap());
    let deadline = Instant::now() + Duration::from_secs(3);
    let session = loop {
        let completions = execution.tick(&mut ledger, &mut hub).unwrap();
        assert!(completions.is_empty(), "{completions:?}");
        if let Some(session) = execution.backend().prepared {
            break session;
        }
        assert!(Instant::now() < deadline, "preparation was not started");
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(store.read().unwrap(), before);
    execution.backend_mut().events.extend([
        BackendEvent::Failed {
            session,
            reason: "test render failure".into(),
        },
        BackendEvent::Released { session },
    ]);
    let completions = execution.tick(&mut ledger, &mut hub).unwrap();
    assert!(matches!(
        completions.as_slice(),
        [message] if matches!(
            message.message(),
            Message::Completed {
                key: completed,
                outcome: TerminalOutcome::Failed { effect: FailureEffect::Unchanged, .. },
            } if completed == &key
        )
    ));
    assert_eq!(store.read().unwrap(), before);
    execution.shutdown().unwrap();
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn drop_waits_for_started_accept_and_does_not_run_queued_accepts() {
    let path = std::env::temp_dir().join(format!("lwe-settings-drain-{}", std::process::id()));
    let store = SettingsStore::open(&path).unwrap();
    let output = OutputId::new("worker-output").unwrap();
    let worker = Worker::new(SettingsStore::open(&path).unwrap()).unwrap();
    assert!(matches!(
        worker
            .receive
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(3))
            .unwrap(),
        Reply::Initial(Ok(_))
    ));
    let lock = std::fs::File::open(path.join("settings.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let key = RequestKey {
        scope: ClientScope {
            boot_id: BootId::new("old-boot").unwrap(),
            client_id: ClientId::new("client").unwrap(),
        },
        request_id: RequestId::new("first").unwrap(),
    };
    let change = || Change::Stop {
        outputs: vec![output.clone()],
    };
    let allowed = || [output.clone()].into_iter().collect();
    assert!(
        worker
            .submit(Job::Accept(key.clone(), change(), allowed()))
            .is_ok()
    );
    // Observe the actual flock waiter on this unique inode. No guessed delay is
    // used to decide whether the mutation has started.
    let metadata = lock.metadata().unwrap();
    let lock_identity = format!(
        "{:02x}:{:02x}:{}",
        libc::major(metadata.dev()),
        libc::minor(metadata.dev()),
        metadata.ino()
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let locks = std::fs::read_to_string("/proc/locks").unwrap();
        if locks.lines().any(|line| {
            line.contains("->") && line.split_whitespace().any(|field| field == lock_identity)
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "settings operation never entered flock"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(worker.submit(Job::Accept(key, change(), allowed())).is_ok());
    let (done, finished) = mpsc::channel();
    let owner = std::thread::spawn(move || {
        drop(worker);
        done.send(()).unwrap();
    });
    let early = finished.recv_timeout(Duration::from_millis(40)).is_ok();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    if !early {
        finished.recv_timeout(Duration::from_secs(3)).unwrap();
    }
    owner.join().unwrap();
    // Acquiring the same store lock also lets the old implementation finish its
    // in-flight write before the Red test removes this private directory.
    let snapshot = store.read().unwrap();
    let document: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.join("state.json")).unwrap()).unwrap();
    std::fs::remove_dir_all(path).unwrap();
    assert!(!early, "worker lifetime escaped its owner");
    assert_eq!(document["next_request"], 1);
    assert_eq!(document["requests"][output.as_str()], 1);
    assert!(
        snapshot.intents.is_empty(),
        "Accept must not persist Stop intent"
    );
    assert_eq!(snapshot.generation, ConfigGeneration(0));
}

#[test]
fn shutdown_disconnects_reply_backpressure_and_is_idempotent() {
    let path = std::env::temp_dir().join(format!("lwe-settings-pressure-{}", std::process::id()));
    let mut worker = Worker::new(SettingsStore::open(&path).unwrap()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    // Initial + CAPACITY replies exhaust the reply queue; another CAPACITY
    // requests can remain queued. Joining without closing the receiver hangs.
    for _ in 0..CAPACITY * 2 {
        while worker.submit(Job::Read).is_err() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let (done, finished) = mpsc::channel();
    let owner = std::thread::spawn(move || {
        worker.finish().unwrap();
        worker.finish().unwrap();
        assert!(worker.submit(Job::Read).is_err());
        done.send(()).unwrap();
    });
    finished.recv_timeout(Duration::from_secs(3)).unwrap();
    owner.join().unwrap();
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn worker_panic_is_reported_even_on_repeated_finish() {
    // Fault at the thread boundary: production SettingsStore operations return
    // errors, so exercise an unexpected worker unwind without corrupting files.
    let (send, jobs) = mpsc::sync_channel(CAPACITY);
    let (_results, receive) = mpsc::sync_channel(CAPACITY);
    let thread = std::thread::spawn(move || {
        assert!(jobs.recv().is_err());
        panic!("injected settings worker unwind");
    });
    let mut worker = Worker {
        send: Some(send),
        receive: Some(receive),
        stopping: Arc::new(AtomicBool::new(false)),
        thread: Some(thread),
        failed: false,
    };
    assert!(worker.finish().is_err());
    assert!(worker.finish().is_err());
}

#[test]
fn unexpected_settings_worker_exit_requires_restart_without_completing_pending_work() {
    struct Idle;
    impl Backend for Idle {
        fn supports(&self, _: &Operation) -> bool {
            true
        }
        fn command(&mut self, _: BackendCommand) {}
        fn tick(&mut self) {}
        fn poll(&mut self) -> Option<BackendEvent> {
            None
        }
    }
    let path = std::env::temp_dir().join(format!("lwe-worker-exit-{}", std::process::id()));
    let mut execution = SettingsExecution::new(
        OutputId::new("exit-output").unwrap(),
        SettingsStore::open(&path).unwrap(),
        Idle,
    )
    .unwrap();
    execution.worker.finish().unwrap();
    let (send, _jobs) = mpsc::sync_channel(CAPACITY);
    let (results, receive) = mpsc::sync_channel(CAPACITY);
    let thread = std::thread::spawn(move || {
        drop(results);
        panic!("injected settings worker exit");
    });
    while !thread.is_finished() {
        std::thread::yield_now();
    }
    execution.worker = Worker {
        send: Some(send),
        receive: Some(receive),
        stopping: Arc::new(AtomicBool::new(false)),
        thread: Some(thread),
        failed: false,
    };
    let boot = BootId::new("worker-exit").unwrap();
    let mut ledger = Ledger::new(boot.clone(), Clock(Instant::now()));
    let scope = ledger.acquire_client().unwrap().scope;
    let key = ledger
        .submit(
            validate(Message::Request {
                id: RequestId::new("pending").unwrap(),
                scope: Some(scope),
                operation: Box::new(Operation::Resume {
                    targets: Targets::All {},
                }),
            })
            .unwrap(),
        )
        .unwrap();
    let mut hub = StateHub::new(boot, Default::default());
    assert!(execution.restart_required());
    assert_eq!(execution.tick(&mut ledger, &mut hub), Err(ErrorCode::Io));
    assert_eq!(ledger.result(&key), ResultState::Pending {});
    assert!(execution.shutdown().is_err());
    std::fs::remove_dir_all(path).unwrap();
}
