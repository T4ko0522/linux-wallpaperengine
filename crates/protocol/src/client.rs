//! Synchronous client transport shared by CLI and GUI. Reconnection and mutation
//! retry are explicit caller decisions: transport errors never replay requests.
use crate::*;
use std::{os::unix::net::UnixStream, path::Path, time::Duration};
pub struct Client {
    socket: UnixStream,
    usable: bool,
    cursor: Option<StateCursor>,
}
impl Client {
    pub fn connect(path: &Path, timeout: Duration) -> Result<Self, Error> {
        let fd = rustix::net::socket_with(
            rustix::net::AddressFamily::UNIX,
            rustix::net::SocketType::STREAM,
            rustix::net::SocketFlags::NONBLOCK | rustix::net::SocketFlags::CLOEXEC,
            None,
        )
        .map_err(std::io::Error::from)?;
        let address = rustix::net::SocketAddrUnix::new(path).map_err(std::io::Error::from)?;
        rustix::net::connect(&fd, &address).map_err(std::io::Error::from)?;
        let socket = UnixStream::from(fd);
        socket.set_nonblocking(false)?;
        Self::from_stream(socket, timeout)
    }
    pub fn from_stream(socket: UnixStream, timeout: Duration) -> Result<Self, Error> {
        if rustix::net::sockopt::socket_peercred(&socket)
            .map_err(std::io::Error::from)?
            .uid
            != rustix::process::geteuid()
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "peer UID differs",
            )
            .into());
        }
        socket.set_read_timeout(Some(timeout))?;
        socket.set_write_timeout(Some(timeout))?;
        Ok(Self {
            socket,
            usable: true,
            cursor: None,
        })
    }
    pub fn send(
        &mut self,
        id: RequestId,
        scope: Option<ClientScope>,
        operation: Operation,
    ) -> Result<(), Error> {
        if !self.usable {
            return Err(Error::Poisoned);
        }
        let message = validate(Message::Request {
            id,
            scope,
            operation: Box::new(operation),
        })?;
        let result = FrameWriter::new(&message)?.write_to(&mut self.socket);
        if result.is_err() {
            self.usable = false;
            self.cursor = None;
        }
        result
    }
    pub fn receive(&mut self) -> Result<Message, Error> {
        if !self.usable {
            return Err(Error::Poisoned);
        }
        let result = read_message(&mut self.socket).and_then(|message| {
            let message = message.ok_or(Error::Truncated)?.into_message();
            if matches!(message, Message::Request { .. }) {
                return Err(Error::Invalid("server sent a request"));
            }
            Ok(message)
        });
        if result.is_err() {
            self.usable = false;
            self.cursor = None;
        }
        result.map(|message| {
            match &message {
                Message::Reply {
                    result: QueryResult::Resynced { snapshot },
                    ..
                } => self.cursor = Some(snapshot.cursor.clone()),
                Message::StateChanged { previous, snapshot } => {
                    if self.cursor.as_ref() != Some(previous) {
                        self.cursor = None;
                        return Message::ResyncRequired {
                            boot_id: snapshot.cursor.boot_id.clone(),
                            reason: ResyncReason::RevisionGap,
                        };
                    }
                    self.cursor = Some(snapshot.cursor.clone());
                }
                Message::ResyncRequired { .. } => self.cursor = None,
                _ => {}
            }
            message
        })
    }
    /// Keep the live completion subscription for an accepted long-running
    /// operation. The ordinary read timeout still applies to later requests.
    pub fn receive_blocking(&mut self) -> Result<Message, Error> {
        let timeout = self.socket.read_timeout()?;
        self.socket.set_read_timeout(None)?;
        let message = self.receive();
        self.socket.set_read_timeout(timeout)?;
        message
    }
    /// A new connection and every discontinuity require an explicit Resync.
    pub fn needs_resync(&self) -> bool {
        self.cursor.is_none()
    }
}

use sha2::{Digest, Sha256};
use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt},
    path::PathBuf,
    process::{Command, Stdio},
    time::Instant,
};

#[derive(Clone, Debug)]
pub struct Endpoint {
    directory: PathBuf,
    socket: PathBuf,
    // O_PATH keeps the compositor socket inode alive even after unlink/exit.
    desktop: Option<std::sync::Arc<std::fs::File>>,
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}
fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}
fn private_dir(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.uid() != uid() || meta.mode() & 0o077 != 0 {
        return Err(invalid(
            "runtime directory must be owned by this UID and private (0700)",
        ));
    }
    if fs::canonicalize(path)? != path {
        return Err(invalid(
            "runtime directory must be absolute and contain no symlink components",
        ));
    }
    Ok(())
}

fn daemon_log() -> io::Result<(std::fs::File, PathBuf)> {
    let state = match std::env::var_os("XDG_STATE_HOME") {
        Some(path) if Path::new(&path).is_absolute() => PathBuf::from(path),
        _ => PathBuf::from(
            std::env::var_os("HOME")
                .ok_or_else(|| invalid("HOME or absolute XDG_STATE_HOME is required"))?,
        )
        .join(".local/state"),
    };
    if !state.is_absolute() {
        return Err(invalid("state directory must be absolute"));
    }
    fs::create_dir_all(&state)?;
    let directory = state.join("linux-wallpaperengine");
    match fs::DirBuilder::new().mode(0o700).create(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(&directory)?;
    if !metadata.is_dir() || metadata.uid() != uid() || metadata.mode() & 0o077 != 0 {
        return Err(invalid(
            "daemon log directory must be private and owned by this UID",
        ));
    }
    let path = directory.join("daemon.log");
    let fd = rustix::fs::open(
        &path,
        rustix::fs::OFlags::WRONLY
            | rustix::fs::OFlags::CREATE
            | rustix::fs::OFlags::APPEND
            | rustix::fs::OFlags::CLOEXEC
            | rustix::fs::OFlags::NONBLOCK
            | rustix::fs::OFlags::NOFOLLOW,
        rustix::fs::Mode::from_bits_truncate(0o600),
    )
    .map_err(io::Error::from)?;
    let file = std::fs::File::from(fd);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != uid() || metadata.mode() & 0o077 != 0 {
        return Err(invalid(
            "daemon log must be a private file owned by this UID",
        ));
    }
    Ok((file, path))
}
impl Endpoint {
    pub fn new(runtime_dir: &Path, desktop_identity: &str) -> io::Result<Self> {
        if desktop_identity.is_empty() {
            return Err(invalid("desktop identity is required"));
        }
        private_dir(runtime_dir)?;
        let digest = Sha256::digest(desktop_identity.as_bytes());
        let key: String = digest.iter().map(|v| format!("{v:02x}")).collect();
        let directory = runtime_dir.join(format!("we-{}", &key[..32]));
        match fs::DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        private_dir(&directory)?;
        let socket = directory.join("control.sock");
        if socket.as_os_str().len() >= 108 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Unix socket path is too long",
            ));
        }
        Ok(Self {
            directory,
            socket,
            desktop: None,
        })
    }
    pub fn from_environment() -> io::Result<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .ok_or_else(|| invalid("XDG_RUNTIME_DIR is required"))?;
        let session = std::env::var("XDG_SESSION_ID")
            .ok()
            .filter(|v| !v.is_empty());
        if let Some(display) = std::env::var_os("WAYLAND_DISPLAY").filter(|v| !v.is_empty()) {
            return Self::for_wayland(Path::new(&runtime), Path::new(&display));
        }
        let display = std::env::var("DISPLAY")
            .ok()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| invalid("WAYLAND_DISPLAY or DISPLAY is required"))?;
        let session = session
            .ok_or_else(|| invalid("XDG_SESSION_ID is required for X11 desktop lifetime"))?;
        Self::new(
            Path::new(&runtime),
            &serde_json::to_string(&("x11", display, session)).expect("strings serialize"),
        )
    }
    /// Resolve a Wayland desktop by its actual socket lifetime, not its reusable
    /// display name. A compositor socket must already exist.
    pub fn for_wayland(runtime: &Path, display: &Path) -> io::Result<Self> {
        let path = if display.is_absolute() {
            display.to_path_buf()
        } else {
            runtime.join(display)
        };
        let path = fs::canonicalize(&path).unwrap_or(path);
        let name = path
            .to_str()
            .ok_or_else(|| invalid("non-UTF8 display path"))?;
        let fd = rustix::fs::open(
            &path,
            rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .map_err(io::Error::from)?;
        let file = std::fs::File::from(fd);
        let meta = file.metadata()?;
        if !meta.file_type().is_socket() {
            return Err(invalid("Wayland display is not a socket"));
        }
        let identity = serde_json::to_string(&("wayland", name, meta.dev(), meta.ino()))
            .expect("identity serializes");
        let mut endpoint = Self::new(runtime, &identity)?;
        endpoint.desktop = Some(std::sync::Arc::new(file));
        Ok(endpoint)
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }
    pub fn connect(&self) -> Result<Client, Error> {
        private_dir(&self.directory)?;
        let meta = fs::symlink_metadata(&self.socket)?;
        if !meta.file_type().is_socket() || meta.uid() != uid() || meta.mode() & 0o077 != 0 {
            return Err(
                invalid("endpoint must be a direct private socket owned by this UID").into(),
            );
        }
        Client::connect(&self.socket, Duration::from_secs(5))
    }
    pub fn connect_or_start(
        &self,
        executable: &Path,
    ) -> Result<Client, Box<dyn std::error::Error>> {
        match self.connect() {
            Ok(client) => return Ok(client),
            Err(Error::Io(e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) => {}
            Err(e) => return Err(e.into()),
        }
        let (log, log_path) = daemon_log().map_err(|error| {
            io::Error::new(error.kind(), format!("could not open daemon log: {error}"))
        })?;
        let mut command = Command::new(executable);
        command
            .arg("--daemon")
            .arg("--expected-socket")
            .arg(&self.socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log));
        // The child inherits desktop environment, but not the caller's terminal session.
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        let mut child = command.spawn()?;
        let result = (|| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Ok(client) = self.connect() {
                    return Ok(client);
                }
                if let Some(status) = child.try_wait()? {
                    if !status.success() {
                        return Err(io::Error::other(format!(
                            "daemon startup failed ({status}); see {}",
                            log_path.display()
                        )));
                    }
                }
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("daemon startup timed out; see {}", log_path.display()),
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })();
        match result {
            Ok(client) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                Ok(client)
            }
            Err(error) => {
                // Child has not been handed to any other reaper. kill/wait acts
                // only on this invocation's owned child, never a socket peer PID.
                let _ = child.kill();
                let _ = child.wait();
                Err(error.into())
            }
        }
    }
}
