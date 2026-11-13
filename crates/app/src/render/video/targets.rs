//! Private video targets. Native Pending/Failed renders never replace front.
use glow::{HasContext, NativeFramebuffer, NativeTexture};
use std::{num::NonZeroU32, rc::Rc};
use wallpaperengine_platform::{
    Result,
    wayland::{NativeLifetime, RenderContext},
};
use wallpaperengine_resources::{Budget, Reservation};

#[derive(Clone, Copy, PartialEq, Eq)]
struct RgbaExtent {
    width: i32,
    height: i32,
    bytes: usize,
}

impl RgbaExtent {
    fn new(width: i32, height: i32, max: i32) -> Result<Self> {
        if width <= 0 || height <= 0 || width > max || height > max {
            return Err("invalid video target extent".into());
        }
        let bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or("video target size overflow")?;
        Ok(Self {
            width,
            height,
            bytes,
        })
    }

    fn reserve(self, budget: &Budget) -> Result<Reservation> {
        Ok(budget.reserve(self.bytes)?)
    }
}

struct GlOwner {
    gl: glow::Context,
    native: Rc<NativeLifetime>,
}

impl GlOwner {
    fn check(&self, operation: &str) -> Result<()> {
        let mut first_error = None;
        loop {
            match unsafe { self.gl.get_error() } {
                glow::NO_ERROR => break,
                glow::CONTEXT_LOST => self.native.context_lost(),
                error => {
                    first_error.get_or_insert(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(format!("{operation}: GL error {error:#x}").into()),
            None => Ok(()),
        }
    }
}

struct Target {
    owner: Rc<GlOwner>,
    extent: RgbaExtent,
    framebuffer: Option<NativeFramebuffer>,
    texture: Option<NativeTexture>,
    _charge: Reservation,
}

impl Target {
    fn new(owner: Rc<GlOwner>, extent: RgbaExtent, budget: &Budget) -> Result<Self> {
        let mut target = Self {
            owner,
            extent,
            framebuffer: None,
            texture: None,
            _charge: extent.reserve(budget)?,
        };
        let gl = &target.owner.gl;
        let texture = unsafe { gl.create_texture() };
        if let Ok(texture) = texture {
            target.texture = Some(texture);
        }
        target.owner.check("create video texture")?;
        let texture = texture?;
        let framebuffer = unsafe { gl.create_framebuffer() };
        if let Ok(framebuffer) = framebuffer {
            target.framebuffer = Some(framebuffer);
        }
        target.owner.check("create video framebuffer")?;
        let framebuffer = framebuffer?;

        let (old_texture, old_unpack, old_draw) = unsafe {
            (
                gl.get_parameter_texture(glow::TEXTURE_BINDING_2D),
                gl.get_parameter_buffer(glow::PIXEL_UNPACK_BUFFER_BINDING),
                gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING),
            )
        };
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                extent.width,
                extent.height,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
        }
        let allocation = target.owner.check("allocate video texture");
        unsafe {
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, old_unpack);
            gl.bind_texture(glow::TEXTURE_2D, old_texture);
        }
        allocation?;
        let status = unsafe {
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(
                glow::DRAW_FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER)
        };
        let attachment = target.owner.check("attach video texture");
        unsafe { gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, old_draw) };
        attachment?;
        if status != glow::FRAMEBUFFER_COMPLETE {
            return Err(format!("video framebuffer incomplete: {status:#x}").into());
        }
        Ok(target)
    }

    fn clear(&self) -> Result<()> {
        let gl = &self.owner.gl;
        let (old_draw, scissor, mask) = unsafe {
            (
                gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING),
                gl.is_enabled(glow::SCISSOR_TEST),
                gl.get_parameter_bool_array::<4>(glow::COLOR_WRITEMASK),
            )
        };
        unsafe {
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.framebuffer);
            gl.disable(glow::SCISSOR_TEST);
            gl.color_mask_draw_buffer(0, true, true, true, true);
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &[0.0, 0.0, 0.0, 1.0]);
        }
        let cleared = self.owner.check("clear video candidate");
        unsafe {
            gl.color_mask_draw_buffer(0, mask[0], mask[1], mask[2], mask[3]);
            if scissor {
                gl.enable(glow::SCISSOR_TEST);
            }
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, old_draw);
        }
        cleared
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        if self.framebuffer.is_none() && self.texture.is_none() {
            return;
        }
        self.owner.native.assert_current_for_release();
        let gl = &self.owner.gl;
        // Detect a previously reported GL loss before attempting deletion.
        let _ = self.owner.check("before video target release");
        unsafe {
            if let Some(framebuffer) = self.framebuffer.take() {
                gl.delete_framebuffer(framebuffer);
            }
            if let Some(texture) = self.texture.take() {
                gl.delete_texture(texture);
            }
        }
        let _ = self.owner.check("release video target");
    }
}

struct Frames<T> {
    front: Option<T>,
    back: Option<T>,
    candidate: bool,
}

impl<T> Frames<T> {
    fn new() -> Self {
        Self {
            front: None,
            back: None,
            candidate: false,
        }
    }

    fn commit(&mut self) -> Result<()> {
        if !std::mem::take(&mut self.candidate) {
            return Err("no prepared video candidate".into());
        }
        std::mem::swap(&mut self.front, &mut self.back);
        Ok(())
    }
}

/// A private front and a scratch back buffer for one native video session.
pub struct VideoTargets {
    owner: Rc<GlOwner>,
    gpu: Budget,
    max_texture_size: i32,
    frames: Frames<Target>,
}

impl VideoTargets {
    pub fn new(proof: &RenderContext<'_>, native: Rc<NativeLifetime>, gpu: Budget) -> Result<Self> {
        native.validate(proof)?;
        let binding = proof.binding();
        let gl = unsafe { glow::Context::from_loader_function(|name| binding.resolve(name)) };
        let owner = Rc::new(GlOwner { gl, native });
        let max_texture_size = unsafe { owner.gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) };
        owner.check("query video target size limit")?;
        Ok(Self {
            owner,
            gpu,
            max_texture_size,
            frames: Frames::new(),
        })
    }

    /// Clear and prepare the scratch FBO. Only commit after a Complete render.
    pub fn prepare(&mut self, proof: &RenderContext<'_>, width: i32, height: i32) -> Result<u32> {
        self.owner.native.validate(proof)?;
        self.frames.candidate = false;
        self.owner.check("before video target preparation")?;
        let extent = RgbaExtent::new(width, height, self.max_texture_size)?;
        if self
            .frames
            .back
            .as_ref()
            .is_some_and(|back| back.extent != extent)
        {
            drop(self.frames.back.take());
        }
        if self.frames.back.is_none() {
            self.frames.back = Some(Target::new(self.owner.clone(), extent, &self.gpu)?);
        }
        let back = self.frames.back.as_ref().unwrap();
        back.clear()?;
        self.frames.candidate = true;
        Ok(back.framebuffer.unwrap().0.get())
    }

    pub fn commit(&mut self, proof: &RenderContext<'_>) -> Result<()> {
        self.owner.native.validate(proof)?;
        if let Err(error) = self.owner.check("complete video candidate") {
            self.frames.candidate = false;
            return Err(error);
        }
        self.frames.commit()
    }

    pub fn has_front(&self) -> bool {
        self.frames.front.is_some()
    }

    pub fn clear_candidate(&mut self, proof: &RenderContext<'_>) -> Result<()> {
        self.owner.native.validate(proof)?;
        self.frames.candidate = false;
        self.owner.check("before discarding video candidate")?;
        if let Some(back) = &self.frames.back {
            back.clear()?;
        }
        Ok(())
    }

    /// Copy the completed front to a caller-owned color target. FBO zero means
    /// the current surface's default framebuffer. Nonzero FBOs must be complete
    /// and use a color attachment compatible with a normalized RGBA8 blit.
    pub fn copy_to(
        &self,
        proof: &RenderContext<'_>,
        fbo: i32,
        width: i32,
        height: i32,
        invert_y: bool,
    ) -> Result<bool> {
        self.owner.native.validate(proof)?;
        let Some(front) = &self.frames.front else {
            return Ok(false);
        };
        if width <= 0 || height <= 0 {
            return Err("invalid video output extent".into());
        }
        let output = NonZeroU32::new(fbo as u32).map(NativeFramebuffer);
        if output == front.framebuffer
            || self
                .frames
                .back
                .as_ref()
                .is_some_and(|back| output == back.framebuffer)
        {
            return Err("video copy target aliases a private framebuffer".into());
        }
        let gl = &self.owner.gl;
        self.owner.check("before video copy")?;
        let (old_read, old_draw, scissor, srgb) = unsafe {
            (
                gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING),
                gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING),
                gl.is_enabled(glow::SCISSOR_TEST),
                gl.is_enabled(glow::FRAMEBUFFER_SRGB),
            )
        };
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, front.framebuffer);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, output);
        }
        let (bottom, top) = if invert_y { (height, 0) } else { (0, height) };
        let copied = self
            .owner
            .check("bind video copy framebuffers")
            .and_then(|()| {
                unsafe {
                    gl.disable(glow::SCISSOR_TEST);
                    gl.disable(glow::FRAMEBUFFER_SRGB);
                    gl.blit_framebuffer(
                        0,
                        0,
                        front.extent.width,
                        front.extent.height,
                        0,
                        bottom,
                        width,
                        top,
                        glow::COLOR_BUFFER_BIT,
                        glow::NEAREST,
                    );
                }
                self.owner.check("copy completed video frame")
            });
        unsafe {
            if srgb {
                gl.enable(glow::FRAMEBUFFER_SRGB);
            }
            if scissor {
                gl.enable(glow::SCISSOR_TEST);
            }
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, old_read);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, old_draw);
        }
        copied.map(|()| true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_or_unaffordable_extent_is_rejected_before_allocation() {
        let budget = Budget::new(64).unwrap();
        assert!(RgbaExtent::new(0, 4, i32::MAX).is_err());
        assert!(RgbaExtent::new(-1, 4, i32::MAX).is_err());
        assert!(RgbaExtent::new(17, 4, 16).is_err());
        let size = RgbaExtent::new(4, 4, 16).unwrap();
        let reservation = size.reserve(&budget).unwrap();
        assert_eq!(reservation.bytes(), 64);
        assert!(size.reserve(&budget).is_err());
        drop(reservation);
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn discarded_candidate_does_not_replace_front_or_release_its_charge() {
        let budget = Budget::new(32).unwrap();
        let mut frames = Frames::new();
        let extent = RgbaExtent::new(2, 2, 16).unwrap();
        frames.back = Some(("first", extent.reserve(&budget).unwrap()));
        frames.candidate = true;
        frames.commit().unwrap();

        frames.back = Some(("pending", extent.reserve(&budget).unwrap()));
        frames.candidate = false;
        assert!(frames.commit().is_err());
        assert_eq!(frames.front.as_ref().unwrap().0, "first");
        assert_eq!(budget.used(), 32);
        assert!(RgbaExtent::new(3, 2, 16).unwrap().reserve(&budget).is_err());

        drop(frames.back.take());
        assert_eq!(budget.used(), 16);
        assert_eq!(frames.front.as_ref().unwrap().0, "first");
        frames.back = Some(("next", extent.reserve(&budget).unwrap()));
        frames.candidate = true;
        frames.commit().unwrap();
        assert_eq!(frames.front.as_ref().unwrap().0, "next");
        assert_eq!(frames.back.as_ref().unwrap().0, "first");
        assert!(frames.commit().is_err());
        drop(frames);
        assert_eq!(budget.used(), 0);
    }
}
