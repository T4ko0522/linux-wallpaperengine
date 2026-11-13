//! One CPU evaluation of caller-resolved frame inputs. No property or script scheduling.
use super::{
    AssetLayout, HierarchyError, HierarchyLimits, LocalObjectSnapshot, ObjectLayout,
    PreparedPuppet, PuppetError, PuppetLayer, PuppetLayout, PuppetLimits, ResolvedObjectSnapshot,
    SceneHierarchy, TransportError,
};
use crate::input::{AssetDocument, Mdl, ObjectAssetLinks, SceneAssetGraph};
use glam::Vec3;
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
}
/// Resolved dynamic channels, in the Image's authored animation-layer order.
/// The additive flag remains authored and is taken from the scene input.
#[derive(Debug, Clone, Copy)]
pub struct AnimationLayerSnapshot {
    pub animation_id: u32,
    pub rate: f32,
    pub blend: f32,
    pub visible: bool,
}
#[derive(Debug, Clone, Copy)]
pub struct FrameObjectInput<'a> {
    pub local: LocalObjectSnapshot,
    pub layers: &'a [AnimationLayerSnapshot],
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
    puppet_positions: Option<Vec<Vec3>>,
}
impl FrameObjectOutput {
    pub(super) fn from_parts(
        slot: usize,
        id: i32,
        transform: ResolvedObjectSnapshot,
        puppet_positions: Option<Vec<Vec3>>,
    ) -> Self {
        Self {
            slot,
            id,
            transform,
            puppet_positions,
        }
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
        self.puppet_positions.as_deref()
    }
}
#[derive(Debug)]
pub struct EvaluatedFrame {
    key: FrameKey,
    layout_digest: [u8; 32],
    objects: Vec<FrameObjectOutput>,
}
impl EvaluatedFrame {
    pub(super) fn from_parts(
        key: FrameKey,
        layout_digest: [u8; 32],
        objects: Vec<FrameObjectOutput>,
    ) -> Self {
        Self {
            key,
            layout_digest,
            objects,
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
}
/// Compiled topology, with borrowed or shared ownership of immutable puppet inputs.
/// Results are returned only when the whole frame succeeds. This type neither
/// publishes results nor enforces frame ordering; the future adapter owns that.
pub struct SceneFrameEvaluator<'a> {
    assets: AssetLayout,
    hierarchy: SceneHierarchy,
    puppet_slots: Vec<Option<usize>>,
    puppets: Vec<PreparedPuppet<'a>>,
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
                    let name = asset.origin.name.as_bytes();
                    Some(if let Some(&entry) = cache.get(name) {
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
                parent: object.common.parent,
                layer_additive: additive,
                puppet: puppet.map(|(_, descriptor)| descriptor),
            });
        }
        checkpoint(cancel)?;
        Ok(Self {
            assets: AssetLayout::new(identity, layout, cancel)
                .map_err(FrameEvaluationError::Transport)?,
            hierarchy,
            puppet_slots,
            puppets,
        })
    }
    pub fn assets(&self) -> &AssetLayout {
        &self.assets
    }
    pub(super) fn puppet_source(&self, slot: usize) -> Option<&Mdl> {
        self.puppet_slots
            .get(slot)
            .copied()
            .flatten()
            .map(|index| self.puppets[index].source_model())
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
            locals.push(object.local);
        }
        let transforms = self
            .hierarchy
            .evaluate(&locals, cancel)
            .map_err(FrameEvaluationError::Hierarchy)?;
        let mut objects = reserved(layout.len())?;
        for (slot, (((layout, puppet), input), transform)) in layout
            .iter()
            .zip(&self.puppet_slots)
            .zip(snapshot.objects)
            .zip(transforms)
            .enumerate()
        {
            checkpoint(cancel)?;
            let puppet_positions = if let Some(index) = *puppet {
                let mut layers = reserved(input.layers.len())?;
                for (value, &additive) in input.layers.iter().zip(layout.layer_additive()) {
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
                        .evaluate(&layers, snapshot.time, cancel)
                        .map_err(|cause| FrameEvaluationError::Puppet { slot, cause })?,
                )
            } else {
                None
            };
            objects.push(FrameObjectOutput {
                slot,
                id: layout.id,
                transform,
                puppet_positions,
            });
        }
        checkpoint(cancel)?;
        Ok(EvaluatedFrame::from_parts(
            snapshot.key,
            self.assets.digest(),
            objects,
        ))
    }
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
