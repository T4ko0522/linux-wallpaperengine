use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    sync::{Arc, Weak},
};

/// One coalescing, level-triggered notification shared by the playback owner,
/// its Rust producers, and the native worker.
#[derive(Clone)]
pub(crate) struct Wake(Arc<OwnedFd>);

/// Callers may retain stop receipts without retaining the owner's descriptor.
pub(crate) struct WakeSender(Weak<OwnedFd>);

impl WakeSender {
    pub(crate) fn notify(&self) {
        if let Some(fd) = self.0.upgrade() {
            Wake(fd).notify();
        }
    }
}

impl Wake {
    pub(crate) fn new() -> io::Result<Self> {
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(Arc::new(unsafe { OwnedFd::from_raw_fd(fd) })))
    }
    pub(crate) fn sender(&self) -> WakeSender {
        WakeSender(Arc::downgrade(&self.0))
    }

    pub(crate) fn notify(&self) {
        let value = 1u64;
        loop {
            let written = unsafe {
                libc::write(
                    self.as_raw_fd(),
                    (&value as *const u64).cast(),
                    size_of_val(&value),
                )
            };
            if written == size_of_val(&value) as isize
                || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
            {
                // A full counter is already readable. The descriptor is valid
                // as long as a producer owns this reference.
                return;
            }
        }
    }

    pub(crate) fn clear(&self) -> io::Result<()> {
        let mut value = 0u64;
        loop {
            let count = unsafe {
                libc::read(
                    self.as_raw_fd(),
                    (&mut value as *mut u64).cast(),
                    size_of_val(&value),
                )
            };
            if count == size_of_val(&value) as isize {
                return Ok(());
            }
            if count >= 0 {
                return Err(io::Error::other("invalid Web wake event size"));
            }
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::Interrupted => {}
                io::ErrorKind::WouldBlock => return Ok(()),
                _ => return Err(error),
            }
        }
    }
}

impl AsRawFd for Wake {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    fn ready(wake: &Wake, timeout_ms: i32) -> bool {
        let mut fd = libc::pollfd {
            fd: wake.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        (unsafe { libc::poll(&mut fd, 1, timeout_ms) }) == 1 && fd.revents & libc::POLLIN != 0
    }

    #[test]
    fn notifications_are_retained_until_drained_and_can_be_repeated() {
        let wake = Wake::new().unwrap();
        assert!(!ready(&wake, 0));
        wake.notify();
        wake.notify();
        assert!(ready(&wake, 0));
        wake.clear().unwrap();
        assert!(!ready(&wake, 0));
        let producer = wake.clone();
        let thread = std::thread::spawn(move || producer.notify());
        assert!(ready(&wake, 2000));
        thread.join().unwrap();
        wake.clear().unwrap();
        assert!(!ready(&wake, 0));
    }
}
