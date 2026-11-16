//! CPU pass selection for authored Image materials and effects.
use crate::{
    evaluation::{PreparedTimeline, TimelineError, timeline::linked_start_paused},
    input::{
        AssetOrigin, EffectCommand, EffectFbo, EffectPassRoute, ImageEffectPassOverride,
        InstanceTexturePatch, MaterialPass, ObjectAssetLinks, ReadBudget, SceneAssetGraph,
        SettingValue,
    },
};
use std::{
    collections::BTreeMap,
    fmt,
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImagePassId {
    Base(usize),
    EffectMaterial {
        effect: usize,
        pass: usize,
        material: usize,
    },
    EffectCopy {
        effect: usize,
        pass: usize,
    },
}

impl fmt::Display for ImagePassId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Base(pass) => write!(formatter, "base/{pass}"),
            Self::EffectMaterial {
                effect,
                pass,
                material,
            } => {
                write!(formatter, "effect/{effect}/{pass}/material/{material}")
            }
            Self::EffectCopy { effect, pass } => write!(formatter, "effect/{effect}/{pass}/copy"),
        }
    }
}

#[derive(Debug)]
pub enum ImagePassKind<'a> {
    Material {
        origin: &'a AssetOrigin,
        material: &'a MaterialPass,
        effect_override: Option<&'a ImageEffectPassOverride>,
        /// Insertions belonging to this Image's first base material pass.
        instance_patch: Option<&'a InstanceTexturePatch>,
    },
    Copy {
        source: &'a str,
    },
}

impl ImagePassKind<'_> {
    /// Resolve the base material's texture plus its per-Image candidate.
    /// Effect overrides and FBO binds are applied by the pass consumer.
    pub fn material_texture(&self, slot: usize, user_texture: bool) -> Option<&str> {
        let Self::Material {
            material,
            instance_patch,
            ..
        } = self
        else {
            return None;
        };
        let textures = if user_texture {
            &material.user_textures
        } else {
            &material.textures
        };
        textures.get(&slot).map(String::as_str).or_else(|| {
            let patch = (*instance_patch)?;
            let textures = if user_texture {
                &patch.user_textures
            } else {
                &patch.textures
            };
            textures.get(&slot).map(String::as_str)
        })
    }
}

#[derive(Debug)]
pub struct ImagePass<'a> {
    pub id: ImagePassId,
    pub kind: ImagePassKind<'a>,
    pub target: Option<&'a str>,
    pub binds: Option<&'a BTreeMap<i32, String>>,
}

#[derive(Debug)]
pub struct ImageEffectGroup<'a> {
    pub effect_index: usize,
    pub pass_range: Range<usize>,
    /// Framebuffers scoped to this effect instance.
    pub fbos: &'a [EffectFbo],
}

#[derive(Debug)]
pub struct ImagePassPlan<'a> {
    pub object_id: i32,
    pub renderable: bool,
    pub passes: Vec<ImagePass<'a>>,
    pub effect_groups: Vec<ImageEffectGroup<'a>>,
}

/// An animated constant resolved to a specific authored Image pass.
#[derive(Debug)]
pub struct ShaderTimeline<'a> {
    pub pass: ImagePassId,
    pub name: std::borrow::Cow<'a, str>,
    base: [f32; 4],
    timeline: PreparedTimeline,
}

impl ShaderTimeline<'_> {
    /// Merge sampled channels with the authored constant.
    pub fn sample(&self, elapsed: f32) -> Result<[f32; 4], TimelineError> {
        let channels = self.timeline.sample_frame_clock(elapsed)?;
        Ok(std::array::from_fn(|index| {
            channels[index].map_or(self.base[index], |value| value as f32)
        }))
    }

    pub fn starts_paused(&self) -> bool {
        self.timeline.starts_paused()
    }

    pub fn into_owned(self) -> ShaderTimeline<'static> {
        ShaderTimeline {
            name: std::borrow::Cow::Owned(self.name.into_owned()),
            ..self
        }
    }

    pub fn key_count(&self) -> usize {
        self.timeline.key_count()
    }

    pub fn retained_bytes(&self) -> usize {
        self.name.len() + self.timeline.retained_bytes()
    }
}

/// Prepare supported numeric timelines with the same override priority as
/// uniform binding. A static override suppresses the material's timeline.
pub fn prepare_image_shader_timelines<'a>(
    plan: &ImagePassPlan<'a>,
    mut remaining_keys: usize,
    budget: &ReadBudget<'_>,
) -> Result<Vec<ShaderTimeline<'a>>, TimelineError> {
    let mut result = Vec::new();
    for pass in &plan.passes {
        budget.checkpoint(0)?;
        let ImagePassKind::Material {
            material,
            effect_override,
            ..
        } = pass.kind
        else {
            continue;
        };
        let overrides = effect_override.map(|effect| &effect.constants);
        let constants = material
            .constants
            .iter()
            .filter(|(name, _)| !overrides.is_some_and(|values| values.contains_key(*name)))
            .chain(overrides.into_iter().flatten());
        for (name, setting) in constants {
            budget.checkpoint(0)?;
            // Shader inputs do not carry the script-write flags used by object evaluation.
            if setting.script.is_some() {
                continue;
            }
            let base = match setting.value {
                SettingValue::Int(value) => [value as f32; 4],
                SettingValue::Float(value) => [value; 4],
                SettingValue::Vec2(value) => [value.x, value.y, 0.0, 0.0],
                SettingValue::Vec3(value) => [value.x, value.y, value.z, 0.0],
                SettingValue::Vec4(value) => value.to_array(),
                _ => continue,
            };
            let linked = linked_start_paused(
                name,
                setting,
                material
                    .constants
                    .len()
                    .saturating_add(overrides.map_or(0, BTreeMap::len)),
                |parent| {
                    overrides
                        .and_then(|values| values.get(parent))
                        .or_else(|| material.constants.get(parent))
                },
            );
            let timeline = match PreparedTimeline::compile_with_link(
                setting,
                remaining_keys,
                budget,
                linked,
            ) {
                Err(TimelineError::InvalidInput) => continue,
                result => result?,
            };
            let Some(timeline) = timeline.filter(PreparedTimeline::values_fit_f32) else {
                continue;
            };
            remaining_keys -= timeline.key_count();
            result
                .try_reserve(1)
                .map_err(|_| TimelineError::Allocation)?;
            result.push(ShaderTimeline {
                pass: pass.id,
                name: name.as_str().into(),
                base,
                timeline,
            });
        }
    }
    Ok(result)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImagePlanError {
    NotImage,
    EffectVisibilityCount,
    LimitExceeded,
    Allocation,
    Cancelled,
}

impl fmt::Display for ImagePlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "image pass plan: {self:?}")
    }
}

impl std::error::Error for ImagePlanError {}

/// Select base and visible authored effect passes in native order. Visibility
/// is supplied in authored effect order after evaluating settings. Target and
/// bind names remain symbolic because the renderer owns scene/global FBOs.
/// Match native handling of unrecognized commands and passes without a
/// material by omitting them. Generated compatibility and final puppet draws
/// belong to later planning.
pub fn plan_image_passes<'a>(
    graph: &'a SceneAssetGraph,
    slot: usize,
    visible_effects: &[bool],
    max_passes: usize,
    cancel: &AtomicBool,
) -> Result<ImagePassPlan<'a>, ImagePlanError> {
    checkpoint(cancel)?;
    let object = graph
        .input()
        .objects
        .get(slot)
        .ok_or(ImagePlanError::NotImage)?;
    let image = object.image().ok_or(ImagePlanError::NotImage)?;
    let ObjectAssetLinks::Image { model, effects } = &graph.objects()[slot] else {
        return Err(ImagePlanError::NotImage);
    };
    if visible_effects.len() != effects.len() {
        return Err(ImagePlanError::EffectVisibilityCount);
    }
    let mut plan = ImagePassPlan {
        object_id: object.common.id,
        renderable: !model.document().input.passthrough || visible_effects.contains(&true),
        passes: Vec::new(),
        effect_groups: Vec::new(),
    };
    if !plan.renderable {
        return Ok(plan);
    }

    let document = model.material();
    for (index, material) in document.input.passes.iter().enumerate() {
        push(
            &mut plan,
            max_passes,
            cancel,
            ImagePass {
                id: ImagePassId::Base(index),
                kind: ImagePassKind::Material {
                    origin: &document.origin,
                    material,
                    effect_override: None,
                    instance_patch: if index == 0 {
                        image.instance_texture_patch.as_ref()
                    } else {
                        None
                    },
                },
                target: None,
                binds: None,
            },
        )?;
    }

    for (effect, ((input, resolved), &visible)) in image
        .effects
        .iter()
        .zip(effects)
        .zip(visible_effects)
        .enumerate()
    {
        checkpoint(cancel)?;
        if !visible {
            continue;
        }
        let metadata = &resolved.document().input;
        let start = plan.passes.len();
        let mut overrides = input.passes.iter();
        for (pass, (declaration, document)) in metadata
            .passes
            .iter()
            .zip(resolved.pass_materials())
            .enumerate()
        {
            checkpoint(cancel)?;
            if let Some(document) = document {
                let effect_override = overrides.next();
                let target = match &declaration.route {
                    EffectPassRoute::Render { target, .. } => target.as_deref(),
                    EffectPassRoute::Command { target, .. } => Some(target.as_str()),
                };
                for (index, material) in document.input.passes.iter().enumerate() {
                    push(
                        &mut plan,
                        max_passes,
                        cancel,
                        ImagePass {
                            id: ImagePassId::EffectMaterial {
                                effect,
                                pass,
                                material: index,
                            },
                            kind: ImagePassKind::Material {
                                origin: &document.origin,
                                material,
                                effect_override,
                                instance_patch: None,
                            },
                            target,
                            binds: Some(&declaration.binds),
                        },
                    )?;
                }
            } else if let EffectPassRoute::Command {
                command: EffectCommand::Copy,
                source,
                target,
            } = &declaration.route
            {
                push(
                    &mut plan,
                    max_passes,
                    cancel,
                    ImagePass {
                        id: ImagePassId::EffectCopy { effect, pass },
                        kind: ImagePassKind::Copy { source },
                        target: Some(target),
                        binds: None,
                    },
                )?;
            }
        }
        plan.effect_groups
            .try_reserve(1)
            .map_err(|_| ImagePlanError::Allocation)?;
        plan.effect_groups.push(ImageEffectGroup {
            effect_index: effect,
            pass_range: start..plan.passes.len(),
            fbos: &metadata.fbos,
        });
    }
    checkpoint(cancel)?;
    Ok(plan)
}

fn push<'a>(
    plan: &mut ImagePassPlan<'a>,
    max_passes: usize,
    cancel: &AtomicBool,
    pass: ImagePass<'a>,
) -> Result<(), ImagePlanError> {
    checkpoint(cancel)?;
    if plan.passes.len() >= max_passes {
        return Err(ImagePlanError::LimitExceeded);
    }
    plan.passes
        .try_reserve(1)
        .map_err(|_| ImagePlanError::Allocation)?;
    plan.passes.push(pass);
    Ok(())
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), ImagePlanError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ImagePlanError::Cancelled);
    }
    Ok(())
}
