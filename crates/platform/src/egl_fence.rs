use crate::{Egl, Result, egl, wayland::ContextLost};
use glow::HasContext;
use std::{
    ffi::c_void,
    io,
    os::fd::{AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd},
    ptr,
    time::{Duration, Instant},
};

type Create = unsafe extern "system" fn(*mut c_void, u32, *const i32) -> *mut c_void;
type Destroy = unsafe extern "system" fn(*mut c_void, *mut c_void) -> u32;
type Duplicate = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;

const NATIVE_FENCE: u32 = 0x3144; // EGL_SYNC_NATIVE_FENCE_ANDROID
const NATIVE_FENCE_FD: i32 = 0x3145; // EGL_SYNC_NATIVE_FENCE_FD_ANDROID

pub(crate) struct NativeFenceApi {
    create: Create,
    destroy: Destroy,
    duplicate: Duplicate,
}

impl NativeFenceApi {
    pub(crate) const EXTENSION: &str = "EGL_ANDROID_native_fence_sync";

    pub(crate) fn load(eg: &Egl) -> Result<Self> {
        let create = eg
            .get_proc_address("eglCreateSyncKHR")
            .ok_or("missing EGL entry point eglCreateSyncKHR")?;
        let destroy = eg
            .get_proc_address("eglDestroySyncKHR")
            .ok_or("missing EGL entry point eglDestroySyncKHR")?;
        let duplicate = eg
            .get_proc_address("eglDupNativeFenceFDANDROID")
            .ok_or("missing EGL entry point eglDupNativeFenceFDANDROID")?;
        // EGL guarantees the signatures for the resolved extension functions.
        Ok(Self {
            create: unsafe { std::mem::transmute::<extern "system" fn(), Create>(create) },
            destroy: unsafe { std::mem::transmute::<extern "system" fn(), Destroy>(destroy) },
            duplicate: unsafe { std::mem::transmute::<extern "system" fn(), Duplicate>(duplicate) },
        })
    }

    /// Export a fence after submitting the current context's preceding commands.
    pub(crate) fn signal(
        &self,
        eg: &Egl,
        display: egl::Display,
        gl: &glow::Context,
    ) -> Result<OwnedFd> {
        let sync = self.create(eg, display, &[egl::NONE])?;
        unsafe { gl.flush() };
        let raw = unsafe { (self.duplicate)(display.as_ptr(), sync.handle()) };
        if raw < 0 {
            return Err(egl_error(eg, "export EGL native fence"));
        }
        Ok(unsafe { OwnedFd::from_raw_fd(raw) })
    }

    pub(crate) fn import(
        &self,
        eg: &Egl,
        display: egl::Display,
        fd: OwnedFd,
    ) -> Result<NativeSync> {
        // EGL takes ownership of the descriptor on this call.
        self.create(eg, display, &[NATIVE_FENCE_FD, fd.into_raw_fd(), egl::NONE])
    }

    fn create(&self, eg: &Egl, display: egl::Display, attrs: &[i32]) -> Result<NativeSync> {
        let handle = unsafe { (self.create)(display.as_ptr(), NATIVE_FENCE, attrs.as_ptr()) };
        if handle.is_null() {
            return Err(egl_error(eg, "create EGL native fence"));
        }
        Ok(NativeSync {
            handle,
            display,
            destroy: self.destroy,
        })
    }
}

pub(crate) struct NativeSync {
    handle: *mut c_void,
    display: egl::Display,
    destroy: Destroy,
}

impl NativeSync {
    pub(crate) fn handle(&self) -> *mut c_void {
        self.handle
    }
}

impl Drop for NativeSync {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.display.as_ptr(), self.handle) };
    }
}

fn egl_error(eg: &Egl, label: &str) -> Box<dyn std::error::Error + Send + Sync> {
    match eg.get_error() {
        Some(egl::Error::ContextLost) => ContextLost.into(),
        error => io::Error::other(format!("{label}: {error:?}")).into(),
    }
}

// Linux UAPI struct sync_file_info. With num_fences zero, the ioctl returns
// the aggregate fence status without reading detail records.
#[repr(C)]
#[derive(Default)]
struct SyncFileInfo {
    name: [u8; 32],
    status: i32,
    flags: u32,
    num_fences: u32,
    pad: u32,
    fence_info: u64,
}

pub(crate) fn wait_sync_file(fd: BorrowedFd<'_>, timeout: Duration) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let timeout = libc::timespec {
            tv_sec: remaining.as_secs() as _,
            tv_nsec: remaining.subsec_nanos() as _,
        };
        match unsafe { libc::ppoll(&mut poll, 1, &timeout, ptr::null()) } {
            1 if poll.revents == libc::POLLIN => break,
            0 => return Err(fence_timeout()),
            -1 => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
                if Instant::now() >= deadline {
                    return Err(fence_timeout());
                }
            }
            _ => return Err(io::Error::other("invalid DMA-BUF copy fence")),
        }
    }

    // Readability can also indicate that the GPU finished the fence with an error.
    let mut info = SyncFileInfo::default();
    let query = libc::_IOWR::<SyncFileInfo>(b'>' as u32, 4);
    if unsafe { libc::ioctl(fd.as_raw_fd(), query, &mut info) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if info.status != 1 {
        return Err(io::Error::other(format!(
            "DMA-BUF copy fence status {}",
            info.status
        )));
    }
    Ok(())
}

fn fence_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "DMA-BUF copy fence")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, os::fd::AsFd, os::unix::net::UnixStream};

    #[test]
    fn readable_descriptor_without_sync_file_status_is_rejected() {
        let file = File::open("/dev/null").unwrap();
        let error = wait_sync_file(file.as_fd(), Duration::ZERO).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ENOTTY));
    }

    #[test]
    fn unsignaled_descriptor_times_out() {
        let (reader, _writer) = UnixStream::pair().unwrap();
        let error = wait_sync_file(reader.as_fd(), Duration::ZERO).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
