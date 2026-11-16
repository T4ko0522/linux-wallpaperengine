//! Xwayland presentation with a GPU image shared across the Wayland and X11
//! EGL displays. Only the DMA-BUF and native fences cross owner threads.
mod dmabuf;
mod extensions;

use crate::{
    Egl, Extent, Result, X11Output, egl,
    wayland::{RenderBinding, RenderContext},
};
use dmabuf::Buffer;
use extensions::{Extensions, check_gl, drm_render_node};
use glow::HasContext;
use std::{
    ffi::c_void,
    os::fd::OwnedFd,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use wallpaperengine_resources::Budget;
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        present::{CompleteKind, CompleteMode, ConnectionExt as _, EventMask},
        xproto::{ConnectionExt as _, MapState},
    },
};

/// One published frame. Consuming it yields the release fence for this writer.
pub struct Frame {
    buffer: Arc<Buffer>,
    ready: OwnedFd,
}

/// Returned after the X11 context has queued all reads of a particular buffer.
pub struct ReleaseFence {
    buffer: Arc<Buffer>,
    done: OwnedFd,
}

struct ImportedImage {
    buffer: Arc<Buffer>,
    image: *mut c_void,
    texture: Option<glow::NativeTexture>,
    framebuffer: Option<glow::NativeFramebuffer>,
}

impl ImportedImage {
    fn new(
        eg: &Egl,
        display: egl::Display,
        gl: &glow::Context,
        extensions: &Extensions,
        buffer: Arc<Buffer>,
    ) -> Result<Self> {
        check_gl(gl, "before DMA-BUF import")?;
        let image = extensions.image(eg, display, &buffer)?;
        let mut imported = Self {
            buffer,
            image,
            texture: None,
            framebuffer: None,
        };
        let result = unsafe {
            let texture = gl.get_parameter_texture(glow::TEXTURE_BINDING_2D);
            let draw = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            let result = (|| -> Result<()> {
                imported.texture = Some(gl.create_texture()?);
                gl.bind_texture(glow::TEXTURE_2D, imported.texture);
                extensions.bind(image);
                check_gl(gl, "bind imported EGL image to GL texture")?;
                imported.framebuffer = Some(gl.create_framebuffer()?);
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, imported.framebuffer);
                gl.framebuffer_texture_2d(
                    glow::DRAW_FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    imported.texture,
                    0,
                );
                check_gl(gl, "attach DMA-BUF texture to framebuffer")?;
                let status = gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER);
                if status != glow::FRAMEBUFFER_COMPLETE {
                    return Err(format!("DMA-BUF framebuffer incomplete: {status:#x}").into());
                }
                Ok(())
            })();
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, draw);
            gl.bind_texture(glow::TEXTURE_2D, texture);
            result
        };
        if let Err(error) = result {
            imported.release(Some(gl), display, extensions);
            return Err(error);
        }
        Ok(imported)
    }

    fn release(self, gl: Option<&glow::Context>, display: egl::Display, extensions: &Extensions) {
        unsafe {
            if let Some(gl) = gl {
                if let Some(framebuffer) = self.framebuffer {
                    gl.delete_framebuffer(framebuffer);
                }
                if let Some(texture) = self.texture {
                    gl.delete_texture(texture);
                }
            }
            extensions.release_image(display, self.image);
        }
    }
}

/// DMA-BUF render target owned by the Wayland GL resource collection.
/// Call `release` while retiring a live generation or `abandon` after context
/// loss. Only one frame may be in flight from this writer at a time.
pub struct FrameWriter {
    binding: RenderBinding,
    extensions: Extensions,
    imported: ImportedImage,
    in_flight: bool,
}

impl FrameWriter {
    pub fn new(proof: &RenderContext<'_>, extent: Extent, budget: &Budget) -> Result<Self> {
        let binding = proof.binding();
        binding.validate(proof)?;
        let (eg, display) = proof.egl();
        let extensions = Extensions::load(eg, display)?;
        let node = drm_render_node(eg, display)?;
        let buffer = Arc::new(Buffer::allocate(&node, extent, budget)?);
        let imported = ImportedImage::new(eg, display, proof.gl(), &extensions, buffer)?;
        Ok(Self {
            binding,
            extensions,
            imported,
            in_flight: false,
        })
    }

    /// The returned GL name is valid only with the validated current proof
    /// and while this writer is available for writes.
    pub fn framebuffer(&self, proof: &RenderContext<'_>) -> Result<glow::NativeFramebuffer> {
        self.binding.validate(proof)?;
        if self.in_flight {
            return Err("Xwayland has not released the frame".into());
        }
        Ok(self.imported.framebuffer.expect("complete framebuffer"))
    }

    pub fn publish(&mut self, proof: &RenderContext<'_>) -> Result<Frame> {
        self.framebuffer(proof)?;
        let (eg, display) = proof.egl();
        let ready = self.extensions.signal(eg, display, proof.gl())?;
        self.in_flight = true;
        Ok(Frame {
            buffer: self.imported.buffer.clone(),
            ready,
        })
    }

    pub fn wait_release(&mut self, proof: &RenderContext<'_>, fence: ReleaseFence) -> Result<()> {
        self.binding.validate(proof)?;
        if !self.in_flight || !Arc::ptr_eq(&self.imported.buffer, &fence.buffer) {
            return Err("foreign or unexpected Xwayland release fence".into());
        }
        let (eg, display) = proof.egl();
        self.extensions.wait(eg, display, fence.done)?;
        self.in_flight = false;
        Ok(())
    }

    pub fn release(self, proof: &RenderContext<'_>) -> Result<()> {
        self.binding.validate(proof)?;
        self.imported
            .release(Some(proof.gl()), proof.egl().1, &self.extensions);
        check_gl(proof.gl(), "release DMA-BUF render objects")
    }

    /// Context-loss/teardown path. EGL/GL free the native handles with the
    /// context/display. This method only relinquishes descriptor ownership.
    pub fn abandon(self) {}
}

/// Managed Xwayland presenter owned by a dedicated thread. The window holds at
/// most two cached imports for the current source size.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FrameCompletion {
    /// Use for every startup frame until the initial endpoint is confirmed.
    /// Once ConsumerRead is selected this mode cannot be resumed.
    InitialPresentation,
    /// Normal playback needs only the consumer-read fence; it must not wait
    /// for physical presentation to advance control/audio state.
    ConsumerRead,
}

pub struct Window {
    output: X11Output,
    extensions: Extensions,
    imports: Vec<ImportedImage>,
    first_frame_event: Option<u32>,
    consumer_read_only: bool,
}

impl Window {
    pub fn open(extent: Extent, position: Option<(i32, i32)>) -> Result<Self> {
        let position = position
            .map(|(x, y)| -> Result<_> { Ok((i16::try_from(x)?, i16::try_from(y)?)) })
            .transpose()?;
        let output = X11Output::open_inner(extent, false, position, true)?;
        let display = output.display.ok_or("Xwayland EGL display unavailable")?;
        let extensions = Extensions::load(&output.eg, display)?;
        let first_frame_event = output.conn.generate_id()?;
        output
            .conn
            .present_select_input(
                first_frame_event,
                output.window.ok_or("Xwayland window destroyed")?,
                EventMask::COMPLETE_NOTIFY,
            )?
            .check()?;
        Ok(Self {
            output,
            extensions,
            imports: Vec::with_capacity(2),
            first_frame_event: Some(first_frame_event),
            consumer_read_only: false,
        })
    }

    pub fn extent(&self) -> Extent {
        self.output.extent()
    }

    pub fn poll_events(&mut self) -> Result<bool> {
        self.output.poll_events()
    }

    /// The window manager may defer mapping a managed window.
    pub fn is_mapped(&self) -> Result<bool> {
        let window = self.output.window.ok_or("Xwayland window destroyed")?;
        let attrs = self.output.conn.get_window_attributes(window)?.reply()?;
        Ok(attrs.map_state == MapState::VIEWABLE)
    }

    /// Import the image, enqueue producer readiness and copy to the window.
    /// The first return requires X Present completion on a mapped drawable.
    /// Startup confirmations are serialized so no older pending Present event
    /// can stand in for the initial endpoint. Normal playback returns only the
    /// consumer fence, protecting the shared image after the copy.
    pub fn present_frame(
        &mut self,
        frame: Frame,
        completion: FrameCompletion,
    ) -> Result<ReleaseFence> {
        if completion == FrameCompletion::InitialPresentation {
            if self.consumer_read_only {
                return Err(
                    "initial presentation confirmation cannot resume during playback".into(),
                );
            }
            if self.first_frame_event.is_none() {
                let event = self.output.conn.generate_id()?;
                self.output
                    .conn
                    .present_select_input(
                        event,
                        self.output.window.ok_or("Xwayland window destroyed")?,
                        EventMask::COMPLETE_NOTIFY,
                    )?
                    .check()?;
                self.first_frame_event = Some(event);
            }
        } else {
            self.consumer_read_only = true;
        }
        if self.first_frame_event.is_some() && !self.is_mapped()? {
            return Err("Xwayland window is not viewable yet".into());
        }
        self.output.current()?;
        let display = self
            .output
            .display
            .ok_or("Xwayland EGL display unavailable")?;
        let eg = &self.output.eg;
        let gl = self.output.gl.as_ref().ok_or("Xwayland GL unavailable")?;
        let index = if let Some(index) = self
            .imports
            .iter()
            .position(|image| Arc::ptr_eq(&image.buffer, &frame.buffer))
        {
            index
        } else {
            if self.imports.len() >= 2
                || self
                    .imports
                    .first()
                    .is_some_and(|image| image.buffer.extent != frame.buffer.extent)
            {
                for old in self.imports.drain(..) {
                    old.release(Some(gl), display, &self.extensions);
                }
            }
            self.imports.push(ImportedImage::new(
                eg,
                display,
                gl,
                &self.extensions,
                frame.buffer.clone(),
            )?);
            self.imports.len() - 1
        };
        self.extensions.wait(eg, display, frame.ready)?;
        if let Some(event) = self.first_frame_event {
            self.present_first_frame(index, event)?;
            self.first_frame_event = None;
        } else {
            self.swap_frame(index, self.output.drawable_extent()?)?;
        }
        let gl = self.output.gl.as_ref().ok_or("Xwayland GL unavailable")?;
        Ok(ReleaseFence {
            buffer: frame.buffer,
            done: self.extensions.signal(&self.output.eg, display, gl)?,
        })
    }

    fn swap_frame(&self, index: usize, size: Extent) -> Result<()> {
        let image = &self.imports[index];
        let gl = self.output.gl.as_ref().ok_or("Xwayland GL unavailable")?;
        unsafe {
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, image.framebuffer);
            gl.read_buffer(glow::COLOR_ATTACHMENT0);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            gl.blit_framebuffer(
                0,
                0,
                i32::from(image.buffer.extent.width()),
                i32::from(image.buffer.extent.height()),
                0,
                0,
                i32::from(size.width()),
                i32::from(size.height()),
                glow::COLOR_BUFFER_BIT,
                glow::LINEAR,
            );
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        }
        check_gl(gl, "blit shared image to Xwayland window")?;
        self.output.present()
    }

    fn native_extent(&self, window: u32) -> Result<Extent> {
        let geometry = self.output.conn.get_geometry(window)?.reply()?;
        Extent::new(geometry.width.into(), geometry.height.into())
    }

    fn present_first_frame(&mut self, index: usize, event: u32) -> Result<()> {
        let window = self.output.window.ok_or("Xwayland window destroyed")?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let before = self.native_extent(window)?;
            let drawable = self.output.drawable_extent()?;
            self.swap_frame(index, drawable)?;
            let mode = self.wait_for_pixmap(event, window, deadline)?;
            // The WM can configure a different size on map. EGL may only
            // resize its surface on swap, and Present can complete a clipped
            // copy of that old buffer. Keep the first image until it covers
            // the real drawable.
            if mode != CompleteMode::SKIP
                && drawable == before
                && drawable == self.native_extent(window)?
            {
                self.output
                    .conn
                    .present_select_input(event, window, EventMask::NO_EVENT)?
                    .check()?;
                return Ok(());
            }
        }
        Err("Xwayland did not complete first presentation at the window size".into())
    }

    fn wait_for_pixmap(
        &mut self,
        event: u32,
        window: u32,
        deadline: Instant,
    ) -> Result<CompleteMode> {
        loop {
            let mut completed = None;
            if !self.output.poll_events_with(|event_data| {
                if let Event::PresentCompleteNotify(notify) = event_data
                    && notify.event == event
                    && notify.window == window
                    && notify.kind == CompleteKind::PIXMAP
                {
                    completed = Some(notify.mode);
                }
            })? {
                return Err("Xwayland window closed before first presentation".into());
            }
            if let Some(mode) = completed {
                return Ok(mode);
            }
            if Instant::now() >= deadline {
                return Err("Xwayland did not complete first presentation".into());
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let Some(display) = self.output.display else {
            return;
        };
        let gl = if self
            .output
            .eg
            .make_current(
                display,
                self.output.cleanup_surface,
                self.output.cleanup_surface,
                self.output.context,
            )
            .is_ok()
        {
            self.output.gl.as_ref()
        } else {
            None
        };
        for image in self.imports.drain(..) {
            image.release(gl, display, &self.extensions);
        }
    }
}
