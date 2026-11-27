use super::dmabuf::Buffer;
use crate::{Egl, Result, egl, egl_fence::NativeFenceApi, wayland::ContextLost};
use glow::HasContext;
use std::{
    ffi::{CStr, c_void},
    io,
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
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
type WaitSync = unsafe extern "system" fn(*mut c_void, *mut c_void, i32) -> i32;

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
    native_fence: NativeFenceApi,
    wait_sync: WaitSync,
}

impl Extensions {
    pub(super) fn load(eg: &Egl, display: egl::Display) -> Result<Self> {
        let advertised = eg.query_string(Some(display), egl::EXTENSIONS)?.to_str()?;
        for required in [
            "EGL_EXT_image_dma_buf_import",
            "EGL_EXT_image_dma_buf_import_modifiers",
            NativeFenceApi::EXTENSION,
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
            native_fence: NativeFenceApi::load(eg)?,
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
        self.native_fence.signal(eg, display, gl)
    }

    pub(super) fn wait(&self, eg: &Egl, display: egl::Display, fence: OwnedFd) -> Result<()> {
        let sync = self.native_fence.import(eg, display, fence)?;
        if unsafe { (self.wait_sync)(display.as_ptr(), sync.handle(), 0) } == 0 {
            return Err(egl_error(eg, "enqueue EGL native fence wait"));
        }
        Ok(())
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
