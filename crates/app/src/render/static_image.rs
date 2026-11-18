//! Render a static Image and its authored material and effect passes.
use super::{
    compositor,
    image_passes::{self, Pass, PreparedPasses, TextureInput},
};
use glow::{HasContext, NativeBuffer, NativeProgram, NativeUniformLocation, NativeVertexArray};
use std::{
    io,
    num::NonZeroU32,
    sync::{Arc, atomic::AtomicBool},
};
use wallpaperengine_platform::{
    Result,
    gpu_cache::{ProgramArtifact, ProgramLease},
    reflection::ProgramStorage,
    wayland::{BufferSize, RenderBinding, RenderContext},
};
use wallpaperengine_scene::{
    Budget, Reservation,
    image_plan::plan_image_passes,
    input::{
        BlendingMode, ObjectAssetLinks, PreparedImageTextures, PropertyDefinition, PropertyKind,
        ReadBudget, SceneAssetGraph, SceneAssetSources, SettingValue, TexMipmap, UserSetting,
    },
};

const QUAD_BYTES: usize = 6 * 5 * size_of::<f32>();
const VERTEX_BYTES: usize = 4 * QUAD_BYTES;
const OUTPUT_QUAD: [[f32; 5]; 6] = [
    [-1.0, 1.0, 0.0, 0.0, 0.0],
    [1.0, 1.0, 0.0, 1.0, 0.0],
    [-1.0, -1.0, 0.0, 0.0, 1.0],
    [-1.0, -1.0, 0.0, 0.0, 1.0],
    [1.0, 1.0, 0.0, 1.0, 0.0],
    [1.0, -1.0, 0.0, 1.0, 1.0],
];
const MAX_IMAGE_PASSES: usize = 128;

// The legacy output pass samples an anisotropic scene texture on two triangles.
const OUTPUT_VERTEX: &str = "#version 330 core
layout(location = 0) in vec3 position;
layout(location = 1) in vec2 texcoord;
out vec2 uv;
void main() {
    uv = texcoord;
    gl_Position = vec4(position, 1.0);
}";
const OUTPUT_FRAGMENT: &str = "#version 330 core
in vec2 uv;
uniform sampler2D scene;
out vec4 color;
void main() { color = texture(scene, uv); }";

fn output_artifact(budget: &Budget) -> Result<Arc<ProgramArtifact>> {
    let charge = budget.reserve(
        64 + OUTPUT_VERTEX.len() + OUTPUT_FRAGMENT.len() + "color".len() + size_of::<String>(),
    )?;
    ProgramArtifact::new(
        budget,
        wallpaperengine_scene::content_key(OUTPUT_VERTEX, OUTPUT_FRAGMENT),
        OUTPUT_VERTEX.into(),
        OUTPUT_FRAGMENT.into(),
        String::new(),
        vec!["color".into()],
        charge,
    )
}

pub(super) struct PreparedImage {
    pub(super) artifacts: Vec<Arc<ProgramArtifact>>,
    passes: Vec<Pass>,
    properties: Vec<(String, bool)>,
    layers: Vec<BufferSize>,
    mipmaps: Vec<TexMipmap>,
    color: [f32; 4],
    canvas: BufferSize,
    origin: [f32; 2],
    size: [f32; 2],
    _pixels: Reservation,
}

impl std::fmt::Debug for PreparedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedImage")
            .field("canvas", &self.canvas)
            .field("origin", &self.origin)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

fn parse_bool(raw: &str) -> io::Result<bool> {
    match raw {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid boolean value",
        )),
    }
}

fn plain(setting: &UserSetting) -> bool {
    setting.script.is_none() && setting.timeline_raw().is_none() && setting.reference.is_none()
}

impl PreparedImage {
    pub(super) fn prepare(
        graph: &SceneAssetGraph,
        definitions: &[PropertyDefinition],
        overrides: &[wallpaperengine_protocol::RawProperty],
        textures: &mut PreparedImageTextures,
        sources: &mut SceneAssetSources,
        read: &mut ReadBudget<'_>,
        cpu: &Budget,
        cancel: &AtomicBool,
    ) -> io::Result<Option<Self>> {
        let [object] = graph.input().objects.as_slice() else {
            return Ok(None);
        };
        let [ObjectAssetLinks::Image { model, .. }] = graph.objects() else {
            return Ok(None);
        };
        let Some(image) = object.image() else {
            return Ok(None);
        };
        let settings = &graph.input().settings;
        let general = &settings.general;
        let camera = &settings.camera;
        let projection = &settings.projection;
        let model = &model.document().input;
        let static_settings = [
            &object.common.origin,
            &object.common.scale,
            &object.common.angles,
            &object.common.visible,
            &image.size,
            &image.alpha,
            &image.color,
            &image.color_blend_mode,
            &image.brightness,
            &general.clearcolor,
            &general.bloom,
            &general.camerafade,
            &general.cameraparallax,
            &general.camerashake,
            &camera.nearz,
            &camera.farz,
        ];
        if static_settings.into_iter().any(|setting| !plain(setting))
            || object.common.parent.is_some()
            || !object.common.dependencies.is_empty()
            || !image.animation_layers.is_empty()
            || image.instance_texture_patch.is_some()
            || image.alignment != "center"
            || model.solidlayer
            || model.fullscreen
            || model.passthrough
            || model.autosize
            || model.nopadding
            || model.puppet.is_some()
            || model.cropoffset.to_array() != [0.0; 2]
            || general.camerapreview
            || general.zoom.is_some()
            || [
                &general.bloom,
                &general.camerafade,
                &general.cameraparallax,
                &general.camerashake,
            ]
            .into_iter()
            .any(|setting| setting.value != SettingValue::Bool(false))
            || projection.is_auto
            || projection.width <= 0
            || projection.height <= 0
            || camera.center.to_array() != [0.0; 3]
            || camera.eye.to_array() != [0.0, 0.0, 1.0]
            || camera.up.to_array() != [0.0, 1.0, 0.0]
            || camera.nearz.value != SettingValue::Float(0.0)
            || camera.farz.value != SettingValue::Float(1000.0)
            || object.common.visible.value != SettingValue::Bool(true)
            || image.alpha.value != SettingValue::Float(1.0)
            || image.brightness.value != SettingValue::Float(1.0)
            || image.color_blend_mode.value != SettingValue::Int(0)
            || !matches!(&image.color.value, SettingValue::Vec4(color) if color.to_array() == [1.0; 4])
            || !matches!(&object.common.scale.value, SettingValue::Vec3(scale) if scale.to_array() == [1.0; 3])
            || !matches!(&object.common.angles.value, SettingValue::Vec3(angles) if angles.to_array() == [0.0; 3])
        {
            return Ok(None);
        }
        let (SettingValue::Vec3(origin), SettingValue::Vec3(clear)) =
            (&object.common.origin.value, &general.clearcolor.value)
        else {
            return Ok(None);
        };
        let [x, y, z] = origin.to_array();
        let size = image.unbound_initial_size().to_array();
        if z != 0.0 || size.into_iter().any(|v| !v.is_finite() || v <= 0.0) {
            return Ok(None);
        }

        let mut properties = Vec::with_capacity(definitions.len());
        for property in definitions {
            let PropertyKind::Boolean(default) = property.kind else {
                return Ok(None);
            };
            properties.push((property.name.clone(), default));
        }
        for property in overrides {
            if let Some((_, current)) = properties
                .iter_mut()
                .find(|(name, _)| name == property.name.as_str())
            {
                *current = parse_bool(&property.value)?;
            }
        }
        let mut visibility = Vec::with_capacity(image.effects.len());
        let mut effect_properties = Vec::with_capacity(image.effects.len());
        for effect in &image.effects {
            let setting = &effect.visible;
            let SettingValue::Bool(value) = setting.value else {
                return Ok(None);
            };
            if setting.script.is_some() || setting.timeline_raw().is_some() {
                return Ok(None);
            }
            match &setting.reference {
                Some(binding) => {
                    if binding.condition.is_some() {
                        return Ok(None);
                    }
                    let Some(index) = properties
                        .iter()
                        .position(|(name, _)| *name == binding.name)
                    else {
                        return Ok(None);
                    };
                    visibility.push(true);
                    effect_properties.push(Some(index));
                }
                None => {
                    visibility.push(value);
                    effect_properties.push(None);
                }
            }
        }
        let plan = match plan_image_passes(graph, 0, &visibility, MAX_IMAGE_PASSES, cancel) {
            Ok(plan) => plan,
            Err(wallpaperengine_scene::image_plan::ImagePlanError::LimitExceeded) => {
                return Ok(None);
            }
            Err(error) => return Err(io::Error::other(error)),
        };
        let Some(PreparedPasses {
            passes,
            mut programs,
            layers,
            assets,
        }) = PreparedPasses::prepare(
            &plan,
            size,
            &effect_properties,
            textures,
            sources,
            read,
            cpu,
        )?
        else {
            return Ok(None);
        };
        if image_passes::route_passes(passes.iter(), |index| properties[index].1)
            .any(|pass| pass.is_err())
            || image_passes::route_passes(passes.iter(), |_| true).any(|pass| pass.is_err())
        {
            return Ok(None);
        }
        let Some(bytes) = assets.iter().try_fold(0usize, |total, name| {
            total.checked_add(image_passes::mipmap(textures, name)?.data.capacity())
        }) else {
            return Ok(None);
        };
        let canvas = BufferSize::new((projection.width as u32, projection.height as u32), 1)
            .map_err(io::Error::other)?;
        programs.push(output_artifact(cpu).map_err(io::Error::other)?);
        let pixels = cpu.reserve(bytes).map_err(io::Error::other)?;
        let mipmaps = assets
            .into_iter()
            .map(|name| {
                textures
                    .textures
                    .remove(&name)
                    .unwrap()
                    .images
                    .pop()
                    .unwrap()
                    .pop()
                    .unwrap()
            })
            .collect();
        Ok(Some(Self {
            artifacts: programs,
            passes,
            properties,
            layers,
            mipmaps,
            color: [clear.x, clear.y, clear.z, 1.0],
            canvas,
            origin: [x, y],
            size,
            _pixels: pixels,
        }))
    }
}

struct DrawPass {
    route: Pass,
    program: NativeProgram,
    matrix: Option<NativeUniformLocation>,
    samplers: Vec<(usize, NativeUniformLocation)>,
    position: u32,
    uv: Option<u32>,
}

impl DrawPass {
    fn new(
        proof: &RenderContext<'_>,
        binding: &RenderBinding,
        lease: &ProgramLease,
        route: Pass,
    ) -> Result<Self> {
        let completed = binding.completed_program(proof, lease)?;
        let program =
            NativeProgram(NonZeroU32::new(completed.program()?).ok_or("zero Image program")?);
        let reflection = completed.reflection();
        let mut position = None;
        let mut uv = None;
        let mut matrix = None;
        let mut samplers = Vec::new();
        for connection in reflection.connections() {
            let location = u32::try_from(connection.location)?;
            let uniform = NativeUniformLocation(location);
            match (connection.storage, connection.name.as_str()) {
                (ProgramStorage::Attribute, "a_Position") => position = Some(location),
                (ProgramStorage::Attribute, "a_TexCoord") => uv = Some(location),
                (ProgramStorage::Uniform, "g_ModelViewProjectionMatrix") => matrix = Some(uniform),
                (ProgramStorage::Uniform, name) => {
                    let unit =
                        image_passes::texture_unit(name).ok_or("unsupported Image uniform")?;
                    if route.inputs[unit].is_none() {
                        return Err(format!("Image pass has no input for {name}").into());
                    }
                    samplers.push((unit, uniform));
                }
                _ => return Err("unsupported Image attribute".into()),
            }
        }
        if !matches!(reflection.fragment_outputs(), [output] if output.location == 0) {
            return Err("unsupported Image shader outputs".into());
        }
        Ok(Self {
            route,
            program,
            matrix,
            samplers,
            position: position.ok_or("Image program has no position attribute")?,
            uv,
        })
    }
}

pub(super) struct StaticImage {
    binding: RenderBinding,
    _leases: Vec<ProgramLease>,
    passes: Vec<DrawPass>,
    properties: Vec<(String, bool)>,
    output: NativeProgram,
    output_sampler: NativeUniformLocation,
    color: [f32; 4],
    projection: [f32; 16],
    copy_projection: [f32; 16],
    vertices: Option<(NativeVertexArray, NativeBuffer)>,
    textures: Vec<compositor::Texture>,
    layers: Vec<compositor::Target>,
    canvas: Option<compositor::Target>,
    _geometry: Reservation,
}

impl StaticImage {
    pub(super) fn new(
        proof: &RenderContext<'_>,
        prepared: PreparedImage,
        leases: Vec<ProgramLease>,
        gpu: &Budget,
    ) -> Result<Self> {
        let binding = proof.binding();
        let (output, material_leases) =
            leases.split_last().ok_or("missing Image output program")?;
        if prepared.passes.len() != material_leases.len() {
            return Err("Image pass and program counts differ".into());
        }
        let passes = prepared
            .passes
            .into_iter()
            .zip(material_leases)
            .map(|(route, lease)| DrawPass::new(proof, &binding, lease, route))
            .collect::<Result<Vec<_>>>()?;
        let output = binding.completed_program(proof, output)?;
        let output_sampler = output
            .reflection()
            .connections()
            .iter()
            .find(|c| {
                c.storage == ProgramStorage::Uniform
                    && c.name == "scene"
                    && c.gl_type == glow::SAMPLER_2D
                    && c.location >= 0
            })
            .map(|c| NativeUniformLocation(c.location as u32))
            .ok_or("static Image output has no scene sampler")?;
        let output =
            NativeProgram(NonZeroU32::new(output.program()?).ok_or("zero output program")?);
        let geometry = gpu.reserve(VERTEX_BYTES)?;
        let gl = proof.gl();
        let (width, height) = prepared.canvas.pixels;
        let (w, h) = (width as f32, height as f32);
        let [x, y] = prepared.origin;
        let [half_width, half_height] = prepared.size.map(|v| v * 0.5);
        let left = x - w * 0.5 - half_width;
        let right = x - w * 0.5 + half_width;
        let bottom = h * 0.5 - y - half_height;
        let top = h * 0.5 - y + half_height;
        let scene = quad(left, right, bottom, top);
        let copy = quad(0.0, prepared.size[0], 0.0, prepared.size[1]);
        let pass = quad(-1.0, 1.0, -1.0, 1.0);
        let mut bytes = [0; VERTEX_BYTES];
        for (target, value) in bytes.chunks_exact_mut(4).zip(
            scene
                .into_iter()
                .chain(copy)
                .chain(pass)
                .chain(OUTPUT_QUAD)
                .flatten(),
        ) {
            target.copy_from_slice(&value.to_ne_bytes());
        }
        compositor::check_gl(gl, "before Image geometry allocation")?;
        let vao = unsafe { gl.create_vertex_array()? };
        let buffer = match unsafe { gl.create_buffer() } {
            Ok(buffer) => buffer,
            Err(error) => {
                unsafe { proof.delete_vertex_array(vao) };
                return Err(error.into());
            }
        };
        let mut image = Self {
            binding,
            _leases: leases,
            output,
            output_sampler,
            passes,
            properties: prepared.properties,
            color: prepared.color,
            projection: [
                2.0 / w,
                0.0,
                0.0,
                0.0,
                0.0,
                2.0 / h,
                0.0,
                0.0,
                0.0,
                0.0,
                -0.002,
                0.0,
                0.0,
                0.0,
                -1.0,
                1.0,
            ],
            copy_projection: copy_projection(prepared.size),
            vertices: Some((vao, buffer)),
            textures: Vec::with_capacity(prepared.mipmaps.len()),
            layers: Vec::with_capacity(prepared.layers.len()),
            canvas: None,
            _geometry: geometry,
        };
        let setup = (|| -> Result<()> {
            unsafe {
                gl.bind_vertex_array(Some(vao));
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
                gl.bind_vertex_array(None);
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
            }
            compositor::check_gl(gl, "allocate Image geometry")?;
            for mip in prepared.mipmaps {
                image.textures.push(compositor::Texture::image_rgba(
                    proof,
                    (i32::try_from(mip.width)?, i32::try_from(mip.height)?),
                    &mip.data,
                    gpu,
                )?);
            }
            for size in prepared.layers {
                image
                    .layers
                    .push(compositor::Target::new(proof, size, gpu)?);
            }
            image.canvas = Some(compositor::Target::new(proof, prepared.canvas, gpu)?);
            let anisotropy = [
                "GL_ARB_texture_filter_anisotropic",
                "GL_EXT_texture_filter_anisotropic",
            ]
            .iter()
            .any(|extension| gl.supported_extensions().contains(*extension));
            unsafe {
                gl.active_texture(glow::TEXTURE0);
                for texture in &image.textures {
                    gl.bind_texture(glow::TEXTURE_2D, texture.name());
                    if anisotropy {
                        gl.tex_parameter_f32(glow::TEXTURE_2D, glow::TEXTURE_MAX_ANISOTROPY, 8.0);
                    }
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
                    gl.tex_parameter_i32(
                        glow::TEXTURE_2D,
                        glow::TEXTURE_MIN_FILTER,
                        glow::LINEAR_MIPMAP_LINEAR as i32,
                    );
                }
                for target in image.layers.iter().chain(image.canvas.iter()) {
                    gl.bind_texture(glow::TEXTURE_2D, target.texture().name());
                    if anisotropy {
                        gl.tex_parameter_f32(glow::TEXTURE_2D, glow::TEXTURE_MAX_ANISOTROPY, 8.0);
                    }
                }
                for target in &image.layers {
                    gl.bind_texture(glow::TEXTURE_2D, target.texture().name());
                    gl.tex_parameter_i32(
                        glow::TEXTURE_2D,
                        glow::TEXTURE_WRAP_S,
                        glow::REPEAT as i32,
                    );
                    gl.tex_parameter_i32(
                        glow::TEXTURE_2D,
                        glow::TEXTURE_WRAP_T,
                        glow::REPEAT as i32,
                    );
                }
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            for target in &image.layers {
                target.begin_scene(proof)?;
                unsafe { gl.clear_buffer_f32_slice(glow::COLOR, 0, &[0.0; 4]) };
            }
            unsafe { gl.bind_framebuffer(glow::FRAMEBUFFER, None) };
            compositor::check_gl(gl, "set Image texture filters")?;
            Ok(())
        })();
        if let Err(error) = setup {
            if error.is::<wallpaperengine_platform::wayland::ContextLost>() {
                image.abandon();
            } else {
                image.release(proof);
            }
            return Err(error);
        }
        Ok(image)
    }

    pub(super) fn set_property(&mut self, name: &str, raw: &str) -> io::Result<bool> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        let index = self
            .properties
            .iter()
            .position(|(known, _)| known == name)
            .ok_or_else(|| invalid("unknown property"))?;
        let value = parse_bool(raw)?;
        if self.properties[index].1 == value {
            return Ok(false);
        }
        image_passes::route_passes(self.passes.iter().map(|pass| &pass.route), |property| {
            if property == index {
                value
            } else {
                self.properties[property].1
            }
        })
        .try_for_each(|pass| pass.map(|_| ()).map_err(invalid))?;
        self.properties[index].1 = value;
        Ok(true)
    }

    pub(super) fn draw(
        &self,
        proof: &RenderContext<'_>,
        target: &compositor::Target,
    ) -> Result<()> {
        self.binding.validate(proof)?;
        let canvas = self.canvas.as_ref().unwrap();
        canvas.begin_scene(proof)?;
        let gl = proof.gl();
        let (vao, buffer) = self.vertices.unwrap();
        unsafe {
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &self.color);
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
            for route in
                image_passes::route_passes(self.passes.iter().map(|pass| &pass.route), |index| {
                    self.properties[index].1
                })
            {
                let route = route.expect("validated Image route");
                let pass = &self.passes[route.program];
                let destination = route.target.map_or(canvas, |layer| &self.layers[layer]);
                let (width, height) = destination.size().pixels;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(destination.name()));
                gl.viewport(0, 0, width, height);
                gl.color_mask(true, true, true, !route.last);
                gl.use_program(Some(pass.program));
                let (offset, projection) = if route.target.is_none() {
                    (0, &self.projection)
                } else if route.program == 0 {
                    (QUAD_BYTES, &self.copy_projection)
                } else {
                    (2 * QUAD_BYTES, &IDENTITY)
                };
                if let Some(matrix) = &pass.matrix {
                    gl.uniform_matrix_4_f32_slice(Some(matrix), false, projection);
                }
                match route.blending {
                    BlendingMode::Normal => gl.disable(glow::BLEND),
                    BlendingMode::Translucent | BlendingMode::Additive => {
                        gl.enable(glow::BLEND);
                        gl.blend_equation(glow::FUNC_ADD);
                        let destination = if route.blending == BlendingMode::Additive {
                            glow::ONE
                        } else {
                            glow::ONE_MINUS_SRC_ALPHA
                        };
                        gl.blend_func(glow::SRC_ALPHA, destination);
                    }
                }
                for &(slot, uniform) in &pass.samplers {
                    let texture = match route.inputs[slot].unwrap() {
                        TextureInput::Asset(index) => &self.textures[index],
                        TextureInput::Layer(index) => self.layers[index].texture(),
                        TextureInput::Current | TextureInput::Previous => {
                            unreachable!("resolved input")
                        }
                    };
                    gl.active_texture(glow::TEXTURE0 + slot as u32);
                    gl.bind_sampler(slot as u32, None);
                    gl.bind_texture(glow::TEXTURE_2D, texture.name());
                    gl.uniform_1_i32(Some(&uniform), slot as i32);
                }
                set_quad(gl, pass.position, pass.uv, offset as i32);
                gl.draw_arrays(glow::TRIANGLES, 0, 6);
            }
            gl.color_mask(true, true, true, true);
            gl.disable(glow::BLEND);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_sampler(0, None);
            let (out_width, out_height) = target.size().pixels;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.name()));
            gl.viewport(0, 0, out_width, out_height);
            gl.bind_texture(glow::TEXTURE_2D, canvas.texture().name());
            gl.use_program(Some(self.output));
            gl.uniform_1_i32(Some(&self.output_sampler), 0);
            set_quad(gl, 0, Some(1), (3 * QUAD_BYTES) as i32);
            gl.draw_arrays(glow::TRIANGLES, 0, 6);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            for unit in 0..image_passes::TEXTURE_UNITS as u32 {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            gl.active_texture(glow::TEXTURE0);
            gl.use_program(None);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        compositor::check_gl(gl, "draw static Image")
    }

    pub(super) fn release(mut self, proof: &RenderContext<'_>) {
        if let Some((vao, buffer)) = self.vertices.take() {
            unsafe {
                proof.delete_vertex_array(vao);
                proof.delete_buffer(buffer);
            }
        }
        for texture in self.textures.drain(..) {
            texture.release(proof);
        }
        for layer in self.layers.drain(..) {
            layer.release(proof);
        }
        if let Some(canvas) = self.canvas.take() {
            canvas.release(proof);
        }
    }

    pub(super) fn abandon(mut self) {
        self.vertices.take();
        for texture in self.textures.drain(..) {
            texture.abandon();
        }
        for layer in self.layers.drain(..) {
            layer.abandon();
        }
        if let Some(canvas) = self.canvas.take() {
            canvas.abandon();
        }
    }
}

/// The caller binds the static Image VAO and interleaved vertex buffer.
unsafe fn set_quad(gl: &glow::Context, position: u32, uv: Option<u32>, offset: i32) {
    unsafe {
        gl.enable_vertex_attrib_array(position);
        gl.vertex_attrib_pointer_f32(position, 3, glow::FLOAT, false, 20, offset);
        if let Some(uv) = uv {
            gl.enable_vertex_attrib_array(uv);
            gl.vertex_attrib_pointer_f32(uv, 2, glow::FLOAT, false, 20, offset + 12);
        }
    }
}

fn quad(left: f32, right: f32, bottom: f32, top: f32) -> [[f32; 5]; 6] {
    [
        [left, top, 0.0, 0.0, 1.0],
        [left, bottom, 0.0, 0.0, 0.0],
        [right, top, 0.0, 1.0, 1.0],
        [right, top, 0.0, 1.0, 1.0],
        [left, bottom, 0.0, 0.0, 0.0],
        [right, bottom, 0.0, 1.0, 0.0],
    ]
}

const IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

fn copy_projection([width, height]: [f32; 2]) -> [f32; 16] {
    [
        2.0 / width,
        0.0,
        0.0,
        0.0,
        0.0,
        2.0 / height,
        0.0,
        0.0,
        0.0,
        0.0,
        -1.0,
        0.0,
        -1.0,
        -1.0,
        0.0,
        1.0,
    ]
}
