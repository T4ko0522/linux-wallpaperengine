//! One CPU evaluation of frame inputs, including authored transform timelines.
use super::camera_path::{CameraPathTrack, CameraPaths, CameraPose};
use super::puppet::PuppetPositions;
use super::{
    AssetLayout, HierarchyError, HierarchyLimits, LocalObjectSnapshot, ObjectLayout,
    PreparedPuppet, PreparedTimeline, PuppetError, PuppetLayer, PuppetLayout, PuppetLimits,
    ResolvedObjectSnapshot, SceneHierarchy, TimelineError, TransportError,
};
use crate::input::{
    AssetDocument, Mdl, ObjectAssetLinks, ReadBudget, SceneAssetGraph, SettingValue, UserSetting,
};
use glam::{DVec3, Mat4, Quat, Vec3};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneIdentity {
    pub scene_id: u64,
    pub generation: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameKey {
    pub scene: SceneIdentity,
    /// Opaque caller tag, not an ordering or clock policy.
    pub frame_id: u64,
    /// Snapshot revision within this frame. The caller owns advancement.
    pub revision: u64,
}
#[derive(Debug, Clone, Copy)]
pub struct FrameEvaluationLimits {
    pub hierarchy: HierarchyLimits,
    pub puppet: PuppetLimits,
    /// Sum across Image occurrences, including repeated uses of one shared MDL.
    pub max_pose_vertices: usize,
    /// Total authored animation layers across all Image occurrences.
    pub max_layers: usize,
    /// Total raw MDL bytes hashed across the unique puppet assets.
    pub max_mdl_hash_bytes: usize,
    /// Total retained timeline keys and camera path descriptors.
    pub max_timeline_keys: usize,
}
/// Resolved dynamic channels, in the Image's authored animation-layer order.
/// The additive flag remains authored and is taken from the scene input.
#[derive(Debug, Clone, Copy)]
pub struct AnimationLayerSnapshot {
    pub animation_id: u32,
    pub rate: f32,
    pub blend: f32,
    pub visible: bool,
    pub clip_time: Option<f32>,
}
#[derive(Debug, Clone, Copy)]
pub struct FrameObjectInput<'a> {
    pub local: LocalObjectSnapshot,
    pub layers: &'a [AnimationLayerSnapshot],
    pub origin_timeline_time: Option<f32>,
    pub script_wrote_origin: bool,
    pub object_tracks: ObjectTrackInput,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectTrackInput {
    pub scale_time: Option<f32>,
    pub angles_time: Option<f32>,
    pub script_wrote_scale: bool,
    pub script_wrote_angles: bool,
    pub visibility_time: Option<f32>,
    pub script_wrote_visible: bool,
    pub alpha: f32,
    pub alpha_time: Option<f32>,
    pub script_wrote_alpha: bool,
    pub zoom: f32,
    pub zoom_time: Option<f32>,
    pub script_wrote_zoom: bool,
}

impl Default for ObjectTrackInput {
    fn default() -> Self {
        Self {
            scale_time: None,
            angles_time: None,
            script_wrote_scale: false,
            script_wrote_angles: false,
            visibility_time: None,
            script_wrote_visible: false,
            alpha: 1.0,
            alpha_time: None,
            script_wrote_alpha: false,
            zoom: 1.0,
            zoom_time: None,
            script_wrote_zoom: false,
        }
    }
}
#[derive(Debug, Clone, Copy)]
pub struct FrameSnapshot<'a> {
    pub key: FrameKey,
    /// Scene elapsed seconds, finite and nonnegative. Rewinds are allowed.
    pub time: f32,
    pub objects: &'a [FrameObjectInput<'a>],
}
#[derive(Debug)]
pub enum FrameEvaluationError {
    Cancelled,
    Allocation,
    LimitExceeded,
    WrongScene {
        expected: SceneIdentity,
        actual: SceneIdentity,
    },
    InvalidTime,
    ObjectCount {
        expected: usize,
        actual: usize,
    },
    LayerCount {
        slot: usize,
        expected: usize,
        actual: usize,
    },
    NonFiniteLayer {
        slot: usize,
        layer: usize,
    },
    Timeline {
        slot: usize,
        cause: TimelineError,
    },
    Hierarchy(HierarchyError),
    Transport(TransportError),
    Puppet {
        slot: usize,
        cause: PuppetError,
    },
}
impl std::fmt::Display for FrameEvaluationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "scene frame: {self:?}")
    }
}
impl std::error::Error for FrameEvaluationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Timeline { cause, .. } => Some(cause),
            Self::Hierarchy(e) => Some(e),
            Self::Transport(e) => Some(e),
            Self::Puppet { cause, .. } => Some(cause),
            _ => None,
        }
    }
}
#[derive(Debug)]
pub struct FrameObjectOutput {
    slot: usize,
    id: i32,
    transform: ResolvedObjectSnapshot,
    puppet_positions: Option<PuppetPositions>,
    alpha: f32,
    model_transform: Mat4,
}
impl FrameObjectOutput {
    pub(super) fn from_parts(
        slot: usize,
        id: i32,
        transform: ResolvedObjectSnapshot,
        puppet_positions: Option<PuppetPositions>,
        alpha: f32,
    ) -> Self {
        Self {
            slot,
            id,
            transform,
            puppet_positions,
            alpha,
            model_transform: Mat4::IDENTITY,
        }
    }
    pub fn model_transform(&self) -> Mat4 {
        self.model_transform
    }
    pub(super) fn set_model_transform(&mut self, transform: Mat4) {
        self.model_transform = transform;
    }
    pub fn slot(&self) -> usize {
        self.slot
    }
    pub fn id(&self) -> i32 {
        self.id
    }
    pub fn transform(&self) -> &ResolvedObjectSnapshot {
        &self.transform
    }
    pub fn puppet_positions(&self) -> Option<&[Vec3]> {
        self.puppet_positions
            .as_ref()
            .map(PuppetPositions::as_slice)
    }
    pub fn alpha(&self) -> f32 {
        self.alpha
    }
}

/// Changes supplied by the direct renderer in addition to authored tracks.
#[derive(Debug, Clone, Copy, Default)]
pub struct ObjectUpdateSources {
    /// An object with a time-dependent renderer clock or Puppet pose.
    pub external_clock: bool,
    pub property_visibility: bool,
}

enum UpdateParent {
    Fixed(ResolvedObjectSnapshot),
    Evaluated(usize),
}

struct ObjectUpdate {
    slot: usize,
    parent: Option<UpdateParent>,
    time_index: Option<usize>,
    property_transform: ResolvedObjectSnapshot,
    sample_pose: bool,
}

/// Parent-first object updates for a scene whose inputs are fixed apart from
/// the declared visibility properties. Camera and effect outputs are separate.
pub struct ObjectUpdatePlan {
    scene: SceneIdentity,
    layout_digest: [u8; 32],
    objects: Vec<ObjectUpdate>,
    time_updates: Vec<usize>,
}

impl ObjectUpdatePlan {
    /// Read only the inputs needed at this time. Set `visibility_changed` when
    /// a property changes, including when the elapsed time remains the same.
    /// A Puppet with a fixed pose keeps its initial vertices.
    pub fn evaluate<'input>(
        &mut self,
        evaluator: &SceneFrameEvaluator<'_>,
        time: f32,
        visibility_changed: bool,
        mut input_for_slot: impl FnMut(usize) -> FrameObjectInput<'input>,
        cancel: &AtomicBool,
    ) -> Result<Vec<FrameObjectOutput>, FrameEvaluationError> {
        checkpoint(cancel)?;
        let assets = evaluator.assets();
        if self.scene != assets.identity() {
            return Err(FrameEvaluationError::WrongScene {
                expected: self.scene,
                actual: assets.identity(),
            });
        }
        if self.layout_digest != assets.digest() {
            return Err(FrameEvaluationError::Transport(TransportError::WrongLayout));
        }
        if !time.is_finite() || time < 0.0 {
            return Err(FrameEvaluationError::InvalidTime);
        }

        let count = if visibility_changed {
            self.objects.len()
        } else {
            self.time_updates.len()
        };
        let mut outputs: Vec<FrameObjectOutput> = reserved(count)?;
        for index in 0..count {
            checkpoint(cancel)?;
            let update = &self.objects[if visibility_changed {
                index
            } else {
                self.time_updates[index]
            }];
            let slot = update.slot;
            let input = input_for_slot(slot);
            let local = evaluator.sample_local(slot, &input, time)?;
            let hierarchy = &evaluator.hierarchy;
            let mut transform = hierarchy
                .local_transform(slot, local)
                .map_err(FrameEvaluationError::Hierarchy)?;
            if let Some(parent) = &update.parent {
                let parent = match *parent {
                    UpdateParent::Fixed(transform) => transform,
                    UpdateParent::Evaluated(index) => {
                        let parent = &self.objects[index];
                        if visibility_changed {
                            outputs[index].transform
                        } else if let Some(index) = parent.time_index {
                            outputs[index].transform
                        } else {
                            parent.property_transform
                        }
                    }
                };
                transform = hierarchy
                    .compose_with_parent(slot, parent, transform)
                    .map_err(FrameEvaluationError::Hierarchy)?;
            }
            let alpha = evaluator.sample_alpha(slot, input.object_tracks, time)?;
            let layout = &assets.objects()[slot];
            let puppet_positions = if update.sample_pose {
                SceneFrameEvaluator::validate_object_layers(slot, &input, layout, cancel)?;
                evaluator.sample_puppet(slot, &input, time, cancel)?
            } else {
                None
            };
            outputs.push(FrameObjectOutput::from_parts(
                slot,
                layout.id,
                transform,
                puppet_positions,
                alpha,
            ));
        }
        checkpoint(cancel)?;
        if visibility_changed {
            for (object, output) in self.objects.iter_mut().zip(&outputs) {
                object.property_transform = output.transform;
            }
        }
        Ok(outputs)
    }
}

#[derive(Debug)]
pub struct EvaluatedFrame {
    key: FrameKey,
    layout_digest: [u8; 32],
    objects: Vec<FrameObjectOutput>,
    camera_zoom: f32,
    camera_origin: Vec3,
    camera_orientation: Quat,
    camera_selected: bool,
}
impl EvaluatedFrame {
    pub(super) fn from_parts(
        key: FrameKey,
        layout_digest: [u8; 32],
        objects: Vec<FrameObjectOutput>,
        camera_zoom: f32,
        camera_origin: Vec3,
        camera_orientation: Quat,
        camera_selected: bool,
    ) -> Self {
        Self {
            key,
            layout_digest,
            objects,
            camera_zoom,
            camera_origin,
            camera_orientation,
            camera_selected,
        }
    }
    pub(super) fn layout_digest(&self) -> [u8; 32] {
        self.layout_digest
    }
    pub fn key(&self) -> FrameKey {
        self.key
    }
    pub fn objects(&self) -> &[FrameObjectOutput] {
        &self.objects
    }
    pub fn camera_zoom(&self) -> f32 {
        self.camera_zoom
    }
    pub fn camera_origin(&self) -> Vec3 {
        self.camera_origin
    }
    pub fn camera_orientation(&self) -> Quat {
        self.camera_orientation
    }
    pub fn camera_selected(&self) -> bool {
        self.camera_selected
    }
}
struct TransformTimeline {
    timeline: PreparedTimeline,
    authored: Vec3,
}

#[derive(Default)]
struct ObjectTimelines {
    transforms: [Option<Box<TransformTimeline>>; 3],
    visibility: Option<Box<(bool, PreparedTimeline)>>,
    alpha: Option<Box<(f32, PreparedTimeline)>>,
    camera: Option<CameraZoom>,
}

struct CameraZoom {
    authored: f32,
    timeline: Option<Box<PreparedTimeline>>,
}

/// Compiled topology and per-session camera path playback.
/// The caller supplies frames in playback order and reuses the frame tag for
/// revisions, which sample the same path time.
pub struct SceneFrameEvaluator<'a> {
    assets: AssetLayout,
    hierarchy: SceneHierarchy,
    puppet_slots: Vec<Option<usize>>,
    puppets: Vec<PreparedPuppet<'a>>,
    object_timelines: Vec<ObjectTimelines>,
    effect_visibility: BTreeMap<(i32, u32), (bool, PreparedTimeline)>,
    camera_paths: Option<CameraPaths>,
}

impl SceneFrameEvaluator<'static> {
    /// Prepare an evaluator that can outlive the scene graph. Each unique
    /// puppet document is retained by sharing its existing Arc.
    pub fn compile_owned(
        graph: &SceneAssetGraph,
        identity: SceneIdentity,
        limits: FrameEvaluationLimits,
        cancel: &AtomicBool,
    ) -> Result<Self, FrameEvaluationError> {
        Self::compile_graph(graph, identity, limits, cancel, |asset| {
            PreparedPuppet::compile_shared(Arc::clone(asset), limits.puppet, cancel)
        })
    }
}

impl<'a> SceneFrameEvaluator<'a> {
    pub fn compile(
        graph: &'a SceneAssetGraph,
        identity: SceneIdentity,
        limits: FrameEvaluationLimits,
        cancel: &AtomicBool,
    ) -> Result<Self, FrameEvaluationError> {
        Self::compile_graph(graph, identity, limits, cancel, |asset| {
            PreparedPuppet::compile(&asset.input, limits.puppet, cancel)
        })
    }

    fn compile_graph<'g>(
        graph: &'g SceneAssetGraph,
        identity: SceneIdentity,
        limits: FrameEvaluationLimits,
        cancel: &AtomicBool,
        prepare: impl Fn(&'g Arc<AssetDocument<Mdl>>) -> Result<PreparedPuppet<'a>, PuppetError>,
    ) -> Result<Self, FrameEvaluationError> {
        checkpoint(cancel)?;
        let hierarchy = SceneHierarchy::compile(graph.input(), limits.hierarchy, cancel)
            .map_err(FrameEvaluationError::Hierarchy)?;
        let mut layout = reserved(graph.objects().len())?;
        let mut puppet_slots = reserved(graph.objects().len())?;
        let mut puppets = reserved(graph.objects().len())?;
        let mut object_timelines = reserved(graph.objects().len())?;
        let mut effect_visibility = BTreeMap::new();
        let mut camera_paths = Vec::new();
        let mut remaining_keys = limits.max_timeline_keys;
        let timeline_budget = ReadBudget::new(0, cancel);
        let mut cache = BTreeMap::new();
        let mut pose_vertices = 0usize;
        let mut layer_count = 0usize;
        let mut mdl_bytes = 0usize;
        for (slot, (object, links)) in graph
            .input()
            .objects
            .iter()
            .zip(graph.objects())
            .enumerate()
        {
            checkpoint(cancel)?;
            let common = &object.common;
            let (scale, angles, visible) = if let Some(image) = object.image() {
                (&image.scale, Some(&image.angles), &image.visible)
            } else if let Some(text) = object.text() {
                (&text.scale, None, &text.visible)
            } else if let Some(particle) = object.particle() {
                (&particle.scale, Some(&particle.angles), &particle.visible)
            } else {
                (&common.scale, Some(&common.angles), &common.visible)
            };
            let mut tracks = ObjectTimelines::default();
            let alpha = object
                .image()
                .map(|image| &image.alpha)
                .or_else(|| object.text().map(|text| &text.alpha));
            let settings = [
                ("origin", Some(&common.origin)),
                ("scale", Some(scale)),
                ("angles", angles),
                ("visible", Some(visible)),
                ("alpha", alpha),
                ("zoom", object.camera_zoom()),
            ];
            let linked = |key: &str, setting: &UserSetting| {
                super::timeline::linked_start_paused(key, setting, settings.len(), |parent| {
                    settings
                        .iter()
                        .find(|(name, _)| *name == parent)
                        .and_then(|(_, setting)| *setting)
                })
            };
            if let Some(setting) = alpha {
                let authored = match setting.value {
                    SettingValue::Int(value) => Some(value as f32),
                    SettingValue::Float(value) => Some(value),
                    _ => None,
                };
                if let Some(authored) = authored {
                    tracks.alpha = compile_track(
                        setting,
                        1,
                        &mut remaining_keys,
                        &timeline_budget,
                        linked("alpha", setting),
                    )
                    .map_err(|cause| FrameEvaluationError::Timeline { slot, cause })?
                    .map(|timeline| Box::new((authored, timeline)));
                }
            }
            if let Some(setting) = object.camera_zoom() {
                let authored = match setting.value {
                    SettingValue::Int(value) => value as f32,
                    SettingValue::Float(value) => value,
                    _ => 1.0,
                };
                let timeline = compile_track(
                    setting,
                    1,
                    &mut remaining_keys,
                    &timeline_budget,
                    linked("zoom", setting),
                )
                .map_err(|cause| FrameEvaluationError::Timeline { slot, cause })?
                .map(Box::new);
                tracks.camera = Some(CameraZoom { authored, timeline });
                if let Some(document) = links
                    .camera_paths()
                    .filter(|document| !document.input.is_empty())
                    && let Some(path) = CameraPathTrack::compile(
                        slot,
                        &document.input,
                        &mut remaining_keys,
                        &timeline_budget,
                    )
                    .map_err(|cause| FrameEvaluationError::Timeline { slot, cause })?
                {
                    camera_paths
                        .try_reserve(1)
                        .map_err(|_| FrameEvaluationError::Allocation)?;
                    camera_paths.push(path);
                }
            }
            for (track, (key, setting)) in tracks.transforms.iter_mut().zip(settings) {
                if let Some(setting) = setting {
                    *track = compile_transform_track(
                        setting,
                        &mut remaining_keys,
                        &timeline_budget,
                        linked(key, setting),
                    )
                    .map_err(|cause| FrameEvaluationError::Timeline { slot, cause })?;
                }
            }
            if let SettingValue::Bool(authored) = visible.value {
                tracks.visibility = compile_track(
                    visible,
                    1,
                    &mut remaining_keys,
                    &timeline_budget,
                    linked("visible", visible),
                )
                .map_err(|cause| FrameEvaluationError::Timeline { slot, cause })?
                .map(|timeline| Box::new((authored, timeline)));
            }
            object_timelines.push(tracks);
            if let Some(image) = object.image() {
                for (index, effect) in image.effects.iter().enumerate() {
                    checkpoint(cancel)?;
                    let SettingValue::Bool(authored) = effect.visible.value else {
                        continue;
                    };
                    let Some(timeline) = compile_track(
                        &effect.visible,
                        1,
                        &mut remaining_keys,
                        &timeline_budget,
                        None,
                    )
                    .map_err(|cause| FrameEvaluationError::Timeline { slot, cause })?
                    else {
                        continue;
                    };
                    let index =
                        u32::try_from(index).map_err(|_| FrameEvaluationError::LimitExceeded)?;
                    effect_visibility.insert((common.id, index), (authored, timeline));
                }
            }
            let layers = object
                .image()
                .map(|image| image.animation_layers.as_slice())
                .unwrap_or(&[]);
            layer_count = layer_count
                .checked_add(layers.len())
                .ok_or(FrameEvaluationError::LimitExceeded)?;
            if layer_count > limits.max_layers {
                return Err(FrameEvaluationError::LimitExceeded);
            }
            let mut additive = reserved(layers.len())?;
            for layer in layers {
                checkpoint(cancel)?;
                additive.push(layer.additive);
            }
            let puppet = if let ObjectAssetLinks::Image { model, .. } = links {
                if let Some(asset) = model.puppet() {
                    pose_vertices = pose_vertices
                        .checked_add(asset.input.vertices.len())
                        .ok_or(FrameEvaluationError::LimitExceeded)?;
                    if pose_vertices > limits.max_pose_vertices {
                        return Err(FrameEvaluationError::LimitExceeded);
                    }
                    let direct_mesh = object.image().is_some_and(|image| image.direct_mesh);
                    let name = (asset.origin.name.as_bytes(), direct_mesh);
                    Some(if let Some(&entry) = cache.get(&name) {
                        entry
                    } else {
                        let raw = asset.input.source().bytes();
                        mdl_bytes = mdl_bytes
                            .checked_add(raw.len())
                            .filter(|&bytes| bytes <= limits.max_mdl_hash_bytes)
                            .ok_or(FrameEvaluationError::LimitExceeded)?;
                        let mut hash = Sha256::new();
                        for chunk in raw.chunks(64 * 1024) {
                            checkpoint(cancel)?;
                            hash.update(chunk);
                        }
                        checkpoint(cancel)?;
                        let descriptor = PuppetLayout {
                            vertex_count: u32::try_from(asset.input.vertices.len())
                                .map_err(|_| FrameEvaluationError::LimitExceeded)?,
                            mdl_sha256: hash.finalize().into(),
                        };
                        let prepared = prepare(asset)
                            .and_then(|prepared| {
                                prepared.with_model_coordinates(direct_mesh, cancel)
                            })
                            .map_err(|cause| FrameEvaluationError::Puppet { slot, cause })?;
                        let index = puppets.len();
                        puppets.push(prepared);
                        let entry = (index, descriptor);
                        cache.insert(name, entry);
                        entry
                    })
                } else {
                    None
                }
            } else {
                None
            };
            puppet_slots.push(puppet.map(|(index, _)| index));
            layout.push(ObjectLayout {
                id: object.common.id,
                kind: object.kind(),
                direct_mesh: object.image().is_some_and(|image| image.direct_mesh),
                parent: object.common.parent,
                layer_additive: additive,
                puppet: puppet.map(|(_, descriptor)| descriptor),
                clipless_positions: puppet
                    .and_then(|(index, _)| puppets[index].clipless_positions())
                    .cloned(),
            });
        }
        checkpoint(cancel)?;
        Ok(Self {
            assets: AssetLayout::new(identity, layout, cancel)
                .map_err(FrameEvaluationError::Transport)?,
            hierarchy,
            puppet_slots,
            puppets,
            object_timelines,
            effect_visibility,
            camera_paths: (!camera_paths.is_empty()).then(|| CameraPaths::new(camera_paths)),
        })
    }
    pub fn assets(&self) -> &AssetLayout {
        &self.assets
    }

    pub fn has_effect_visibility_timelines(&self) -> bool {
        !self.effect_visibility.is_empty()
    }

    pub(super) fn has_effect_visibility_timeline(&self, image_id: i32, effect_index: u32) -> bool {
        self.effect_visibility
            .contains_key(&(image_id, effect_index))
    }

    /// Sample an effect at its resolved playback time, by its authored slot.
    /// The host suppresses sampling after explicit script writes.
    pub fn sample_effect_visibility(
        &self,
        image_id: i32,
        effect_index: u32,
        elapsed: f32,
        current: bool,
    ) -> Result<Option<bool>, TimelineError> {
        let Some((authored, timeline)) = self.effect_visibility.get(&(image_id, effect_index))
        else {
            return Ok(None);
        };
        if *authored != current {
            return Ok(None);
        }
        Ok(timeline.sample_frame_clock(elapsed)?[0].map(|value| value >= 0.5))
    }
    pub fn puppet_pose_payload_bytes(&self) -> usize {
        self.puppets
            .iter()
            .map(PreparedPuppet::pose_payload_bytes)
            .sum()
    }
    /// Heap payload for compiled timeline keys and the allocated timelines.
    pub fn timeline_payload_bytes(&self) -> usize {
        self.camera_paths
            .as_ref()
            .map_or(0, CameraPaths::retained_bytes)
            + self.object_timelines.capacity() * std::mem::size_of::<ObjectTimelines>()
            + self
                .object_timelines
                .iter()
                .map(|tracks| {
                    let transforms = tracks
                        .transforms
                        .iter()
                        .flatten()
                        .map(|timeline| {
                            std::mem::size_of::<TransformTimeline>()
                                + timeline.timeline.retained_bytes()
                        })
                        .sum::<usize>();
                    transforms
                        + tracks.visibility.as_ref().map_or(0, |timeline| {
                            std::mem::size_of::<(bool, PreparedTimeline)>()
                                + timeline.1.retained_bytes()
                        })
                        + tracks.alpha.as_ref().map_or(0, |timeline| {
                            std::mem::size_of::<(f32, PreparedTimeline)>()
                                + timeline.1.retained_bytes()
                        })
                })
                .sum::<usize>()
            + self
                .effect_visibility
                .values()
                .map(|(_, timeline)| {
                    std::mem::size_of::<((i32, u32), (bool, PreparedTimeline))>()
                        + timeline.retained_bytes()
                })
                .sum::<usize>()
    }
    pub(super) fn puppet_source(&self, slot: usize) -> Option<&Mdl> {
        self.puppet_slots
            .get(slot)
            .copied()
            .flatten()
            .map(|index| self.puppets[index].source_model())
    }

    /// Evaluate the initial frame and index the slots that can change after it.
    pub fn prepare_object_updates(
        &self,
        snapshot: FrameSnapshot<'_>,
        sources: &[ObjectUpdateSources],
        cancel: &AtomicBool,
    ) -> Result<(EvaluatedFrame, ObjectUpdatePlan), FrameEvaluationError> {
        let initial = self.evaluate(snapshot, cancel)?;
        let count = initial.objects().len();
        if sources.len() != count {
            return Err(FrameEvaluationError::ObjectCount {
                expected: count,
                actual: sources.len(),
            });
        }
        let mut plan = ObjectUpdatePlan {
            scene: snapshot.key.scene,
            layout_digest: self.assets.digest(),
            objects: Vec::new(),
            time_updates: Vec::new(),
        };
        let mut transform_updates = reserved(count)?;
        transform_updates.resize(count, None::<(usize, bool, bool)>);
        for &slot in self.hierarchy.parent_first() {
            checkpoint(cancel)?;
            let source = sources[slot];
            let tracks = &self.object_timelines[slot];
            let parent = self.hierarchy.parent(slot);
            let parent_update = parent.and_then(|slot| transform_updates[slot]);
            let time_transform = tracks.transforms.iter().any(Option::is_some)
                || tracks.visibility.is_some()
                || parent_update.is_some_and(|(_, time, _)| time);
            let property_transform = source.property_visibility
                || parent_update.is_some_and(|(_, _, property)| property);
            let time_dependent = time_transform || tracks.alpha.is_some() || source.external_clock;
            if !time_dependent && !property_transform {
                continue;
            }

            let index = plan.objects.len();
            if time_transform || property_transform {
                transform_updates[slot] = Some((index, time_transform, property_transform));
            }
            let parent = parent.map(|slot| match parent_update {
                Some((index, _, _)) => UpdateParent::Evaluated(index),
                None => UpdateParent::Fixed(initial.objects()[slot].transform),
            });
            let time_index = if time_dependent {
                let time_index = plan.time_updates.len();
                plan.time_updates
                    .try_reserve(1)
                    .map_err(|_| FrameEvaluationError::Allocation)?;
                plan.time_updates.push(index);
                Some(time_index)
            } else {
                None
            };
            plan.objects
                .try_reserve(1)
                .map_err(|_| FrameEvaluationError::Allocation)?;
            plan.objects.push(ObjectUpdate {
                slot,
                parent,
                time_index,
                property_transform: initial.objects()[slot].transform,
                sample_pose: source.external_clock && self.puppet_slots[slot].is_some(),
            });
        }
        Ok((initial, plan))
    }

    pub fn evaluate(
        &self,
        snapshot: FrameSnapshot<'_>,
        cancel: &AtomicBool,
    ) -> Result<EvaluatedFrame, FrameEvaluationError> {
        checkpoint(cancel)?;
        let identity = self.assets.identity();
        if snapshot.key.scene != identity {
            return Err(FrameEvaluationError::WrongScene {
                expected: identity,
                actual: snapshot.key.scene,
            });
        }
        if !snapshot.time.is_finite() || snapshot.time < 0.0 {
            return Err(FrameEvaluationError::InvalidTime);
        }
        let layout = self.assets.objects();
        if snapshot.objects.len() != layout.len() {
            return Err(FrameEvaluationError::ObjectCount {
                expected: layout.len(),
                actual: snapshot.objects.len(),
            });
        }
        let mut locals = reserved(layout.len())?;
        for (slot, (object, layout)) in snapshot.objects.iter().zip(layout).enumerate() {
            checkpoint(cancel)?;
            Self::validate_object_layers(slot, object, layout, cancel)?;
            let local = self.sample_local(slot, object, snapshot.time)?;
            locals.push(local);
        }
        let model_transforms = if layout.iter().any(|object| object.direct_mesh) {
            Some(
                self.hierarchy
                    .evaluate_model_transforms(&locals, cancel)
                    .map_err(FrameEvaluationError::Hierarchy)?,
            )
        } else {
            None
        };
        let transforms = self
            .hierarchy
            .evaluate(&locals, cancel)
            .map_err(FrameEvaluationError::Hierarchy)?;
        let mut objects = reserved(layout.len())?;
        let mut camera_zoom = 1.0;
        let mut camera_slot = None;
        for (slot, ((layout, input), transform)) in layout
            .iter()
            .zip(snapshot.objects)
            .zip(transforms)
            .enumerate()
        {
            checkpoint(cancel)?;
            let track_input = input.object_tracks;
            if let Some(camera) = &self.object_timelines[slot].camera
                && transform.visible
            {
                camera_slot = Some(slot);
                let mut zoom = track_input.zoom;
                if let Some(track) = &camera.timeline
                    && !track_input.script_wrote_zoom
                    && zoom == camera.authored
                    && let Some(channels) =
                        sample_track(track, track_input.zoom_time, snapshot.time)
                            .map_err(|cause| FrameEvaluationError::Timeline { slot, cause })?
                    && let Some(value) = channels[0]
                {
                    zoom = value as f32;
                }
                camera_zoom = if zoom.is_finite() && zoom > 0.0 {
                    zoom
                } else {
                    1.0
                };
            }
            let alpha = self.sample_alpha(slot, track_input, snapshot.time)?;
            let puppet_positions = self.sample_puppet(slot, input, snapshot.time, cancel)?;
            objects.push(FrameObjectOutput {
                slot,
                id: layout.id,
                transform,
                puppet_positions,
                alpha,
                model_transform: if layout.direct_mesh {
                    model_transforms
                        .as_ref()
                        .expect("direct model transforms prepared")[slot]
                } else {
                    Mat4::IDENTITY
                },
            });
        }
        let (origin, up, back) = if let Some(slot) = camera_slot {
            self.hierarchy
                .camera_axes(slot, &locals)
                .map_err(FrameEvaluationError::Hierarchy)?
        } else {
            (Vec3::ZERO, DVec3::Y, DVec3::Z)
        };
        checkpoint(cancel)?;
        let mut camera = CameraPose {
            origin,
            up,
            back,
            zoom: camera_zoom,
        };
        if let Some(paths) = &self.camera_paths {
            camera = paths.sample(snapshot.key, snapshot.time, &objects, camera_slot, camera);
        }
        Ok(EvaluatedFrame::from_parts(
            snapshot.key,
            self.assets.digest(),
            objects,
            camera.zoom,
            camera.origin,
            camera.orientation(),
            camera_slot.is_some(),
        ))
    }

    fn validate_object_layers(
        slot: usize,
        object: &FrameObjectInput<'_>,
        layout: &ObjectLayout,
        cancel: &AtomicBool,
    ) -> Result<(), FrameEvaluationError> {
        if object.layers.len() != layout.layer_additive().len() {
            return Err(FrameEvaluationError::LayerCount {
                slot,
                expected: layout.layer_additive().len(),
                actual: object.layers.len(),
            });
        }
        for (layer, value) in object.layers.iter().enumerate() {
            checkpoint(cancel)?;
            if !value.rate.is_finite() || !value.blend.is_finite() {
                return Err(FrameEvaluationError::NonFiniteLayer { slot, layer });
            }
        }
        Ok(())
    }

    fn sample_local(
        &self,
        slot: usize,
        object: &FrameObjectInput<'_>,
        time: f32,
    ) -> Result<LocalObjectSnapshot, FrameEvaluationError> {
        let mut local = object.local;
        let input = object.object_tracks;
        let tracks = &self.object_timelines[slot];
        for ((track, value), (clock, written)) in tracks
            .transforms
            .iter()
            .zip([&mut local.origin, &mut local.scale, &mut local.angles])
            .zip([
                (object.origin_timeline_time, object.script_wrote_origin),
                (input.scale_time, input.script_wrote_scale),
                (input.angles_time, input.script_wrote_angles),
            ])
        {
            let Some(timeline) = track.as_ref().filter(|_| !written) else {
                continue;
            };
            let Some(channels) = sample_track(&timeline.timeline, clock, time)
                .map_err(|cause| FrameEvaluationError::Timeline { slot, cause })?
            else {
                continue;
            };
            for (index, channel) in channels.into_iter().take(3).enumerate() {
                // Native may have applied a write from another script in this frame.
                if let Some(sample) = channel.filter(|_| value[index] == timeline.authored[index]) {
                    value[index] = sample as f32;
                }
            }
        }
        if let Some(track) = &tracks.visibility
            && !input.script_wrote_visible
            && local.visible == track.0
            && let Some(channels) = sample_track(&track.1, input.visibility_time, time)
                .map_err(|cause| FrameEvaluationError::Timeline { slot, cause })?
            && let Some(visible) = channels[0]
        {
            local.visible = visible >= 0.5;
        }
        Ok(local)
    }

    fn sample_alpha(
        &self,
        slot: usize,
        input: ObjectTrackInput,
        time: f32,
    ) -> Result<f32, FrameEvaluationError> {
        let mut alpha = input.alpha;
        if let Some(track) = &self.object_timelines[slot].alpha
            && !input.script_wrote_alpha
            && alpha == track.0
            && let Some(channels) = sample_track(&track.1, input.alpha_time, time)
                .map_err(|cause| FrameEvaluationError::Timeline { slot, cause })?
            && let Some(value) = channels[0]
        {
            alpha = value as f32;
        }
        Ok(alpha)
    }

    fn sample_puppet(
        &self,
        slot: usize,
        input: &FrameObjectInput<'_>,
        time: f32,
        cancel: &AtomicBool,
    ) -> Result<Option<PuppetPositions>, FrameEvaluationError> {
        let puppet_positions = if let Some(index) = self.puppet_slots[slot] {
            let mut layers = reserved(input.layers.len())?;
            for (value, &additive) in input
                .layers
                .iter()
                .zip(self.assets.objects()[slot].layer_additive())
            {
                checkpoint(cancel)?;
                layers.push(PuppetLayer {
                    animation_id: value.animation_id,
                    rate: value.rate,
                    blend: value.blend,
                    visible: value.visible,
                    additive,
                });
            }
            Some(
                self.puppets[index]
                    .evaluate_with_clip_times(
                        &layers,
                        input.layers.iter().map(|layer| layer.clip_time),
                        time,
                        cancel,
                    )
                    .map_err(|cause| FrameEvaluationError::Puppet { slot, cause })?,
            )
        } else {
            None
        };
        Ok(puppet_positions)
    }
}

fn compile_transform_track(
    setting: &UserSetting,
    remaining_keys: &mut usize,
    budget: &ReadBudget<'_>,
    linked: Option<bool>,
) -> Result<Option<Box<TransformTimeline>>, TimelineError> {
    let SettingValue::Vec3(authored) = setting.value else {
        return Ok(None);
    };
    Ok(compile_track(setting, 3, remaining_keys, budget, linked)?
        .map(|timeline| Box::new(TransformTimeline { timeline, authored })))
}

fn compile_track(
    setting: &UserSetting,
    channels: usize,
    remaining_keys: &mut usize,
    budget: &ReadBudget<'_>,
    linked: Option<bool>,
) -> Result<Option<PreparedTimeline>, TimelineError> {
    if !setting.timeline_raw().is_some_and(|raw| {
        ["c0", "c1", "c2", "c3"][channels..]
            .iter()
            .all(|key| raw.get(key).is_none_or(serde_json::Value::is_null))
    }) {
        return Ok(None);
    }
    let timeline =
        match PreparedTimeline::compile_with_link(setting, *remaining_keys, budget, linked) {
            Err(TimelineError::InvalidInput) => return Ok(None),
            result => result?,
        };
    Ok(timeline
        .filter(PreparedTimeline::values_fit_f32)
        .inspect(|timeline| {
            *remaining_keys -= timeline.key_count();
        }))
}

fn sample_track(
    timeline: &PreparedTimeline,
    clock: Option<f32>,
    frame_time: f32,
) -> Result<Option<[Option<f64>; 4]>, TimelineError> {
    clock
        .or_else(|| (!timeline.starts_paused()).then_some(frame_time))
        .map(|time| timeline.sample_frame_clock(time))
        .transpose()
}
fn checkpoint(cancel: &AtomicBool) -> Result<(), FrameEvaluationError> {
    if cancel.load(Ordering::Relaxed) {
        Err(FrameEvaluationError::Cancelled)
    } else {
        Ok(())
    }
}
fn reserved<T>(count: usize) -> Result<Vec<T>, FrameEvaluationError> {
    let mut items = Vec::new();
    items
        .try_reserve_exact(count)
        .map_err(|_| FrameEvaluationError::Allocation)?;
    Ok(items)
}
