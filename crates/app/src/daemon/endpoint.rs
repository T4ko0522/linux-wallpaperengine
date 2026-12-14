use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    time::Duration,
};
use wallpaperengine_protocol::{
    Error,
    client::{Client, Endpoint},
};
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}
fn uid() -> u32 {
    unsafe { libc::geteuid() }
}
fn owner_record(meta: &fs::Metadata) -> String {
    format!(
        "wallpaperengine-control-v1\n{}:{}\n",
        meta.dev(),
        meta.ino()
    )
}
pub(super) fn bind(
    endpoint: &Endpoint,
    config: Option<&std::path::Path>,
) -> io::Result<(UnixListener, File)> {
    let directory = endpoint.socket().parent().expect("endpoint directory");
    let meta = fs::symlink_metadata(directory)?;
    if !meta.is_dir()
        || meta.uid() != uid()
        || meta.mode() & 0o077 != 0
        || fs::canonicalize(directory)? != directory
    {
        return Err(invalid("unsafe endpoint directory"));
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(directory.join("daemon.lock"))?;
    let meta = lock.metadata()?;
    if !meta.is_file() || meta.uid() != uid() || meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
        return Err(invalid("unsafe daemon lock file"));
    }
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
        return Err(io::Error::last_os_error());
    }
    lock.set_len(0)?;
    if let Some(path) = config {
        (&lock).write_all(path.as_os_str().as_encoded_bytes())?;
    }
    let owner_path = directory.join("socket.owner");
    let marker = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&owner_path)
    {
        Ok(file) => {
            let meta = file.metadata()?;
            if !meta.is_file()
                || meta.uid() != uid()
                || meta.mode() & 0o077 != 0
                || meta.nlink() != 1
                || meta.len() > 128
            {
                return Err(invalid("unsafe socket ownership record"));
            }
            let mut marker = String::new();
            file.take(128).read_to_string(&mut marker)?;
            if !marker.starts_with("wallpaperengine-control-v1\n") {
                return Err(invalid("unrecognized socket ownership record"));
            }
            Some(marker)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let pin = if let Some(marker) = &marker {
        let lines: Vec<_> = marker.lines().collect();
        if lines.len() != 3
            || !lines[2].starts_with("p-")
            || lines[2].len() > 10
            || !lines[2][2..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid("invalid ownership pin"));
        }
        let path = directory.join(lines[2]);
        match fs::symlink_metadata(&path) {
            Ok(meta)
                if meta.file_type().is_socket()
                    && meta.uid() == uid()
                    && marker == &format!("{}{}\n", owner_record(&meta), lines[2]) =>
            {
                Some((path, meta))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && !endpoint.socket().exists() => None,
            _ => return Err(invalid("ownership pin differs")),
        }
    } else {
        None
    };
    match fs::symlink_metadata(endpoint.socket()) {
        Ok(meta) => {
            if !meta.file_type().is_socket()
                || meta.uid() != uid()
                || !pin.as_ref().is_some_and(|(_, owned)| {
                    owned.dev() == meta.dev() && owned.ino() == meta.ino()
                })
            {
                return Err(invalid("refusing to remove unrelated socket-path file"));
            }
            match Client::connect(endpoint.socket(), Duration::from_secs(1)) {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "live socket already exists",
                    ));
                }
                Err(Error::Io(e)) if e.kind() == io::ErrorKind::ConnectionRefused => {
                    fs::remove_file(endpoint.socket())?
                }
                Err(e) => return Err(io::Error::other(e)),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if let Some((path, _)) = pin {
        fs::remove_file(path)?;
    }
    // Prepare the socket and atomically publish its ownership record before
    // exposing control.sock. A killed starter never leaves an unowned public
    // socket. Unknown files (including abandoned staging names) are not removed.
    let mut random = [0u8; 4];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    let suffix = u32::from_ne_bytes(random);
    let staging = directory.join(format!("s-{suffix:x}"));
    let metadata_staging = directory.join(format!("m-{suffix:x}"));
    let pin_name = format!("p-{suffix:x}");
    let new_pin = directory.join(&pin_name);
    let listener = UnixListener::bind(&staging)?;
    let mut metadata_created = false;
    let mut pin_created = false;
    let result: io::Result<()> = (|| {
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o600))?;
        let meta = fs::symlink_metadata(&staging)?;
        fs::hard_link(&staging, &new_pin)?;
        pin_created = true;
        let mut record = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&metadata_staging)?;
        metadata_created = true;
        record.write_all(format!("{}{}\n", owner_record(&meta), pin_name).as_bytes())?;
        fs::rename(&metadata_staging, &owner_path)?;
        fs::rename(&staging, endpoint.socket())?;
        listener.set_nonblocking(true)?;
        Ok(())
    })();
    // These random paths were created by this invocation under the held lock.
    if result.is_err() {
        let _ = fs::remove_file(&staging);
        if pin_created && !endpoint.socket().exists() {
            let _ = fs::remove_file(&new_pin);
        }
        if metadata_created {
            let _ = fs::remove_file(&metadata_staging);
        }
    }
    result?;
    Ok((listener, lock))
}
pub(super) fn authenticate(socket: &UnixStream) -> io::Result<()> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = std::mem::size_of_val(&cred) as libc::socklen_t;
    // SO_PEERCRED writes exactly ucred bytes into a valid, sized destination.
    let result = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut size,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    if size as usize != std::mem::size_of_val(&cred) || cred.uid != uid() {
        return Err(invalid("peer UID differs"));
    }
    Ok(())
}

/// A stale lock inode survives daemon exit. Only use its path while locked.
pub(super) fn active_config(endpoint: &Endpoint) -> io::Result<Option<std::path::PathBuf>> {
    use std::os::unix::ffi::OsStringExt;
    let path = endpoint.socket().with_file_name("daemon.lock");
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != uid() || meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
        return Err(invalid("unsafe daemon lock"));
    }
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
        return Ok(None);
    }
    let error = io::Error::last_os_error();
    if error.kind() != io::ErrorKind::WouldBlock {
        return Err(error);
    }
    let mut bytes = Vec::new();
    file.take(4096).read_to_end(&mut bytes)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    let config = std::path::PathBuf::from(std::ffi::OsString::from_vec(bytes));
    if !config.is_absolute() {
        return Err(invalid("invalid daemon config path"));
    }
    Ok(Some(config))
}
