use std::{
    fs,
    io::ErrorKind,
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt, symlink},
        net::UnixListener,
    },
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use wallpaperengine_protocol::{
    Error, ErrorCode, FrameWriter, Message, Operation, ProtocolError, RequestId, client::Endpoint,
    read_message, validate,
};

struct PrivateDir(PathBuf);

impl PrivateDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let parent = std::env::temp_dir().canonicalize().unwrap();
        loop {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("we-ep-{}-{number}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create test directory: {error}"),
            }
        }
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn permissions(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn endpoint_reuses_an_authenticated_listener() {
    let root = PrivateDir::new();
    let endpoint = Endpoint::new(&root.0, "existing-listener").unwrap();
    let listener = UnixListener::bind(endpoint.socket()).unwrap();
    permissions(endpoint.socket(), 0o600);

    let mut client = endpoint
        .connect_or_start(&root.0.join("missing-daemon"))
        .unwrap();
    let (mut peer, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    client
        .send(
            RequestId::new("status").unwrap(),
            None,
            Operation::Status {},
        )
        .unwrap();
    assert!(matches!(
        read_message(&mut peer).unwrap().unwrap().into_message(),
        Message::Request { operation, .. } if matches!(*operation, Operation::Status {})
    ));
}

#[test]
fn endpoint_rejects_a_socket_accessible_by_other_users() {
    let root = PrivateDir::new();
    let endpoint = Endpoint::new(&root.0, "public-listener").unwrap();
    let _listener = UnixListener::bind(endpoint.socket()).unwrap();
    permissions(endpoint.socket(), 0o666);

    assert!(matches!(
        endpoint.connect(),
        Err(Error::Io(error)) if error.kind() == ErrorKind::PermissionDenied
    ));
    let Err(error) = endpoint.connect_or_start(&root.0.join("missing-daemon")) else {
        panic!("connected to a public socket");
    };
    assert!(matches!(
        error.downcast_ref::<Error>(),
        Some(Error::Io(error)) if error.kind() == ErrorKind::PermissionDenied
    ));
}

#[test]
fn endpoint_rejects_a_runtime_directory_with_symlink_components() {
    let root = PrivateDir::new();
    let actual = root.0.join("actual");
    fs::create_dir(&actual).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(actual.join("runtime"))
        .unwrap();
    let alias = root.0.join("alias");
    symlink(actual, &alias).unwrap();

    let error = Endpoint::new(&alias.join("runtime"), "desktop").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
}

#[test]
fn wayland_endpoint_follows_socket_lifetime() {
    let root = PrivateDir::new();
    let display = Path::new("wayland-test");
    let path = root.0.join(display);
    let first_listener = UnixListener::bind(&path).unwrap();
    let first = Endpoint::for_wayland(&root.0, display).unwrap();
    let absolute = Endpoint::for_wayland(&root.0, &path).unwrap();
    assert_eq!(first.socket(), absolute.socket());

    drop(first_listener);
    fs::remove_file(&path).unwrap();
    let _second_listener = UnixListener::bind(&path).unwrap();
    let second = Endpoint::for_wayland(&root.0, display).unwrap();
    assert_ne!(first.socket(), second.socket());
}

#[test]
fn wayland_endpoint_requires_a_socket() {
    let root = PrivateDir::new();
    fs::write(root.0.join("wayland-test"), "").unwrap();
    let error = Endpoint::for_wayland(&root.0, Path::new("wayland-test")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
}

#[test]
fn endpoint_resolves_desktop_from_environment() {
    if let Ok(case) = std::env::var("LWE_TEST_CLIENT_DESKTOP_CASE") {
        let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
        match case.as_str() {
            "wayland" => {
                let display = Path::new("wayland-test");
                let _listener = UnixListener::bind(runtime.join(display)).unwrap();
                let expected = Endpoint::for_wayland(&runtime, display).unwrap();
                assert_eq!(
                    Endpoint::from_environment().unwrap().socket(),
                    expected.socket()
                );
            }
            "x11" => {
                let expected = Endpoint::new(&runtime, r#"["x11",":55","test-session"]"#).unwrap();
                assert_eq!(
                    Endpoint::from_environment().unwrap().socket(),
                    expected.socket()
                );
            }
            "missing-session" => {
                let error = Endpoint::from_environment().unwrap_err();
                assert_eq!(error.kind(), ErrorKind::PermissionDenied);
                assert!(error.to_string().contains("XDG_SESSION_ID"));
            }
            _ => panic!("unknown desktop fixture: {case}"),
        }
        return;
    }

    let root = PrivateDir::new();
    for case in ["wayland", "x11", "missing-session"] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "endpoint_resolves_desktop_from_environment"])
            .env("LWE_TEST_CLIENT_DESKTOP_CASE", case)
            .env("XDG_RUNTIME_DIR", &root.0)
            .env("DISPLAY", ":55")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("XDG_SESSION_ID");
        if case == "wayland" {
            child.env("WAYLAND_DISPLAY", "wayland-test");
        }
        if case == "x11" {
            child.env("XDG_SESSION_ID", "test-session");
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "{case}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[test]
fn endpoint_connects_to_the_spawned_daemon() {
    if let Some(socket) = std::env::var_os("LWE_TEST_CLIENT_DAEMON_SOCKET") {
        let socket = PathBuf::from(socket);
        let listener = UnixListener::bind(&socket).unwrap();
        permissions(&socket, 0o600);
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let Message::Request { id, operation, .. } =
            read_message(&mut peer).unwrap().unwrap().into_message()
        else {
            panic!("expected a status request");
        };
        let Operation::Status {} = *operation else {
            panic!("unexpected operation")
        };
        let reply = validate(Message::Rejected {
            id: Some(id),
            error: ProtocolError {
                code: ErrorCode::UnsupportedOperation,
                message: "fixture daemon".into(),
            },
        })
        .unwrap();
        FrameWriter::new(&reply)
            .unwrap()
            .write_to(&mut peer)
            .unwrap();
        return;
    }

    if let Some(root) = std::env::var_os("LWE_TEST_CLIENT_STARTUP_ROOT") {
        let root = PathBuf::from(root);
        let endpoint = Endpoint::new(&root, "spawned-daemon").unwrap();
        let executable = root.join("daemon");
        fs::write(
            &executable,
            "#!/bin/sh\n[ \"$#\" -eq 3 ] && [ \"$1\" = --daemon ] && [ \"$2\" = --expected-socket ] || exit 2\nexport LWE_TEST_CLIENT_DAEMON_SOCKET=\"$3\"\nexec \"$LWE_TEST_CLIENT_BIN\" --exact endpoint_connects_to_the_spawned_daemon\n",
        )
        .unwrap();
        permissions(&executable, 0o700);
        let mut client = endpoint.connect_or_start(&executable).unwrap();
        client
            .send(
                RequestId::new("status").unwrap(),
                None,
                Operation::Status {},
            )
            .unwrap();
        assert!(matches!(
            client.receive().unwrap(),
            Message::Rejected { id: Some(id), error } if id == RequestId::new("status").unwrap()
                && error.message == "fixture daemon"
        ));
        return;
    }

    let root = PrivateDir::new();
    let executable = std::env::current_exe().unwrap();
    let output = Command::new(&executable)
        .args(["--exact", "endpoint_connects_to_the_spawned_daemon"])
        .env("LWE_TEST_CLIENT_STARTUP_ROOT", &root.0)
        .env("LWE_TEST_CLIENT_BIN", &executable)
        .env("XDG_STATE_HOME", root.0.join("state"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        fs::read_to_string(root.0.join("state/linux-wallpaperengine/daemon.log"))
            .unwrap_or_default()
    );
}
