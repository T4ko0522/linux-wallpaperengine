//! Draw supported scene layers into a shared Rust-owned canvas.
use super::{
    compositor,
    image_passes::{self, Framebuffer, Pass, PreparedPasses, TextureInput},
    particle_layer::{self, ParticleClock},
    puppet_layer::{self, PuppetPlayback},
    text_raster::{self, Bitmap},
};
use glow::{HasContext, NativeBuffer, NativeProgram, NativeUniformLocation, NativeVertexArray};
use std::{
    collections::BTreeMap,
    io,
    num::NonZeroU32,
    ops::Range,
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
    evaluation::{
        FrameKey, FrameObjectInput, FrameSnapshot, LocalObjectSnapshot, SceneFrameEvaluator,
    },
    image_plan::plan_image_passes,
    input::{
        AssetDocument, AssetName, BlendingMode, ErrorKind, Mdl, ObjectAssetLinks, ObjectKind,
        PreparedImageTextures, PropertyDefinition, PropertyKind, ReadBudget, SceneAssetGraph,
        SceneAssetSources, SettingValue, TexMipmap, UserSetting,
    },
};

const QUAD_BYTES: usize = 6 * 5 * size_of::<f32>();
const IMAGE_VERTEX_BYTES: usize = 3 * QUAD_BYTES;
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

const TEXT_VERTEX: &str = "#version 330 core
layout(location = 0) in vec3 a_Position;
layout(location = 1) in vec2 a_TexCoord;
uniform mat4 g_ModelViewProjectionMatrix;
out vec2 uv;
void main() {
    uv = a_TexCoord;
    gl_Position = g_ModelViewProjectionMatrix * vec4(a_Position, 1.0);
}";
const TEXT_FRAGMENT: &str = "#version 330 core
in vec2 uv;
uniform sampler2D g_Texture0;
uniform vec4 g_TextColor;
out vec4 color;
void main() {
    color = vec4(g_TextColor.rgb, g_TextColor.a * texture(g_Texture0, uv).r);
}";

fn fixed_artifact(budget: &Budget, vertex: &str, fragment: &str) -> Result<Arc<ProgramArtifact>> {
    let charge =
        budget.reserve(64 + vertex.len() + fragment.len() + "color".len() + size_of::<String>())?;
    ProgramArtifact::new(
        budget,
        wallpaperengine_scene::content_key(vertex, fragment),
        vertex.into(),
        fragment.into(),
        String::new(),
        vec!["color".into()],
        charge,
    )
}

struct PuppetMesh {
    model: Arc<AssetDocument<Mdl>>,
    playback: PuppetPlayback,
    vertices: Vec<u8>,
    _charge: Reservation,
}

impl PuppetMesh {
    fn prepare(
        model: &Arc<AssetDocument<Mdl>>,
        layers: &[wallpaperengine_scene::input::ImageAnimationLayer],
        budget: &Budget,
    ) -> io::Result<Option<Self>> {
        let Some(playback) = puppet_layer::prepare(&model.input, layers) else {
            return Ok(None);
        };
        if model.input.indices.is_empty() || model.input.indices.len() % 3 != 0 {
            return Ok(None);
        }
        let bytes = model
            .input
            .indices
            .len()
            .checked_mul(5 * size_of::<f32>())
            .ok_or_else(|| io::Error::other("Puppet vertex byte count overflow"))?;
        let mut charge = budget.reserve(bytes).map_err(io::Error::other)?;
        let mut vertices = Vec::new();
        vertices
            .try_reserve_exact(bytes)
            .map_err(io::Error::other)?;
        charge
            .resize(vertices.capacity())
            .map_err(io::Error::other)?;
        for &index in &model.input.indices {
            let uv = model.input.vertices[usize::from(index)].uv;
            vertices.extend(
                [0.0, 0.0, 0.0, uv[0], uv[1]]
                    .into_iter()
                    .flat_map(f32::to_ne_bytes),
            );
        }
        Ok(Some(Self {
            model: Arc::clone(model),
            playback,
            vertices,
            _charge: charge,
        }))
    }
}

struct PreparedLayer {
    slot: usize,
    text_color: Option<[f32; 4]>,
    particle_vertices: Option<[[f32; 7]; 6]>,
    puppet: Option<PuppetMesh>,
    passes: Vec<Pass>,
    visibility: Option<Visibility>,
    asset_indices: Vec<usize>,
    framebuffers: Range<usize>,
    size: [f32; 2],
}

pub(super) struct PreparedImage {
    pub(super) artifacts: Vec<Arc<ProgramArtifact>>,
    images: Vec<PreparedLayer>,
    properties: Vec<(String, bool)>,
    layers: Vec<BufferSize>,
    mipmaps: Vec<TexMipmap>,
    glyphs: Vec<Bitmap>,
    color: [f32; 4],
    canvas: BufferSize,
    _pixels: Reservation,
    evaluation: Option<Box<ImageEvaluation>>,
}

impl std::fmt::Debug for PreparedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedImage")
            .field("canvas", &self.canvas)
            .field("images", &self.images.len())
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

enum Visibility {
    Fixed(bool),
    Property(usize),
}

impl Visibility {
    fn prepare(setting: &UserSetting, properties: &[(String, bool)]) -> Option<Self> {
        let SettingValue::Bool(value) = setting.value else {
            return None;
        };
        if setting.script.is_some() || setting.timeline_raw().is_some() {
            return None;
        }
        match &setting.reference {
            None => Some(Self::Fixed(value)),
            Some(binding) if binding.condition.is_none() => properties
                .iter()
                .position(|(name, _)| *name == binding.name)
                .map(Self::Property),
            Some(_) => None,
        }
    }

    fn visible(&self, properties: &[(String, bool)]) -> bool {
        match *self {
            Self::Fixed(value) => value,
            Self::Property(index) => properties[index].1,
        }
    }
}

pub(super) struct HierarchyInput {
    objects: Vec<FrameObjectInput<'static>>,
    animated: bool,
}

fn local_timeline(setting: &UserSetting, compiled: bool, channels: &[&str]) -> bool {
    setting.timeline_raw().is_none_or(|track| {
        compiled
            && setting.reference.is_none()
            && setting.script.is_none()
            && ["c0", "c1", "c2", "c3"].into_iter().all(|channel| {
                channels.contains(&channel)
                    || track.get(channel).is_none_or(serde_json::Value::is_null)
            })
            && track
                .get("options")
                .and_then(serde_json::Value::as_object)
                .is_some_and(|options| {
                    options
                        .keys()
                        .all(|key| matches!(key.as_str(), "fps" | "length" | "mode"))
                })
    })
}

impl HierarchyInput {
    fn prepare(graph: &SceneAssetGraph, evaluator: &SceneFrameEvaluator<'_>) -> Option<Self> {
        let mut objects = Vec::with_capacity(graph.objects().len());
        let mut animated = false;
        for (slot, (object, links)) in graph
            .input()
            .objects
            .iter()
            .zip(graph.objects())
            .enumerate()
        {
            let common = &object.common;
            let drawn = matches!(links, ObjectAssetLinks::Image { .. })
                || object.text().is_some()
                || object.particle().is_some();
            if !drawn
                && (object.kind() != ObjectKind::Base
                    || !matches!(links, ObjectAssetLinks::None)
                    || object.camera_zoom().is_some()
                    || common.visible.reference.is_some()
                    || common.visible.script.is_some())
                || common.origin.reference.is_some()
                || common.origin.script.is_some()
                || common.scale.reference.is_some()
                || common.scale.script.is_some()
                || common.angles.reference.is_some()
                || common.angles.script.is_some()
            {
                return None;
            }
            let [origin_track, scale_track, angles_track] = evaluator.transform_timelines(slot);
            let tracks = [
                (&common.origin, origin_track, &["c0", "c1"][..]),
                (&common.scale, scale_track, &["c0", "c1"][..]),
                (&common.angles, angles_track, &["c2"][..]),
                (
                    &common.visible,
                    evaluator.has_visibility_timeline(slot),
                    &["c0"][..],
                ),
            ];
            if tracks
                .into_iter()
                .any(|(setting, compiled, channels)| !local_timeline(setting, compiled, channels))
            {
                return None;
            }
            animated |= tracks
                .into_iter()
                .any(|(setting, _, _)| setting.timeline_raw().is_some())
                || object.particle().is_some();
            let (
                SettingValue::Vec3(origin),
                SettingValue::Vec3(scale),
                SettingValue::Vec3(angles),
                SettingValue::Bool(visible),
            ) = (
                &common.origin.value,
                &common.scale.value,
                &common.angles.value,
                &common.visible.value,
            )
            else {
                return None;
            };
            if origin.z != 0.0 || angles.x != 0.0 || angles.y != 0.0 {
                return None;
            }
            objects.push(FrameObjectInput {
                local: LocalObjectSnapshot {
                    origin: *origin,
                    scale: *scale,
                    angles: *angles,
                    visible: *visible,
                },
                layers: &[],
                origin_timeline_time: None,
                script_wrote_origin: false,
                object_tracks: Default::default(),
            });
        }
        Some(Self { objects, animated })
    }
}

struct ImageEvaluation {
    input: HierarchyInput,
    evaluator: SceneFrameEvaluator<'static>,
    _reservation: Reservation,
}

impl PreparedImage {
    pub(super) fn attach_evaluation(
        &mut self,
        mut input: HierarchyInput,
        evaluator: SceneFrameEvaluator<'static>,
        reservation: Reservation,
    ) {
        for image in &self.images {
            if let Some(visibility) = &image.visibility {
                input.objects[image.slot].local.visible = visibility.visible(&self.properties);
            }
        }
        self.evaluation = Some(Box::new(ImageEvaluation {
            input,
            evaluator,
            _reservation: reservation,
        }));
    }

    pub(super) fn prepare(
        graph: &SceneAssetGraph,
        evaluator: &SceneFrameEvaluator<'_>,
        definitions: &[PropertyDefinition],
        overrides: &[wallpaperengine_protocol::RawProperty],
        textures: &mut PreparedImageTextures,
        sources: &mut SceneAssetSources,
        read: &mut ReadBudget<'_>,
        cpu: &Budget,
        cancel: &AtomicBool,
    ) -> io::Result<Option<(Self, HierarchyInput)>> {
        let settings = &graph.input().settings;
        let general = &settings.general;
        let camera = &settings.camera;
        let projection = &settings.projection;
        let scene_settings = [
            &general.clearcolor,
            &general.bloom,
            &general.camerafade,
            &general.cameraparallax,
            &general.camerashake,
            &camera.nearz,
            &camera.farz,
        ];
        if scene_settings.into_iter().any(|setting| !plain(setting))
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
        {
            return Ok(None);
        }
        let SettingValue::Vec3(clear) = &general.clearcolor.value else {
            return Ok(None);
        };
        let Some(mut hierarchy) = HierarchyInput::prepare(graph, evaluator) else {
            return Ok(None);
        };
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
        let order = graph.object_order(cancel).map_err(io::Error::other)?;
        let mut images = Vec::new();
        let mut programs = Vec::new();
        let mut layers = Vec::new();
        let mut asset_indices = BTreeMap::new();
        let mut assets = Vec::new();
        let mut glyphs = Vec::new();
        for &slot in order.render() {
            let slot = slot as usize;
            if let Some(text) = graph.input().objects[slot].text() {
                if programs.len() == MAX_IMAGE_PASSES {
                    return Ok(None);
                }
                let Some((bitmap, color, visibility)) =
                    prepare_text(text, &properties, sources, read, cpu, cancel)?
                else {
                    return Ok(None);
                };
                let size = [bitmap.width as f32, bitmap.height as f32];
                let mut inputs = [None; image_passes::TEXTURE_UNITS];
                inputs[0] = Some(TextureInput::Asset(0));
                programs.push(
                    fixed_artifact(cpu, TEXT_VERTEX, TEXT_FRAGMENT).map_err(io::Error::other)?,
                );
                images.push(PreparedLayer {
                    slot,
                    text_color: Some(color),
                    particle_vertices: None,
                    puppet: None,
                    passes: vec![Pass {
                        target: None,
                        enabled_by: None,
                        inputs,
                        blending: BlendingMode::Translucent,
                    }],
                    visibility,
                    asset_indices: vec![glyphs.len()],
                    framebuffers: 0..0,
                    size,
                });
                glyphs.push(bitmap);
                continue;
            }
            if let Some(particle) = graph.input().objects[slot].particle() {
                if programs.len() == MAX_IMAGE_PASSES {
                    return Ok(None);
                }
                let Some(plan) = particle_layer::prepare(graph, slot, sources, read, cpu)? else {
                    return Ok(None);
                };
                let visibility = if particle.visible.timeline_raw().is_some() {
                    None
                } else {
                    let Some(visibility) = Visibility::prepare(&particle.visible, &properties)
                    else {
                        return Ok(None);
                    };
                    Some(visibility)
                };
                programs.push(plan.program);
                images.push(PreparedLayer {
                    slot,
                    text_color: None,
                    particle_vertices: Some(plan.vertices),
                    puppet: None,
                    passes: vec![Pass {
                        target: None,
                        enabled_by: None,
                        inputs: [None; image_passes::TEXTURE_UNITS],
                        blending: plan.blending,
                    }],
                    visibility,
                    asset_indices: Vec::new(),
                    framebuffers: 0..0,
                    size: [0.0; 2],
                });
                continue;
            }
            if !matches!(graph.objects()[slot], ObjectAssetLinks::Image { .. }) {
                continue;
            }
            let Some(LayerPlan {
                size,
                visibility,
                puppet,
                passes: prepared,
            }) = LayerPlan::prepare(
                graph,
                slot,
                MAX_IMAGE_PASSES - programs.len(),
                &properties,
                textures,
                sources,
                read,
                cpu,
                cancel,
            )?
            else {
                return Ok(None);
            };
            // Without authored layers, the evaluator samples the first clip at scene time.
            hierarchy.animated |= puppet.as_ref().is_some_and(|mesh| {
                mesh.playback.layers().is_empty() && !mesh.model.input.clips.is_empty()
            });
            let framebuffers = layers.len()..layers.len() + prepared.layers.len();
            layers.extend(prepared.layers);
            programs.extend(prepared.programs);
            let indices = prepared
                .assets
                .into_iter()
                .map(|name| {
                    *asset_indices.entry(name.clone()).or_insert_with(|| {
                        let index = assets.len();
                        assets.push(name);
                        index
                    })
                })
                .collect();
            images.push(PreparedLayer {
                slot,
                text_color: None,
                particle_vertices: None,
                puppet,
                passes: prepared.passes,
                visibility,
                asset_indices: indices,
                framebuffers,
                size,
            });
        }
        if images.is_empty() {
            return Ok(None);
        }
        let Some(bytes) = assets.iter().try_fold(0usize, |total, name| {
            total.checked_add(image_passes::mipmap(textures, name)?.data.capacity())
        }) else {
            return Ok(None);
        };
        let canvas = BufferSize::new((projection.width as u32, projection.height as u32), 1)
            .map_err(io::Error::other)?;
        programs
            .push(fixed_artifact(cpu, OUTPUT_VERTEX, OUTPUT_FRAGMENT).map_err(io::Error::other)?);
        for layer in &mut images {
            if layer.text_color.is_some() {
                layer.asset_indices[0] += assets.len();
            }
        }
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
        Ok(Some((
            Self {
                artifacts: programs,
                images,
                properties,
                layers,
                mipmaps,
                glyphs,
                color: [clear.x, clear.y, clear.z, 1.0],
                canvas,
                _pixels: pixels,
                evaluation: None,
            },
            hierarchy,
        )))
    }
}

fn prepare_text(
    text: &wallpaperengine_scene::input::TextPayload,
    properties: &[(String, bool)],
    sources: &mut SceneAssetSources,
    read: &mut ReadBudget<'_>,
    cpu: &Budget,
    cancel: &AtomicBool,
) -> io::Result<Option<(Bitmap, [f32; 4], Option<Visibility>)>> {
    const MAX_FONT_BYTES: usize = 4 * 1024 * 1024;
    if [&text.text, &text.pointsize, &text.color, &text.alpha]
        .into_iter()
        .any(|setting| !plain(setting))
        || text.font.starts_with("systemfont_")
    {
        return Ok(None);
    }
    let (SettingValue::String(value), SettingValue::Vec4(color)) =
        (&text.text.value, &text.color.value)
    else {
        return Ok(None);
    };
    let number = |value: &SettingValue| match *value {
        SettingValue::Int(value) => Some(value as f32),
        SettingValue::Float(value) => Some(value),
        _ => None,
    };
    let (Some(pointsize), Some(alpha)) = (number(&text.pointsize.value), number(&text.alpha.value))
    else {
        return Ok(None);
    };
    if value.contains(['\n', '\r']) || !pointsize.is_finite() || pointsize > 2048.0 {
        return Ok(None);
    }
    let Ok(font) = AssetName::new(text.font.clone()) else {
        return Ok(None);
    };
    let visibility = if text.visible.timeline_raw().is_some() {
        None
    } else {
        let Some(visibility) = Visibility::prepare(&text.visible, properties) else {
            return Ok(None);
        };
        Some(visibility)
    };
    let _font_charge = cpu.reserve(MAX_FONT_BYTES).map_err(io::Error::other)?;
    let font = match sources.read_bounded(&font, MAX_FONT_BYTES as u64, read) {
        Ok(asset) => asset.bytes,
        Err(error) if matches!(error.kind, ErrorKind::NotFound | ErrorKind::LimitExceeded) => {
            return Ok(None);
        }
        Err(error) => return Err(super::project::project_error(error)),
    };
    let text = if value.is_empty() { " " } else { value };
    let bitmap = match text_raster::rasterize(&font, text, pointsize.max(1.0) as u32, cpu, cancel) {
        Ok(bitmap) => bitmap,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::Unsupported
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let mut color = color.to_array();
    color[3] *= alpha;
    Ok(Some((bitmap, color, visibility)))
}

struct LayerPlan {
    size: [f32; 2],
    visibility: Option<Visibility>,
    puppet: Option<PuppetMesh>,
    passes: PreparedPasses,
}

impl LayerPlan {
    fn prepare(
        graph: &SceneAssetGraph,
        image_slot: usize,
        max_passes: usize,
        properties: &[(String, bool)],
        textures: &PreparedImageTextures,
        sources: &mut SceneAssetSources,
        read: &mut ReadBudget<'_>,
        cpu: &Budget,
        cancel: &AtomicBool,
    ) -> io::Result<Option<Self>> {
        let object = &graph.input().objects[image_slot];
        let (Some(image), ObjectAssetLinks::Image { model, .. }) =
            (object.image(), &graph.objects()[image_slot])
        else {
            return Ok(None);
        };
        let puppet_document = model.puppet();
        let model = &model.document().input;
        if [
            &image.size,
            &image.alpha,
            &image.color,
            &image.color_blend_mode,
            &image.brightness,
        ]
        .into_iter()
        .any(|setting| !plain(setting))
            || puppet_document.is_none() && !image.animation_layers.is_empty()
            || image.alignment != "center"
            || model.solidlayer
            || model.fullscreen
            || model.passthrough
            || model.autosize
            || model.nopadding
            || model.cropoffset.to_array() != [0.0; 2]
            || image.alpha.value != SettingValue::Float(1.0)
            || image.brightness.value != SettingValue::Float(1.0)
            || image.color_blend_mode.value != SettingValue::Int(0)
            || !matches!(&image.color.value, SettingValue::Vec4(color) if color.to_array() == [1.0; 4])
        {
            return Ok(None);
        }
        let size = image.unbound_initial_size().to_array();
        if size.into_iter().any(|v| !v.is_finite() || v <= 0.0) {
            return Ok(None);
        }
        let visibility = if object.common.visible.timeline_raw().is_some() {
            None
        } else {
            let Some(visibility) = Visibility::prepare(&object.common.visible, properties) else {
                return Ok(None);
            };
            Some(visibility)
        };
        let mut visible_effects = Vec::with_capacity(image.effects.len());
        let mut effect_properties = Vec::with_capacity(image.effects.len());
        for effect in &image.effects {
            let Some(effect_visibility) = Visibility::prepare(&effect.visible, properties) else {
                return Ok(None);
            };
            match effect_visibility {
                Visibility::Property(index) => {
                    visible_effects.push(true);
                    effect_properties.push(Some(index));
                }
                Visibility::Fixed(value) => {
                    visible_effects.push(value);
                    effect_properties.push(None);
                }
            }
        }
        let puppet = if let Some(document) = puppet_document {
            let Some(mesh) = PuppetMesh::prepare(document, &image.animation_layers, cpu)? else {
                return Ok(None);
            };
            Some(mesh)
        } else {
            if model.puppet.is_some() {
                return Ok(None);
            }
            None
        };
        let Some(authored_passes) = max_passes.checked_sub(usize::from(puppet.is_some())) else {
            return Ok(None);
        };
        let plan =
            match plan_image_passes(graph, image_slot, &visible_effects, authored_passes, cancel) {
                Ok(plan) => plan,
                Err(wallpaperengine_scene::image_plan::ImagePlanError::LimitExceeded) => {
                    return Ok(None);
                }
                Err(error) => return Err(io::Error::other(error)),
            };
        let Some(prepared) = PreparedPasses::prepare(
            &plan,
            size,
            &effect_properties,
            textures,
            sources,
            read,
            cpu,
            puppet.is_some(),
        )?
        else {
            return Ok(None);
        };
        if image_passes::route_passes(prepared.passes.iter(), |index| properties[index].1)
            .any(|pass| pass.is_err())
            || image_passes::route_passes(prepared.passes.iter(), |_| true)
                .any(|pass| pass.is_err())
        {
            return Ok(None);
        }
        Ok(Some(Self {
            size,
            visibility,
            puppet,
            passes: prepared,
        }))
    }
}

struct DrawPass {
    route: Pass,
    program: NativeProgram,
    matrix: Option<NativeUniformLocation>,
    text_color: Option<NativeUniformLocation>,
    samplers: Vec<(usize, NativeUniformLocation)>,
    position: u32,
    uv: Option<u32>,
    particle_uv: Option<u32>,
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
        let mut particle_uv = None;
        let mut matrix = None;
        let mut text_color = None;
        let mut samplers = Vec::new();
        for connection in reflection.connections() {
            let location = u32::try_from(connection.location)?;
            let uniform = NativeUniformLocation(location);
            match (connection.storage, connection.name.as_str()) {
                (ProgramStorage::Attribute, "a_Position") => position = Some(location),
                (ProgramStorage::Attribute, "a_TexCoord") => uv = Some(location),
                (ProgramStorage::Attribute, "a_TexCoordVec4") => particle_uv = Some(location),
                (ProgramStorage::Uniform, "g_ModelViewProjectionMatrix") => matrix = Some(uniform),
                (ProgramStorage::Uniform, "g_TextColor") => text_color = Some(uniform),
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
            text_color,
            samplers,
            position: position.ok_or("Image program has no position attribute")?,
            uv,
            particle_uv,
        })
    }
}

struct DrawLayer {
    slot: usize,
    text_color: Option<[f32; 4]>,
    particle: Option<ParticleClock>,
    puppet: Option<PuppetMesh>,
    passes: Vec<DrawPass>,
    visibility: Option<Visibility>,
    asset_indices: Vec<usize>,
    framebuffers: Range<usize>,
    offset: i32,
    copy_projection: [f32; 16],
    size: [f32; 2],
}

pub(super) struct StaticImage {
    binding: RenderBinding,
    _leases: Vec<ProgramLease>,
    images: Vec<DrawLayer>,
    properties: Vec<(String, bool)>,
    output: NativeProgram,
    output_sampler: NativeUniformLocation,
    color: [f32; 4],
    projection: [f32; 16],
    vertices: Option<(NativeVertexArray, NativeBuffer)>,
    textures: Vec<compositor::Texture>,
    layers: Vec<compositor::Target>,
    canvas: Option<compositor::Target>,
    _geometry: Reservation,
    evaluation: Box<ImageEvaluation>,
    output_offset: i32,
    puppet_animation: bool,
}

impl StaticImage {
    pub(super) fn new(
        proof: &RenderContext<'_>,
        prepared: PreparedImage,
        leases: Vec<ProgramLease>,
        gpu: &Budget,
    ) -> Result<Self> {
        let evaluation = prepared
            .evaluation
            .ok_or("missing Image scene evaluation")?;
        let binding = proof.binding();
        let (output, material_leases) =
            leases.split_last().ok_or("missing Image output program")?;
        let mut material_leases = material_leases.iter();
        let mut images = Vec::with_capacity(prepared.images.len());
        let puppet_animation = prepared.images.iter().any(|image| image.puppet.is_some());
        let output_offset = prepared
            .images
            .iter()
            .try_fold(0_usize, |total, image| {
                total.checked_add(IMAGE_VERTEX_BYTES)?.checked_add(
                    image
                        .puppet
                        .as_ref()
                        .map_or(0, |puppet| puppet.vertices.len()),
                )
            })
            .ok_or("Image geometry size overflow")?;
        let vertex_bytes = i32::try_from(output_offset + QUAD_BYTES)? as usize;
        let geometry = gpu.reserve(vertex_bytes)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(vertex_bytes)?;
        let (width, height) = prepared.canvas.pixels;
        let (w, h) = (width as f32, height as f32);
        for image in prepared.images {
            let offset = i32::try_from(bytes.len())?;
            let passes = image
                .passes
                .into_iter()
                .map(|route| {
                    let lease = material_leases
                        .next()
                        .ok_or("missing Image material program")?;
                    DrawPass::new(proof, &binding, lease, route)
                })
                .collect::<Result<Vec<_>>>()?;
            if let Some(vertices) = image.particle_vertices {
                let end = bytes.len() + IMAGE_VERTEX_BYTES;
                bytes.extend(vertices.into_iter().flatten().flat_map(f32::to_ne_bytes));
                bytes.resize(end, 0);
            } else {
                if image.text_color.is_some() {
                    let [width, height] = image.size;
                    let half = width * 0.5;
                    let quad = [
                        [-half, 0.0, 0.0, 0.0, 0.0],
                        [half, 0.0, 0.0, 1.0, 0.0],
                        [half, height, 0.0, 1.0, 1.0],
                        [-half, 0.0, 0.0, 0.0, 0.0],
                        [half, height, 0.0, 1.0, 1.0],
                        [-half, height, 0.0, 0.0, 1.0],
                    ];
                    bytes.extend(quad.into_iter().flatten().flat_map(f32::to_ne_bytes));
                } else {
                    // The scene quad is filled from the evaluated transform on draw.
                    bytes.resize(bytes.len() + QUAD_BYTES, 0);
                }
                let copy = quad(0.0, image.size[0], 0.0, image.size[1]);
                let pass = quad(-1.0, 1.0, -1.0, 1.0);
                bytes.extend(
                    copy.into_iter()
                        .chain(pass)
                        .flatten()
                        .flat_map(f32::to_ne_bytes),
                );
            }
            if let Some(puppet) = &image.puppet {
                bytes.extend_from_slice(&puppet.vertices);
            }
            images.push(DrawLayer {
                slot: image.slot,
                text_color: image.text_color,
                particle: image.particle_vertices.map(|_| ParticleClock::default()),
                puppet: image.puppet,
                passes,
                visibility: image.visibility,
                asset_indices: image.asset_indices,
                framebuffers: image.framebuffers,
                offset,
                copy_projection: if image.particle_vertices.is_none() && image.text_color.is_none()
                {
                    copy_projection(image.size)
                } else {
                    IDENTITY
                },
                size: image.size,
            });
        }
        if material_leases.next().is_some() {
            return Err("Image pass and program counts differ".into());
        }
        bytes.extend(OUTPUT_QUAD.into_iter().flatten().flat_map(f32::to_ne_bytes));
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
        let gl = proof.gl();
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
            images,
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
            vertices: Some((vao, buffer)),
            textures: Vec::with_capacity(prepared.mipmaps.len() + prepared.glyphs.len()),
            layers: Vec::with_capacity(prepared.layers.len()),
            canvas: None,
            _geometry: geometry,
            evaluation,
            output_offset: output_offset as i32,
            puppet_animation,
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
            let image_textures = image.textures.len();
            for bitmap in prepared.glyphs {
                image
                    .textures
                    .push(compositor::Texture::text_coverage(proof, &bitmap, gpu)?);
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
                for texture in &image.textures[..image_textures] {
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
                // The Scene ABI creates its canvas with no clamp flags, and
                // these Image targets use non-clamped source textures.
                for target in image.layers.iter().chain(image.canvas.iter()) {
                    gl.bind_texture(glow::TEXTURE_2D, target.texture().name());
                    if anisotropy {
                        gl.tex_parameter_f32(glow::TEXTURE_2D, glow::TEXTURE_MAX_ANISOTROPY, 8.0);
                    }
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
        for image in &self.images {
            image_passes::route_passes(image.passes.iter().map(|pass| &pass.route), |property| {
                if property == index {
                    value
                } else {
                    self.properties[property].1
                }
            })
            .try_for_each(|pass| pass.map(|_| ()).map_err(invalid))?;
        }
        self.properties[index].1 = value;
        for image in &self.images {
            if let Some(Visibility::Property(property)) = image.visibility
                && property == index
            {
                self.evaluation.input.objects[image.slot].local.visible = value;
            }
        }
        Ok(true)
    }

    pub(super) fn animated(&self) -> bool {
        self.evaluation.input.animated
    }

    pub(super) fn puppet_animation(&self) -> bool {
        self.puppet_animation
    }

    pub(super) fn draw(
        &mut self,
        proof: &RenderContext<'_>,
        target: &compositor::Target,
        time: f32,
        delta: f32,
    ) -> Result<()> {
        self.binding.validate(proof)?;
        let canvas = self.canvas.as_ref().unwrap();
        let mut puppet_objects = Vec::new();
        if self.puppet_animation {
            for image in &mut self.images {
                if let Some(puppet) = &mut image.puppet {
                    puppet.playback.advance(delta);
                }
            }
            puppet_objects.extend_from_slice(&self.evaluation.input.objects);
            for image in &self.images {
                if let Some(puppet) = &image.puppet {
                    puppet_objects[image.slot].layers = puppet.playback.layers();
                }
            }
        }
        let evaluation = &self.evaluation;
        let frame = evaluation.evaluator.evaluate(
            FrameSnapshot {
                key: FrameKey {
                    scene: evaluation.evaluator.assets().identity(),
                    frame_id: 0,
                    revision: 0,
                },
                time,
                objects: if self.puppet_animation {
                    &puppet_objects
                } else {
                    &evaluation.input.objects
                },
            },
            &AtomicBool::new(false),
        )?;
        drop(puppet_objects);
        canvas.begin_scene(proof)?;
        let gl = proof.gl();
        let (vao, buffer) = self.vertices.unwrap();
        unsafe {
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &self.color);
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
            for image in &mut self.images {
                let transform = frame.objects()[image.slot].transform();
                if !transform.visible
                    || image
                        .particle
                        .as_mut()
                        .is_some_and(|particle| !particle.advance(time))
                {
                    continue;
                }
                let layers = &self.layers[image.framebuffers.clone()];
                let mut scene_projection = self.projection;
                let (width, height) = canvas.size().pixels;
                let [x, y, _] = transform.origin.to_array();
                let [sx, sy, _] = transform.scale.to_array();
                let center = [x - width as f32 * 0.5, height as f32 * 0.5 - y];
                let half_width = image.size[0] * sx * 0.5;
                let half_height = image.size[1] * sy * 0.5;
                let [cx, cy] = center;
                if image.text_color.is_some() || image.particle.is_some() || image.puppet.is_some()
                {
                    let (sin, cos) = (-transform.angle).sin_cos();
                    let (px, py) = (self.projection[0], self.projection[5]);
                    scene_projection[0] = px * cos * sx;
                    scene_projection[1] = py * sin * sx;
                    scene_projection[4] = -px * sin * sy;
                    scene_projection[5] = py * cos * sy;
                    scene_projection[12] = px * cx;
                    scene_projection[13] = py * cy;
                } else {
                    let vertices = quad(
                        cx - half_width,
                        cx + half_width,
                        cy - half_height,
                        cy + half_height,
                    );
                    if transform.angle != 0.0 {
                        // Scene Y is flipped before rotation. Keep the rotation in
                        // the final MVP, matching the native Image vertex inputs.
                        let (sin, cos) = (-transform.angle).sin_cos();
                        let (px, py) = (self.projection[0], self.projection[5]);
                        scene_projection[0] = px * cos;
                        scene_projection[1] = py * sin;
                        scene_projection[4] = -px * sin;
                        scene_projection[5] = py * cos;
                        scene_projection[12] = px * (cx - cx * cos + cy * sin);
                        scene_projection[13] = py * (cy - cx * sin - cy * cos);
                    }
                    let mut bytes = [0; QUAD_BYTES];
                    for (target, value) in bytes
                        .chunks_exact_mut(4)
                        .zip(vertices.into_iter().flatten())
                    {
                        target.copy_from_slice(&value.to_ne_bytes());
                    }
                    gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, image.offset, &bytes);
                }
                for route in image_passes::route_passes(
                    image.passes.iter().map(|pass| &pass.route),
                    |index| self.properties[index].1,
                ) {
                    let route = route.expect("validated Image route");
                    let pass = &image.passes[route.program];
                    let destination = match route.target {
                        Some(Framebuffer::Layer(index)) => &layers[index],
                        Some(Framebuffer::Canvas) | None => canvas,
                    };
                    let (width, height) = destination.size().pixels;
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(destination.name()));
                    gl.viewport(0, 0, width, height);
                    // Text and Particle inherit the mask left by the preceding layer.
                    if image.text_color.is_none() && image.particle.is_none() {
                        gl.color_mask(true, true, true, !route.last);
                    }
                    gl.use_program(Some(pass.program));
                    let mesh = image.puppet.as_mut().filter(|_| route.target.is_none());
                    let count = if let Some(puppet) = mesh {
                        let positions = frame.objects()[image.slot]
                            .puppet_positions()
                            .ok_or("Puppet pose is missing")?;
                        if positions.len() != puppet.model.input.vertices.len() {
                            return Err("Puppet pose vertex count differs from mesh".into());
                        }
                        for (vertex, &index) in puppet
                            .vertices
                            .chunks_exact_mut(20)
                            .zip(&puppet.model.input.indices)
                        {
                            for (dst, value) in vertex[..12]
                                .chunks_exact_mut(4)
                                .zip(positions[usize::from(index)].to_array())
                            {
                                dst.copy_from_slice(&value.to_ne_bytes());
                            }
                        }
                        gl.buffer_sub_data_u8_slice(
                            glow::ARRAY_BUFFER,
                            image.offset + IMAGE_VERTEX_BYTES as i32,
                            &puppet.vertices,
                        );
                        i32::try_from(puppet.model.input.indices.len())?
                    } else {
                        6
                    };
                    let (offset, projection) = if route.target.is_none() {
                        let offset = if image.puppet.is_some() {
                            image.offset + IMAGE_VERTEX_BYTES as i32
                        } else {
                            image.offset
                        };
                        (offset, &scene_projection)
                    } else if route.program == 0 {
                        (image.offset + QUAD_BYTES as i32, &image.copy_projection)
                    } else {
                        (image.offset + (2 * QUAD_BYTES) as i32, &IDENTITY)
                    };
                    if let Some(matrix) = &pass.matrix {
                        gl.uniform_matrix_4_f32_slice(Some(matrix), false, projection);
                    }
                    if let Some(color) = image.text_color {
                        gl.uniform_4_f32_slice(pass.text_color.as_ref(), &color);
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
                            TextureInput::Asset(index) => {
                                &self.textures[image.asset_indices[index]]
                            }
                            TextureInput::Layer(index) => layers[index].texture(),
                            TextureInput::Canvas => canvas.texture(),
                            TextureInput::Current | TextureInput::Previous => {
                                unreachable!("resolved input")
                            }
                        };
                        gl.active_texture(glow::TEXTURE0 + slot as u32);
                        gl.bind_sampler(slot as u32, None);
                        gl.bind_texture(glow::TEXTURE_2D, texture.name());
                        gl.uniform_1_i32(Some(&uniform), slot as i32);
                    }
                    if let Some(uv) = pass.particle_uv {
                        gl.enable_vertex_attrib_array(pass.position);
                        gl.enable_vertex_attrib_array(uv);
                        gl.vertex_attrib_pointer_f32(
                            pass.position,
                            3,
                            glow::FLOAT,
                            false,
                            28,
                            offset,
                        );
                        gl.vertex_attrib_pointer_f32(uv, 4, glow::FLOAT, false, 28, offset + 12);
                        gl.enable(glow::DEPTH_CLAMP);
                        gl.draw_arrays(glow::TRIANGLES, 0, 6);
                        gl.disable(glow::DEPTH_CLAMP);
                    } else {
                        set_quad(gl, pass.position, pass.uv, offset);
                        gl.draw_arrays(glow::TRIANGLES, 0, count);
                    }
                }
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
            set_quad(gl, 0, Some(1), self.output_offset);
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
