//! Draw supported Image and Text layers into one scene framebuffer.
use super::{
    compositor,
    image_passes::{
        self, Pass, PassGeometry, PassTarget, PreparedPasses, StyleUniform, TextureInput,
        VisibilityBinding,
    },
    particle_layer::{self, ParticleClock},
    puppet_draw::{DrawPuppet, PreparedPuppet},
    scene_geometry::{
        IDENTITY, LayerGeometry, OUTPUT_QUAD, copy_projection, image_alignment, layer_geometry,
        puppet_projection, quad,
    },
    scene_tex_cache::{SceneTextureCache, SceneTextureKey, SceneTextureLease},
    text_raster::{self, GlyphBitmap},
};
use glam::Vec3;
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
    evaluation::{
        AnimationLayerSnapshot, FrameKey, FrameObjectInput, FrameSnapshot, LocalObjectSnapshot,
        ObjectTrackInput, ObjectUpdatePlan, ObjectUpdateSources, ResolvedObjectSnapshot,
        SceneFrameEvaluator,
    },
    image_plan::plan_image_passes,
    input::{
        AssetName, BlendingMode, ErrorKind, ImageAnimationLayer, ObjectAssetLinks, ObjectKind,
        PreparedImageTextures, PropertyDefinition, PropertyKind, ReadBudget, SceneAssetGraph,
        SceneAssetSources, SettingValue, TexMipmap, UserSetting,
    },
};

const QUAD_BYTES: usize = 6 * 5 * size_of::<f32>();
const IMAGE_VERTEX_BYTES: usize = 3 * QUAD_BYTES;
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
    gl_Position = g_ModelViewProjectionMatrix * vec4(a_Position.xy, 0.0, 1.0);
}";
const TEXT_FRAGMENT: &str = "#version 330 core
in vec2 uv;
uniform sampler2D g_Texture0;
uniform vec4 g_TextColor;
out vec4 color;
void main() { color = vec4(g_TextColor.rgb, g_TextColor.a * texture(g_Texture0, uv).r); }";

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

#[derive(Clone, Copy)]
struct LayerStyle {
    rgba: [f32; 4],
    brightness: f32,
    opacity: f32,
}

impl LayerStyle {
    fn text_color(self) -> [f32; 4] {
        let mut color = self.rgba;
        color[3] *= self.opacity;
        color
    }
}

enum LayerInput {
    Image {
        size: [f32; 2],
        rgba: [f32; 4],
        brightness: f32,
        alignment: [f32; 2],
    },
    Text,
    Particle,
    Base,
}

pub(super) struct PreparedRustScene {
    pub(super) artifacts: Vec<Arc<ProgramArtifact>>,
    pub(super) time_dependent: bool,
    images: Vec<PreparedLayer>,
    properties: Vec<(String, bool)>,
    effect_timelines: Vec<EffectVisibility>,
    layers: Vec<BufferSize>,
    mipmaps: Vec<(TexMipmap, SceneTextureKey)>,
    glyphs: Vec<GlyphBitmap>,
    color: [f32; 4],
    canvas: BufferSize,
    _pixels: Reservation,
    frame_inputs: Option<ImageFrameInputs>,
    evaluation: Option<ImageEvaluation>,
}

struct PreparedLayer {
    passes: Vec<Pass>,
    assets: Vec<usize>,
    layer_start: usize,
    slot: usize,
    transform: ResolvedObjectSnapshot,
    size: [f32; 2],
    glyph: Option<usize>,
    geometry: LayerGeometry,
    style: LayerStyle,
    puppet: Option<PreparedPuppet>,
    particle_vertices: Option<[[f32; 7]; 6]>,
}

impl std::fmt::Debug for PreparedRustScene {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedRustScene")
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

struct EffectVisibility {
    layer: usize,
    image_id: i32,
    effect_index: u32,
    authored: bool,
    current: bool,
}

fn effect_enabled(
    binding: VisibilityBinding,
    properties: &[(String, bool)],
    effect_timelines: &[EffectVisibility],
) -> bool {
    match binding {
        VisibilityBinding::Property(index) => properties[index].1,
        VisibilityBinding::Timeline(index) => effect_timelines[index].current,
    }
}

struct ImageFrameInputs {
    objects: Vec<ObjectFrameInput>,
    visibility_properties: Vec<(usize, usize)>,
    updates: ObjectUpdatePlan,
    layer_by_slot: Vec<Option<usize>>,
}

struct ObjectFrameInput {
    input: FrameObjectInput<'static>,
    animation_layers: Vec<AnimationLayerSnapshot>,
}

impl ObjectFrameInput {
    fn with_animation_layers(&self) -> FrameObjectInput<'_> {
        FrameObjectInput {
            layers: &self.animation_layers,
            ..self.input
        }
    }
}

struct ImageEvaluation {
    evaluator: SceneFrameEvaluator<'static>,
    inputs: ImageFrameInputs,
    last_time: Option<f32>,
    _storage: Reservation,
}

fn standalone_track(setting: &UserSetting) -> Option<bool> {
    if setting.script.is_some() || setting.reference.is_some() {
        return None;
    }
    let Some(timeline) = setting.timeline_raw() else {
        return Some(false);
    };
    // Linked clocks and events are still supplied by the SceneScript host.
    // The shared evaluator validates keys and playback options.
    let options = &timeline["options"];
    let nonempty = |name: &str| {
        options[name]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    };
    if !options["parent"].is_null()
        || nonempty("children")
        || nonempty("events")
        || options["name"]
            .as_str()
            .is_some_and(|name| !name.is_empty())
        || options["startpaused"].as_bool() == Some(true)
    {
        return None;
    }
    Some(true)
}

fn plain(setting: &UserSetting) -> bool {
    setting.script.is_none() && setting.timeline_raw().is_none() && setting.reference.is_none()
}

fn numeric(setting: &UserSetting) -> Option<f32> {
    match setting.value {
        SettingValue::Float(value) => Some(value),
        SettingValue::Int(value) => Some(value as f32),
        _ => None,
    }
}

fn animation_layer(layer: &ImageAnimationLayer) -> Option<AnimationLayerSnapshot> {
    if [&layer.animation, &layer.rate, &layer.blend, &layer.visible]
        .into_iter()
        .any(|setting| !plain(setting))
    {
        return None;
    }
    let (SettingValue::Int(animation_id), SettingValue::Bool(visible)) =
        (&layer.animation.value, &layer.visible.value)
    else {
        return None;
    };
    Some(AnimationLayerSnapshot {
        animation_id: *animation_id as u32,
        rate: numeric(&layer.rate)?,
        blend: numeric(&layer.blend)?,
        visible: *visible,
        clip_time: None,
    })
}

pub(super) struct ImagePreparationAssets<'a, 'cancel> {
    pub textures: &'a mut PreparedImageTextures,
    pub sources: &'a mut SceneAssetSources,
    pub read: &'a mut ReadBudget<'cancel>,
}

impl PreparedRustScene {
    pub(super) fn needs_evaluator(&self) -> bool {
        self.frame_inputs.is_some()
    }

    pub(super) fn retain_evaluator(
        &mut self,
        evaluator: SceneFrameEvaluator<'static>,
        storage: Reservation,
    ) {
        self.evaluation = self.frame_inputs.take().map(|inputs| ImageEvaluation {
            evaluator,
            inputs,
            last_time: Some(0.0),
            _storage: storage,
        });
    }

    pub(super) fn prepare(
        graph: &SceneAssetGraph,
        evaluator: &SceneFrameEvaluator<'_>,
        definitions: &[PropertyDefinition],
        overrides: &[wallpaperengine_protocol::RawProperty],
        assets: ImagePreparationAssets<'_, '_>,
        cpu: &Budget,
        cancel: &AtomicBool,
    ) -> io::Result<Option<Self>> {
        let ImagePreparationAssets {
            textures,
            sources,
            read,
        } = assets;
        let settings = &graph.input().settings;
        let general = &settings.general;
        let camera = &settings.camera;
        let projection = &settings.projection;
        let static_settings = [
            &general.clearcolor,
            &general.bloom,
            &general.camerafade,
            &general.cameraparallax,
            &general.camerashake,
            &camera.nearz,
            &camera.farz,
        ];
        if static_settings.into_iter().any(|setting| !plain(setting))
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
        let SettingValue::Vec3(clear) = general.clearcolor.value else {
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
        let mut inputs = Vec::with_capacity(graph.input().objects.len());
        let mut layer_inputs = Vec::with_capacity(graph.input().objects.len());
        let mut update_sources = Vec::with_capacity(graph.input().objects.len());
        let mut animated = false;
        let mut visibility_properties = Vec::new();
        for (object, links) in graph.input().objects.iter().zip(graph.objects()) {
            let common = &object.common;
            let has_local_angles = object.kind() != ObjectKind::Text;
            let locals = [
                Some(&common.origin),
                Some(&common.scale),
                has_local_angles.then_some(&common.angles),
            ];
            if object.camera_zoom().is_some() {
                return Ok(None);
            }
            for setting in locals.into_iter().flatten() {
                let Some(track) = standalone_track(setting) else {
                    return Ok(None);
                };
                animated |= track;
            }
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
                return Ok(None);
            };
            let visible = if let Some(reference) = &common.visible.reference {
                let Some(index) = properties
                    .iter()
                    .position(|(name, _)| *name == reference.name)
                else {
                    return Ok(None);
                };
                if reference.condition.is_some()
                    || common.visible.script.is_some()
                    || common.visible.timeline_raw().is_some()
                {
                    return Ok(None);
                }
                visibility_properties.push((inputs.len(), index));
                properties[index].1
            } else {
                let Some(track) = standalone_track(&common.visible) else {
                    return Ok(None);
                };
                animated |= track;
                *visible
            };
            let mut animation_layers = Vec::new();
            let mut external_clock = false;
            let mut object_tracks = ObjectTrackInput::default();
            let layer = match links {
                ObjectAssetLinks::Image { model, .. } => {
                    let Some(image) = object.image() else {
                        return Ok(None);
                    };
                    let metadata = &model.document().input;
                    if metadata.direct_mesh
                        || metadata.solidlayer
                        || metadata.fullscreen
                        || metadata.passthrough
                        || metadata.nopadding
                        || metadata.cropoffset.to_array() != [0.0; 2]
                        || [
                            &image.size,
                            &image.color,
                            &image.color_blend_mode,
                            &image.brightness,
                        ]
                        .into_iter()
                        .any(|value| !plain(value))
                        || image.color_blend_mode.value != SettingValue::Int(0)
                    {
                        return Ok(None);
                    }
                    let (Some(value), Some(track), SettingValue::Vec4(color), Some(brightness)) = (
                        numeric(&image.alpha),
                        standalone_track(&image.alpha),
                        &image.color.value,
                        numeric(&image.brightness),
                    ) else {
                        return Ok(None);
                    };
                    animated |= track;
                    object_tracks.alpha = value;
                    if let Some(puppet) = model.puppet() {
                        if puppet.input.vertices.is_empty()
                            || puppet.input.indices.is_empty()
                            || puppet
                                .input
                                .clips
                                .iter()
                                .any(|clip| !clip.markers.is_empty())
                        {
                            return Ok(None);
                        }
                        let Some(parsed_layers) = image
                            .animation_layers
                            .iter()
                            .map(animation_layer)
                            .collect::<Option<Vec<_>>>()
                        else {
                            return Ok(None);
                        };
                        let mut matched_clip = false;
                        for layer in &parsed_layers {
                            if puppet
                                .input
                                .clips
                                .iter()
                                .any(|clip| clip.id == layer.animation_id)
                            {
                                matched_clip = true;
                                external_clock |= layer.visible && layer.rate != 0.0;
                            }
                        }
                        external_clock |= !matched_clip && !puppet.input.clips.is_empty();
                        animation_layers = parsed_layers;
                    } else if !image.animation_layers.is_empty() || metadata.puppet.is_some() {
                        return Ok(None);
                    }
                    let mut size = image.unbound_initial_size().to_array();
                    if size.contains(&0.0) {
                        if let Some(texture) = model
                            .material()
                            .input
                            .passes
                            .first()
                            .and_then(|pass| pass.textures.get(&0))
                            .and_then(|name| image_passes::mipmap(textures, name))
                        {
                            size = [texture.width as f32, texture.height as f32];
                        } else if let (Some(width), Some(height)) =
                            (metadata.width, metadata.height)
                        {
                            size = [width as f32, height as f32];
                        }
                    }
                    if size.into_iter().any(|v| !v.is_finite() || v <= 0.0) {
                        return Ok(None);
                    }
                    LayerInput::Image {
                        size,
                        rgba: color.to_array(),
                        brightness,
                        alignment: image_alignment(&image.alignment),
                    }
                }
                ObjectAssetLinks::None if object.kind() == ObjectKind::Base => LayerInput::Base,
                ObjectAssetLinks::None if object.kind() == ObjectKind::Text => {
                    let alpha = &object.text().expect("Text slot validated").alpha;
                    let (Some(value), Some(track)) = (numeric(alpha), standalone_track(alpha))
                    else {
                        return Ok(None);
                    };
                    animated |= track;
                    object_tracks.alpha = value;
                    LayerInput::Text
                }
                ObjectAssetLinks::ParticleInline { .. } => {
                    external_clock = true;
                    LayerInput::Particle
                }
                _ => return Ok(None),
            };
            animated |= external_clock;
            update_sources.push(ObjectUpdateSources {
                external_clock,
                property_visibility: common.visible.reference.is_some(),
            });
            layer_inputs.push(layer);
            inputs.push(ObjectFrameInput {
                input: FrameObjectInput {
                    local: LocalObjectSnapshot {
                        origin: *origin,
                        scale: *scale,
                        angles: if has_local_angles {
                            *angles
                        } else {
                            Vec3::ZERO
                        },
                        visible,
                    },
                    layers: &[],
                    origin_timeline_time: None,
                    script_wrote_origin: false,
                    object_tracks,
                },
                animation_layers,
            });
        }
        if layer_inputs
            .iter()
            .all(|layer| matches!(layer, LayerInput::Base))
        {
            return Ok(None);
        }
        let reevaluate_objects = animated || !visibility_properties.is_empty();
        let snapshots: Vec<_> = inputs
            .iter()
            .map(ObjectFrameInput::with_animation_layers)
            .collect();
        let (frame, updates) = evaluator
            .prepare_object_updates(
                FrameSnapshot {
                    key: FrameKey {
                        scene: evaluator.assets().identity(),
                        frame_id: 0,
                        revision: 0,
                    },
                    time: 0.0,
                    objects: &snapshots,
                },
                &update_sources,
                cancel,
            )
            .map_err(io::Error::other)?;
        let order = graph.object_order(cancel).map_err(io::Error::other)?;
        let mut assets = Vec::<String>::new();
        let mut artifacts = Vec::new();
        let mut images = Vec::new();
        let mut layers = Vec::new();
        let mut effect_timelines = Vec::new();
        let mut glyphs = Vec::new();
        let mut text_program = None;
        for &slot in order.render() {
            let slot = slot as usize;
            let transform = *frame.objects()[slot].transform();
            let opacity = frame.objects()[slot].alpha();
            let (size, geometry, style) = match layer_inputs[slot] {
                LayerInput::Base => continue,
                LayerInput::Particle => {
                    if artifacts.len() == MAX_IMAGE_PASSES {
                        return Ok(None);
                    }
                    let Some(particle) = particle_layer::prepare(graph, slot, sources, read, cpu)?
                    else {
                        return Ok(None);
                    };
                    artifacts.push(particle.program);
                    images.push(PreparedLayer {
                        passes: vec![Pass {
                            target: None,
                            enabled_by: None,
                            inputs: [None; image_passes::TEXTURE_UNITS],
                            blending: particle.blending,
                        }],
                        assets: Vec::new(),
                        layer_start: layers.len(),
                        slot,
                        transform,
                        size: [0.0; 2],
                        glyph: None,
                        geometry: LayerGeometry::Text { offset: [0.0; 2] },
                        style: LayerStyle {
                            rgba: [1.0; 4],
                            brightness: 1.0,
                            opacity,
                        },
                        puppet: None,
                        particle_vertices: Some(particle.vertices),
                    });
                    continue;
                }
                LayerInput::Image {
                    size,
                    rgba,
                    brightness,
                    alignment,
                } => (
                    size,
                    LayerGeometry::Image { alignment },
                    LayerStyle {
                        rgba,
                        brightness,
                        opacity,
                    },
                ),
                LayerInput::Text => {
                    let text = graph.input().objects[slot]
                        .text()
                        .expect("Text slot validated");
                    let Some((bitmap, color)) = prepare_text(text, sources, read, cpu)? else {
                        return Ok(None);
                    };
                    if !reevaluate_objects && !transform.visible {
                        continue;
                    }
                    if artifacts.len() == MAX_IMAGE_PASSES {
                        return Ok(None);
                    }
                    if text_program.is_none() {
                        text_program = Some(
                            fixed_artifact(cpu, TEXT_VERTEX, TEXT_FRAGMENT)
                                .map_err(io::Error::other)?,
                        );
                    }
                    artifacts.push(Arc::clone(text_program.as_ref().unwrap()));
                    let size = [bitmap.width as f32, bitmap.height as f32];
                    let geometry = LayerGeometry::Text {
                        offset: bitmap.offset,
                    };
                    let glyph = glyphs.len();
                    glyphs.push(bitmap);
                    let mut inputs = [None; image_passes::TEXTURE_UNITS];
                    inputs[0] = Some(TextureInput::Current);
                    images.push(PreparedLayer {
                        passes: vec![Pass {
                            target: None,
                            enabled_by: None,
                            inputs,
                            blending: BlendingMode::Translucent,
                        }],
                        assets: Vec::new(),
                        layer_start: layers.len(),
                        slot,
                        transform,
                        size,
                        glyph: Some(glyph),
                        geometry,
                        style: LayerStyle {
                            rgba: color,
                            brightness: 1.0,
                            opacity,
                        },
                        puppet: None,
                        particle_vertices: None,
                    });
                    continue;
                }
            };
            let image = graph.input().objects[slot]
                .image()
                .expect("Image slot validated");
            let mut visibility = Vec::with_capacity(image.effects.len());
            let mut effect_visibility = Vec::with_capacity(image.effects.len());
            let image_id = frame.objects()[slot].id();
            for (effect_index, effect) in image.effects.iter().enumerate() {
                let setting = &effect.visible;
                let SettingValue::Bool(value) = setting.value else {
                    return Ok(None);
                };
                if setting.script.is_some() {
                    return Ok(None);
                }
                if setting.timeline_raw().is_some() {
                    if standalone_track(setting) != Some(true)
                        || effect
                            .passes
                            .iter()
                            .any(|pass| pass.combos.get("COMPOSITE") == Some(&2))
                    {
                        return Ok(None);
                    }
                    if reevaluate_objects || transform.visible {
                        let effect_index = u32::try_from(effect_index).map_err(io::Error::other)?;
                        let current = evaluator
                            .sample_effect_visibility(image_id, effect_index, 0.0, value)
                            .map_err(io::Error::other)?
                            .unwrap_or(value);
                        let index = effect_timelines.len();
                        effect_timelines.push(EffectVisibility {
                            layer: images.len(),
                            image_id,
                            effect_index,
                            authored: value,
                            current,
                        });
                        visibility.push(true);
                        effect_visibility.push(Some(VisibilityBinding::Timeline(index)));
                    } else {
                        visibility.push(value);
                        effect_visibility.push(None);
                    }
                    continue;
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
                        effect_visibility.push(Some(VisibilityBinding::Property(index)));
                    }
                    None => {
                        visibility.push(value);
                        effect_visibility.push(None);
                    }
                }
            }
            let plan = match plan_image_passes(graph, slot, &visibility, MAX_IMAGE_PASSES, cancel) {
                Ok(plan) => plan,
                Err(wallpaperengine_scene::image_plan::ImagePlanError::LimitExceeded) => {
                    return Ok(None);
                }
                Err(error) => return Err(io::Error::other(error)),
            };
            let model = match &graph.objects()[slot] {
                ObjectAssetLinks::Image { model, .. } => model.puppet(),
                _ => unreachable!("Image links validated"),
            };
            let Some(PreparedPasses {
                passes,
                programs,
                layers: image_layers,
                assets: image_assets,
            }) = PreparedPasses::prepare(
                &plan,
                PassGeometry {
                    size,
                    skinned: model.is_some(),
                },
                &effect_visibility,
                textures,
                sources,
                read,
                cpu,
            )?
            else {
                return Ok(None);
            };
            // A hidden layer still has to meet the Rust renderer's admission
            // rules, including shader and effect settings.
            if !reevaluate_objects && !transform.visible {
                continue;
            }
            if image_passes::route_passes(passes.iter(), |binding| {
                effect_enabled(binding, &properties, &effect_timelines)
            })
            .any(|pass| pass.is_err())
                || image_passes::route_passes(passes.iter(), |_| true).any(|pass| pass.is_err())
            {
                return Ok(None);
            }
            let image_assets = image_assets
                .into_iter()
                .map(|asset| {
                    assets
                        .iter()
                        .position(|name| *name == asset)
                        .unwrap_or_else(|| {
                            assets.push(asset);
                            assets.len() - 1
                        })
                })
                .collect();
            if artifacts.len() + programs.len() > MAX_IMAGE_PASSES {
                return Ok(None);
            }
            let layer_start = layers.len();
            layers.extend(image_layers);
            artifacts.extend(programs);
            let puppet = if let Some(model) = model {
                let positions = frame.objects()[slot]
                    .puppet_positions()
                    .ok_or_else(|| io::Error::other("missing evaluated Puppet vertices"))?;
                Some(PreparedPuppet::new(positions, &model.input, cpu).map_err(io::Error::other)?)
            } else {
                None
            };
            images.push(PreparedLayer {
                passes,
                assets: image_assets,
                layer_start,
                slot,
                transform,
                size,
                glyph: None,
                geometry,
                style,
                puppet,
                particle_vertices: None,
            });
        }
        let Some(bytes) = assets.iter().try_fold(0usize, |total, name| {
            total.checked_add(image_passes::mipmap(textures, name)?.data.capacity())
        }) else {
            return Ok(None);
        };
        let canvas = BufferSize::new((projection.width as u32, projection.height as u32), 1)
            .map_err(io::Error::other)?;
        artifacts
            .push(fixed_artifact(cpu, OUTPUT_VERTEX, OUTPUT_FRAGMENT).map_err(io::Error::other)?);
        let pixels = cpu.reserve(bytes).map_err(io::Error::other)?;
        let mipmaps = assets
            .into_iter()
            .map(|name| {
                let mipmap = textures
                    .textures
                    .remove(&name)
                    .unwrap()
                    .images
                    .pop()
                    .unwrap()
                    .pop()
                    .unwrap();
                let pixels = (
                    i32::try_from(mipmap.width).map_err(io::Error::other)?,
                    i32::try_from(mipmap.height).map_err(io::Error::other)?,
                );
                let key = SceneTextureKey::new(pixels, &mipmap.data);
                Ok((mipmap, key))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let time_dependent = animated || !effect_timelines.is_empty();
        let frame_inputs = (time_dependent || !visibility_properties.is_empty()).then(|| {
            let mut layer_by_slot = vec![None; inputs.len()];
            for (index, layer) in images.iter().enumerate() {
                layer_by_slot[layer.slot] = Some(index);
            }
            ImageFrameInputs {
                objects: inputs,
                visibility_properties,
                updates,
                layer_by_slot,
            }
        });
        Ok(Some(Self {
            artifacts,
            time_dependent,
            images,
            properties,
            effect_timelines,
            layers,
            mipmaps,
            glyphs,
            color: [clear.x, clear.y, clear.z, 1.0],
            canvas,
            _pixels: pixels,
            frame_inputs,
            evaluation: None,
        }))
    }
}

fn prepare_text(
    text: &wallpaperengine_scene::input::TextPayload,
    sources: &mut SceneAssetSources,
    read: &mut ReadBudget<'_>,
    cpu: &Budget,
) -> io::Result<Option<(GlyphBitmap, [f32; 4])>> {
    if [&text.text, &text.pointsize, &text.color]
        .into_iter()
        .any(|setting| !plain(setting))
        || text.size != glam::Vec2::ZERO
        || text.padding != glam::Vec2::ZERO
        || text.alignment != "center"
        || text.verticalalign != "center"
    {
        return Ok(None);
    }
    let (SettingValue::String(content), Some(pointsize), SettingValue::Vec4(color)) = (
        &text.text.value,
        numeric(&text.pointsize),
        &text.color.value,
    ) else {
        return Ok(None);
    };
    if content.contains(['\n', '\r']) {
        return Ok(None);
    }
    let system_family = match text.font.as_str() {
        "" | "systemfont_" => Some("sans-serif"),
        "systemfont_comicsans" => Some("Comic Sans MS"),
        font => font.strip_prefix("systemfont_"),
    };
    let bitmap = if let Some(family) = system_family {
        text_raster::rasterize_system(family, content, pointsize, cpu)
    } else {
        let Ok(name) = AssetName::new(text.font.clone()) else {
            return Ok(None);
        };
        let font = match sources.read_bounded(&name, text_raster::MAX_FONT_BYTES as u64, read) {
            Ok(font) => font,
            Err(error) if matches!(error.kind, ErrorKind::NotFound | ErrorKind::LimitExceeded) => {
                return Ok(None);
            }
            Err(error) => return Err(super::project::project_error(error)),
        };
        let _font_storage = cpu
            .reserve(font.bytes.capacity())
            .map_err(io::Error::other)?;
        text_raster::rasterize(&font.bytes, content, pointsize, cpu)
    };
    let bitmap = match bitmap {
        Ok(bitmap) => bitmap,
        Err(error) if error.is::<wallpaperengine_scene::BudgetError>() => {
            return Err(io::Error::other(error));
        }
        Err(_) => return Ok(None),
    };
    read.checkpoint(0).map_err(super::project::project_error)?;
    Ok(Some((bitmap, color.to_array())))
}

struct DrawPass {
    route: Pass,
    program: NativeProgram,
    matrix: Option<NativeUniformLocation>,
    samplers: Vec<(usize, NativeUniformLocation)>,
    texture0_resolution: Option<NativeUniformLocation>,
    text_color: Option<NativeUniformLocation>,
    style_uniforms: Vec<(StyleUniform, NativeUniformLocation)>,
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
        let mut samplers = Vec::new();
        let mut texture0_resolution = None;
        let mut text_color = None;
        let mut style_uniforms = Vec::new();
        for connection in reflection.connections() {
            let location = u32::try_from(connection.location)?;
            let uniform = NativeUniformLocation(location);
            match (connection.storage, connection.name.as_str()) {
                (ProgramStorage::Attribute, "a_Position") => position = Some(location),
                (ProgramStorage::Attribute, "a_TexCoord") => uv = Some(location),
                (ProgramStorage::Attribute, "a_TexCoordVec4") => particle_uv = Some(location),
                (ProgramStorage::Uniform, "g_ModelViewProjectionMatrix") => matrix = Some(uniform),
                (ProgramStorage::Uniform, "g_TextColor") => text_color = Some(uniform),
                (ProgramStorage::Uniform, "g_Texture0Resolution") => {
                    texture0_resolution = Some(uniform);
                }
                (ProgramStorage::Uniform, name) => {
                    if let Some(style) = StyleUniform::from_name(name) {
                        style_uniforms.push((style, uniform));
                        continue;
                    }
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
            texture0_resolution,
            text_color,
            style_uniforms,
            position: position.ok_or("Image program has no position attribute")?,
            uv,
            particle_uv,
        })
    }
}

struct DrawLayer {
    size: [f32; 2],
    transform: ResolvedObjectSnapshot,
    passes: Vec<DrawPass>,
    assets: Vec<usize>,
    layer_start: usize,
    vertex_start: usize,
    projection: [f32; 16],
    copy_projection: [f32; 16],
    geometry: LayerGeometry,
    style: LayerStyle,
    puppet: Option<DrawPuppet>,
    puppet_projection: [f32; 16],
    particle: Option<ParticleClock>,
    particle_visible: bool,
    local_passes: Option<LocalPassCache>,
}

struct LocalPassCache {
    uses_opacity: bool,
    valid: bool,
}

enum SceneTexture {
    Shared(SceneTextureLease),
    Glyph(compositor::Texture),
}

impl SceneTexture {
    fn texture(&self) -> &compositor::Texture {
        match self {
            Self::Shared(lease) => lease.texture(),
            Self::Glyph(texture) => texture,
        }
    }

    fn release(self, proof: &RenderContext<'_>) {
        match self {
            Self::Shared(lease) => lease.release(proof),
            Self::Glyph(texture) => texture.release(proof),
        }
    }

    fn abandon(self) {
        match self {
            Self::Shared(lease) => lease.abandon(),
            Self::Glyph(texture) => texture.abandon(),
        }
    }
}

pub(super) struct RustScene {
    binding: RenderBinding,
    _leases: Vec<ProgramLease>,
    images: Vec<DrawLayer>,
    properties: Vec<(String, bool)>,
    effect_timelines: Vec<EffectVisibility>,
    evaluation: Option<ImageEvaluation>,
    output: NativeProgram,
    output_sampler: NativeUniformLocation,
    color: [f32; 4],
    vertices: Option<(NativeVertexArray, NativeBuffer)>,
    textures: Vec<SceneTexture>,
    layers: Vec<compositor::Target>,
    canvas: Option<compositor::Target>,
    _geometry: Reservation,
    output_vertex: usize,
}

impl RustScene {
    pub(super) fn new(
        proof: &RenderContext<'_>,
        prepared: PreparedRustScene,
        leases: Vec<ProgramLease>,
        texture_cache: &mut SceneTextureCache,
        gpu: &Budget,
    ) -> Result<Self> {
        let binding = proof.binding();
        let (output, material_leases) =
            leases.split_last().ok_or("missing Image output program")?;
        let mut material_leases = material_leases.iter();
        let vertex_bytes = prepared.images.len() * IMAGE_VERTEX_BYTES + QUAD_BYTES;
        let geometry = gpu.reserve(vertex_bytes)?;
        let mut bytes = Vec::with_capacity(vertex_bytes);
        let mut images = Vec::with_capacity(prepared.images.len());
        let mut puppets = Vec::with_capacity(prepared.images.len());
        let (width, height) = prepared.canvas.pixels;
        let (w, h) = (width as f32, height as f32);
        for image in prepared.images {
            let vertex_start = bytes.len();
            let (scene, projection) =
                layer_geometry([w, h], image.size, image.transform, image.geometry);
            let copy = quad(0.0, image.size[0], 0.0, image.size[1]);
            let pass = quad(-1.0, 1.0, -1.0, 1.0);
            bytes.extend(
                scene
                    .into_iter()
                    .chain(copy)
                    .chain(pass)
                    .flatten()
                    .flat_map(f32::to_ne_bytes),
            );
            if let Some(vertices) = image.particle_vertices {
                bytes.truncate(vertex_start);
                bytes.extend(vertices.into_iter().flatten().flat_map(f32::to_ne_bytes));
                bytes.resize(vertex_start + IMAGE_VERTEX_BYTES, 0);
            }
            let reuse_local_passes = image.particle_vertices.is_none()
                && matches!(image.geometry, LayerGeometry::Image { .. })
                && image_passes::has_reusable_local_passes(&image.passes);
            let passes = image
                .passes
                .into_iter()
                .map(|route| {
                    let lease = material_leases.next().ok_or("missing Image pass program")?;
                    DrawPass::new(proof, &binding, lease, route)
                })
                .collect::<Result<Vec<_>>>()?;
            let local_passes = reuse_local_passes.then(|| LocalPassCache {
                uses_opacity: passes[..passes.len() - 1].iter().any(|pass| {
                    pass.text_color.is_some()
                        || pass
                            .style_uniforms
                            .iter()
                            .any(|(style, _)| matches!(style, StyleUniform::Opacity))
                }),
                valid: false,
            });
            let puppet_projection = if image.puppet.is_some() {
                puppet_projection(scene, projection, image.transform.scale)
            } else {
                IDENTITY
            };
            puppets.push(image.puppet);
            images.push(DrawLayer {
                size: image.size,
                transform: image.transform,
                passes,
                assets: image
                    .glyph
                    .map_or(image.assets, |glyph| vec![prepared.mipmaps.len() + glyph]),
                layer_start: image.layer_start,
                vertex_start,
                projection,
                copy_projection: copy_projection(image.size),
                geometry: image.geometry,
                style: image.style,
                puppet: None,
                puppet_projection,
                particle: image
                    .particle_vertices
                    .map(|_| ParticleClock::new(image.transform.visible)),
                particle_visible: false,
                local_passes,
            });
        }
        if material_leases.next().is_some() {
            return Err("unexpected Image pass program".into());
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
            effect_timelines: prepared.effect_timelines,
            evaluation: prepared.evaluation,
            color: prepared.color,
            vertices: Some((vao, buffer)),
            textures: Vec::with_capacity(prepared.mipmaps.len()),
            layers: Vec::with_capacity(prepared.layers.len()),
            canvas: None,
            _geometry: geometry,
            output_vertex: vertex_bytes - QUAD_BYTES,
        };
        let setup = (|| -> Result<()> {
            unsafe {
                gl.bind_vertex_array(Some(vao));
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
                let usage = if image.evaluation.is_some() {
                    glow::DYNAMIC_DRAW
                } else {
                    glow::STATIC_DRAW
                };
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, usage);
                gl.bind_vertex_array(None);
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
            }
            compositor::check_gl(gl, "allocate Image geometry")?;
            for (layer, puppet) in image.images.iter_mut().zip(puppets) {
                if let Some(puppet) = puppet {
                    layer.puppet = Some(DrawPuppet::new(proof, puppet, gpu)?);
                }
            }
            for (mip, key) in prepared.mipmaps {
                image.textures.push(SceneTexture::Shared(
                    texture_cache.acquire(proof, key, &mip.data, gpu)?,
                ));
            }
            for glyph in prepared.glyphs {
                image
                    .textures
                    .push(SceneTexture::Glyph(compositor::Texture::glyph_mask(
                        proof,
                        (glyph.width, glyph.height),
                        &glyph.pixels,
                        gpu,
                    )?));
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
                for target in image.layers.iter().chain(image.canvas.iter()) {
                    gl.bind_texture(glow::TEXTURE_2D, target.texture().name());
                    if anisotropy {
                        gl.tex_parameter_f32(glow::TEXTURE_2D, glow::TEXTURE_MAX_ANISOTROPY, 8.0);
                    }
                }
                // Keep the full-frame canvas clamped like _rt_FullFrameBuffer. Only layer targets repeat.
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

    pub(super) fn advance(&mut self, proof: &RenderContext<'_>, time: f32) -> Result<bool> {
        let Some(evaluation) = &mut self.evaluation else {
            return Ok(false);
        };
        if evaluation.last_time == Some(time) {
            return Ok(false);
        }
        self.binding.validate(proof)?;
        let cancel = AtomicBool::new(false);
        let inputs = &mut evaluation.inputs;
        let objects = inputs.updates.evaluate(
            &evaluation.evaluator,
            time,
            evaluation.last_time.is_none(),
            |slot| inputs.objects[slot].with_animation_layers(),
            &cancel,
        )?;
        let (w, h) = self.canvas.as_ref().unwrap().size().pixels;
        let gl = proof.gl();
        let mut changed_routes = Vec::new();
        for effect in &mut self.effect_timelines {
            let visible = evaluation
                .evaluator
                .sample_effect_visibility(
                    effect.image_id,
                    effect.effect_index,
                    time,
                    effect.authored,
                )?
                .unwrap_or(effect.authored);
            if effect.current != visible && changed_routes.last() != Some(&effect.layer) {
                changed_routes.push(effect.layer);
            }
            effect.current = visible;
        }
        let mut changed = !changed_routes.is_empty();
        for layer in changed_routes {
            image_passes::route_passes(
                self.images[layer].passes.iter().map(|pass| &pass.route),
                |binding| effect_enabled(binding, &self.properties, &self.effect_timelines),
            )
            .try_for_each(|pass| pass.map(|_| ()))?;
        }
        for object in objects {
            let Some(layer) = inputs.layer_by_slot[object.slot()] else {
                continue;
            };
            let image = &mut self.images[layer];
            let transform = *object.transform();
            if transform.visible {
                if let Some(particle) = &mut image.particle {
                    let visible = particle.advance(time);
                    changed |= visible != image.particle_visible;
                    image.particle_visible = visible;
                }
            }
            if image.style.opacity != object.alpha() {
                image.style.opacity = object.alpha();
                if let Some(cache) = &mut image.local_passes
                    && cache.uses_opacity
                {
                    cache.valid = false;
                }
                changed = true;
            }
            if let Some(positions) = object.puppet_positions() {
                let puppet = image.puppet.as_mut().ok_or("missing drawn Puppet")?;
                changed |= puppet.update(proof, positions)?;
            }
            if image.transform == transform {
                continue;
            }
            let previous_geometry = ResolvedObjectSnapshot {
                visible: transform.visible,
                ..image.transform
            };
            if previous_geometry == transform {
                image.transform = transform;
                changed = true;
                continue;
            }
            let (vertices, projection) =
                layer_geometry([w as f32, h as f32], image.size, transform, image.geometry);
            let mut bytes = [0; QUAD_BYTES];
            for (chunk, value) in bytes
                .chunks_exact_mut(4)
                .zip(vertices.into_iter().flatten())
            {
                chunk.copy_from_slice(&value.to_ne_bytes());
            }
            if image.particle.is_none() {
                unsafe {
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vertices.unwrap().1));
                    gl.buffer_sub_data_u8_slice(
                        glow::ARRAY_BUFFER,
                        image.vertex_start as i32,
                        &bytes,
                    );
                    gl.bind_buffer(glow::ARRAY_BUFFER, None);
                }
            }
            compositor::check_gl(gl, "update Image timeline geometry")?;
            image.transform = transform;
            image.projection = projection;
            if image.puppet.is_some() {
                image.puppet_projection = puppet_projection(vertices, projection, transform.scale);
            }
            changed = true;
        }
        evaluation.last_time = Some(time);
        Ok(changed)
    }

    pub(super) fn set_properties(
        &mut self,
        updates: &[wallpaperengine_protocol::RawProperty],
    ) -> io::Result<bool> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        let mut next = self.properties.clone();
        for update in updates {
            let entry = next
                .iter_mut()
                .find(|(known, _)| known == update.name.as_str())
                .ok_or_else(|| invalid("unknown property"))?;
            entry.1 = parse_bool(&update.value)?;
        }
        if next == self.properties {
            return Ok(false);
        }
        for image in &self.images {
            image_passes::route_passes(image.passes.iter().map(|pass| &pass.route), |binding| {
                effect_enabled(binding, &next, &self.effect_timelines)
            })
            .try_for_each(|pass| pass.map(|_| ()).map_err(invalid))?;
        }
        if let Some(evaluation) = &mut self.evaluation {
            for &(slot, property) in &evaluation.inputs.visibility_properties {
                if self.properties[property].1 != next[property].1 {
                    evaluation.inputs.objects[slot].input.local.visible = next[property].1;
                    evaluation.last_time = None;
                }
            }
        }
        self.properties = next;
        Ok(true)
    }

    pub(super) fn draw(
        &mut self,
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
            for image in self.images.iter_mut().filter(|image| {
                image.transform.visible && (image.particle.is_none() || image.particle_visible)
            }) {
                let skip = image
                    .local_passes
                    .as_ref()
                    .filter(|cache| cache.valid)
                    .map_or(0, |_| image.passes.len() - 1);
                for route in image_passes::route_passes(
                    image.passes.iter().map(|pass| &pass.route),
                    |binding| effect_enabled(binding, &self.properties, &self.effect_timelines),
                )
                .skip(skip)
                {
                    let route = route.expect("validated Image route");
                    let pass = &image.passes[route.program];
                    let destination = match route.target {
                        Some(PassTarget::Layer(layer)) => &self.layers[image.layer_start + layer],
                        None | Some(PassTarget::Scene) => canvas,
                    };
                    let (width, height) = destination.size().pixels;
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(destination.name()));
                    gl.viewport(0, 0, width, height);
                    if matches!(image.geometry, LayerGeometry::Image { .. }) {
                        gl.color_mask(true, true, true, !route.last);
                    }
                    gl.use_program(Some(pass.program));
                    let puppet = image.puppet.as_ref().filter(|_| route.target.is_none());
                    let (offset, projection) = if puppet.is_some() {
                        (0, &image.puppet_projection)
                    } else if route.target.is_none() {
                        (0, &image.projection)
                    } else if route.program == 0 {
                        (QUAD_BYTES, &image.copy_projection)
                    } else {
                        (2 * QUAD_BYTES, &IDENTITY)
                    };
                    if let Some(matrix) = &pass.matrix {
                        gl.uniform_matrix_4_f32_slice(Some(matrix), false, projection);
                    }
                    if let Some(uniform) = &pass.text_color {
                        gl.uniform_4_f32_slice(Some(uniform), &image.style.text_color());
                    }
                    for (style, uniform) in &pass.style_uniforms {
                        match style {
                            StyleUniform::Opacity => {
                                gl.uniform_1_f32(Some(uniform), image.style.opacity)
                            }
                            StyleUniform::Brightness => {
                                gl.uniform_1_f32(Some(uniform), image.style.brightness)
                            }
                            StyleUniform::Color => {
                                gl.uniform_3_f32_slice(Some(uniform), &image.style.rgba[..3])
                            }
                            StyleUniform::Color4 => {
                                gl.uniform_4_f32_slice(Some(uniform), &image.style.rgba)
                            }
                        }
                    }
                    match route.blending {
                        BlendingMode::Normal => gl.disable(glow::BLEND),
                        // Approximate sample coverage in single-sample scene targets.
                        BlendingMode::Translucent
                        | BlendingMode::Additive
                        | BlendingMode::AlphaToCoverage => {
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
                    let texture_for = |input| match input {
                        TextureInput::Asset(index) => self.textures[image.assets[index]].texture(),
                        TextureInput::Layer(index) => {
                            self.layers[image.layer_start + index].texture()
                        }
                        TextureInput::Scene => canvas.texture(),
                        TextureInput::Current | TextureInput::Previous => {
                            unreachable!("resolved input")
                        }
                    };
                    if let Some(uniform) = &pass.texture0_resolution {
                        let (width, height) = texture_for(route.inputs[0].unwrap()).pixels();
                        let (width, height) = (width as f32, height as f32);
                        gl.uniform_4_f32(Some(uniform), width, height, width, height);
                    }
                    for &(slot, uniform) in &pass.samplers {
                        let texture = texture_for(route.inputs[slot].unwrap());
                        gl.active_texture(glow::TEXTURE0 + slot as u32);
                        gl.bind_sampler(slot as u32, None);
                        gl.bind_texture(glow::TEXTURE_2D, texture.name());
                        gl.uniform_1_i32(Some(&uniform), slot as i32);
                    }
                    if let Some(puppet) = puppet {
                        puppet.draw(gl, pass.position, pass.uv);
                        gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
                    } else if let Some(uv) = pass.particle_uv {
                        let offset = image.vertex_start as i32;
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
                        set_quad(
                            gl,
                            pass.position,
                            pass.uv,
                            (image.vertex_start + offset) as i32,
                        );
                        gl.draw_arrays(glow::TRIANGLES, 0, 6);
                    }
                }
                if let Some(cache) = &mut image.local_passes {
                    cache.valid = true;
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
            set_quad(gl, 0, Some(1), self.output_vertex as i32);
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
        let result = compositor::check_gl(gl, "draw static Image");
        if result.is_err() {
            for cache in self
                .images
                .iter_mut()
                .filter_map(|image| image.local_passes.as_mut())
            {
                cache.valid = false;
            }
        }
        result
    }

    pub(super) fn release(mut self, proof: &RenderContext<'_>) {
        for image in &mut self.images {
            if let Some(puppet) = image.puppet.take() {
                puppet.release(proof);
            }
        }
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
