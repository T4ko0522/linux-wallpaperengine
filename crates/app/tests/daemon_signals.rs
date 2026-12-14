mod support;
use std::{
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    process::{Child, Command},
    time::{Duration, Instant},
};
use wallpaperengine_app::daemon::Endpoint;

struct Reap(Child);
impl Drop for Reap {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

#[test]
fn disabled_autostart_exits_without_a_display() {
    let temp = support::TempDir::new();
    let child = Command::new(env!("CARGO_BIN_EXE_wallpaperengine-app"))
        .arg("--autostart")
        .env("XDG_STATE_HOME", temp.dir("state"))
        .env("XDG_CONFIG_HOME", temp.dir("config"))
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
}

#[test]
fn enabled_autostart_starts_the_desktop_daemon() {
    use wallpaperengine_runtime::settings::{GeneralPatch, SettingsStore};
    let temp = support::TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let settings = temp.dir("config");
    SettingsStore::open(settings.join("linux-wallpaperengine"))
        .unwrap()
        .update_general(GeneralPatch {
            autostart: Some(true),
            ..Default::default()
        })
        .unwrap();

    let display = temp.0.join("autostart-display");
    let _display = UnixListener::bind(&display).unwrap();
    let endpoint = Endpoint::for_wayland(&temp.0, &display).unwrap();
    let mut child = Reap(
        Command::new(env!("CARGO_BIN_EXE_wallpaperengine-app"))
            .arg("--autostart")
            .env("XDG_RUNTIME_DIR", &temp.0)
            .env("WAYLAND_DISPLAY", &display)
            .env("XDG_STATE_HOME", temp.dir("state"))
            .env("XDG_CONFIG_HOME", settings)
            .env_remove("DISPLAY")
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while UnixStream::connect(endpoint.socket()).is_err() {
        assert!(child.0.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(unsafe { libc::kill(child.0.id() as i32, libc::SIGTERM) }, 0);
    assert!(child.0.wait().unwrap().success());
}

#[test]
fn daemon_signals_exit_through_normal_cleanup_before_audio_initialization() {
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let temp = support::TempDir::new();
        std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        let display = temp.0.join("signal-display");
        let _display = UnixListener::bind(&display).unwrap();
        let endpoint = Endpoint::for_wayland(&temp.0, &display).unwrap();
        let mut child = Reap(
            Command::new(env!("CARGO_BIN_EXE_wallpaperengine-app"))
                .arg("--daemon")
                .env("XDG_RUNTIME_DIR", &temp.0)
                .env("WAYLAND_DISPLAY", &display)
                .env_remove("DISPLAY")
                .env_remove("DBUS_SESSION_BUS_ADDRESS")
                .env("XDG_STATE_HOME", temp.dir("state"))
                .env("XDG_CONFIG_HOME", temp.dir("config"))
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while UnixStream::connect(endpoint.socket()).is_err() {
            assert!(child.0.try_wait().unwrap().is_none());
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        // Child remains unreaped, so its PID cannot be recycled.
        assert_eq!(unsafe { libc::kill(child.0.id() as i32, signal) }, 0);
        let status = loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "daemon ignored termination");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(status.success(), "daemon bypassed cleanup: {status}");
        drop(wallpaperengine_app::daemon::Server::bind(&endpoint).unwrap());
    }
}

#[test]
fn threaded_execution_drains_before_unlock_and_reports_cleanup_failure() {
    use wallpaperengine_app::daemon::{
        Backend, BackendCommand, BackendEvent, Server, SettingsExecution,
        threaded_backend::ThreadedBackend,
    };
    use wallpaperengine_protocol::{Operation, OutputId};
    use wallpaperengine_runtime::settings::SettingsStore;
    struct Idle;
    impl Backend for Idle {
        fn supports(&self, _: &Operation) -> bool {
            false
        }
        fn command(&mut self, _: BackendCommand) {}
        fn tick(&mut self) {}
        fn poll(&mut self) -> Option<BackendEvent> {
            None
        }
    }
    for (fail, early_loss) in [(false, false), (true, false), (false, true)] {
        let temp = support::TempDir::new();
        std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        let endpoint = Endpoint::new(&temp.0, "threaded-shutdown").unwrap();
        let store = SettingsStore::open(temp.0.join("settings")).unwrap();
        let (entered, waiting) = std::sync::mpsc::channel();
        let (release, gate) = std::sync::mpsc::channel();
        let (done, outcome) = std::sync::mpsc::channel();
        let target = endpoint.clone();
        let control = std::thread::spawn(move || {
            let backend = ThreadedBackend::spawn(
                |_| false,
                move |worker| {
                    if early_loss {
                        drop(worker);
                    } else {
                        worker.run(&mut Idle);
                    }
                    entered.send(()).unwrap();
                    gate.recv_timeout(Duration::from_secs(3)).unwrap();
                    assert!(!fail, "injected owner cleanup failure");
                },
            )
            .unwrap();
            let execution =
                SettingsExecution::new(OutputId::new("test").unwrap(), store, backend).unwrap();
            done.send(
                Server::with_execution(&target, execution)
                    .unwrap()
                    .run_until(|| !early_loss),
            )
            .unwrap();
        });
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        let still_draining = matches!(
            outcome.recv_timeout(Duration::from_millis(40)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        );
        let lock_held =
            matches!(Server::bind(&endpoint), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
        let listener_closed = UnixStream::connect(endpoint.socket()).is_err();
        release.send(()).unwrap();
        control.join().unwrap();
        assert!(still_draining, "shutdown returned before owner destruction");
        assert!(lock_held, "lock released before owner destruction");
        assert!(listener_closed, "new connections admitted during shutdown");
        assert_eq!(
            outcome
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .is_err(),
            fail || early_loss
        );
        drop(Server::bind(&endpoint).unwrap());
    }
}

#[test]
fn custom_daemon_config_controls_client_writes_and_reload() {
    use std::fs;
    let temp = support::TempDir::new();
    fs::set_permissions(&temp.0, fs::Permissions::from_mode(0o700)).unwrap();
    let display = temp.0.join("config-display");
    let _display = UnixListener::bind(&display).unwrap();
    let path = temp.0.join("custom.json");
    fs::write(&path, r#"{"playback":{"fps":55}}"#).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wallpaperengine-app"));
        cmd.env("XDG_STATE_HOME", temp.dir("state"))
            .env("XDG_CONFIG_HOME", temp.dir("config"))
            .env("XDG_RUNTIME_DIR", &temp.0)
            .env("WAYLAND_DISPLAY", &display)
            .env_remove("DISPLAY");
        cmd
    };
    assert!(
        command()
            .arg("--check-config")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let mut child = Reap(
        command()
            .args(["--daemon", "--config"])
            .arg(&path)
            .spawn()
            .unwrap(),
    );
    let endpoint = Endpoint::for_wayland(&temp.0, &display).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while UnixStream::connect(endpoint.socket()).is_err() {
        assert!(child.0.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let dump = command().arg("--dump-config").output().unwrap();
    assert!(
        dump.status.success(),
        "{}",
        String::from_utf8_lossy(&dump.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&dump.stdout).unwrap()["playback"]["fps"],
        55
    );
    let change = || {
        command()
            .args(["--set-config", r#"{"playback":{"fps":33}}"#])
            .output()
            .unwrap()
    };
    assert!(!change().status.success());
    assert!(command().arg("--reload").status().unwrap().success());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(change().status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&path).unwrap()).unwrap()["playback"]
            ["fps"],
        33
    );
    assert!(
        !temp
            .0
            .join("config/linux-wallpaperengine/config.json")
            .exists()
    );
}
