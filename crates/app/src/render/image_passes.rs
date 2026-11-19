//! Resolve supported Image passes into GPU resource indices.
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
            let Some(extent) = layer_size(geometry.size, 1.0) else {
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
                    let Some(extent) = layer_size(geometry.size, fbo.scale) else {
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
                let local = named_layers.get(name).copied().map(TextureInput::Layer);
                // Read the scene only when the pass writes a separate local target.
                local.or_else(|| {
                    (matches!(target, Some(PassTarget::Layer(_))) && scene_fbo(name))
                        .then_some(TextureInput::Scene)
                })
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
                    let mut apply = |values: &BTreeMap<usize, String>| {
                        for (slot, name) in values {
                            let target = inputs.get_mut(*slot)?;
                            *target = Some(resolve(name)?);
                        }
                        Some(())
                    };
                    if apply(&material.textures).is_none()
                        || apply(&material.user_textures).is_none()
                    {
                        return Ok(None);
                    }
                    if let Some(overrides) = effect_override
                        && (apply(&overrides.textures).is_none()
                            || apply(&overrides.user_textures).is_none())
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
        Ok(Some(prepared))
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
    let mut prefix = String::new();
    for (name, value) in combos {
        if !name.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
            || !name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        {
            return Ok(None);
        }
        use std::fmt::Write;
        writeln!(prefix, "#undef {name}\n#define {name} {value}").expect("write String");
    }
    let mut stage = |extension: &str| {
        let Ok(path) = AssetName::new(format!("shaders/{shader}.{extension}")) else {
            return Ok(None);
        };
        match sources.read_bounded(&path, MAX_SHADER_BYTES, read) {
            Ok(asset) => Ok(String::from_utf8(asset.bytes).ok().and_then(|text| {
                // This path supports self-contained authored shaders and combos.
                // Asset-backed includes and default textures still need their resolver.
                let unsupported = text.lines().any(|line| {
                    line.trim_start()
                        .strip_prefix('#')
                        .is_some_and(|directive| {
                            let directive = directive.trim_start();
                            directive.starts_with("include")
                                || directive.starts_with("require")
                                || directive.starts_with("version")
                        })
                        || line.contains("[COMBO]")
                        || line.contains("\"default\"")
                });
                (!unsupported).then(|| prefix.clone() + &text)
            })),
            Err(error) if matches!(error.kind, ErrorKind::NotFound | ErrorKind::LimitExceeded) => {
                Ok(None)
            }
            Err(error) => Err(project_error(error)),
        }
    };
    let (Some(vertex), Some(fragment)) = (stage("vert")?, stage("frag")?) else {
        return Ok(None);
    };
    compile(&vertex, &fragment, read, cpu)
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
