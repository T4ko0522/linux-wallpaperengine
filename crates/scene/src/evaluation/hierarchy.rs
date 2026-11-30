use crate::input::{ObjectKind, SceneInput};
use glam::{DQuat, DVec3, EulerRot, Mat4, Quat, Vec2, Vec3};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HierarchyLimits {
    pub max_nodes: usize,
    /// Maximum number of parent edges from a node to its root.
    pub max_depth: usize,
}

/// Already-resolved values for a slot in authored object order. The caller
/// supplies the Image or Text settings for those kinds and the group settings
/// for other kinds. All coordinates and angles must be finite.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalObjectSnapshot {
    pub origin: Vec3,
    pub scale: Vec3,
    /// Radians. Hierarchy composition uses Z and ignores Text's own rotation.
    pub angles: Vec3,
    pub visible: bool,
}

/// Values for Image/Text consumers and for composing ancestor transforms.
/// Particle render transforms and other per-kind rendering are separate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedObjectSnapshot {
    pub origin: Vec3,
    pub scale: Vec3,
    pub angle: f32,
    /// Local visibility and all ancestor visibilities.
    pub visible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HierarchyError {
    Cancelled,
    Allocation,
    NodeLimit {
        count: usize,
        max: usize,
    },
    MissingParent {
        slot: usize,
        id: i32,
        parent_id: i32,
    },
    AmbiguousParent {
        slot: usize,
        id: i32,
        parent_id: i32,
    },
    SelfParent {
        slot: usize,
        id: i32,
    },
    Cycle {
        slot: usize,
        id: i32,
    },
    DepthLimit {
        slot: usize,
        id: i32,
        max: usize,
    },
    SnapshotLength {
        expected: usize,
        actual: usize,
    },
    NonFiniteLocal {
        slot: usize,
        id: i32,
    },
    NonFiniteResolved {
        slot: usize,
        id: i32,
    },
}

impl std::fmt::Display for HierarchyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "scene hierarchy: {self:?}")
    }
}

impl std::error::Error for HierarchyError {}

#[derive(Debug)]
struct Node {
    id: i32,
    parent: Option<usize>,
    kind: ObjectKind,
}

/// Immutable topology. Slots use authored object order and remain stable
/// when IDs are duplicated without being used as a parent reference.
#[derive(Debug)]
pub struct SceneHierarchy {
    nodes: Vec<Node>,
    parent_first: Vec<usize>,
}

impl SceneHierarchy {
    /// Compile an O(n log n) parent lookup and an iterative evaluation order.
    /// Cancellation is cooperative, including checks around sorting.
    pub fn compile(
        scene: &SceneInput,
        limits: HierarchyLimits,
        cancel: &AtomicBool,
    ) -> Result<Self, HierarchyError> {
        checkpoint(cancel)?;
        let count = scene.objects.len();
        if count > limits.max_nodes {
            return Err(HierarchyError::NodeLimit {
                count,
                max: limits.max_nodes,
            });
        }
        let mut index = reserved(count)?;
        for (slot, object) in scene.objects.iter().enumerate() {
            checkpoint(cancel)?;
            index.push((object.common.id, slot));
        }
        index.sort_unstable();
        checkpoint(cancel)?;

        let mut nodes = reserved(count)?;
        for (slot, object) in scene.objects.iter().enumerate() {
            checkpoint(cancel)?;
            let id = object.common.id;
            let parent = object
                .common
                .parent
                .map(|parent_id| {
                    let first = index.partition_point(|(id, _)| *id < parent_id);
                    let Some(&(_, parent_slot)) =
                        index.get(first).filter(|(id, _)| *id == parent_id)
                    else {
                        return Err(HierarchyError::MissingParent {
                            slot,
                            id,
                            parent_id,
                        });
                    };
                    if index.get(first + 1).is_some_and(|(id, _)| *id == parent_id) {
                        return Err(HierarchyError::AmbiguousParent {
                            slot,
                            id,
                            parent_id,
                        });
                    }
                    if slot == parent_slot {
                        return Err(HierarchyError::SelfParent { slot, id });
                    }
                    Ok(parent_slot)
                })
                .transpose()?;
            nodes.push(Node {
                id,
                parent,
                kind: object.kind(),
            });
        }
        let parent_first = parent_first(&nodes, limits.max_depth, cancel)?;
        checkpoint(cancel)?;
        Ok(Self {
            nodes,
            parent_first,
        })
    }

    /// Evaluate every slot from a complete frame snapshot in O(n) time.
    /// The caller owns property/script evaluation and any frame identity.
    pub fn evaluate(
        &self,
        locals: &[LocalObjectSnapshot],
        cancel: &AtomicBool,
    ) -> Result<Vec<ResolvedObjectSnapshot>, HierarchyError> {
        checkpoint(cancel)?;
        let count = self.nodes.len();
        if locals.len() != count {
            return Err(HierarchyError::SnapshotLength {
                expected: count,
                actual: locals.len(),
            });
        }
        let mut resolved = reserved(count)?;
        for (slot, &local) in locals.iter().enumerate() {
            checkpoint(cancel)?;
            resolved.push(self.local_transform(slot, local)?);
        }
        for &slot in &self.parent_first {
            checkpoint(cancel)?;
            if let Some(parent) = self.parent(slot) {
                resolved[slot] =
                    self.compose_with_parent(slot, resolved[parent], resolved[slot])?;
            }
        }
        checkpoint(cancel)?;
        Ok(resolved)
    }

    /// Compose authored three-dimensional transforms, including parent scale.
    pub fn evaluate_model_transforms(
        &self,
        locals: &[LocalObjectSnapshot],
        cancel: &AtomicBool,
    ) -> Result<Vec<Mat4>, HierarchyError> {
        if locals.len() != self.nodes.len() {
            return Err(HierarchyError::SnapshotLength {
                expected: self.nodes.len(),
                actual: locals.len(),
            });
        }
        let mut transforms = reserved(locals.len())?;
        for (slot, local) in locals.iter().enumerate() {
            checkpoint(cancel)?;
            self.local_transform(slot, *local)?;
            let rotation = if self.nodes[slot].kind == ObjectKind::Text {
                Quat::IDENTITY
            } else {
                Quat::from_euler(
                    EulerRot::ZYX,
                    local.angles.z,
                    local.angles.y,
                    local.angles.x,
                )
            };
            transforms.push(Mat4::from_scale_rotation_translation(
                local.scale,
                rotation,
                local.origin,
            ));
        }
        for &slot in &self.parent_first {
            checkpoint(cancel)?;
            if let Some(parent) = self.parent(slot) {
                transforms[slot] = transforms[parent] * transforms[slot];
            }
            if !transforms[slot].is_finite() {
                return Err(HierarchyError::NonFiniteResolved {
                    slot,
                    id: self.nodes[slot].id,
                });
            }
        }
        Ok(transforms)
    }

    pub(super) fn parent_first(&self) -> &[usize] {
        &self.parent_first
    }

    pub(super) fn parent(&self, slot: usize) -> Option<usize> {
        self.nodes[slot].parent
    }

    pub(super) fn local_transform(
        &self,
        slot: usize,
        local: LocalObjectSnapshot,
    ) -> Result<ResolvedObjectSnapshot, HierarchyError> {
        let node = &self.nodes[slot];
        if !local.origin.is_finite() || !local.scale.is_finite() || !local.angles.is_finite() {
            return Err(HierarchyError::NonFiniteLocal { slot, id: node.id });
        }
        Ok(ResolvedObjectSnapshot {
            origin: local.origin,
            scale: local.scale,
            angle: if node.kind == ObjectKind::Text {
                0.0
            } else {
                local.angles.z
            },
            visible: local.visible,
        })
    }

    pub(super) fn compose_with_parent(
        &self,
        slot: usize,
        parent: ResolvedObjectSnapshot,
        local: ResolvedObjectSnapshot,
    ) -> Result<ResolvedObjectSnapshot, HierarchyError> {
        let state = compose(parent, local);
        if !state.origin.is_finite() || !state.scale.is_finite() || !state.angle.is_finite() {
            return Err(HierarchyError::NonFiniteResolved {
                slot,
                id: self.nodes[slot].id,
            });
        }
        Ok(state)
    }

    /// Compose the world translation and the camera's up and back columns.
    pub(super) fn camera_axes(
        &self,
        slot: usize,
        locals: &[LocalObjectSnapshot],
    ) -> Result<(Vec3, DVec3, DVec3), HierarchyError> {
        let mut origin = DVec3::ZERO;
        let mut up = DVec3::Y;
        let mut back = DVec3::Z;
        let mut current = Some(slot);
        while let Some(index) = current {
            let node = &self.nodes[index];
            let local = locals[index];
            let rotation = if node.kind == ObjectKind::Text {
                DQuat::IDENTITY
            } else {
                let angles = local.angles.as_dvec3();
                DQuat::from_euler(EulerRot::ZYX, angles.z, angles.y, angles.x)
            };
            let scale = local.scale.as_dvec3();
            origin = local.origin.as_dvec3() + rotation * (scale * origin);
            let axis = |axis: DVec3| {
                let axis = rotation * (scale * axis);
                let largest = axis.abs().max_element();
                if largest > 0.0 { axis / largest } else { axis }
            };
            up = axis(up);
            back = axis(back);
            current = node.parent;
        }
        let origin = origin.as_vec3();
        if !origin.is_finite() {
            return Err(HierarchyError::NonFiniteResolved {
                slot,
                id: self.nodes[slot].id,
            });
        }
        Ok((
            origin,
            up.try_normalize().unwrap_or(DVec3::Y),
            back.try_normalize().unwrap_or(DVec3::Z),
        ))
    }
}

#[derive(Clone, Copy)]
enum Visit {
    New,
    Active,
    Done(usize),
}

fn parent_first(
    nodes: &[Node],
    max_depth: usize,
    cancel: &AtomicBool,
) -> Result<Vec<usize>, HierarchyError> {
    let mut states = reserved(nodes.len())?;
    states.resize(nodes.len(), Visit::New);
    let mut order = reserved(nodes.len())?;
    let mut path = reserved(nodes.len())?;
    for slot in 0..nodes.len() {
        checkpoint(cancel)?;
        let mut next = Some(slot);
        while let Some(slot) = next {
            checkpoint(cancel)?;
            match states[slot] {
                Visit::Done(_) => break,
                Visit::Active => {
                    return Err(HierarchyError::Cycle {
                        slot,
                        id: nodes[slot].id,
                    });
                }
                Visit::New => {
                    states[slot] = Visit::Active;
                    path.push(slot);
                    next = nodes[slot].parent;
                }
            }
        }
        while let Some(slot) = path.pop() {
            checkpoint(cancel)?;
            let depth = if let Some(parent) = nodes[slot].parent {
                let Visit::Done(parent_depth) = states[parent] else {
                    unreachable!("acyclic path is processed parent first");
                };
                if parent_depth >= max_depth {
                    return Err(HierarchyError::DepthLimit {
                        slot,
                        id: nodes[slot].id,
                        max: max_depth,
                    });
                }
                parent_depth + 1
            } else {
                0
            };
            states[slot] = Visit::Done(depth);
            order.push(slot);
        }
    }
    Ok(order)
}

fn compose(
    parent: ResolvedObjectSnapshot,
    local: ResolvedObjectSnapshot,
) -> ResolvedObjectSnapshot {
    let offset = local.origin * parent.scale;
    let cos = parent.angle.cos();
    let sin = parent.angle.sin();
    let xy = Vec2::new(
        offset.x * cos - offset.y * sin,
        offset.x * sin + offset.y * cos,
    );
    ResolvedObjectSnapshot {
        origin: parent.origin + xy.extend(offset.z),
        scale: local.scale * parent.scale,
        angle: local.angle + parent.angle,
        visible: local.visible && parent.visible,
    }
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), HierarchyError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(HierarchyError::Cancelled);
    }
    Ok(())
}

fn reserved<T>(count: usize) -> Result<Vec<T>, HierarchyError> {
    let mut items = Vec::new();
    items
        .try_reserve_exact(count)
        .map_err(|_| HierarchyError::Allocation)?;
    Ok(items)
}
