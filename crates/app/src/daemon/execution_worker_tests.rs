use super::*;
use std::{
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    time::Duration,
};

#[test]
fn drop_waits_for_started_accept_and_does_not_run_queued_accepts() {
    let path = std::env::temp_dir().join(format!("lwe-settings-drain-{}", std::process::id()));
    let store = SettingsStore::open(&path).unwrap();
    let output = OutputId::new("worker-output").unwrap();
    let worker = Worker::new(
        SettingsStore::open(&path).unwrap(),
        output.clone(),
        vec![output.clone()],
    )
    .unwrap();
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
    assert!(worker.submit(Job::Accept(key.clone(), change())).is_ok());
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
    assert!(worker.submit(Job::Accept(key, change())).is_ok());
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
        serde_json::from_slice(&std::fs::read(path.join("settings.json")).unwrap()).unwrap();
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
    let mut worker = Worker::new(
        SettingsStore::open(&path).unwrap(),
        OutputId::new("pressure").unwrap(),
        vec![OutputId::new("pressure").unwrap()],
    )
    .unwrap();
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
