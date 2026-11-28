use glow::{HasContext, NativeFramebuffer, NativeProgram, NativeTexture, NativeUniformLocation};
use std::{num::NonZeroU32, sync::Arc};
use wallpaperengine_media::web::{DamageRect, Frame, FrameId, FramePatch, MappedFrame};
use wallpaperengine_platform::{
    Result,
    gpu_cache::{ProgramArtifact, ProgramLease},
    reflection::{ProgramReflection, ProgramStorage},
    wayland::{BufferSize, RenderBinding, RenderContext},
};
use wallpaperengine_protocol::Clamp;
use wallpaperengine_scene::{Budget, Reservation};

pub(super) const VERTEX: &str = "#version 330 core
layout(location = 0) in vec2 position;
out vec2 uv;
void main() {
    uv = (position + 1.0) * 0.5;
    gl_Position = vec4(position, 0.0, 1.0);
}
";
pub(super) const FRAGMENT: &str = "#version 330 core
in vec2 uv;
uniform sampler2D first_layer;
uniform sampler2D second_layer;
uniform vec2 weights;
uniform vec2 top_left;
uniform vec4 first_crop;
uniform vec4 second_crop;
uniform vec4 layer_scale;
layout(location = 0) out vec4 color;
void main() {
    vec3 rgb = vec3(0.0);
    // CEF already premultiplies RGB. Each weighted layer is over black.
    if (weights.x > 0.0) {
        vec2 canvas_uv = first_crop.xy + uv * first_crop.zw;
        vec2 coord = canvas_uv * layer_scale.xy + 0.5 * (1.0 - layer_scale.xy);
        coord.y = mix(coord.y, 1.0 - coord.y, top_left.x);
        rgb += texture(first_layer, coord).rgb * weights.x;
    }
    if (weights.y > 0.0) {
        vec2 canvas_uv = second_crop.xy + uv * second_crop.zw;
        vec2 coord = canvas_uv * layer_scale.zw + 0.5 * (1.0 - layer_scale.zw);
        coord.y = mix(coord.y, 1.0 - coord.y, top_left.y);
        rgb += texture(second_layer, coord).rgb * weights.y;
    }
    color = vec4(rgb, 1.0);
}
";

fn program_key() -> String {
    wallpaperengine_scene::content_key(VERTEX, FRAGMENT)
}

/// The cache prepares this program on the shared worker, just like Scene
/// programs. It has no legacy conversion payload.
pub(super) fn artifact(cpu: &Budget) -> Result<Arc<ProgramArtifact>> {
    // content_key is a 64-byte hex digest. Charge owned string and array
    // storage before creating them. ProgramArtifact checks actual capacities.
    let charge =
        cpu.reserve(64 + VERTEX.len() + FRAGMENT.len() + "color".len() + size_of::<String>())?;
    ProgramArtifact::new(
        cpu,
        program_key(),
        VERTEX.into(),
        FRAGMENT.into(),
        String::new(),
        vec!["color".into()],
        charge,
    )
}

fn texture_bytes((width, height): (i32, i32)) -> Result<usize> {
    if width <= 0 || height <= 0 {
        return Err("invalid texture dimensions".into());
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "texture byte count overflow".into())
}

fn reserve_target(budget: &Budget, pixels: (i32, i32)) -> Result<Reservation> {
    Ok(budget.reserve(texture_bytes(pixels)?)?)
}

enum TextureSource<'a> {
    Empty(Clamp),
    Bgra(&'a [u8]),
    Rgba(&'a [u8]),
    Mask(&'a [u8]),
}

pub(super) struct Texture {
    binding: RenderBinding,
    pixels: (i32, i32),
    name: Option<NativeTexture>,
    top_left: bool,
    bgra_storage: bool,
    _charge: Reservation,
}

/// A texture sampled or read on the owning render context while its owner is borrowed.
#[derive(Clone, Copy)]
pub(super) struct TextureView<'a> {
    pub(super) binding: &'a RenderBinding,
    pub(super) name: &'a NativeTexture,
    pub(super) pixels: (i32, i32),
    pub(super) top_left: bool,
    pub(super) read_format: u32,
}

pub(super) fn texture_wrap(clamp: Clamp) -> u32 {
    match clamp {
        Clamp::Clamp => glow::CLAMP_TO_EDGE,
        Clamp::Border => glow::CLAMP_TO_BORDER,
        Clamp::Repeat => glow::REPEAT,
    }
}

pub(super) struct WebTexture {
    pub(super) texture: Texture,
    last_uploaded: Option<FrameId>,
}

impl WebTexture {
    pub(super) fn new(proof: &RenderContext<'_>, frame: &Frame, budget: &Budget) -> Result<Self> {
        let (pixels, bytes) = web_pixels(frame)?;
        Ok(Self {
            texture: Texture::new(proof, pixels, TextureSource::Bgra(bytes), budget)?,
            last_uploaded: Some(frame.id()),
        })
    }

    pub(super) fn dma_target(
        proof: &RenderContext<'_>,
        pixels: (i32, i32),
        budget: &Budget,
    ) -> Result<Self> {
        let mut texture = Texture::new(proof, pixels, TextureSource::Empty(Clamp::Clamp), budget)?;
        texture.top_left = true;
        Ok(Self {
            texture,
            last_uploaded: None,
        })
    }

    pub(super) fn is_shared(&self) -> bool {
        self.texture.bgra_storage
    }

    pub(super) fn copy_dma(
        &mut self,
        proof: &RenderContext<'_>,
        paint: &wallpaperengine_media::web::DmaPaint<'_>,
    ) -> Result<()> {
        use wallpaperengine_platform::wayland::DmaImage;
        self.texture.binding.validate(proof)?;
        let extent = paint.extent();
        let width = i32::try_from(extent.width())?;
        let height = i32::try_from(extent.height())?;
        if (width, height) != self.texture.pixels() {
            return Err("Web DMA-BUF target dimensions differ from the paint".into());
        }
        proof.copy_dma_image(
            DmaImage {
                fd: paint.fd(),
                width,
                height,
                fourcc: paint.fourcc(),
                offset: i32::try_from(paint.offset())?,
                pitch: i32::try_from(paint.stride())?,
                modifier: paint.modifier(),
            },
            self.texture.name().ok_or("released Web texture")?,
        )
    }

    pub(super) fn update(&mut self, proof: &RenderContext<'_>, frame: &Frame) -> Result<()> {
        let identity = frame.id();
        // The damage describes changes since the previous paint. The mailbox
        // may skip paints, and a failed upload can leave the previous image
        // incomplete, so both cases use the full snapshot next time.
        let damage = frame.damage().filter(|_| {
            self.last_uploaded
                .is_some_and(|base| identity.follows(base))
        });
        self.last_uploaded = None;
        self.texture.update_web(proof, frame, damage)?;
        self.last_uploaded = Some(identity);
        Ok(())
    }
    pub(super) fn update_mapped(
        &mut self,
        proof: &RenderContext<'_>,
        frame: &MappedFrame,
    ) -> Result<bool> {
        use std::ffi::c_void;
        type Upload =
            unsafe extern "system" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);

        let extent = frame.extent();
        let (width, height) = (extent.width() as i32, extent.height() as i32);
        if !self.is_shared() || self.texture.pixels() != (width, height) {
            return Ok(false);
        }
        let entry = proof.resolve(c"glTexSubImage2D");
        if entry.is_null() {
            return Ok(false);
        }
        let upload: Upload = unsafe { std::mem::transmute(entry) };
        self.last_uploaded = None;
        self.texture.write_web_upload(proof, 0, |_| {
            // The unpack buffer is unbound, so GL consumes the validated,
            // tightly packed client memory before it returns.
            unsafe {
                frame.with_pixels(|pixels| {
                    upload(
                        glow::TEXTURE_2D,
                        0,
                        0,
                        0,
                        width,
                        height,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        pixels.cast(),
                    );
                })?;
            }
            Ok(())
        })?;
        self.last_uploaded = Some(frame.id());
        Ok(true)
    }

    pub(super) fn update_patch(
        &mut self,
        proof: &RenderContext<'_>,
        patch: &FramePatch,
    ) -> Result<bool> {
        let extent = patch.extent();
        let size = (extent.width() as i32, extent.height() as i32);
        if size != self.texture.pixels()
            || !self
                .last_uploaded
                .is_some_and(|base| patch.id().follows(base))
        {
            return Ok(false);
        }
        let rect = patch.rect();
        self.last_uploaded = None;
        self.texture.upload_web_region(
            proof,
            (
                rect.x as i32,
                rect.y as i32,
                rect.width as i32,
                rect.height as i32,
            ),
            patch.row_length() as i32,
            patch.pixels(),
        )?;
        self.last_uploaded = Some(patch.id());
        Ok(true)
    }
}

impl Texture {
    fn new(
        proof: &RenderContext<'_>,
        pixels: (i32, i32),
        source: TextureSource<'_>,
        budget: &Budget,
    ) -> Result<Self> {
        let binding = proof.binding();
        binding.validate(proof)?;
        let mask = matches!(source, TextureSource::Mask(_));
        let charge = if mask {
            budget.reserve(texture_bytes(pixels)? / 4)?
        } else {
            reserve_target(budget, pixels)?
        };
        let gl = proof.gl();
        let (width, height) = pixels;
        let bgra_storage = matches!(source, TextureSource::Bgra(_));
        let (format, data, wrap, top_left) = match source {
            TextureSource::Empty(clamp) => (glow::RGBA, None, texture_wrap(clamp), false),
            TextureSource::Bgra(data) => (glow::RGBA, Some(data), glow::CLAMP_TO_EDGE, true),
            TextureSource::Rgba(data) => (glow::RGBA, Some(data), glow::REPEAT, false),
            TextureSource::Mask(data) => (glow::RED, Some(data), glow::CLAMP_TO_EDGE, false),
        };
        check_gl(gl, "before texture allocation")?;
        let name = unsafe { gl.create_texture() };
        if let Err(error) = check_gl(gl, "create texture") {
            if let Ok(name) = name {
                unsafe { gl.delete_texture(name) };
            }
            return Err(error);
        }
        let name = name?;
        // The proof supplies the current context. The validated extent and
        // tight pixel slice determine the upload length, without unpack offsets.
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(name));
            unpack_tight(gl);
            if mask {
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            }
            for (parameter, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, wrap),
                (glow::TEXTURE_WRAP_T, wrap),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
            }
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                if mask { glow::R8 } else { glow::RGBA8 } as i32,
                width,
                height,
                0,
                format,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(data),
            );
            if bgra_storage {
                // Preserve the incoming byte order and swap red and blue when sampled.
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_SWIZZLE_R, glow::BLUE as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_SWIZZLE_B, glow::RED as i32);
            }
            if mask {
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        if let Err(error) = check_gl(gl, "texture allocation") {
            unsafe { gl.delete_texture(name) };
            return Err(error);
        }
        Ok(Self {
            binding,
            pixels,
            name: Some(name),
            top_left,
            bgra_storage,
            _charge: charge,
        })
    }

    pub(super) fn image_rgba(
        proof: &RenderContext<'_>,
        pixels: (i32, i32),
        bytes: &[u8],
        budget: &Budget,
    ) -> Result<Self> {
        if bytes.len() != texture_bytes(pixels)? {
            return Err("incorrect RGBA byte count".into());
        }
        Self::new(proof, pixels, TextureSource::Rgba(bytes), budget)
    }

    pub(super) fn glyph_mask(
        proof: &RenderContext<'_>,
        pixels: (i32, i32),
        bytes: &[u8],
        budget: &Budget,
    ) -> Result<Self> {
        if bytes.len() != texture_bytes(pixels)? / 4 {
            return Err("incorrect glyph mask byte count".into());
        }
        Self::new(proof, pixels, TextureSource::Mask(bytes), budget)
    }

    pub(super) fn name(&self) -> Option<NativeTexture> {
        self.name
    }

    pub(super) fn view(&self) -> TextureView<'_> {
        TextureView {
            binding: &self.binding,
            name: self.name.as_ref().expect("live texture"),
            pixels: self.pixels,
            top_left: self.top_left,
            read_format: if self.bgra_storage {
                glow::BGRA
            } else {
                glow::RGBA
            },
        }
    }

    pub(super) fn pixels(&self) -> (i32, i32) {
        self.pixels
    }

    fn update_web(
        &self,
        proof: &RenderContext<'_>,
        frame: &Frame,
        damage: Option<DamageRect>,
    ) -> Result<()> {
        let (pixels, bytes) = web_pixels(frame)?;
        if !self.bgra_storage || self.pixels != pixels {
            return Err("Web frame does not match texture".into());
        }
        let (x, y, width, height, row_length, bytes) = if let Some(rect) = damage {
            // The immutable frame validated the rectangle against its extent.
            let stride = pixels.0 as usize * 4;
            let start = rect.y as usize * stride + rect.x as usize * 4;
            let end = start + (rect.height as usize - 1) * stride + rect.width as usize * 4;
            (
                rect.x as i32,
                rect.y as i32,
                rect.width as i32,
                rect.height as i32,
                pixels.0,
                &bytes[start..end],
            )
        } else {
            (0, 0, pixels.0, pixels.1, 0, bytes)
        };
        self.upload_web_region(proof, (x, y, width, height), row_length, bytes)
    }
    fn upload_web_region(
        &self,
        proof: &RenderContext<'_>,
        (x, y, width, height): (i32, i32, i32, i32),
        row_length: i32,
        bytes: &[u8],
    ) -> Result<()> {
        let row_length = if row_length == width { 0 } else { row_length };
        self.write_web_upload(proof, row_length, |gl| {
            unsafe {
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    x,
                    y,
                    width,
                    height,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(bytes)),
                );
            }
            Ok(())
        })
    }

    fn write_web_upload(
        &self,
        proof: &RenderContext<'_>,
        row_length: i32,
        write: impl FnOnce(&glow::Context) -> Result<()>,
    ) -> Result<()> {
        self.binding.validate(proof)?;
        let gl = proof.gl();
        check_gl(gl, "before Web texture upload")?;
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, self.name);
            unpack_tight(gl);
            if row_length != 0 {
                gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, row_length);
            }
        }
        let written = write(gl);
        unsafe {
            if row_length != 0 {
                gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        check_gl(gl, "Web texture upload")?;
        written
    }

    pub(super) fn release(mut self, proof: &RenderContext<'_>) {
        if self.binding.validate(proof).is_err() {
            fatal_release("wallpaper texture");
        }
        unsafe { proof.delete_texture(self.name.take().unwrap()) };
    }

    /// A texture has no native owner and dies with its lost GL context.
    pub(super) fn abandon(mut self) {
        self.name.take();
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        if self.name.is_some() {
            fatal_release("wallpaper texture");
        }
    }
}

impl TextureView<'_> {
    pub(super) fn read_rgba(
        self,
        proof: &RenderContext<'_>,
        budget: &Budget,
    ) -> Result<super::scene::CapturePixels> {
        self.binding.validate(proof)?;
        let bytes = texture_bytes(self.pixels)?;
        let reservation = budget.reserve(bytes)?;
        let mut rgba = Vec::new();
        rgba.try_reserve_exact(bytes)?;
        rgba.resize(bytes, 0);
        let gl = proof.gl();
        check_gl(gl, "before screenshot readback")?;
        let (width, height) = self.pixels;
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(*self.name));
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
            gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 0);
            gl.pixel_store_i32(glow::PACK_SKIP_ROWS, 0);
            gl.pixel_store_i32(glow::PACK_SKIP_PIXELS, 0);
            gl.get_tex_image(
                glow::TEXTURE_2D,
                0,
                // Direct readback uses the stored channel order, before swizzle.
                self.read_format,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut rgba)),
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        check_gl(gl, "read screenshot pixels")?;
        Ok(super::scene::CapturePixels {
            rgba,
            width,
            height,
            top_left: self.top_left,
            cpu: budget.clone(),
            _reservation: reservation,
        })
    }
}

fn web_pixels(frame: &Frame) -> Result<((i32, i32), &[u8])> {
    let extent = frame.extent();
    let pixels = (
        i32::try_from(extent.width())?,
        i32::try_from(extent.height())?,
    );
    let bytes = frame.pixels();
    if bytes.len() != texture_bytes(pixels)? {
        return Err("Web frame has an invalid BGRA8 byte count".into());
    }
    Ok((pixels, bytes))
}

unsafe fn unpack_tight(gl: &glow::Context) {
    unsafe {
        gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, 0);
        gl.pixel_store_i32(glow::UNPACK_SKIP_ROWS, 0);
    }
}

pub(super) struct Target {
    size: BufferSize,
    framebuffer: Option<NativeFramebuffer>,
    texture: Texture,
}

impl Target {
    pub(super) fn new(
        proof: &RenderContext<'_>,
        size: BufferSize,
        budget: &Budget,
    ) -> Result<Self> {
        Self::with_clamp(proof, size, budget, Clamp::Clamp)
    }

    pub(super) fn with_clamp(
        proof: &RenderContext<'_>,
        size: BufferSize,
        budget: &Budget,
        clamp: Clamp,
    ) -> Result<Self> {
        let texture = Texture::new(proof, size.pixels, TextureSource::Empty(clamp), budget)?;
        let gl = proof.gl();
        let result = (|| {
            let framebuffer = unsafe { gl.create_framebuffer() };
            if let Err(error) = check_gl(gl, "create Scene framebuffer") {
                if let Ok(framebuffer) = framebuffer {
                    unsafe { gl.delete_framebuffer(framebuffer) };
                }
                return Err(error);
            }
            let framebuffer = framebuffer?;
            let status = unsafe {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    texture.name,
                    0,
                );
                let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                status
            };
            let result = check_gl(gl, "Scene framebuffer allocation").and_then(|()| {
                if status == glow::FRAMEBUFFER_COMPLETE {
                    Ok(())
                } else {
                    Err(format!("Scene framebuffer incomplete: {status:#x}").into())
                }
            });
            if let Err(error) = result {
                unsafe { gl.delete_framebuffer(framebuffer) };
                return Err(error);
            }
            Ok(framebuffer)
        })();
        match result {
            Ok(framebuffer) => Ok(Self {
                size,
                framebuffer: Some(framebuffer),
                texture,
            }),
            Err(error) => {
                texture.release(proof);
                Err(error)
            }
        }
    }

    pub(super) fn size(&self) -> BufferSize {
        self.size
    }

    pub(super) fn name(&self) -> NativeFramebuffer {
        self.framebuffer.unwrap()
    }

    pub(super) fn abandon(mut self) {
        self.framebuffer.take();
        self.texture.abandon();
    }

    pub(super) fn framebuffer(&self) -> u32 {
        self.framebuffer.unwrap().0.get()
    }

    pub(super) fn texture(&self) -> &Texture {
        &self.texture
    }

    /// Restore raster state before a Scene call and initialize its target.
    pub(super) fn begin_scene(&self, proof: &RenderContext<'_>) -> Result<()> {
        self.texture.binding.validate(proof)?;
        reset_raster_state(proof);
        let gl = proof.gl();
        unsafe {
            gl.enable(glow::DITHER);
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.framebuffer);
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &[0.0, 0.0, 0.0, 1.0]);
        }
        check_gl(gl, "prepare Scene target")
    }

    pub(super) fn release(mut self, proof: &RenderContext<'_>) {
        if self.texture.binding.validate(proof).is_err() {
            fatal_release("Scene framebuffer");
        }
        unsafe { proof.delete_framebuffer(self.framebuffer.take().unwrap()) };
        self.texture.release(proof);
    }
}

pub(super) struct Compositor {
    binding: RenderBinding,
    lease: ProgramLease,
    vao: Option<glow::NativeVertexArray>,
    vertices: Option<glow::NativeBuffer>,
    _vertices_charge: Reservation,
    samplers: [NativeUniformLocation; 2],
    weights: NativeUniformLocation,
    top_left: NativeUniformLocation,
    crops: [NativeUniformLocation; 2],
    layer_scale: NativeUniformLocation,
}

pub(super) struct Layer<'a> {
    pub texture: TextureView<'a>,
    pub opacity: f32,
    pub scale: [f32; 2],
    pub crop: [f32; 4],
}

impl Compositor {
    pub(super) fn new(
        proof: &RenderContext<'_>,
        lease: ProgramLease,
        budget: &Budget,
    ) -> Result<Self> {
        let binding = proof.binding();
        let completed = binding.completed_program(proof, &lease)?;
        if lease.key() != program_key() {
            return Err("foreign compositor program".into());
        }
        let reflection = completed.reflection();
        let samplers = [
            uniform(reflection, "first_layer", glow::SAMPLER_2D)?,
            uniform(reflection, "second_layer", glow::SAMPLER_2D)?,
        ];
        let weights = uniform(reflection, "weights", glow::FLOAT_VEC2)?;
        let top_left = uniform(reflection, "top_left", glow::FLOAT_VEC2)?;
        let crops = [
            uniform(reflection, "first_crop", glow::FLOAT_VEC4)?,
            uniform(reflection, "second_crop", glow::FLOAT_VEC4)?,
        ];
        let layer_scale = uniform(reflection, "layer_scale", glow::FLOAT_VEC4)?;
        if !reflection
            .fragment_outputs()
            .iter()
            .any(|output| output.name == "color" && output.location == 0)
        {
            return Err("compositor program has no color output at location 0".into());
        }
        let gl = proof.gl();
        let charge = budget.reserve(24)?;
        check_gl(gl, "before compositor VAO allocation")?;
        let vao = unsafe { gl.create_vertex_array()? };
        if let Err(error) = check_gl(gl, "compositor VAO allocation") {
            unsafe { gl.delete_vertex_array(vao) };
            return Err(error);
        }
        let vertices = match unsafe { gl.create_buffer() } {
            Ok(vertices) => vertices,
            Err(error) => {
                unsafe {
                    gl.delete_vertex_array(vao);
                }
                return Err(error.into());
            }
        };
        let values: [f32; 6] = [-1., -1., 3., -1., -1., 3.];
        let bytes: Vec<u8> = values.into_iter().flat_map(f32::to_ne_bytes).collect();
        unsafe {
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vertices));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
        if let Err(error) = check_gl(gl, "compositor vertex buffer allocation") {
            unsafe {
                gl.delete_buffer(vertices);
                gl.delete_vertex_array(vao);
            }
            return Err(error);
        }
        Ok(Self {
            binding,
            lease,
            vao: Some(vao),
            vertices: Some(vertices),
            _vertices_charge: charge,
            samplers,
            weights,
            top_left,
            crops,
            layer_scale,
        })
    }

    /// Draw a weighted sum in one pass. A retained older target can be sampled
    /// across a resized output while replacement texture admission is pending.
    pub(super) fn draw(
        &mut self,
        proof: &RenderContext<'_>,
        size: BufferSize,
        layers: &[Layer<'_>],
        framebuffer: Option<NativeFramebuffer>,
    ) -> Result<()> {
        let completed = self.binding.completed_program(proof, &self.lease)?;
        let program =
            NativeProgram(NonZeroU32::new(completed.program()?).ok_or("zero GL program")?);
        let (width, height) = size.pixels;
        if width <= 0 || height <= 0 || layers.len() > self.samplers.len() {
            return Err("invalid compositor output or layer count".into());
        }
        let mut weights = [0.0; 2];
        let mut textures = [None; 2];
        let mut top_left = [0.0; 2];
        let mut scale = [[1., 1.]; 2];
        let mut crops = [[0., 0., 1., 1.]; 2];
        for (
            index,
            &Layer {
                texture,
                opacity,
                scale: image_scale,
                crop,
            },
        ) in layers.iter().enumerate()
        {
            texture.binding.validate(proof)?;
            if !(0.0..=1.0).contains(&opacity) {
                return Err("invalid wallpaper opacity".into());
            }
            weights[index] = opacity;
            top_left[index] = if texture.top_left { 1.0 } else { 0.0 };
            textures[index] = Some(*texture.name);
            scale[index] = image_scale;
            crops[index] = crop;
        }
        let gl = proof.gl();
        check_gl(gl, "before wallpaper compositing")?;
        reset_raster_state(proof);
        unsafe {
            gl.disable(glow::DITHER);
            gl.bind_framebuffer(glow::FRAMEBUFFER, framebuffer);
            gl.viewport(0, 0, width, height);
            if layers.is_empty() {
                gl.clear_buffer_f32_slice(glow::COLOR, 0, &[0.0, 0.0, 0.0, 1.0]);
            } else {
                gl.use_program(Some(program));
                gl.bind_vertex_array(self.vao);
                for (unit, sampler) in self.samplers.iter().enumerate() {
                    gl.active_texture(glow::TEXTURE0 + unit as u32);
                    gl.bind_sampler(unit as u32, None);
                    gl.bind_texture(glow::TEXTURE_2D, textures[unit].or(textures[0]));
                    gl.uniform_1_i32(Some(sampler), unit as i32);
                    gl.uniform_4_f32_slice(Some(&self.crops[unit]), &crops[unit]);
                }
                gl.uniform_2_f32(Some(&self.weights), weights[0], weights[1]);
                gl.uniform_2_f32(Some(&self.top_left), top_left[0], top_left[1]);
                gl.uniform_4_f32_slice(Some(&self.layer_scale), scale.as_flattened());
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                for unit in [1, 0] {
                    gl.active_texture(glow::TEXTURE0 + unit);
                    gl.bind_texture(glow::TEXTURE_2D, None);
                }
                gl.use_program(None);
                gl.bind_vertex_array(None);
            }
        }
        check_gl(gl, "wallpaper compositing")
    }

    pub(super) fn release(mut self, proof: &RenderContext<'_>) {
        if self.binding.validate(proof).is_err() {
            fatal_release("compositor VAO");
        }
        unsafe { proof.delete_vertex_array(self.vao.take().unwrap()) };
        unsafe { proof.delete_buffer(self.vertices.take().unwrap()) };
    }

    /// WaylandHost owns context-loss teardown. A render-only VAO has no native
    /// destructor or callbacks and disappears with its context.
    pub(super) fn abandon(mut self) {
        self.vao.take();
        self.vertices.take();
    }
}

impl Drop for Compositor {
    fn drop(&mut self) {
        if self.vao.is_some() {
            fatal_release("compositor VAO");
        }
    }
}

fn uniform(
    reflection: &ProgramReflection,
    name: &str,
    gl_type: u32,
) -> Result<NativeUniformLocation> {
    let uniform = reflection
        .connections()
        .iter()
        .find(|connection| {
            connection.storage == ProgramStorage::Uniform
                && connection.name == name
                && connection.gl_type == gl_type
                && connection.array_size == 1
                && connection.location >= 0
        })
        .ok_or_else(|| format!("missing compositor uniform: {name}"))?;
    Ok(NativeUniformLocation(uniform.location as u32))
}

fn reset_raster_state(proof: &RenderContext<'_>) {
    let gl = proof.gl();
    unsafe {
        for state in [
            glow::RASTERIZER_DISCARD,
            glow::SCISSOR_TEST,
            glow::FRAMEBUFFER_SRGB,
            glow::BLEND,
            glow::DEPTH_TEST,
            glow::CULL_FACE,
            glow::STENCIL_TEST,
            glow::COLOR_LOGIC_OP,
            glow::SAMPLE_ALPHA_TO_COVERAGE,
            glow::SAMPLE_COVERAGE,
            glow::SAMPLE_MASK,
        ] {
            gl.disable(state);
        }
        gl.color_mask(true, true, true, true);
        gl.depth_mask(true);
        gl.polygon_mode(glow::FRONT_AND_BACK, glow::FILL);
    }
}

pub(super) fn check_gl(gl: &glow::Context, operation: &str) -> Result<()> {
    let mut first = None;
    loop {
        match unsafe { gl.get_error() } {
            glow::NO_ERROR => break,
            glow::CONTEXT_LOST => return Err(wallpaperengine_platform::wayland::ContextLost.into()),
            error => {
                first.get_or_insert(error);
            }
        }
    }
    match first {
        None => Ok(()),
        Some(error) => Err(format!("{operation}: GL error {error:#x}").into()),
    }
}

fn fatal_release(resource: &str) -> ! {
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "fatal: {resource} was not released on its render context"
    );
    std::process::abort()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba8_resize_reserves_both_textures_until_the_old_one_is_released() {
        let budget = Budget::new(40).unwrap();
        let small = BufferSize::new((2, 2), 1).unwrap();
        let large = BufferSize::new((3, 3), 1).unwrap();
        let old = reserve_target(&budget, small.pixels).unwrap();
        assert_eq!(budget.used(), 16);
        assert!(reserve_target(&budget, large.pixels).is_err());
        assert_eq!(budget.used(), 16);
        drop(old);
        let new = reserve_target(&budget, large.pixels).unwrap();
        assert_eq!(budget.used(), 36);
        drop(new);
        assert_eq!(budget.used(), 0);
    }
}
