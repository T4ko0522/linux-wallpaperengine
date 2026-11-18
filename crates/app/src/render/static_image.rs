//! First Rust Scene renderer: one static, opaque textured Image and one pass.
use super::{compositor, project::project_error, scene::make_artifact};
use glow::{HasContext, NativeBuffer, NativeProgram, NativeUniformLocation, NativeVertexArray};
use std::{io, num::NonZeroU32, sync::{Arc, atomic::AtomicBool}};
use wallpaperengine_platform::{
    Result,
    gpu_cache::{ProgramArtifact, ProgramLease},
    reflection::ProgramStorage,
    wayland::{BufferSize, RenderBinding, RenderContext},
};
use wallpaperengine_scene::{
    Budget, Reservation,
    image_plan::{ImagePassKind, plan_image_passes},
    input::{
        AssetName, BlendingMode, CullingMode, DepthTestMode, DepthWriteMode, ErrorKind,
        ObjectAssetLinks, PreparedImageTextures, ReadBudget, SceneAssetGraph, SceneAssetSources,
        SettingValue, TexMipmap, TextureFormat, UserSetting,
    },
};

const VERTEX_BYTES: usize = 6 * 5 * size_of::<f32>();
const MAX_SHADER_BYTES: u64 = 64 * 1024;

pub(super) struct PreparedImage {
    pub(super) artifact: Arc<ProgramArtifact>,
    mipmap: TexMipmap,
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

fn plain(setting: &UserSetting) -> bool {
    setting.script.is_none() && setting.timeline_raw().is_none() && setting.reference.is_none()
}

impl PreparedImage {
    pub(super) fn prepare(
        graph: &SceneAssetGraph,
        textures: &mut PreparedImageTextures,
        sources: &mut SceneAssetSources,
        read: &mut ReadBudget<'_>,
        cpu: &Budget,
        cancel: &AtomicBool,
    ) -> io::Result<Option<Self>> {
        let [object] = graph.input().objects.as_slice() else { return Ok(None) };
        let [ObjectAssetLinks::Image { model, effects }] = graph.objects() else { return Ok(None) };
        let Some(image) = object.image() else { return Ok(None) };
        let settings = &graph.input().settings;
        let general = &settings.general;
        let camera = &settings.camera;
        let projection = &settings.projection;
        let model = &model.document().input;
        let static_settings = [
            &object.common.origin, &object.common.scale, &object.common.angles,
            &object.common.visible, &image.size, &image.alpha, &image.color,
            &image.color_blend_mode, &image.brightness, &general.clearcolor,
            &general.bloom, &general.camerafade, &general.cameraparallax, &general.camerashake,
            &camera.nearz, &camera.farz,
        ];
        if static_settings.into_iter().any(|setting| !plain(setting))
            || object.common.parent.is_some()
            || !object.common.dependencies.is_empty()
            || !effects.is_empty()
            || !image.effects.is_empty()
            || !image.animation_layers.is_empty()
            || image.instance_texture_patch.is_some()
            || image.alignment != "center"
            || model.solidlayer || model.fullscreen || model.passthrough || model.autosize
            || model.nopadding || model.puppet.is_some() || model.cropoffset.to_array() != [0.0; 2]
            || general.camerapreview || general.zoom.is_some()
            || [&general.bloom, &general.camerafade, &general.cameraparallax, &general.camerashake]
                .into_iter().any(|setting| setting.value != SettingValue::Bool(false))
            || projection.is_auto || projection.width <= 0 || projection.height <= 0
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
            (&object.common.origin.value, &general.clearcolor.value) else { return Ok(None) };
        let [x, y, z] = origin.to_array();
        let size = image.unbound_initial_size().to_array();
        if z != 0.0 || size.into_iter().any(|v| !v.is_finite() || v <= 0.0) {
            return Ok(None);
        }

        let ObjectAssetLinks::Image { model, .. } = &graph.objects()[0] else { unreachable!() };
        if model.material().input.passes.len() != 1 {
            return Ok(None);
        }
        let plan = plan_image_passes(graph, 0, &[], 1, cancel).map_err(io::Error::other)?;
        let [pass] = plan.passes.as_slice() else { return Ok(None) };
        let ImagePassKind::Material { material, .. } = &pass.kind else { return Ok(None) };
        if material.blending != BlendingMode::Normal
            || material.cull_mode != CullingMode::Disabled
            || material.depth_test != DepthTestMode::Disabled
            || material.depth_write != DepthWriteMode::Disabled
            || material.textures.len() != 1
            || !material.user_textures.is_empty()
            || !material.constants.is_empty()
            || !material.combos.is_empty()
        {
            return Ok(None);
        }
        let Some(name) = pass.kind.material_texture(0, false) else { return Ok(None) };
        let Some(tex) = textures.textures.get(name) else { return Ok(None) };
        if tex.format != TextureFormat::Argb8888 || tex.flags != 0 || tex.is_video()
            || tex.animation.is_some() || tex.deferred_image_decode
            || tex.texture_width != tex.width || tex.texture_height != tex.height
        {
            return Ok(None);
        }
        let [image] = tex.images.as_slice() else { return Ok(None) };
        let [mipmap] = image.as_slice() else { return Ok(None) };
        if mipmap.decoded_size.is_some() || mipmap.width != tex.width || mipmap.height != tex.height
            || !mipmap.data.chunks_exact(4).all(|pixel| pixel[3] == 255)
        {
            return Ok(None);
        }
        let mut shader = |stage: &str| -> io::Result<Option<String>> {
            let Ok(path) = AssetName::new(format!("shaders/{}.{stage}", material.shader)) else {
                return Ok(None);
            };
            match sources.read_bounded(&path, MAX_SHADER_BYTES, read) {
                Ok(asset) => Ok(String::from_utf8(asset.bytes).ok().filter(|source| !source.contains('#'))),
                Err(error) if matches!(error.kind, ErrorKind::NotFound | ErrorKind::LimitExceeded) => Ok(None),
                Err(error) => Err(project_error(error)),
            }
        };
        let (Some(vertex), Some(fragment)) = (shader("vert")?, shader("frag")?) else { return Ok(None) };
        // The first renderer only supplies position, UV, MVP, and texture unit zero.
        // ShaderUnit still handles the Wallpaper Engine GLSL dialect.
        let json = legacy_scene::convert_standalone_shader(&vertex, &fragment).map_err(io::Error::other)?;
        read.checkpoint(0).map_err(project_error)?;
        if !supported_shader(&json)? {
            return Ok(None);
        }
        let artifact = make_artifact(&json, cpu).map_err(io::Error::other)?;
        let canvas = BufferSize::new((projection.width as u32, projection.height as u32), 1)
            .map_err(io::Error::other)?;
        let pixels = cpu.reserve(mipmap.data.capacity()).map_err(io::Error::other)?;
        let mipmap = textures.textures.remove(name).unwrap().images.pop().unwrap().pop().unwrap();
        Ok(Some(Self {
            artifact,
            mipmap,
            color: [clear.x, clear.y, clear.z, 1.0],
            canvas,
            origin: [x, y],
            size,
            _pixels: pixels,
        }))
    }
}

fn supported_shader(json: &str) -> io::Result<bool> {
    let value: serde_json::Value = serde_json::from_str(json)?;
    let Some(connections) = value["connections"].as_array() else { return Ok(false) };
    let mut inputs = 0;
    let mut outputs = 0;
    for connection in connections {
        match (connection["storage"].as_str(), connection["name"].as_str()) {
            (Some("attribute"), Some("a_Position" | "a_TexCoord"))
            | (Some("uniform"), Some("g_ModelViewProjectionMatrix" | "g_Texture0")) => inputs += 1,
            (Some("fragment_output"), _) => outputs += 1,
            (Some("vertex_output" | "fragment_input"), _) => (),
            _ => return Ok(false),
        }
    }
    Ok(inputs == 4 && outputs == 1)
}

pub(super) struct StaticImage {
    binding: RenderBinding,
    _lease: ProgramLease,
    program: NativeProgram,
    matrix: NativeUniformLocation,
    sampler: NativeUniformLocation,
    color: [f32; 4],
    projection: [f32; 16],
    vertices: Option<(NativeVertexArray, NativeBuffer)>,
    texture: Option<compositor::Texture>,
    canvas: Option<compositor::Target>,
    _geometry: Reservation,
}

impl StaticImage {
    pub(super) fn new(
        proof: &RenderContext<'_>,
        prepared: PreparedImage,
        lease: ProgramLease,
        gpu: &Budget,
    ) -> Result<Self> {
        let binding = proof.binding();
        let completed = binding.completed_program(proof, &lease)?;
        let program = NativeProgram(NonZeroU32::new(completed.program()?).ok_or("zero Image program")?);
        let reflection = completed.reflection();
        let connection = |storage, name, gl_type| {
            reflection.connections().iter().find(|c| c.storage == storage && c.name == name
                && c.gl_type == gl_type && c.array_size == 1 && c.location >= 0)
                .map(|c| c.location as u32).ok_or("unsupported static Image shader interface")
        };
        let position = connection(ProgramStorage::Attribute, "a_Position", glow::FLOAT_VEC3)?;
        let uv = connection(ProgramStorage::Attribute, "a_TexCoord", glow::FLOAT_VEC2)?;
        let matrix = NativeUniformLocation(connection(ProgramStorage::Uniform, "g_ModelViewProjectionMatrix", glow::FLOAT_MAT4)?);
        let sampler = NativeUniformLocation(connection(ProgramStorage::Uniform, "g_Texture0", glow::SAMPLER_2D)?);
        if reflection.connections().len() != 4
            || !matches!(reflection.fragment_outputs(), [output] if output.location == 0)
        {
            return Err("unsupported static Image shader outputs".into());
        }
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
        let vertices = [
            [left, top, 0.0, 0.0, 0.0], [left, bottom, 0.0, 0.0, 1.0],
            [right, top, 0.0, 1.0, 0.0], [right, top, 0.0, 1.0, 0.0],
            [left, bottom, 0.0, 0.0, 1.0], [right, bottom, 0.0, 1.0, 1.0],
        ];
        let mut bytes = [0; VERTEX_BYTES];
        for (target, value) in bytes.chunks_exact_mut(4).zip(vertices.into_iter().flatten()) {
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
            binding, _lease: lease, program, matrix, sampler,
            color: prepared.color,
            projection: [
                2.0/w, 0.0, 0.0, 0.0, 0.0, -2.0/h, 0.0, 0.0,
                0.0, 0.0, -0.002, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            vertices: Some((vao, buffer)), texture: None, canvas: None, _geometry: geometry,
        };
        let setup = (|| -> Result<()> {
            unsafe {
                gl.bind_vertex_array(Some(vao));
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
                gl.enable_vertex_attrib_array(position);
                gl.vertex_attrib_pointer_f32(position, 3, glow::FLOAT, false, 20, 0);
                gl.enable_vertex_attrib_array(uv);
                gl.vertex_attrib_pointer_f32(uv, 2, glow::FLOAT, false, 20, 12);
                gl.bind_vertex_array(None);
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
            }
            compositor::check_gl(gl, "allocate Image geometry")?;
            let mip = &prepared.mipmap;
            image.texture = Some(compositor::Texture::image_rgba(
                proof, (i32::try_from(mip.width)?, i32::try_from(mip.height)?), &mip.data, gpu,
            )?);
            image.canvas = Some(compositor::Target::new(proof, prepared.canvas, gpu)?);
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

    pub(super) fn draw(&self, proof: &RenderContext<'_>, target: &compositor::Target) -> Result<()> {
        self.binding.validate(proof)?;
        let canvas = self.canvas.as_ref().unwrap();
        canvas.begin_scene(proof)?;
        let gl = proof.gl();
        let (width, height) = canvas.size().pixels;
        unsafe {
            gl.viewport(0, 0, width, height);
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &self.color);
            gl.use_program(Some(self.program));
            gl.uniform_matrix_4_f32_slice(Some(&self.matrix), false, &self.projection);
            gl.uniform_1_i32(Some(&self.sampler), 0);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_sampler(0, None);
            gl.bind_texture(glow::TEXTURE_2D, self.texture.as_ref().unwrap().name());
            gl.bind_vertex_array(Some(self.vertices.unwrap().0));
            gl.draw_arrays(glow::TRIANGLES, 0, 6);
            gl.bind_vertex_array(None);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.use_program(None);
            let (out_width, out_height) = target.size().pixels;
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target.name()));
            gl.blit_framebuffer(
                0, 0, width, height, 0, 0, out_width, out_height,
                glow::COLOR_BUFFER_BIT, glow::LINEAR,
            );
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
        if let Some(texture) = self.texture.take() {
            texture.release(proof);
        }
        if let Some(canvas) = self.canvas.take() {
            canvas.release(proof);
        }
    }

    pub(super) fn abandon(mut self) {
        self.vertices.take();
        if let Some(texture) = self.texture.take() {
            texture.abandon();
        }
        if let Some(canvas) = self.canvas.take() {
            canvas.abandon();
        }
    }
}
