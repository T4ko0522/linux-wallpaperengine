//! Resolve the static subset of authored Image passes into GPU resource indices.
use super::{project::project_error, scene::make_artifact};
use std::{collections::BTreeMap, io, sync::Arc};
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
    Canvas,
    Current,
    Previous,
}

#[derive(Clone, Copy)]
pub(super) enum Framebuffer {
    Layer(usize),
    Canvas,
}

impl Framebuffer {
    fn texture(self) -> TextureInput {
        match self {
            Self::Layer(index) => TextureInput::Layer(index),
            Self::Canvas => TextureInput::Canvas,
        }
    }
}

pub(super) struct Pass {
    pub target: Option<Framebuffer>,
    pub enabled_by: Option<usize>,
    pub inputs: [Option<TextureInput>; TEXTURE_UNITS],
    pub blending: BlendingMode,
}

pub(super) struct PreparedPasses {
    pub passes: Vec<Pass>,
    pub programs: Vec<Arc<ProgramArtifact>>,
    pub layers: Vec<BufferSize>,
    pub assets: Vec<String>,
}

impl PreparedPasses {
    pub(super) fn prepare(
        plan: &ImagePassPlan<'_>,
        size: [f32; 2],
        effect_properties: &[Option<usize>],
        textures: &PreparedImageTextures,
        sources: &mut SceneAssetSources,
        read: &mut ReadBudget<'_>,
        cpu: &Budget,
        puppet_final: bool,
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
        if plan.passes.len() > 1 || puppet_final {
            let Some(extent) = layer_size(size, 1.0) else {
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
                enabled_by = effect_properties[group.effect_index];
                for fbo in group.fbos {
                    let Some(extent) = layer_size(size, fbo.scale) else {
                        return Ok(None);
                    };
                    named_layers.insert(fbo.name.as_str(), prepared.layers.len());
                    prepared.layers.push(extent);
                }
            }
            let framebuffer = |name: &str| {
                named_layers
                    .get(name)
                    .copied()
                    .map(Framebuffer::Layer)
                    .or(
                        matches!(name, "_rt_FullFrameBuffer" | "_rt_MipMappedFrameBuffer")
                            .then_some(Framebuffer::Canvas),
                    )
            };
            let target = if let Some(name) = pass.target {
                let Some(target) = framebuffer(name) else {
                    return Ok(None);
                };
                Some(target)
            } else {
                None
            };

            let mut inputs = [None; TEXTURE_UNITS];
            inputs[0] = Some(TextureInput::Current);
            let mut resolve = |name: &str| {
                if name.starts_with("_rt_") || name.starts_with("_alias_") {
                    framebuffer(name).map(Framebuffer::texture)
                } else {
                    if mipmap(textures, name).is_none() {
                        return None;
                    }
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
                        framebuffer(name).map(Framebuffer::texture)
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
        if puppet_final {
            let combos = BTreeMap::from([("TRANSFORM".into(), 1)]);
            let Some(program) = prepare_program("passthrough", &combos, sources, read, cpu)? else {
                return Ok(None);
            };
            if program.samplers[1..].iter().any(|&used| used) {
                return Ok(None);
            }
            let mut inputs = [None; TEXTURE_UNITS];
            inputs[0] = Some(TextureInput::Current);
            prepared.programs.push(program.artifact);
            prepared.passes.push(Pass {
                target: None,
                enabled_by: None,
                inputs,
                blending: BlendingMode::Normal,
            });
        }
        Ok(Some(prepared))
    }
}

pub(super) struct RoutedPass {
    pub program: usize,
    pub target: Option<Framebuffer>,
    pub inputs: [Option<TextureInput>; TEXTURE_UNITS],
    pub blending: BlendingMode,
    pub last: bool,
}

pub(super) fn route_passes<'a>(
    passes: impl Iterator<Item = &'a Pass> + 'a,
    enabled: impl Fn(usize) -> bool + 'a,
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
            None => Some(Framebuffer::Layer(scratch)),
        };
        let inputs = pass.inputs.map(|input| {
            input.map(|source| match source {
                TextureInput::Current => current,
                TextureInput::Previous => previous.unwrap_or(current),
                source => source,
            })
        });
        let destination = target.unwrap_or(Framebuffer::Canvas).texture();
        if inputs.contains(&Some(destination)) {
            return Some(Err("Image pass samples its render target"));
        }
        let blending = if last {
            first_blending
        } else {
            BlendingMode::Normal
        };
        if matches!(target, Some(Framebuffer::Layer(_))) && blending != BlendingMode::Normal {
            return Some(Err("Image pass blends into an intermediate target"));
        }
        if let Some(target) = target {
            current = target.texture();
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

fn layer_size(size: [f32; 2], scale: f32) -> Option<BufferSize> {
    let [w, h] = size.map(|n| (n / scale).trunc());
    if ![w, h]
        .into_iter()
        .all(|n| n.is_finite() && n >= 1.0 && n < i32::MAX as f32)
    {
        return None;
    }
    BufferSize::new((w as u32, h as u32), 1).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_route_rejects_sampling_canvas_after_explicit_canvas_write() {
        let mut inputs = [None; TEXTURE_UNITS];
        inputs[0] = Some(TextureInput::Current);
        let passes = [
            Pass {
                target: Some(Framebuffer::Canvas),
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
        assert!(matches!(
            routed.next(),
            Some(Ok(RoutedPass {
                target: Some(Framebuffer::Canvas),
                ..
            }))
        ));
        assert!(matches!(
            routed.next(),
            Some(Err("Image pass samples its render target"))
        ));
    }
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
            (Some("uniform"), name) => {
                let Some(unit) = texture_unit(name) else {
                    return Ok(None);
                };
                samplers[unit] = true;
                glow::SAMPLER_2D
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
