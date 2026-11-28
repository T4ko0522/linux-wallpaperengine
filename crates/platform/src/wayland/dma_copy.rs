use super::{ContextLost, RenderContext};
use crate::{
    Result, egl,
    egl_fence::{NativeFenceApi, wait_sync_file},
};
use glow::{HasContext, NativeTexture};
use std::{
    ffi::{CStr, OsStr, c_void},
    fs::{self, OpenOptions},
    io,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
    ptr,
    time::Duration,
};

const COPY_TIMEOUT_NS: i32 = 500_000_000;

/// A borrowed single-plane RGBA or BGRA DMA-BUF.
pub struct DmaImage<'a> {
    pub fd: BorrowedFd<'a>,
    pub width: i32,
    pub height: i32,
    pub fourcc: u32,
    pub offset: i32,
    pub pitch: i32,
    pub modifier: u64,
}

type CreateImage = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    u32,
    *mut c_void,
    *const i32,
) -> *mut c_void;
type DestroyImage = unsafe extern "system" fn(*mut c_void, *mut c_void) -> u32;
type BindImage = unsafe extern "system" fn(u32, *mut c_void);
type QueryFormats = unsafe extern "system" fn(*mut c_void, i32, *mut i32, *mut i32) -> u32;
type QueryModifiers =
    unsafe extern "system" fn(*mut c_void, i32, i32, *mut u64, *mut u32, *mut i32) -> u32;

pub(super) struct DmaImport {
    create: CreateImage,
    destroy: DestroyImage,
    bind: BindImage,
    formats: Vec<(u32, u64)>,
    native_fence: Option<NativeFenceApi>,
    pub(super) web_device_supported: bool,
}

impl super::egl::Gpu {
    pub(super) fn dma_import(&self) -> Option<&DmaImport> {
        self.dma_import
            .get_or_init(|| DmaImport::load(&self.eg, self.display))
            .as_ref()
    }
}

impl DmaImport {
    fn load(eg: &crate::Egl, display: egl::Display) -> Option<Self> {
        let advertised = eg
            .query_string(Some(display), egl::EXTENSIONS)
            .ok()?
            .to_str()
            .ok()?;
        if ![
            "EGL_EXT_image_dma_buf_import",
            "EGL_EXT_image_dma_buf_import_modifiers",
        ]
        .into_iter()
        .all(|name| advertised.split_ascii_whitespace().any(|item| item == name))
        {
            return None;
        }
        let create = eg.get_proc_address("eglCreateImageKHR")?;
        let destroy = eg.get_proc_address("eglDestroyImageKHR")?;
        let bind = eg.get_proc_address("glEGLImageTargetTexture2DOES")?;
        let query_formats = eg.get_proc_address("eglQueryDmaBufFormatsEXT")?;
        let query_modifiers = eg.get_proc_address("eglQueryDmaBufModifiersEXT")?;
        // EGL specifies these signatures for the advertised extension symbols.
        let query_formats: QueryFormats = unsafe { std::mem::transmute(query_formats) };
        let query_modifiers: QueryModifiers = unsafe { std::mem::transmute(query_modifiers) };
        let formats = importable_formats(display.as_ptr(), query_formats, query_modifiers)?;
        if formats.is_empty() {
            return None;
        }
        Some(Self {
            create: unsafe { std::mem::transmute::<extern "system" fn(), CreateImage>(create) },
            destroy: unsafe { std::mem::transmute::<extern "system" fn(), DestroyImage>(destroy) },
            bind: unsafe { std::mem::transmute::<extern "system" fn(), BindImage>(bind) },
            formats,
            native_fence: advertised
                .split_ascii_whitespace()
                .any(|name| name == NativeFenceApi::EXTENSION)
                .then(|| NativeFenceApi::load(eg).ok())
                .flatten(),
            web_device_supported: web_device_supported(eg, display),
        })
    }
}

fn web_device_supported(eg: &crate::Egl, display: egl::Display) -> bool {
    let Ok(vendor) = eg.query_string(Some(display), egl::VENDOR) else {
        return false;
    };
    if vendor.to_bytes() != b"NVIDIA" {
        return false;
    }
    let Some(query_display) = eg.get_proc_address("eglQueryDisplayAttribEXT") else {
        return false;
    };
    let Some(query_device) = eg.get_proc_address("eglQueryDeviceStringEXT") else {
        return false;
    };
    type QueryDisplay = unsafe extern "system" fn(*mut c_void, i32, *mut isize) -> u32;
    type QueryDevice = unsafe extern "system" fn(*mut c_void, i32) -> *const std::ffi::c_char;
    let query_display: QueryDisplay = unsafe { std::mem::transmute(query_display) };
    let query_device: QueryDevice = unsafe { std::mem::transmute(query_device) };
    let mut device = 0;
    if unsafe { query_display(display.as_ptr(), 0x322c, &mut device) } != egl::TRUE || device == 0 {
        return false;
    }
    let node = unsafe { query_device(device as *mut c_void, 0x3377) };
    if node.is_null() {
        return false;
    }
    let node = Path::new(OsStr::from_bytes(
        unsafe { CStr::from_ptr(node) }.to_bytes(),
    ));
    let Ok(node) = node.canonicalize() else {
        return false;
    };
    let Ok(entries) = fs::read_dir("/dev/dri") else {
        return false;
    };
    let mut accessible = entries.filter_map(|entry| {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let suffix = name.to_str()?.strip_prefix("renderD")?;
        if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(entry.path())
            .ok()?;
        entry.path().canonicalize().ok()
    });
    accessible.next().as_ref() == Some(&node) && accessible.next().is_none()
}

fn importable_formats(
    display: *mut c_void,
    query_formats: QueryFormats,
    query_modifiers: QueryModifiers,
) -> Option<Vec<(u32, u64)>> {
    let mut count = 0;
    if unsafe { query_formats(display, 0, ptr::null_mut(), &mut count) } != egl::TRUE
        || !(1..=4096).contains(&count)
    {
        return None;
    }
    let mut formats = vec![0; count as usize];
    let capacity = count;
    if unsafe { query_formats(display, capacity, formats.as_mut_ptr(), &mut count) } != egl::TRUE
        || !(0..=capacity).contains(&count)
    {
        return None;
    }
    formats.truncate(count as usize);
    let mut supported = Vec::new();
    for format in formats
        .into_iter()
        .filter(|format| matches!(format, 0x3432_5241 | 0x3432_4241))
    {
        let mut count = 0;
        if unsafe {
            query_modifiers(
                display,
                format,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut count,
            )
        } != egl::TRUE
            || !(0..=4096).contains(&count)
        {
            return None;
        }
        if count == 0 {
            continue;
        }
        let mut modifiers = vec![0; count as usize];
        let mut external_only = vec![egl::TRUE; count as usize];
        let capacity = count;
        if unsafe {
            query_modifiers(
                display,
                format,
                capacity,
                modifiers.as_mut_ptr(),
                external_only.as_mut_ptr(),
                &mut count,
            )
        } != egl::TRUE
            || !(0..=capacity).contains(&count)
        {
            return None;
        }
        supported.extend(
            modifiers
                .into_iter()
                .zip(external_only)
                .take(count as usize)
                .filter(|(_, external)| *external == egl::FALSE)
                .map(|(modifier, _)| (format as u32, modifier)),
        );
    }
    Some(supported)
}

impl RenderContext<'_> {
    /// Copy to a texture in this context. Success guarantees the GPU has
    /// finished reading the producer's borrowed storage.
    pub fn copy_dma_image(&self, image: DmaImage<'_>, destination: NativeTexture) -> Result<()> {
        self.binding().validate(self)?;
        let gl = self.gl();
        check_gl(gl, "before DMA-BUF copy")?;
        if image.width <= 0
            || image.height <= 0
            || !matches!(image.fourcc, 0x3432_5241 | 0x3432_4241)
            || image.offset < 0
            || image
                .width
                .checked_mul(4)
                .is_none_or(|row| image.pitch < row)
        {
            return Err("invalid single-plane DMA-BUF".into());
        }
        let (egl, display) = self.egl();
        let import = self
            .dma_import()
            .ok_or("EGL group does not support Web DMA-BUF import")?;
        if !import.formats.contains(&(image.fourcc, image.modifier)) {
            return Err("DMA-BUF format/modifier does not support a 2D texture".into());
        }
        let attributes = [
            egl::WIDTH,
            image.width,
            egl::HEIGHT,
            image.height,
            0x3271,
            image.fourcc as i32, // EGL_LINUX_DRM_FOURCC_EXT
            0x3272,
            image.fd.as_raw_fd(), // EGL_DMA_BUF_PLANE0_FD_EXT
            0x3273,
            image.offset, // EGL_DMA_BUF_PLANE0_OFFSET_EXT
            0x3274,
            image.pitch, // EGL_DMA_BUF_PLANE0_PITCH_EXT
            0x3443,
            image.modifier as i32, // EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT
            0x3444,
            (image.modifier >> 32) as i32, // EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT
            egl::NONE,
        ];
        let imported = unsafe {
            (import.create)(
                display.as_ptr(),
                ptr::null_mut(),
                0x3270,
                ptr::null_mut(),
                attributes.as_ptr(),
            )
        };
        if imported.is_null() {
            return Err(egl_failure(egl, "DMA-BUF image import"));
        }
        let copied = copy(
            gl,
            import.bind,
            imported,
            image.width,
            image.height,
            destination,
            || {
                if let Some(fence) = &import.native_fence {
                    let fd = fence.signal(egl, display, gl)?;
                    let waited =
                        wait_sync_file(fd.as_fd(), Duration::from_nanos(COPY_TIMEOUT_NS as u64));
                    check_gl(gl, "DMA-BUF copy")?;
                    waited?;
                    Ok(())
                } else {
                    wait_gl_fence(gl)
                }
            },
        );
        let destroyed = unsafe { (import.destroy)(display.as_ptr(), imported) };
        copied?;
        if destroyed != egl::TRUE {
            return Err(egl_failure(egl, "DMA-BUF image release"));
        }
        Ok(())
    }
}

fn copy(
    gl: &glow::Context,
    bind: BindImage,
    image: *mut c_void,
    width: i32,
    height: i32,
    destination: NativeTexture,
    wait: impl FnOnce() -> Result<()>,
) -> Result<()> {
    unsafe {
        let texture = gl.create_texture()?;
        let framebuffers = [gl.create_framebuffer(), gl.create_framebuffer()];
        let result = match &framebuffers {
            [Ok(read), Ok(draw)] => {
                let old_texture = gl.get_parameter_texture(glow::TEXTURE_BINDING_2D);
                let old_read = gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING);
                let old_draw = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
                let scissor = gl.is_enabled(glow::SCISSOR_TEST);
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                bind(glow::TEXTURE_2D, image);
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(*read));
                gl.framebuffer_texture_2d(
                    glow::READ_FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(texture),
                    0,
                );
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(*draw));
                gl.framebuffer_texture_2d(
                    glow::DRAW_FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(destination),
                    0,
                );
                let result = (|| {
                    check_gl(gl, "bind DMA-BUF framebuffers")?;
                    if [glow::READ_FRAMEBUFFER, glow::DRAW_FRAMEBUFFER]
                        .into_iter()
                        .any(|target| {
                            gl.check_framebuffer_status(target) != glow::FRAMEBUFFER_COMPLETE
                        })
                    {
                        return Err("DMA-BUF image cannot be attached to a framebuffer".into());
                    }
                    gl.disable(glow::SCISSOR_TEST);
                    gl.blit_framebuffer(
                        0,
                        0,
                        width,
                        height,
                        0,
                        0,
                        width,
                        height,
                        glow::COLOR_BUFFER_BIT,
                        glow::NEAREST,
                    );
                    wait()
                })();
                if scissor {
                    gl.enable(glow::SCISSOR_TEST);
                }
                gl.bind_texture(glow::TEXTURE_2D, old_texture);
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, old_read);
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, old_draw);
                result
            }
            _ => match check_gl(gl, "allocate DMA-BUF copy framebuffers") {
                Err(error) => Err(error),
                Ok(()) => Err("could not allocate DMA-BUF copy framebuffers".into()),
            },
        };
        for fbo in framebuffers.into_iter().flatten() {
            gl.delete_framebuffer(fbo);
        }
        gl.delete_texture(texture);
        result
    }
}

fn wait_gl_fence(gl: &glow::Context) -> Result<()> {
    let waited = unsafe {
        let fence = gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0)?;
        let waited = gl.client_wait_sync(fence, glow::SYNC_FLUSH_COMMANDS_BIT, COPY_TIMEOUT_NS);
        gl.delete_sync(fence);
        waited
    };
    check_gl(gl, "DMA-BUF copy")?;
    match waited {
        glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => Ok(()),
        glow::TIMEOUT_EXPIRED => {
            Err(io::Error::new(io::ErrorKind::TimedOut, "DMA-BUF copy fence").into())
        }
        _ => Err("DMA-BUF copy fence failed".into()),
    }
}

fn check_gl(gl: &glow::Context, label: &str) -> Result<()> {
    match unsafe { gl.get_error() } {
        glow::NO_ERROR => Ok(()),
        glow::CONTEXT_LOST => Err(ContextLost.into()),
        code => Err(format!("{label}: GL error {code:#x}").into()),
    }
}

fn egl_failure(egl: &crate::Egl, label: &str) -> Box<dyn std::error::Error + Send + Sync> {
    match egl.get_error() {
        Some(egl::Error::ContextLost) => ContextLost.into(),
        error => format!("{label}: {error:?}").into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "system" fn formats(
        _: *mut c_void,
        capacity: i32,
        values: *mut i32,
        count: *mut i32,
    ) -> u32 {
        unsafe {
            count.write(3);
            if capacity >= 3 {
                values.write(0x3432_5241);
                values.add(1).write(0x3432_4241);
                values.add(2).write(0x3231_564e);
            }
        }
        egl::TRUE
    }

    unsafe extern "system" fn modifiers(
        _: *mut c_void,
        format: i32,
        capacity: i32,
        values: *mut u64,
        external: *mut u32,
        count: *mut i32,
    ) -> u32 {
        assert!(matches!(format, 0x3432_5241 | 0x3432_4241));
        unsafe {
            count.write(2);
            if capacity >= 2 {
                values.write(0);
                values.add(1).write(42);
                external.write(egl::TRUE);
                external.add(1).write(egl::FALSE);
            }
        }
        egl::TRUE
    }

    #[test]
    fn queries_bgra_and_rgba_and_excludes_external_only_modifiers() {
        let supported = importable_formats(ptr::null_mut(), formats, modifiers).unwrap();
        assert_eq!(supported, [(0x3432_5241, 42), (0x3432_4241, 42)]);
    }

    unsafe extern "system" fn invalid_count(
        _: *mut c_void,
        _: i32,
        _: *mut i32,
        count: *mut i32,
    ) -> u32 {
        unsafe {
            count.write(i32::MAX);
        }
        egl::TRUE
    }

    #[test]
    fn failed_or_unbounded_queries_do_not_enable_import() {
        assert!(importable_formats(ptr::null_mut(), invalid_count, modifiers).is_none());
    }

    #[test]
    #[ignore = "requires an isolated Wayland compositor and DMA-BUF-capable EGL driver"]
    fn web_dmabuf_capability_is_scoped_to_an_initialized_group() -> Result<()> {
        let mut host = super::super::WaylandHost::<()>::connect(60)?;
        assert!(!host.supports_web_dmabuf());
        let key = host.open_offscreen()?;
        host.install_resources(key, |_| Ok(()))?;
        assert!(
            host.supports_web_dmabuf(),
            "protocols: {:?}",
            host.advertised_protocols()
        );
        host.access_resources(key, |proof, _| {
            assert!(proof.dma_import().is_some());
            Ok(())
        })?;
        Ok(())
    }
}
