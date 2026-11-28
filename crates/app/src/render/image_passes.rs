//! Resolve supported Image passes into GPU resource indices.
use super::{project::project_error, scene::make_artifact};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
};
use wallpaperengine_platform::{gpu_cache::ProgramArtifact, wayland::BufferSize};
use wallpaperengine_scene::{
    Budget,
    image_plan::{ImagePassKind, ImagePassPlan},
    input::{
        AssetName, BlendingMode, CullingMode, DepthTestMode, DepthWriteMode, ErrorKind,
        PreparedImageTextures, ReadBudget, SceneAssetSources, TexMipmap, TextureFormat,
    },
};

const MAX_SHADER_BYTES: u64 = 64 * 1024;
pub(super) const TEXTURE_UNITS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TextureInput {
    Asset(usize),
    Layer(usize),
    Scene,
    Current,
    Previous,
}

#[derive(Clone, Copy)]
pub(super) enum VisibilityBinding {
    Property(usize),
    Timeline(usize),
}

#[derive(Clone, Copy)]
pub(super) enum PassTarget {
    Layer(usize),
    Scene,
}

impl PassTarget {
    fn texture(self) -> TextureInput {
        match self {
            Self::Layer(index) => TextureInput::Layer(index),
            Self::Scene => TextureInput::Scene,
        }
    }
}

fn scene_fbo(name: &str) -> bool {
    matches!(name, "_rt_FullFrameBuffer" | "_rt_MipMappedFrameBuffer")
}

pub(super) struct Pass {
    pub target: Option<PassTarget>,
    pub enabled_by: Option<VisibilityBinding>,
    pub inputs: [Option<TextureInput>; TEXTURE_UNITS],
    pub blending: BlendingMode,
}

pub(super) struct PreparedPasses {
    pub passes: Vec<Pass>,
    pub programs: Vec<Arc<ProgramArtifact>>,
    pub layers: Vec<BufferSize>,
    pub assets: Vec<String>,
}

pub(super) struct PassGeometry {
    pub size: [f32; 2],
    pub skinned: bool,
}

impl PreparedPasses {
    pub(super) fn prepare(
        plan: &ImagePassPlan<'_>,
        geometry: PassGeometry,
        effect_visibility: &[Option<VisibilityBinding>],
        textures: &PreparedImageTextures,
        sources: &mut SceneAssetSources,
        read: &mut ReadBudget<'_>,
        cpu: &Budget,
    ) -> io::Result<Option<Self>> {
        let Some(first) = plan.passes.first() else {
            return Ok(None);
        };
        let Some(primary) = first.kind.material_texture(0, false) else {
            return Ok(None);
        };
        let mut prepared = Self {
            passes: Vec::with_capacity(plan.passes.len()),
            programs: Vec::with_capacity(plan.passes.len() + 1),
            layers: Vec::new(),
            assets: vec![primary.to_owned()],
        };
        if plan.passes.len() > 1 || geometry.skinned {
            let Some(extent) = layer_size(geometry.size, 1.0, None) else {
                return Ok(None);
            };
            prepared.layers.extend([extent; 2]);
        }
        let mut named_layers = BTreeMap::new();
        let mut groups = plan.effect_groups.iter().peekable();
        let mut enabled_by = None;

        for (index, pass) in plan.passes.iter().enumerate() {
            while groups
                .peek()
                .is_some_and(|group| group.pass_range.start == index)
            {
                let group = groups.next().unwrap();
                named_layers.clear();
                enabled_by = effect_visibility[group.effect_index];
                for fbo in group.fbos {
                    let extent = match fbo.extent {
                        Some([width, height]) => BufferSize::new((width, height), 1).ok(),
                        None => layer_size(geometry.size, fbo.scale, fbo.fit),
                    };
                    let Some(extent) = extent else {
                        return Ok(None);
                    };
                    named_layers.insert(fbo.name.as_str(), prepared.layers.len());
                    prepared.layers.push(extent);
                }
            }
            let target = match pass.target {
                Some(name) => {
                    if let Some(&target) = named_layers.get(name) {
                        Some(PassTarget::Layer(target))
                    } else if scene_fbo(name) {
                        Some(PassTarget::Scene)
                    } else {
                        return Ok(None);
                    }
                }
                None => None,
            };

            let resolve_fbo = |name: &str| {
                named_layers
                    .get(name)
                    .copied()
                    .map(TextureInput::Layer)
                    .or_else(|| scene_fbo(name).then_some(TextureInput::Scene))
            };
            let mut inputs = [None; TEXTURE_UNITS];
            inputs[0] = Some(TextureInput::Current);
            let mut resolve = |name: &str| {
                if name.starts_with("_rt_") || name.starts_with("_alias_") {
                    resolve_fbo(name)
                } else {
                    mipmap(textures, name)?;
                    let index = prepared
                        .assets
                        .iter()
                        .position(|asset| asset == name)
                        .unwrap_or_else(|| {
                            prepared.assets.push(name.to_owned());
                            prepared.assets.len() - 1
                        });
                    Some(TextureInput::Asset(index))
                }
            };
            let (blending, program) = match &pass.kind {
                ImagePassKind::Material {
                    material,
                    effect_override,
                    instance_patch,
                    ..
                } => {
                    if material.cull_mode != CullingMode::Disabled
                        || material.depth_test != DepthTestMode::Disabled
                        || material.depth_write != DepthWriteMode::Disabled
                        || !material.constants.is_empty()
                        || effect_override.is_some_and(|p| !p.constants.is_empty())
                    {
                        return Ok(None);
                    }
                    let mut apply =
                        |values: &BTreeMap<usize, String>,
                         occupied: Option<&BTreeMap<usize, String>>| {
                            for (slot, name) in values {
                                if occupied.is_some_and(|authored| authored.contains_key(slot)) {
                                    continue;
                                }
                                let target = inputs.get_mut(*slot)?;
                                *target = Some(resolve(name)?);
                            }
                            Some(())
                        };
                    let ordinary_patch = instance_patch.map(|patch| &patch.textures);
                    let user_patch = instance_patch.map(|patch| &patch.user_textures);
                    for (authored, patch) in [
                        (&material.textures, ordinary_patch),
                        (&material.user_textures, user_patch),
                    ] {
                        if apply(authored, None).is_none()
                            || patch.is_some_and(|patch| apply(patch, Some(authored)).is_none())
                        {
                            return Ok(None);
                        }
                    }
                    if let Some(overrides) = effect_override
                        && (apply(&overrides.textures, None).is_none()
                            || apply(&overrides.user_textures, None).is_none())
                    {
                        return Ok(None);
                    }
                    let mut combos = BTreeMap::new();
                    for (name, value) in effect_override
                        .iter()
                        .flat_map(|pass| &pass.combos)
                        .chain(&material.combos)
                    {
                        combos.entry(name.to_ascii_uppercase()).or_insert(*value);
                    }
                    let Some(program) =
                        prepare_program(&material.shader, &combos, sources, read, cpu)?
                    else {
                        return Ok(None);
                    };
                    (material.blending, program)
                }
                ImagePassKind::Copy { source } => {
                    let Some(source) = resolve(source) else {
                        return Ok(None);
                    };
                    inputs[0] = Some(source);
                    (
                        BlendingMode::Normal,
                        compile(COPY_VERTEX, COPY_FRAGMENT, read, cpu)?.expect("fixed copy shader"),
                    )
                }
            };
            if let Some(binds) = pass.binds {
                for (slot, name) in binds {
                    let Some(slot) = usize::try_from(*slot)
                        .ok()
                        .and_then(|slot| inputs.get_mut(slot))
                    else {
                        return Ok(None);
                    };
                    *slot = if name == "previous" {
                        Some(TextureInput::Previous)
                    } else {
                        resolve_fbo(name)
                    };
                    if slot.is_none() {
                        return Ok(None);
                    }
                }
            }
            // Intermediate blending can accumulate across frames in the native
            // renderer. Restrict conditional passes to non-accumulating modes.
            if index > 0 && blending != BlendingMode::Normal {
                return Ok(None);
            }
            if program
                .samplers
                .into_iter()
                .zip(inputs)
                .any(|(used, input)| used && input.is_none())
            {
                return Ok(None);
            }
            prepared.programs.push(program.artifact);
            prepared.passes.push(Pass {
                target,
                enabled_by,
                inputs,
                blending,
            });
        }
        if geometry.skinned {
            // Finish the authored passes on the unskinned card, then sample
            // their composite once with the deformed mesh and its original UVs.
            let combos = BTreeMap::from([("TRANSFORM".to_string(), 1)]);
            let Some(program) = prepare_program("passthrough", &combos, sources, read, cpu)? else {
                return Ok(None);
            };
            let mut inputs = [None; TEXTURE_UNITS];
            inputs[0] = Some(TextureInput::Current);
            if program.samplers[1..].contains(&true) {
                return Ok(None);
            }
            prepared.programs.push(program.artifact);
            prepared.passes.push(Pass {
                target: None,
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            });
        }
        if prepared.layers.len() >= 2 && (plan.passes.len() > 1 || geometry.skinned) {
            compact_scratch_targets(&mut prepared.passes, &mut prepared.layers);
        }
        Ok(Some(prepared))
    }
}

fn compact_scratch_targets(passes: &mut [Pass], layers: &mut Vec<BufferSize>) {
    // Enabling every pass gives the largest possible number of intermediate
    // unnamed writes. A disabled pass cannot introduce another scratch write.
    let mut scratch_count = 0;
    for route in route_passes(passes.iter(), |_| true) {
        let Ok(route) = route else {
            return;
        };
        if let Some(PassTarget::Layer(index @ 0..=1)) = route.target {
            scratch_count = scratch_count.max(index + 1);
        }
    }
    let removed = 2 - scratch_count;
    if removed == 0 {
        return;
    }
    layers.drain(scratch_count..2);
    for pass in passes {
        if let Some(PassTarget::Layer(index)) = &mut pass.target {
            *index -= removed;
        }
        for input in pass.inputs.iter_mut().flatten() {
            if let TextureInput::Layer(index) = input {
                *index -= removed;
            }
        }
    }
}

pub(super) struct RoutedPass {
    pub program: usize,
    pub target: Option<PassTarget>,
    pub inputs: [Option<TextureInput>; TEXTURE_UNITS],
    pub blending: BlendingMode,
    pub last: bool,
}

pub(super) fn route_passes<'a>(
    passes: impl Iterator<Item = &'a Pass> + 'a,
    enabled: impl Fn(VisibilityBinding) -> bool + 'a,
) -> impl Iterator<Item = Result<RoutedPass, &'static str>> + 'a {
    let mut active = passes
        .enumerate()
        .filter(move |(_, pass)| pass.enabled_by.is_none_or(&enabled))
        .peekable();
    let mut first_blending = BlendingMode::Normal;
    let mut current = TextureInput::Asset(0);
    let mut previous = None;
    let mut scratch = 0;
    std::iter::from_fn(move || {
        let (program, pass) = active.next()?;
        let last = active.peek().is_none();
        if program == 0 {
            first_blending = pass.blending;
        }
        let target = match pass.target {
            Some(target) => {
                previous.get_or_insert(current);
                Some(target)
            }
            None if last => None,
            None => Some(PassTarget::Layer(scratch)),
        };
        let inputs = pass.inputs.map(|input| {
            input.map(|source| match source {
                TextureInput::Current => current,
                TextureInput::Previous => previous.unwrap_or(current),
                source => source,
            })
        });
        let destination = target.map_or(TextureInput::Scene, PassTarget::texture);
        if inputs.contains(&Some(destination)) {
            return Some(Err("Image pass samples its render target"));
        }
        let blending = if last {
            first_blending
        } else {
            BlendingMode::Normal
        };
        if matches!(target, Some(PassTarget::Layer(_))) && blending != BlendingMode::Normal {
            return Some(Err("Image pass blends into an intermediate target"));
        }
        if target.is_some() {
            current = destination;
        }
        if pass.target.is_none() {
            scratch ^= 1;
            previous = None;
        }
        Some(Ok(RoutedPass {
            program,
            target,
            inputs,
            blending,
            last,
        }))
    })
}

pub(super) fn has_reusable_local_passes(passes: &[Pass]) -> bool {
    if passes.len() < 2 || passes.iter().any(|pass| pass.enabled_by.is_some()) {
        return false;
    }
    let mut written = BTreeSet::new();
    for route in route_passes(passes.iter(), |_| true) {
        let Ok(route) = route else {
            return false;
        };
        if route.last {
            return !matches!(route.target, Some(PassTarget::Layer(_)));
        }
        let Some(PassTarget::Layer(target)) = route.target else {
            return false;
        };
        // A repeated write could preserve pixels from another pass after a discard.
        // Textures read before their first write could contain the previous frame.
        if !route.inputs.iter().flatten().all(|input| match input {
            TextureInput::Asset(_) => true,
            TextureInput::Layer(layer) => written.contains(layer),
            _ => false,
        }) || !written.insert(target)
        {
            return false;
        }
    }
    false
}

fn layer_size(size: [f32; 2], scale: f32, fit: Option<u32>) -> Option<BufferSize> {
    if !size.into_iter().all(|n| n.is_finite() && n > 0.0) || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let longest = f64::from(size[0].max(size[1]));
    let extent = match fit.map(f64::from) {
        Some(limit) if longest > limit * f64::from(scale) => {
            size.map(|n| (f64::from(n) / longest * limit).max(1.0))
        }
        _ => size.map(|n| f64::from(n / scale)),
    };
    let [w, h] = extent.map(f64::trunc);
    BufferSize::new((w as u32, h as u32), 1).ok()
}

pub(super) fn mipmap<'a>(textures: &'a PreparedImageTextures, name: &str) -> Option<&'a TexMipmap> {
    let tex = textures.textures.get(name)?;
    if tex.format != TextureFormat::Argb8888
        || tex.flags != 0
        || tex.is_video()
        || tex.animation.is_some()
        || tex.deferred_image_decode
        || tex.texture_width != tex.width
        || tex.texture_height != tex.height
    {
        return None;
    }
    let [image] = tex.images.as_slice() else {
        return None;
    };
    let [mipmap] = image.as_slice() else {
        return None;
    };
    (mipmap.decoded_size.is_none() && mipmap.width == tex.width && mipmap.height == tex.height)
        .then_some(mipmap)
}

pub(super) fn texture_unit(name: &str) -> Option<usize> {
    let [digit] = name.strip_prefix("g_Texture")?.as_bytes() else {
        return None;
    };
    let unit = usize::from(digit.checked_sub(b'0')?);
    (unit < TEXTURE_UNITS).then_some(unit)
}

#[derive(Clone, Copy)]
pub(super) enum StyleUniform {
    Opacity,
    Brightness,
    Color,
    Color4,
}

impl StyleUniform {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            "g_Alpha" | "g_UserAlpha" => Some(Self::Opacity),
            "g_Brightness" => Some(Self::Brightness),
            "g_Color" => Some(Self::Color),
            "g_Color4" => Some(Self::Color4),
            _ => None,
        }
    }

    fn gl_type(self) -> u32 {
        match self {
            Self::Opacity | Self::Brightness => glow::FLOAT,
            Self::Color => glow::FLOAT_VEC3,
            Self::Color4 => glow::FLOAT_VEC4,
        }
    }
}

struct CompiledShader {
    artifact: Arc<ProgramArtifact>,
    samplers: [bool; TEXTURE_UNITS],
}

fn prepare_program(
    shader: &str,
    combos: &BTreeMap<String, i32>,
    sources: &mut SceneAssetSources,
    read: &mut ReadBudget<'_>,
    cpu: &Budget,
) -> io::Result<Option<CompiledShader>> {
    let mut stage = |extension: &str| {
        let Ok(path) = AssetName::new(format!("shaders/{shader}.{extension}")) else {
            return Ok(None);
        };
        match sources.read_bounded(&path, MAX_SHADER_BYTES, read) {
            Ok(asset) => Ok(String::from_utf8(asset.bytes).ok()),
            Err(error) if matches!(error.kind, ErrorKind::NotFound | ErrorKind::LimitExceeded) => {
                Ok(None)
            }
            Err(error) => Err(project_error(error)),
        }
    };
    let (Some(vertex), Some(fragment)) = (stage("vert")?, stage("frag")?) else {
        return Ok(None);
    };
    let (Some(vertex_defaults), Some(fragment_defaults)) =
        (combo_defaults(&vertex), combo_defaults(&fragment))
    else {
        return Ok(None);
    };
    let source = |body: &str, local: &BTreeMap<String, i32>, linked: &BTreeMap<String, i32>| {
        use std::collections::BTreeSet;
        use std::fmt::Write;
        let mut names = BTreeSet::new();
        let mut prefix = String::new();
        for (name, value) in combos.iter().chain(local).chain(linked) {
            if !name.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
                || !name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
            {
                return None;
            }
            let name = name.to_ascii_uppercase();
            if names.insert(name.clone()) {
                writeln!(prefix, "#undef {name}\n#define {name} {value}").expect("write String");
            }
        }
        prefix.push_str(body);
        Some(prefix)
    };
    let (Some(vertex), Some(fragment)) = (
        source(&vertex, &vertex_defaults, &fragment_defaults),
        source(&fragment, &fragment_defaults, &vertex_defaults),
    ) else {
        return Ok(None);
    };
    compile(&vertex, &fragment, read, cpu)
}

fn combo_defaults(source: &str) -> Option<BTreeMap<String, i32>> {
    #[derive(serde::Deserialize)]
    struct Combo {
        combo: String,
        #[serde(default)]
        default: i32,
    }

    let mut defaults = BTreeMap::new();
    for line in source.split_inclusive('\n') {
        if line
            .trim_start()
            .strip_prefix('#')
            .is_some_and(|directive| {
                let directive = directive.trim_start();
                ["include", "require", "version"]
                    .iter()
                    .any(|prefix| directive.starts_with(prefix))
            })
        {
            return None;
        }
        if let Some((_, metadata)) = line.split_once("// [COMBO] ") {
            if line.ends_with('\n') {
                // The native combo parser reads integer defaults and leaves
                // the dependency metadata uninterpreted.
                let Combo { combo, default } = serde_json::from_str(metadata).ok()?;
                defaults.entry(combo).or_insert(default);
            }
        } else if line.contains("[COMBO]") || line.contains("\"default\"") {
            // Asset-backed defaults still need their resolver.
            return None;
        }
    }
    Some(defaults)
}

fn compile(
    vertex: &str,
    fragment: &str,
    read: &ReadBudget<'_>,
    cpu: &Budget,
) -> io::Result<Option<CompiledShader>> {
    let json =
        legacy_scene::convert_standalone_shader(vertex, fragment).map_err(io::Error::other)?;
    read.checkpoint(0).map_err(project_error)?;
    let value: serde_json::Value = serde_json::from_str(&json)?;
    let Some(connections) = value["connections"].as_array() else {
        return Ok(None);
    };
    let mut outputs = 0;
    let mut position = false;
    let mut texcoord = false;
    let mut samplers = [false; TEXTURE_UNITS];
    for connection in connections {
        let storage = connection["storage"].as_str();
        if matches!(storage, Some("vertex_output" | "fragment_input")) {
            continue;
        }
        let name = connection["name"].as_str().unwrap_or_default();
        let gl_type = match (storage, name) {
            (Some("attribute"), "a_Position") => {
                position = true;
                glow::FLOAT_VEC3
            }
            (Some("attribute"), "a_TexCoord") => {
                texcoord = true;
                glow::FLOAT_VEC2
            }
            (Some("uniform"), "g_ModelViewProjectionMatrix") => glow::FLOAT_MAT4,
            (Some("uniform"), "g_Texture0Resolution") => glow::FLOAT_VEC4,
            (Some("uniform"), name) => {
                if let Some(style) = StyleUniform::from_name(name) {
                    style.gl_type()
                } else if let Some(unit) = texture_unit(name) {
                    samplers[unit] = true;
                    glow::SAMPLER_2D
                } else {
                    return Ok(None);
                }
            }
            (Some("fragment_output"), _) => {
                outputs += 1;
                glow::FLOAT_VEC4
            }
            _ => return Ok(None),
        };
        if connection["gl_type"].as_u64() != Some(u64::from(gl_type))
            || connection["array_size"].as_u64() != Some(1)
        {
            return Ok(None);
        }
    }
    if !position || !texcoord || !samplers.contains(&true) || outputs != 1 {
        return Ok(None);
    }
    let artifact = make_artifact(&json, cpu).map_err(io::Error::other)?;
    Ok(Some(CompiledShader { artifact, samplers }))
}

const COPY_VERTEX: &str = "in vec3 a_Position;
in vec2 a_TexCoord;
out vec2 v_TexCoord;
void main() { gl_Position = vec4(a_Position, 1.0); v_TexCoord = a_TexCoord; }";
const COPY_FRAGMENT: &str = "uniform sampler2D g_Texture0;
in vec2 v_TexCoord;
void main() { gl_FragColor = texture(g_Texture0, v_TexCoord); }";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_pass_image_needs_one_scratch_target() {
        let mut inputs = [None; TEXTURE_UNITS];
        inputs[0] = Some(TextureInput::Current);
        let mut passes = vec![
            Pass {
                target: None,
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            },
            Pass {
                target: None,
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            },
        ];
        let extent = BufferSize::new((1920, 1080), 1).unwrap();
        let mut layers = vec![extent, extent];
        compact_scratch_targets(&mut passes, &mut layers);
        assert_eq!(layers.len(), 1);
        let routes = route_passes(passes.iter(), |_| true)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(matches!(routes[0].target, Some(PassTarget::Layer(0))));
        assert!(matches!(routes[1].inputs[0], Some(TextureInput::Layer(0))));
    }

    #[test]
    fn scratch_compaction_preserves_named_targets_and_visibility_changes() {
        let mut current = [None; TEXTURE_UNITS];
        current[0] = Some(TextureInput::Current);
        let mut named = [None; TEXTURE_UNITS];
        named[0] = Some(TextureInput::Layer(2));
        let mut passes = vec![
            Pass {
                target: Some(PassTarget::Layer(2)),
                enabled_by: Some(VisibilityBinding::Property(0)),
                inputs: current,
                blending: BlendingMode::Normal,
            },
            Pass {
                target: None,
                enabled_by: None,
                inputs: named,
                blending: BlendingMode::Normal,
            },
        ];
        let extent = BufferSize::new((100, 100), 1).unwrap();
        let mut layers = vec![extent, extent, extent];
        compact_scratch_targets(&mut passes, &mut layers);
        assert_eq!(layers.len(), 1);
        assert!(matches!(passes[0].target, Some(PassTarget::Layer(0))));
        assert!(matches!(passes[1].inputs[0], Some(TextureInput::Layer(0))));
        for visible in [false, true] {
            assert!(route_passes(passes.iter(), |_| visible).all(|route| route.is_ok()));
        }
    }

    #[test]
    fn conditional_third_pass_retains_both_scratch_targets() {
        let mut inputs = [None; TEXTURE_UNITS];
        inputs[0] = Some(TextureInput::Current);
        let mut passes = vec![
            Pass {
                target: None,
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            },
            Pass {
                target: None,
                enabled_by: Some(VisibilityBinding::Property(0)),
                inputs,
                blending: BlendingMode::Normal,
            },
            Pass {
                target: None,
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            },
        ];
        let extent = BufferSize::new((100, 100), 1).unwrap();
        let mut layers = vec![extent, extent];
        compact_scratch_targets(&mut passes, &mut layers);
        assert_eq!(layers.len(), 2);
        for visible in [false, true] {
            assert!(route_passes(passes.iter(), |_| visible).all(|route| route.is_ok()));
        }
    }

    #[test]
    fn scratch_and_named_target_keep_distinct_indices_after_compaction() {
        let mut inputs = [None; TEXTURE_UNITS];
        inputs[0] = Some(TextureInput::Current);
        let mut passes = vec![
            Pass {
                target: None,
                enabled_by: Some(VisibilityBinding::Property(0)),
                inputs,
                blending: BlendingMode::Normal,
            },
            Pass {
                target: Some(PassTarget::Layer(2)),
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            },
            Pass {
                target: None,
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            },
        ];
        let extent = BufferSize::new((100, 100), 1).unwrap();
        let mut layers = vec![extent, extent, extent];
        compact_scratch_targets(&mut passes, &mut layers);
        assert_eq!(layers.len(), 2);
        let routes = route_passes(passes.iter(), |_| true)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(matches!(routes[0].target, Some(PassTarget::Layer(0))));
        assert!(matches!(routes[1].target, Some(PassTarget::Layer(1))));
        assert!(matches!(routes[2].inputs[0], Some(TextureInput::Layer(1))));
        assert!(route_passes(passes.iter(), |_| false).all(|route| route.is_ok()));
    }

    #[test]
    fn scene_output_can_be_copied_through_a_local_framebuffer() {
        let mut inputs = [None; TEXTURE_UNITS];
        inputs[0] = Some(TextureInput::Current);
        let passes = [
            Pass {
                target: Some(PassTarget::Scene),
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            },
            Pass {
                target: Some(PassTarget::Layer(2)),
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            },
            Pass {
                target: None,
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            },
        ];
        let routed = route_passes(passes.iter(), |_| true)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(routed[0].inputs[0] == Some(TextureInput::Asset(0)));
        assert!(routed[1].inputs[0] == Some(TextureInput::Scene));
        assert!(routed[2].inputs[0] == Some(TextureInput::Layer(2)));
        assert!(routed[2].last);
        assert!(!has_reusable_local_passes(&passes));
    }

    #[test]
    fn reuse_requires_local_inputs_written_once_in_pass_order() {
        let pass = |target: Option<usize>, source| {
            let mut inputs = [None; TEXTURE_UNITS];
            inputs[0] = Some(source);
            Pass {
                target: target.map(PassTarget::Layer),
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            }
        };
        let mut passes = [
            pass(Some(0), TextureInput::Asset(0)),
            pass(Some(1), TextureInput::Layer(0)),
            pass(None, TextureInput::Layer(1)),
        ];
        assert!(has_reusable_local_passes(&passes));

        passes[0].inputs[0] = Some(TextureInput::Layer(1));
        assert!(!has_reusable_local_passes(&passes));
        passes[0].inputs[0] = Some(TextureInput::Scene);
        assert!(!has_reusable_local_passes(&passes));
        passes[0].inputs[0] = Some(TextureInput::Asset(0));

        passes[1].enabled_by = Some(VisibilityBinding::Property(0));
        assert!(!has_reusable_local_passes(&passes));
        passes[1].enabled_by = None;

        passes[2].target = Some(PassTarget::Layer(0));
        assert!(!has_reusable_local_passes(&passes));
        let mut passes = Vec::from(passes);
        passes.push(pass(None, TextureInput::Layer(0)));
        assert!(!has_reusable_local_passes(&passes));
    }

    #[test]
    fn explicit_scene_input_cannot_sample_a_scene_output() {
        let mut inputs = [None; TEXTURE_UNITS];
        inputs[0] = Some(TextureInput::Scene);
        let passes = [Pass {
            target: None,
            enabled_by: None,
            inputs,
            blending: BlendingMode::Normal,
        }];
        assert!(matches!(
            route_passes(passes.iter(), |_| true).next(),
            Some(Err("Image pass samples its render target"))
        ));
    }

    #[test]
    fn scene_output_cannot_feed_another_pass_that_writes_the_scene() {
        let mut inputs = [None; TEXTURE_UNITS];
        inputs[0] = Some(TextureInput::Current);
        let passes = [
            Pass {
                target: Some(PassTarget::Scene),
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            },
            Pass {
                target: None,
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            },
        ];
        let mut routed = route_passes(passes.iter(), |_| true);
        assert!(matches!(routed.next(), Some(Ok(_))));
        assert!(matches!(
            routed.next(),
            Some(Err("Image pass samples its render target"))
        ));
    }
}
