use super::wake::Wake;
use std::{
    ffi::CString,
    fs::File,
    io::{self, Write},
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

unsafe extern "C" {
    fn lwe_web_spawn(
        executable: *const libc::c_char,
        argv: *const *const libc::c_char,
        envp: *const *const libc::c_char,
        control: i32,
        supervision: i32,
        image: i32,
        parent_pidfd: i32,
        gate_read: i32,
        gate_write: i32,
        pidfd: *mut i32,
    ) -> i32;
}

pub(crate) struct Launch {
    executable: CString,
    environment: Vec<CString>,
    control: File,
    supervision: File,
    image: File,
    parent: OwnedFd,
    #[cfg(test)]
    pub(crate) fault: Option<(u8, bool)>,
    #[cfg(test)]
    pub(crate) pause_stage: Option<(u8, std::path::PathBuf)>,
    #[cfg(test)]
    pub(crate) observed: std::sync::Arc<std::sync::atomic::AtomicU32>,
}
impl Launch {
    pub(crate) fn new(host: &Path, control: i32, supervision: i32, image: i32) -> io::Result<Self> {
        let executable = CString::new(host.canonicalize()?.as_os_str().as_bytes())
            .map_err(|_| io::Error::other("NUL in helper path"))?;
        let environment = std::env::vars_os()
            .map(|(key, value)| {
                let mut entry = key.as_bytes().to_vec();
                entry.push(b'=');
                entry.extend(value.as_bytes());
                CString::new(entry).map_err(|_| io::Error::other("NUL in environment"))
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            executable,
            environment,
            control: duplicate(control)?,
            supervision: duplicate(supervision)?,
            image: duplicate(image)?,
            parent: pidfd(std::process::id())?,
            #[cfg(test)]
            fault: None,
            #[cfg(test)]
            pause_stage: None,
            #[cfg(test)]
            observed: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
        })
    }

    pub(crate) fn use_wayland_display(&mut self, path: &Path) -> io::Result<()> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "CEF Wayland display must be an absolute socket path",
            ));
        }
        let mut entry = b"WAYLAND_DISPLAY=".to_vec();
        entry.extend(path.as_os_str().as_bytes());
        let entry =
            CString::new(entry).map_err(|_| io::Error::other("NUL in Wayland socket path"))?;
        // The worker has its own connection. An inherited WAYLAND_SOCKET FD
        // would have been closed at the namespace boundary.
        self.environment.retain(|value| {
            let name = value.to_bytes();
            !name.starts_with(b"WAYLAND_DISPLAY=") && !name.starts_with(b"WAYLAND_SOCKET=")
        });
        self.environment.push(entry);
        Ok(())
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Exit {
    /// Raw wait status, absent if another component consumed SIGCHLD status.
    pub(crate) status: Option<i32>,
}
/// The init is a direct child created atomically with its pidfd. Only the
/// long-lived reaper thread creates it; no Rust code executes in the child.
pub(crate) struct Process {
    pub(crate) pid: u32,
    fd: OwnedFd,
    exit: Mutex<Option<Exit>>,
    deadline: Mutex<Option<Instant>>,
    stop_wake: Wake,
    pub(crate) forced: AtomicBool,
}
impl Process {
    pub(crate) fn spawn(launch: Launch) -> io::Result<Self> {
        let stop_wake = Wake::new()?;
        let procfs = validate_procfs()?;
        let mut pipes = [-1; 2];
        if unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                0,
                pipes.as_mut_ptr(),
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let read = unsafe { OwnedFd::from_raw_fd(pipes[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(pipes[1]) };
        let parent = duplicate(launch.parent.as_raw_fd())?;
        let argv = [
            launch.executable.as_ptr(),
            c"--namespace-init".as_ptr(),
            std::ptr::null(),
        ];
        let mut envp: Vec<_> = launch.environment.iter().map(|v| v.as_ptr()).collect();
        envp.push(std::ptr::null());
        let mut raw_fd = -1;
        let pid = unsafe {
            lwe_web_spawn(
                launch.executable.as_ptr(),
                argv.as_ptr(),
                envp.as_ptr(),
                launch.control.as_raw_fd(),
                launch.supervision.as_raw_fd(),
                launch.image.as_raw_fd(),
                parent.as_raw_fd(),
                read.as_raw_fd(),
                write.as_raw_fd(),
                &mut raw_fd,
            )
        };
        if pid < 0 {
            let error = io::Error::last_os_error();
            return Err(io::Error::new(
                error.kind(),
                format!("cannot create Web user/PID/mount namespaces with clone3: {error}"),
            ));
        }
        // No fallible operation between clone success and the cleanup guard.
        let process = Self {
            pid: pid as u32,
            fd: unsafe { OwnedFd::from_raw_fd(raw_fd) },
            exit: Mutex::new(None),
            deadline: Mutex::new(None),
            stop_wake,
            forced: AtomicBool::new(false),
        };
        #[cfg(test)]
        launch.observe(&process, 0)?;
        let uid = unsafe { libc::getuid() };
        let gid = unsafe { libc::getgid() };
        let name = CString::new(pid.to_string()).expect("decimal PID has no NUL");
        let directory_fd = unsafe {
            libc::openat(
                procfs.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if directory_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let directory = unsafe { File::from_raw_fd(directory_fd) };
        // Pin procfs to this task before checking the kernel identity. Even if
        // SIGCHLD is consumed elsewhere, PID reuse cannot redirect map writes.
        if process.tick()? {
            return Err(io::Error::other("namespace init exited before ID mapping"));
        }
        #[cfg(test)]
        launch.observe(&process, 1)?;
        write_mapping(&directory, c"setgroups", b"deny\n")?;
        #[cfg(test)]
        launch.observe(&process, 2)?;
        write_mapping(
            &directory,
            c"uid_map",
            format!("{uid} {uid} 1\n").as_bytes(),
        )?;
        #[cfg(test)]
        launch.observe(&process, 3)?;
        write_mapping(
            &directory,
            c"gid_map",
            format!("{gid} {gid} 1\n").as_bytes(),
        )?;
        #[cfg(test)]
        launch.observe(&process, 4)?;
        if unsafe {
            libc::send(
                write.as_raw_fd(),
                b"A".as_ptr().cast(),
                1,
                libc::MSG_NOSIGNAL,
            )
        } != 1
        {
            return Err(io::Error::last_os_error());
        }
        #[cfg(test)]
        launch.observe(&process, 5)?;
        Ok(process)
    }
    pub(crate) fn stop(&self, timeout: Duration) {
        let mut deadline = self.deadline.lock().unwrap_or_else(|e| e.into_inner());
        if deadline.is_none() {
            *deadline = Some(Instant::now() + timeout);
            self.stop_wake.notify();
        }
    }
    pub(crate) fn poll_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
    /// Wait for this exact process or a newly armed stop deadline. Clearing
    /// precedes the deadline read so a concurrent stop is observed by either
    /// its state or the still-readable notification.
    pub(crate) fn wait(&self) -> io::Result<()> {
        if self.exit().is_some() {
            return Ok(());
        }
        self.stop_wake.clear()?;
        loop {
            let deadline = *self.deadline.lock().unwrap_or_else(|e| e.into_inner());
            let timeout = if self.forced.load(Ordering::Acquire) {
                -1
            } else {
                deadline.map_or(-1, |deadline| {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    i32::try_from(
                        remaining.as_millis()
                            + u128::from(remaining.subsec_nanos() % 1_000_000 != 0),
                    )
                    .unwrap_or(i32::MAX)
                })
            };
            let mut events = [
                libc::pollfd {
                    fd: self.fd.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.stop_wake.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            if unsafe { libc::poll(events.as_mut_ptr(), events.len() as _, timeout) } >= 0 {
                if events
                    .iter()
                    .any(|event| event.revents & (libc::POLLERR | libc::POLLNVAL) != 0)
                {
                    return Err(io::Error::other("invalid Web reaper wait descriptor"));
                }
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
    pub(crate) fn exit(&self) -> Option<Exit> {
        *self.exit.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(crate) fn tick(&self) -> io::Result<bool> {
        if self.exit().is_some() {
            return Ok(true);
        }
        let mut event = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut event, 1, 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if event.revents & libc::POLLIN == 0 {
            let due = self
                .deadline
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|d| Instant::now() >= d);
            if due && !self.forced.load(Ordering::Acquire) {
                self.force()?;
            }
            return Ok(false);
        }
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PIDFD,
                self.fd.as_raw_fd() as u32,
                &mut info,
                libc::WEXITED | libc::WNOHANG,
            )
        };
        let status = if result == 0 {
            if unsafe { info.si_pid() } == 0 {
                return Ok(false);
            }
            Some(match info.si_code {
                libc::CLD_EXITED => (unsafe { info.si_status() }) << 8,
                libc::CLD_DUMPED => (unsafe { info.si_status() }) | 0x80,
                _ => unsafe { info.si_status() },
            })
        } else if io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
            // pidfd readiness proves reclamation, but does not invent an exit reason.
            None
        } else {
            return Err(io::Error::last_os_error());
        };
        *self.exit.lock().unwrap_or_else(|e| e.into_inner()) = Some(Exit { status });
        Ok(true)
    }
    fn force(&self) -> io::Result<()> {
        if unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.fd.as_raw_fd(),
                libc::SIGKILL,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        } < 0
        {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            return Err(e);
        }
        self.forced.store(true, Ordering::Release);
        let _ = writeln!(
            std::io::stderr(),
            "web host: sent SIGKILL to owned namespace init pidfd (pid={})",
            self.pid
        );
        Ok(())
    }
    pub(crate) fn reclaim(&self) {
        *self.deadline.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        self.stop_wake.notify();
        loop {
            match self.tick() {
                Ok(true) => return,
                Ok(false) => {
                    if self.wait().is_ok() {
                        continue;
                    }
                }
                Err(e) => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "web host: awaiting verified init reclamation: {e}"
                    );
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if self.exit().is_none() {
            self.reclaim();
        }
    }
}
pub(crate) fn pidfd(pid: u32) -> io::Result<OwnedFd> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
    }
}
fn duplicate(fd: i32) -> io::Result<File> {
    let fd = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10) };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn write_mapping(directory: &File, name: &std::ffi::CStr, bytes: &[u8]) -> io::Result<()> {
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    loop {
        let count = unsafe { libc::write(fd.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
        if count == bytes.len() as isize {
            return Ok(());
        }
        if count < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        return Err(io::Error::other("short namespace ID mapping write"));
    }
}

#[cfg(test)]
impl Launch {
    fn observe(&self, process: &Process, stage: u8) -> io::Result<()> {
        self.observed.store(process.pid, Ordering::Release);
        if let Some((at, marker)) = &self.pause_stage {
            if *at == stage {
                std::fs::write(marker, process.pid.to_string())?;
                loop {
                    std::thread::park();
                }
            }
        }
        if let Some((at, panic)) = self.fault {
            if at == stage {
                if panic {
                    panic!("injected startup unwind at {stage}");
                }
                return Err(io::Error::other(format!(
                    "injected startup failure at {stage}"
                )));
            }
        }
        Ok(())
    }
}

fn validate_procfs() -> io::Result<File> {
    use std::io::Read;
    let root = File::open("/proc")?;
    let fd = unsafe {
        libc::openat(
            root.as_raw_fd(),
            c"self/status".as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut status = unsafe { File::from_raw_fd(fd) };
    let mut info: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(root.as_raw_fd(), &mut info) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if info.f_type != libc::PROC_SUPER_MAGIC {
        return Err(io::Error::other("process status is not procfs"));
    }
    let mut text = String::new();
    (&mut status).take(65536).read_to_string(&mut text)?;
    let own_pid = unsafe { libc::getpid() } as u32;
    let identifiers = text
        .lines()
        .find_map(|line| line.strip_prefix("NSpid:"))
        .map(|line| {
            line.split_whitespace()
                .map(str::parse::<u32>)
                .collect::<Result<Vec<_>, _>>()
        });
    // NSpid contains one entry per level from the procfs mount namespace to
    // the task's namespace. Count levels, not just matching numeric PIDs.
    if !matches!(identifiers, Some(Ok(ref ids)) if ids.as_slice() == [own_pid]) {
        return Err(io::Error::other(
            "procfs PID namespace does not match caller",
        ));
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sleeping_process() -> (std::process::Child, Process) {
        let child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let process = Process {
            pid,
            fd: pidfd(pid).unwrap(),
            exit: Mutex::new(None),
            deadline: Mutex::new(None),
            stop_wake: Wake::new().unwrap(),
            forced: AtomicBool::new(false),
        };
        (child, process)
    }

    #[test]
    fn idle_reaper_wait_wakes_for_stop_and_preserves_its_deadline() {
        let (child, process) = sleeping_process();
        let process = std::sync::Arc::new(process);
        let waiter = process.clone();
        let (entered, ready) = std::sync::mpsc::channel();
        let (completed, result) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            assert!(!waiter.tick().unwrap());
            entered.send(()).unwrap();
            waiter.wait().unwrap();
            completed.send(()).unwrap();
        });
        ready.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(result.recv_timeout(Duration::from_millis(30)).is_err());
        process.stop(Duration::from_millis(80));
        result.recv_timeout(Duration::from_secs(1)).unwrap();
        thread.join().unwrap();
        let first = *process.deadline.lock().unwrap();
        process.stop(Duration::ZERO);
        assert_eq!(*process.deadline.lock().unwrap(), first);
        while !process.tick().unwrap() {
            process.wait().unwrap();
        }
        assert!(process.forced.load(Ordering::Acquire));
        assert!(!std::path::Path::new(&format!("/proc/{}", child.id())).exists());
    }

    #[test]
    fn pidfd_exit_wakes_idle_reaper_without_a_stop_request() {
        let (mut child, process) = sleeping_process();
        child.kill().unwrap();
        process.wait().unwrap();
        assert!(process.tick().unwrap());
        assert!(!process.forced.load(Ordering::Acquire));
    }

    #[test]
    fn dma_worker_reopens_the_renderers_named_wayland_socket() -> io::Result<()> {
        let (stream, _peer) = std::os::unix::net::UnixStream::pair()?;
        let mut launch = Launch::new(
            &std::env::current_exe()?,
            stream.as_raw_fd(),
            stream.as_raw_fd(),
            stream.as_raw_fd(),
        )?;
        launch.environment = vec![
            c"WAYLAND_SOCKET=8".to_owned(),
            c"WAYLAND_DISPLAY=wayland-other".to_owned(),
            c"XDG_RUNTIME_DIR=/isolated".to_owned(),
        ];
        launch.use_wayland_display(Path::new("/isolated/wayland-renderer"))?;
        assert_eq!(
            launch.environment,
            [
                c"XDG_RUNTIME_DIR=/isolated".to_owned(),
                c"WAYLAND_DISPLAY=/isolated/wayland-renderer".to_owned(),
            ]
        );
        assert!(launch.use_wayland_display(Path::new("relative")).is_err());
        Ok(())
    }

    #[test]
    fn shutdown_timeout_updates_preserve_an_armed_parent_deadline() {
        let child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let process = Process {
            pid,
            fd: pidfd(pid).unwrap(),
            exit: Mutex::new(None),
            deadline: Mutex::new(None),
            stop_wake: Wake::new().unwrap(),
            forced: AtomicBool::new(false),
        };
        let budget = crate::web::SharedBudget::default();
        budget.set_shutdown_timeout_ms(1000);
        let before = Instant::now();
        process.stop(Duration::from_millis(
            budget.shutdown_timeout_ms(5000) as u64
        ));
        let after = Instant::now();
        let first = *process.deadline.lock().unwrap();
        assert!(first.unwrap() >= before + Duration::from_secs(1));
        assert!(first.unwrap() <= after + Duration::from_secs(1));
        for timeout in [10, 10_000] {
            budget.set_shutdown_timeout_ms(timeout);
            process.stop(Duration::from_millis(
                budget.shutdown_timeout_ms(5000) as u64
            ));
            assert_eq!(*process.deadline.lock().unwrap(), first);
        }
        drop(process);
        drop(child);
    }
    #[test]
    fn unwind_shortens_existing_deadline_and_reaps_the_owned_process() {
        let child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let process = Process {
            pid,
            fd: pidfd(pid).unwrap(),
            exit: Mutex::new(None),
            deadline: Mutex::new(None),
            stop_wake: Wake::new().unwrap(),
            forced: AtomicBool::new(false),
        };
        process.stop(Duration::from_secs(60));
        let before = Instant::now();
        assert!(
            std::panic::catch_unwind(move || {
                let _process = process;
                panic!("injected owner unwind");
            })
            .is_err()
        );
        assert!(before.elapsed() < Duration::from_secs(3));
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        drop(child); // waitid already reaped this exact child; std Child::drop does not signal it.
    }
}
