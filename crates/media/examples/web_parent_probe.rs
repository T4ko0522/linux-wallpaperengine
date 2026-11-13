use std::{
    fs,
    os::fd::{AsRawFd, FromRawFd},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use wallpaperengine_media::web;

fn publish(dir: &Path, name: &str, report: serde_json::Value) {
    let tmp = dir.join(format!("{name}.tmp"));
    fs::write(&tmp, serde_json::to_vec(&report).unwrap()).unwrap();
    fs::rename(tmp, dir.join(name)).unwrap();
}

fn fd_count() -> usize {
    fs::read_dir("/proc/self/fd").unwrap().count()
}

fn configure_sigchld() {
    let Ok(mode) = std::env::var("WEB_HOST_TEST_SIGCHLD") else {
        return;
    };
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        libc::sigemptyset(&mut action.sa_mask);
        match mode.as_str() {
            "ignore" => action.sa_sigaction = libc::SIG_IGN,
            "no-cldwait" => {
                action.sa_sigaction = libc::SIG_DFL;
                action.sa_flags = libc::SA_NOCLDWAIT;
            }
            _ => panic!("unknown SIGCHLD test mode"),
        }
        assert_eq!(
            libc::sigaction(libc::SIGCHLD, &action, std::ptr::null_mut()),
            0
        );
    }
}

fn inheritable_sentinel(dir: &Path) -> Option<fs::File> {
    std::env::var_os("WEB_HOST_TEST_INHERIT_FD")?;
    let file = fs::File::create(dir.join("sentinel")).unwrap();
    // Keep the sentinel clear of the Web host's reserved descriptors.
    unsafe {
        let fd = libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 32);
        assert!(fd >= 32);
        assert_eq!(libc::fcntl(fd, libc::F_GETFD), 0);
        Some(fs::File::from_raw_fd(fd))
    }
}

fn main() {
    configure_sigchld();
    let args: Vec<_> = std::env::args_os().collect();
    assert_eq!(args.len(), 4);
    let dir = Path::new(&args[3]);
    let _sentinel = inheritable_sentinel(dir);
    let extent = web::Extent::new(160, 96).unwrap();
    let mut config =
        web::SessionConfig::new(PathBuf::from(&args[1]), PathBuf::from(&args[2]), extent);
    config.properties = serde_json::json!({"fixturetoggle":{"value":true}});
    let budget = web::SharedBudget::default();
    let baseline_fds = fd_count();
    // A process launched by a short-lived Rust thread must stay alive.
    let spawn_budget = budget.clone();
    let mut session = thread::spawn(move || web::Session::spawn(config, spawn_budget))
        .join()
        .unwrap()
        .unwrap();
    publish(
        dir,
        "started",
        serde_json::json!({
            "init": session.supervisor_pid(),
            "image": budget.used(),
            "cpu": budget.cpu_used(),
            "sessions": budget.sessions(),
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while !dir.join("poll").exists() {
        assert!(Instant::now() < deadline, "probe was not released to poll");
        thread::sleep(Duration::from_millis(2));
    }

    let mut ready = false;
    let mut requested = false;
    let mut poll_errors = Vec::new();
    let (reason, worker_status) = loop {
        match session.poll() {
            Ok(Some(report)) => break (format!("{:?}", report.reason), report.worker_status),
            Ok(None) => {}
            Err(error) => poll_errors.push(error.to_string()),
        }
        if !ready && let Some(frame) = session.latest_frame().unwrap() {
            let pixel = (48 * 160 + 120) * 4;
            if frame.pixels()[pixel..pixel + 4] == [80, 160, 40, 255] {
                publish(
                    dir,
                    "ready",
                    serde_json::json!({ "inner_worker": session.namespace_worker_pid() }),
                );
                ready = true;
            }
        }
        if dir.join("stop").exists() && !requested {
            session.request_stop().unwrap();
            requested = true;
        }
        assert!(
            Instant::now() < deadline,
            "probe did not observe terminal cleanup"
        );
        thread::sleep(Duration::from_millis(2));
    };
    let failure = session.failure().map(str::to_owned);
    drop(session);
    publish(
        dir,
        "done",
        serde_json::json!({
            "reason": reason,
            "worker_status": worker_status,
            "failure": failure,
            "poll_errors": poll_errors,
            "image": budget.used(),
            "cpu": budget.cpu_used(),
            "sessions": budget.sessions(),
            "fd_delta": fd_count() as isize - baseline_fds as isize,
        }),
    );
}
