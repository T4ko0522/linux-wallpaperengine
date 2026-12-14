use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};
use wallpaperengine_app::daemon::{Endpoint, Server};
use wallpaperengine_protocol::*;

struct Fixture {
    root: std::path::PathBuf,
    running: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "we-cli-process-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let endpoint = Endpoint::new(
            &root,
            &serde_json::to_string(&("x11", ":fixture", "cli-process")).unwrap(),
        )
        .unwrap();
        let mut server = Server::bind(&endpoint).unwrap();
        let running = Arc::new(AtomicBool::new(true));
        let run = running.clone();
        let worker = thread::spawn(move || {
            while run.load(Ordering::Relaxed) {
                server.tick().unwrap();
                thread::sleep(Duration::from_millis(1));
            }
        });
        Self {
            root,
            running,
            worker: Some(worker),
        }
    }
    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wallpaperengine-app"));
        command
            .env("XDG_RUNTIME_DIR", &self.root)
            .env("DISPLAY", ":fixture")
            .env("XDG_SESSION_ID", "cli-process")
            .env_remove("WAYLAND_DISPLAY");
        command
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
        fs::remove_dir_all(&self.root).unwrap();
    }
}
#[test]
fn help_fits_an_80_column_terminal() {
    let output = Command::new(env!("CARGO_BIN_EXE_wallpaperengine-app"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    for line in help.lines() {
        assert!(line.chars().count() <= 80, "line wraps: {line}");
    }
    assert!(help.contains("Usage:"));
    for flag in ["--screen-root", "--resync", "--video-decode-size"] {
        assert!(help.split_whitespace().any(|word| word == flag), "{flag}");
    }
}

#[test]
fn diagnostics_use_correlated_protocol_replies() {
    let fixture = Fixture::new();
    for (flag, kind) in [
        ("--status", "status"),
        ("--resync", "resynced"),
        ("--acquire-client", "client"),
    ] {
        let output = fixture.command().arg(flag).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["result"]["kind"], kind);
    }
    // Dropping the resync connection must not terminate the daemon.
    assert!(
        fixture
            .command()
            .arg("--status")
            .output()
            .unwrap()
            .status
            .success()
    );
}
#[test]
fn unknown_result_has_nonzero_exit_and_requery_key() {
    let fixture = Fixture::new();
    let key = RequestKey {
        scope: ClientScope {
            boot_id: BootId::new("prior-boot").unwrap(),
            client_id: ClientId::new("prior-client").unwrap(),
        },
        request_id: RequestId::new("prior-request").unwrap(),
    };
    let output = fixture
        .command()
        .args(["--result", &serde_json::to_string(&key).unwrap()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("boot_changed"), "{error}");
    assert!(
        error.contains(&serde_json::to_string(&key).unwrap()),
        "{error}"
    );
}
#[test]
fn window_command_reaches_the_daemon_and_reports_rejection() {
    let fixture = Fixture::new();
    let output = fixture
        .command()
        .args(["./wallpaper", "--assets-dir", ".", "--window", "0x0x160x96"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("request rejected"), "{error}");
    assert!(error.contains("unsupported_operation"), "{error}");
}

#[test]
fn live_property_command_reaches_the_daemon_without_a_wallpaper_argument() {
    let fixture = Fixture::new();
    let output = fixture
        .command()
        .args(["--screen-root", "DP-1", "--set-property", "position=100"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("request rejected"), "{error}");
    assert!(error.contains("unsupported_operation"), "{error}");
}
