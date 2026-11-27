use super::BufferSize;
use crate::{CONTEXT, Egl, Result, egl, load_gl};
use glow::HasContext;
use std::{
    cell::OnceCell,
    ffi::c_void,
    path::Path,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use wayland_client::{Connection, Proxy};
use wayland_egl::WlEglSurface;

pub(super) struct Gpu {
    pub eg: Rc<Egl>,
    pub binding: Option<super::RenderBinding>,
    pub display: egl::Display,
    pub config: Option<egl::Config>,
    pub context: Option<egl::Context>,
    pub cleanup: Option<egl::Surface>,
    pub gl: Option<glow::Context>,
    pub dma_import: OnceCell<Option<super::dma_copy::DmaImport>>,
    pub generation: u64,
    pub library: String,
}
impl Gpu {
    pub fn new(conn: &Connection) -> Result<Self> {
        let library = Path::new(
            option_env!("LWE_EGL_LIBRARY").ok_or("build with trusted Nix LWE_EGL_LIBRARY")?,
        )
        .canonicalize()?;
        if !library.starts_with("/nix/store")
            || !library
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "libEGL.so" || n.starts_with("libEGL.so."))
        {
            return Err("expected Nix store libEGL loader".into());
        }
        let library = library.to_str().ok_or("non UTF8 EGL path")?.to_owned();
        let _initializing = crate::EGL_CONTEXT_INITIALIZATION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let eg = Rc::new(unsafe { Egl::load_required_from_filename(&library)? });
        // EGL_EXT_platform_wayland, explicit platform; no GLX/default fallback.
        let display = unsafe {
            eg.get_platform_display(
                0x31d8,
                conn.display().id().as_ptr().cast::<c_void>(),
                &[egl::ATTRIB_NONE],
            )?
        };
        let mut gpu = Self {
            eg,
            binding: None,
            display,
            config: None,
            context: None,
            cleanup: None,
            gl: None,
            dma_import: OnceCell::new(),
            generation: crate::NEXT_GROUP.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            library,
        };
        gpu.eg.initialize(display)?;
        gpu.eg.bind_api(egl::OPENGL_API)?;
        let config = gpu
            .eg
            .choose_first_config(
                display,
                &[
                    egl::SURFACE_TYPE,
                    egl::WINDOW_BIT | egl::PBUFFER_BIT,
                    egl::RENDERABLE_TYPE,
                    egl::OPENGL_BIT,
                    egl::RED_SIZE,
                    8,
                    egl::GREEN_SIZE,
                    8,
                    egl::BLUE_SIZE,
                    8,
                    egl::ALPHA_SIZE,
                    8,
                    egl::NONE,
                ],
            )?
            .ok_or("no Wayland EGL OpenGL config")?;
        gpu.config = Some(config);
        gpu.context = Some(gpu.eg.create_context(display, config, None, CONTEXT)?);
        gpu.cleanup = Some(gpu.eg.create_pbuffer_surface(
            display,
            config,
            &[egl::WIDTH, 1, egl::HEIGHT, 1, egl::NONE],
        )?);
        gpu.binding = Some(super::RenderBinding(Rc::new(
            super::binding::BindingState {
                eg: gpu.eg.clone(),
                context: gpu.context.unwrap(),
                display: gpu.display,
                generation: gpu.generation,
                alive: std::cell::Cell::new(true),
                lost: Arc::new(AtomicBool::new(false)),
                native: Arc::new(AtomicUsize::new(0)),
            },
        )));
        gpu.current(None)?;
        gpu.gl = Some(unsafe { load_gl(&gpu.eg) });
        Ok(gpu)
    }
    pub fn current(&self, surface: Option<egl::Surface>) -> Result<()> {
        if self
            .binding
            .as_ref()
            .is_some_and(|b| b.0.lost.load(Ordering::SeqCst))
        {
            return Err(super::ContextLost.into());
        }
        let surface = surface.or(self.cleanup);
        self.check_egl(
            self.eg
                .make_current(self.display, surface, surface, self.context),
        )?;
        Ok(())
    }
    pub fn check_egl<T>(&self, result: std::result::Result<T, egl::Error>) -> Result<T> {
        if self
            .binding
            .as_ref()
            .is_some_and(|b| b.0.lost.load(Ordering::SeqCst))
        {
            return Err(super::ContextLost.into());
        }
        match result {
            Err(egl::Error::ContextLost) => {
                if let Some(binding) = &self.binding {
                    binding.0.lost.store(true, Ordering::SeqCst);
                    if binding.0.native.load(Ordering::SeqCst) != 0 {
                        super::binding::fatal_native_loss();
                    }
                }
                Err(super::ContextLost.into())
            }
            result => result.map_err(Into::into),
        }
    }
    pub fn unbind(&self) -> Result<()> {
        self.eg.make_current(self.display, None, None, None)?;
        Ok(())
    }
    pub fn info(&self) -> Result<String> {
        self.current(None)?;
        let gl = self.gl.as_ref().ok_or("GL not initialized")?;
        Ok(unsafe {
            format!(
                "vendor={} renderer={} version={} loader={} generation={}",
                gl.get_parameter_string(glow::VENDOR),
                gl.get_parameter_string(glow::RENDERER),
                gl.get_parameter_string(glow::VERSION),
                self.library,
                self.generation
            )
        })
    }
}
impl Drop for Gpu {
    fn drop(&mut self) {
        if let Some(binding) = &self.binding {
            if binding.0.native.load(Ordering::SeqCst) != 0 {
                super::binding::fatal_native_loss();
            }
            binding.0.alive.set(false);
        }
        let _ = self.eg.make_current(self.display, None, None, None);
        if let Some(surface) = self.cleanup.take() {
            let _ = self.eg.destroy_surface(self.display, surface);
        }
        if let Some(context) = self.context.take() {
            let _ = self.eg.destroy_context(self.display, context);
        }
        let _ = self.eg.terminate(self.display);
    }
}
pub(super) struct Drawable {
    // EGL surface must die before wl_egl_window, which must die before wl_surface.
    pub surface: egl::Surface,
    native: WlEglSurface,
    pub size: BufferSize,
    pub rendered: Option<BufferSize>,
    eg: Rc<Egl>,
    display: egl::Display,
}
impl Drawable {
    pub fn new(
        gpu: &Gpu,
        surface: &wayland_client::protocol::wl_surface::WlSurface,
        size: BufferSize,
    ) -> Result<Self> {
        if !wayland_egl::is_available() {
            return Err("libwayland-egl unavailable".into());
        }
        let native = WlEglSurface::new(surface.id(), size.pixels.0, size.pixels.1)?;
        // On EGL creation failure native is dropped here; wl_surface is still owned by Client.
        let egl_surface = unsafe {
            gpu.eg.create_window_surface(
                gpu.display,
                gpu.config.ok_or("no config")?,
                native.ptr() as *mut c_void,
                Some(&[egl::NONE]),
            )?
        };
        Ok(Self {
            surface: egl_surface,
            native,
            size,
            rendered: None,
            eg: gpu.eg.clone(),
            display: gpu.display,
        })
    }
    pub fn resize(&mut self, size: BufferSize) {
        self.rendered = None;
        self.native.resize(size.pixels.0, size.pixels.1, 0, 0);
        self.size = size;
    }
}
impl Drop for Drawable {
    fn drop(&mut self) {
        let _ = self.eg.destroy_surface(self.display, self.surface);
    }
}
