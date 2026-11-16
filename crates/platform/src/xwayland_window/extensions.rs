use super::dmabuf::Buffer;
use crate::{Egl, Result, egl, wayland::ContextLost};
use glow::HasContext;
use std::{
    ffi::{CStr, c_void},
    io,
    os::{
        fd::{FromRawFd, IntoRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
    ptr,
};

type QueryDisplay = unsafe extern "system" fn(*mut c_void, i32, *mut isize) -> u32;
type QueryDevice = unsafe extern "system" fn(*mut c_void, i32) -> *const std::ffi::c_char;
type CreateImage = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    u32,
    *mut c_void,
    *const i32,
) -> *mut c_void;
type Destroy = unsafe extern "system" fn(*mut c_void, *mut c_void) -> u32;
type BindImage = unsafe extern "system" fn(u32, *mut c_void);
type CreateSync = unsafe extern "system" fn(*mut c_void, u32, *const i32) -> *mut c_void;
type DupFence = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
type WaitSync = unsafe extern "system" fn(*mut c_void, *mut c_void, i32) -> i32;

const NATIVE_FENCE: u32 = 0x3144; // EGL_SYNC_NATIVE_FENCE_ANDROID
const NATIVE_FENCE_FD: i32 = 0x3145; // EGL_SYNC_NATIVE_FENCE_FD_ANDROID
const LINUX_DMA_BUF: u32 = 0x3270; // EGL_LINUX_DMA_BUF_EXT
const DEVICE: i32 = 0x322c; // EGL_DEVICE_EXT
const RENDER_NODE: i32 = 0x3377; // EGL_DRM_RENDER_NODE_FILE_EXT

macro_rules! extension {
    ($eg:expr, $name:literal, $ty:ty) => {{
        let address = $eg
            .get_proc_address($name)
            .ok_or(concat!("missing EGL entry point ", $name))?;
        // EGL guarantees the signature associated with each extension symbol.
        unsafe { std::mem::transmute::<extern "system" fn(), $ty>(address) }
    }};
}

pub(super) fn drm_render_node(eg: &Egl, display: egl::Display) -> Result<PathBuf> {
    let query_display = extension!(eg, "eglQueryDisplayAttribEXT", QueryDisplay);
    let query_device = extension!(eg, "eglQueryDeviceStringEXT", QueryDevice);
    let mut device = 0;
    let filename = unsafe {
        if query_display(display.as_ptr(), DEVICE, &mut device) == 0 || device == 0 {
            return Err(egl_error(eg, "query EGL device"));
        }
        let path = query_device(device as *mut c_void, RENDER_NODE);
        if path.is_null() {
            return Err(egl_error(eg, "query EGL DRM render node"));
        }
        CStr::from_ptr(path)
    };
    let path = Path::new(std::ffi::OsStr::from_bytes(filename.to_bytes()));
    let name = path.file_name().and_then(|name| name.to_str());
    if path.parent() != Some(Path::new("/dev/dri"))
        || !name
            .and_then(|name| name.strip_prefix("renderD"))
            .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_digit()))
    {
        return Err("EGL returned an invalid DRM render node".into());
    }
    Ok(path.to_path_buf())
}

pub(super) struct Extensions {
    create_image: CreateImage,
    destroy_image: Destroy,
    bind_image: BindImage,
    create_sync: CreateSync,
    destroy_sync: Destroy,
    dup_fence: DupFence,
    wait_sync: WaitSync,
}

impl Extensions {
    pub(super) fn load(eg: &Egl, display: egl::Display) -> Result<Self> {
        let advertised = eg.query_string(Some(display), egl::EXTENSIONS)?.to_str()?;
        for required in [
            "EGL_EXT_image_dma_buf_import",
            "EGL_EXT_image_dma_buf_import_modifiers",
            "EGL_ANDROID_native_fence_sync",
            "EGL_KHR_wait_sync",
        ] {
            if !advertised
                .split_ascii_whitespace()
                .any(|name| name == required)
            {
                return Err(format!("EGL display does not advertise {required}").into());
            }
        }
        Ok(Self {
            create_image: extension!(eg, "eglCreateImageKHR", CreateImage),
            destroy_image: extension!(eg, "eglDestroyImageKHR", Destroy),
            bind_image: extension!(eg, "glEGLImageTargetTexture2DOES", BindImage),
            create_sync: extension!(eg, "eglCreateSyncKHR", CreateSync),
            destroy_sync: extension!(eg, "eglDestroySyncKHR", Destroy),
            dup_fence: extension!(eg, "eglDupNativeFenceFDANDROID", DupFence),
            wait_sync: extension!(eg, "eglWaitSyncKHR", WaitSync),
        })
    }

    pub(super) fn image(
        &self,
        eg: &Egl,
        display: egl::Display,
        buffer: &Buffer,
    ) -> Result<*mut c_void> {
        let attributes = buffer.import_attributes();
        let image = unsafe {
            (self.create_image)(
                display.as_ptr(),
                ptr::null_mut(),
                LINUX_DMA_BUF,
                ptr::null_mut(),
                attributes.as_ptr(),
            )
        };
        if image.is_null() {
            return Err(egl_error(eg, "import DMA-BUF as EGL image"));
        }
        Ok(image)
    }

    pub(super) unsafe fn bind(&self, image: *mut c_void) {
        unsafe { (self.bind_image)(glow::TEXTURE_2D, image) }
    }

    pub(super) unsafe fn release_image(&self, display: egl::Display, image: *mut c_void) {
        unsafe { (self.destroy_image)(display.as_ptr(), image) };
    }

    pub(super) fn signal(
        &self,
        eg: &Egl,
        display: egl::Display,
        gl: &glow::Context,
    ) -> Result<OwnedFd> {
        let sync = self.native_sync(eg, display, &[egl::NONE])?;
        unsafe { gl.flush() };
        let raw = unsafe { (self.dup_fence)(display.as_ptr(), sync.handle) };
        if raw < 0 {
            return Err(egl_error(eg, "export EGL native fence"));
        }
        Ok(unsafe { OwnedFd::from_raw_fd(raw) })
    }

    pub(super) fn wait(&self, eg: &Egl, display: egl::Display, fence: OwnedFd) -> Result<()> {
        // EGL takes ownership of the FD on this call.
        let sync = self.native_sync(
            eg,
            display,
            &[NATIVE_FENCE_FD, fence.into_raw_fd(), egl::NONE],
        )?;
        if unsafe { (self.wait_sync)(display.as_ptr(), sync.handle, 0) } == 0 {
            return Err(egl_error(eg, "enqueue EGL native fence wait"));
        }
        Ok(())
    }

    fn native_sync(&self, eg: &Egl, display: egl::Display, attrs: &[i32]) -> Result<NativeSync> {
        let handle = unsafe { (self.create_sync)(display.as_ptr(), NATIVE_FENCE, attrs.as_ptr()) };
        if handle.is_null() {
            return Err(egl_error(eg, "create EGL native fence"));
        }
        Ok(NativeSync {
            handle,
            display,
            destroy: self.destroy_sync,
        })
    }
}

struct NativeSync {
    handle: *mut c_void,
    display: egl::Display,
    destroy: Destroy,
}

impl Drop for NativeSync {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.display.as_ptr(), self.handle) };
    }
}

pub(super) fn check_gl(gl: &glow::Context, label: &str) -> Result<()> {
    match unsafe { gl.get_error() } {
        glow::NO_ERROR => Ok(()),
        glow::CONTEXT_LOST => Err(ContextLost.into()),
        code => Err(io::Error::other(format!("{label}: GL error {code:#x}")).into()),
    }
}

fn egl_error(eg: &Egl, label: &str) -> Box<dyn std::error::Error + Send + Sync> {
    match eg.get_error() {
        Some(egl::Error::ContextLost) => ContextLost.into(),
        error => io::Error::other(format!("{label}: {error:?}")).into(),
    }
}
