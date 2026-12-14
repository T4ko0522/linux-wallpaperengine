use super::*;
use std::os::{
    fd::AsRawFd,
    unix::{fs::MetadataExt, net::UnixStream},
};

#[test]
fn shutdown_keeps_singleton_until_settings_io_finishes_and_old_result_is_unknown() {
    for explicit in [true, false] {
        shutdown_case(explicit);
    }
}
fn shutdown_case(explicit: bool) {
    let mut f = Fixture::new();
    let lock = std::fs::File::open(f.temp.0.join("settings/settings.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let accepted = f.submit("accepted-before-exit", select());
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
            "settings I/O never entered flock"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let Fixture {
        server,
        endpoint,
        temp,
        mut client,
        ..
    } = f;
    let (done, finished) = std::sync::mpsc::channel();
    let control = std::thread::spawn(move || {
        let result = if explicit {
            server.run_until(|| true)
        } else {
            drop(server);
            Ok(())
        };
        done.send(result).unwrap();
    });
    let early = finished.recv_timeout(Duration::from_millis(40)).ok();
    let held =
        matches!(Server::bind(&endpoint), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
    let closed = UnixStream::connect(endpoint.socket()).is_err();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    let outcome = early.as_ref().map(|r| r.is_ok()).unwrap_or_else(|| {
        finished
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .is_ok()
    });
    control.join().unwrap();
    assert!(early.is_none(), "Server escaped outstanding settings I/O");
    assert!(
        held && closed,
        "shutdown must close admission while retaining singleton"
    );
    assert!(outcome);
    assert!(
        client.receive().is_err(),
        "shutdown must not synthesize a terminal operation result"
    );
    let read_state = || match std::fs::read(temp.0.join("settings/state.json")) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("could not read saved state: {error}"),
    };
    let bytes = read_state();
    let mut replacement = Server::bind(&endpoint).unwrap();
    let mut client = endpoint.connect().unwrap();
    client
        .send(
            RequestId::new("old-result").unwrap(),
            None,
            Operation::Result { target: accepted },
        )
        .unwrap();
    for _ in 0..4 {
        replacement.tick().unwrap();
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
    assert_eq!(read_state(), bytes);
}
