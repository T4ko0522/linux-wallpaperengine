use crate::input::{AssetDocument, Mdl, MdlClip, MdlFrame, MdlVertex};
use glam::{Mat3, Mat4, Quat, Vec3};
use std::{
    mem::size_of,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const SCALE_EPSILON: f32 = 1.0e-6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PuppetLimits {
    pub max_vertices: usize,
    pub max_indices: usize,
    pub max_bones: usize,
    pub max_clips: usize,
    /// Total keyframes across all clips and tracks, checked during compilation.
    pub max_frames: usize,
    pub max_layers: usize,
    /// One unit per layer, vertex, skin matrix and per sampled bone pose.
    /// An additive layer also samples a reference pose per bone.
    pub max_frame_work: usize,
    /// Limit for returned positions. Bone/layer counts bound scratch space.
    pub max_output_bytes: usize,
}

/// Evaluated layer values in authored order. Time and rate may be negative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PuppetLayer {
    pub animation_id: u32,
    pub rate: f32,
    pub blend: f32,
    pub visible: bool,
    pub additive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PuppetLimit {
    Vertices,
    Indices,
    Bones,
    Clips,
    Frames,
    Layers,
    FrameWork,
    OutputBytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PuppetError {
    Cancelled,
    Allocation,
    Limit(PuppetLimit),
    InvalidMesh,
    InvalidIndex {
        index: usize,
    },
    InvalidVertex {
        vertex: usize,
    },
    InvalidBone {
        bone: usize,
    },
    InvalidClip {
        clip: usize,
    },
    InvalidFrame {
        clip: usize,
        bone: usize,
        frame: usize,
    },
    NonFiniteTime,
    NonFiniteLayer {
        layer: usize,
    },
    NonFiniteFramePosition {
        clip: usize,
    },
    NonFinitePose {
        bone: usize,
    },
    NonFiniteVertex {
        vertex: usize,
    },
}

impl std::fmt::Display for PuppetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "puppet evaluation: {self:?}")
    }
}

impl std::error::Error for PuppetError {}

/// A validated, immutable reference to the original model. Preparation checks
/// the mesh, topologically ordered bones and every keyframe once. Evaluation
/// samples only the frames needed by the active layers.
#[derive(Debug)]
pub struct PreparedPuppet<'a> {
    model: PuppetModelRef<'a>,
    bind_pose: Vec<Pose>,
    clips_by_id: Vec<(u32, usize)>,
    limits: PuppetLimits,
}

#[derive(Debug)]
enum PuppetModelRef<'a> {
    Borrowed(&'a Mdl),
    Shared(Arc<AssetDocument<Mdl>>),
}

impl PuppetModelRef<'_> {
    fn model(&self) -> &Mdl {
        match self {
            Self::Borrowed(model) => model,
            Self::Shared(asset) => &asset.input,
        }
    }
}

impl PreparedPuppet<'static> {
    pub(super) fn compile_shared(
        model: Arc<AssetDocument<Mdl>>,
        limits: PuppetLimits,
        cancel: &AtomicBool,
    ) -> Result<Self, PuppetError> {
        Self::compile_model(PuppetModelRef::Shared(model), limits, cancel)
    }
}

impl<'a> PreparedPuppet<'a> {
    pub(super) fn source_model(&self) -> &Mdl {
        self.model.model()
    }

    pub fn compile(
        model: &'a Mdl,
        limits: PuppetLimits,
        cancel: &AtomicBool,
    ) -> Result<Self, PuppetError> {
        Self::compile_model(PuppetModelRef::Borrowed(model), limits, cancel)
    }

    fn compile_model(
        source: PuppetModelRef<'a>,
        limits: PuppetLimits,
        cancel: &AtomicBool,
    ) -> Result<Self, PuppetError> {
        checkpoint(cancel)?;
        let model = source.model();
        let vertices = model.vertices.len();
        let bones = model.bones.len();
        bound(vertices, limits.max_vertices, PuppetLimit::Vertices)?;
        bound(
            model.indices.len(),
            limits.max_indices,
            PuppetLimit::Indices,
        )?;
        bound(bones, limits.max_bones, PuppetLimit::Bones)?;
        bound(model.clips.len(), limits.max_clips, PuppetLimit::Clips)?;
        let output = vertices
            .checked_mul(size_of::<Vec3>())
            .ok_or(PuppetError::Limit(PuppetLimit::OutputBytes))?;
        bound(output, limits.max_output_bytes, PuppetLimit::OutputBytes)?;
        if vertices == 0 || model.indices.is_empty() || model.indices.len() % 3 != 0 {
            return Err(PuppetError::InvalidMesh);
        }
        for (index, &vertex) in model.indices.iter().enumerate() {
            checkpoint(cancel)?;
            if usize::from(vertex) >= vertices {
                return Err(PuppetError::InvalidIndex { index });
            }
        }
        for (vertex, input) in model.vertices.iter().enumerate() {
            checkpoint(cancel)?;
            if !Vec3::from_array(input.position).is_finite()
                || input.uv.iter().any(|value| !value.is_finite())
                || input
                    .weights
                    .iter()
                    .zip(input.bones)
                    .any(|(&weight, bone)| {
                        !weight.is_finite()
                            || weight < 0.0
                            || (bones != 0 && weight > 0.0 && bone as usize >= bones)
                    })
            {
                return Err(PuppetError::InvalidVertex { vertex });
            }
        }

        let mut bind_pose = reserved(bones)?;
        for (bone, input) in model.bones.iter().enumerate() {
            checkpoint(cancel)?;
            let parent = input.parent;
            let local = Mat4::from_cols_array(&input.bind_local);
            let inverse = Mat4::from_cols_array(&input.inverse_bind_world);
            if parent < -1
                || (parent >= 0 && parent as usize >= bone)
                || !local.is_finite()
                || !inverse.is_finite()
            {
                return Err(PuppetError::InvalidBone { bone });
            }
            bind_pose.push(bind(local).ok_or(PuppetError::InvalidBone { bone })?);
        }

        let mut clips_by_id = reserved(model.clips.len())?;
        let mut frames = 0usize;
        for (clip, input) in model.clips.iter().enumerate() {
            checkpoint(cancel)?;
            let length = input.tracks.first().map_or(0, Vec::len);
            if input.tracks.len() != bones
                || length == 0
                || !input.fps.is_finite()
                || input.fps <= 0.0
            {
                return Err(PuppetError::InvalidClip { clip });
            }
            frames = length
                .checked_mul(bones)
                .and_then(|count| frames.checked_add(count))
                .ok_or(PuppetError::Limit(PuppetLimit::Frames))?;
            bound(frames, limits.max_frames, PuppetLimit::Frames)?;
            for (bone, track) in input.tracks.iter().enumerate() {
                checkpoint(cancel)?;
                if track.len() != length {
                    return Err(PuppetError::InvalidClip { clip });
                }
                for (frame, input) in track.iter().enumerate() {
                    checkpoint(cancel)?;
                    if [input.position, input.rotation, input.scale]
                        .iter()
                        .flatten()
                        .any(|value| !value.is_finite())
                    {
                        return Err(PuppetError::InvalidFrame { clip, bone, frame });
                    }
                }
            }
            clips_by_id.push((input.id, clip));
        }
        // Sorting by (ID, authored index) preserves native first-match lookup.
        clips_by_id.sort_unstable();
        checkpoint(cancel)?;
        Ok(Self {
            model: source,
            bind_pose,
            clips_by_id,
            limits,
        })
    }

    /// Return the flat mesh's centered, y-up positions. All caller values and
    /// derived positions must be finite, including values for inactive layers.
    pub fn evaluate(
        &self,
        layers: &[PuppetLayer],
        time: f32,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec3>, PuppetError> {
        checkpoint(cancel)?;
        if !time.is_finite() {
            return Err(PuppetError::NonFiniteTime);
        }
        bound(layers.len(), self.limits.max_layers, PuppetLimit::Layers)?;
        let model = self.model.model();
        let vertices = model.vertices.len();
        let bones = model.bones.len();
        let mut work = layers
            .len()
            .checked_add(vertices)
            .ok_or(PuppetError::Limit(PuppetLimit::FrameWork))?;
        bound(work, self.limits.max_frame_work, PuppetLimit::FrameWork)?;
        let mut matched = false;
        let mut samples = reserved(layers.len())?;
        for (index, layer) in layers.iter().enumerate() {
            checkpoint(cancel)?;
            if !layer.rate.is_finite() || !layer.blend.is_finite() {
                return Err(PuppetError::NonFiniteLayer { layer: index });
            }
            if let Some(clip) = self.clip_index(layer.animation_id) {
                matched = true;
                if layer.visible {
                    let position = frame_position(&model.clips[clip], time, layer.rate)
                        .ok_or(PuppetError::NonFiniteFramePosition { clip })?;
                    let bone_samples = if layer.additive {
                        bones.checked_mul(2)
                    } else {
                        Some(bones)
                    };
                    work = bone_samples
                        .and_then(|count| work.checked_add(count))
                        .ok_or(PuppetError::Limit(PuppetLimit::FrameWork))?;
                    bound(work, self.limits.max_frame_work, PuppetLimit::FrameWork)?;
                    samples.push((clip, position, layer.blend.clamp(0.0, 1.0), layer.additive));
                }
            }
        }

        let skin = if !samples.is_empty() {
            check_skin_work(work, bones, self.limits.max_frame_work)?;
            let mut pose = reserved(bones)?;
            pose.extend_from_slice(&self.bind_pose);
            for (clip, position, blend, additive) in samples {
                for (bone, (pose, track)) in
                    pose.iter_mut().zip(&model.clips[clip].tracks).enumerate()
                {
                    checkpoint(cancel)?;
                    let sampled =
                        sample(track, position).ok_or(PuppetError::NonFinitePose { bone })?;
                    *pose = if additive {
                        let reference =
                            frame_pose(&track[0]).ok_or(PuppetError::NonFinitePose { bone })?;
                        apply_additive(*pose, sampled, reference, blend)
                    } else {
                        apply_blend(*pose, sampled, blend)
                    }
                    .ok_or(PuppetError::NonFinitePose { bone })?;
                }
            }
            self.skin_matrices(&pose, cancel)?
        } else if !matched && !model.clips.is_empty() {
            let clip = &model.clips[0];
            let work = work
                .checked_add(bones)
                .ok_or(PuppetError::Limit(PuppetLimit::FrameWork))?;
            check_skin_work(work, bones, self.limits.max_frame_work)?;
            let position = frame_position(clip, time, 1.0)
                .ok_or(PuppetError::NonFiniteFramePosition { clip: 0 })?;
            let mut pose = reserved(bones)?;
            for (bone, track) in clip.tracks.iter().enumerate() {
                checkpoint(cancel)?;
                pose.push(sample(track, position).ok_or(PuppetError::NonFinitePose { bone })?);
            }
            self.skin_matrices(&pose, cancel)?
        } else {
            // If the caller matched only hidden layers, use the source mesh.
            Vec::new()
        };

        let mut positions = reserved(vertices)?;
        for (index, vertex) in model.vertices.iter().enumerate() {
            checkpoint(cancel)?;
            let position =
                skin_vertex(vertex, &skin).ok_or(PuppetError::NonFiniteVertex { vertex: index })?;
            positions.push(Vec3::new(position.x, -position.y, 0.0));
        }
        checkpoint(cancel)?;
        Ok(positions)
    }

    fn clip_index(&self, id: u32) -> Option<usize> {
        let index = self
            .clips_by_id
            .partition_point(|(candidate, _)| *candidate < id);
        self.clips_by_id
            .get(index)
            .filter(|(candidate, _)| *candidate == id)
            .map(|(_, clip)| *clip)
    }

    fn skin_matrices(&self, pose: &[Pose], cancel: &AtomicBool) -> Result<Vec<Mat4>, PuppetError> {
        let mut world = reserved(pose.len())?;
        let mut skin = reserved(pose.len())?;
        for (bone, (input, pose)) in self.model.model().bones.iter().zip(pose).enumerate() {
            checkpoint(cancel)?;
            let local =
                Mat4::from_scale_rotation_translation(pose.scale, pose.rotation, pose.position);
            let matrix = if input.parent < 0 {
                local
            } else {
                world[input.parent as usize] * local
            };
            let skin_matrix = matrix * Mat4::from_cols_array(&input.inverse_bind_world);
            if !matrix.is_finite() || !skin_matrix.is_finite() {
                return Err(PuppetError::NonFinitePose { bone });
            }
            world.push(matrix);
            skin.push(skin_matrix);
        }
        Ok(skin)
    }
}

#[derive(Clone, Copy, Debug)]
struct Pose {
    position: Vec3,
    rotation: Quat,
    scale: Vec3,
}

impl Pose {
    fn checked(self) -> Option<Self> {
        (self.position.is_finite() && self.rotation.is_finite() && self.scale.is_finite())
            .then_some(self)
    }
}

fn bind(local: Mat4) -> Option<Pose> {
    let mut rotation = Mat3::from_mat4(local);
    let mut scale = Vec3::new(
        rotation.x_axis.length(),
        rotation.y_axis.length(),
        rotation.z_axis.length(),
    );
    if !scale.is_finite() {
        return None;
    }
    for axis in 0..3 {
        if scale[axis] > SCALE_EPSILON {
            *rotation.col_mut(axis) /= scale[axis];
        }
    }
    let determinant = rotation.determinant();
    if !determinant.is_finite() {
        return None;
    }
    if determinant < 0.0 {
        scale.x = -scale.x;
        rotation.x_axis = -rotation.x_axis;
    }
    Pose {
        position: local.w_axis.truncate(),
        rotation: normalize(quat_cast(rotation))?,
        scale,
    }
    .checked()
}

fn frame_pose(frame: &MdlFrame) -> Option<Pose> {
    let [x, y, z] = frame.rotation;
    let rotation = Quat::from_rotation_z(z) * Quat::from_rotation_y(y) * Quat::from_rotation_x(x);
    Pose {
        position: Vec3::from_array(frame.position),
        rotation: normalize(rotation)?,
        scale: Vec3::from_array(frame.scale),
    }
    .checked()
}

fn frame_position(clip: &MdlClip, time: f32, rate: f32) -> Option<f32> {
    let span = (clip.tracks[0].len() - 1) as f32;
    let position = time * clip.fps * rate;
    if !position.is_finite() {
        return None;
    }
    if span == 0.0 {
        return Some(0.0);
    }
    if clip.looped {
        let wrapped = position % span;
        Some(if wrapped < 0.0 {
            wrapped + span
        } else {
            wrapped
        })
    } else {
        Some(position.clamp(0.0, span))
    }
}

fn sample(track: &[MdlFrame], position: f32) -> Option<Pose> {
    let last = track.len() - 1;
    let frame = (position as usize).min(last);
    let next = frame.saturating_add(1).min(last);
    let blend = if frame == last {
        0.0
    } else {
        position - frame as f32
    };
    apply_blend(frame_pose(&track[frame])?, frame_pose(&track[next])?, blend)
}

fn mix(a: Vec3, b: Vec3, blend: f32) -> Vec3 {
    a * (1.0 - blend) + b * blend
}

fn apply_blend(pose: Pose, sampled: Pose, blend: f32) -> Option<Pose> {
    Pose {
        position: mix(pose.position, sampled.position, blend),
        rotation: normalize(slerp(pose.rotation, sampled.rotation, blend))?,
        scale: mix(pose.scale, sampled.scale, blend),
    }
    .checked()
}

fn apply_additive(pose: Pose, sampled: Pose, reference: Pose, blend: f32) -> Option<Pose> {
    let mut scale = pose.scale;
    for axis in 0..3 {
        if reference.scale[axis].abs() > SCALE_EPSILON {
            let ratio = sampled.scale[axis] / reference.scale[axis];
            if !ratio.is_finite() {
                return None;
            }
            scale[axis] *= (1.0 - blend) + ratio * blend;
        }
    }
    let inverse = reference.rotation.conjugate() / quat_dot(reference.rotation, reference.rotation);
    let delta = normalize(inverse * sampled.rotation)?;
    Pose {
        position: pose.position + (sampled.position - reference.position) * blend,
        rotation: normalize(pose.rotation * slerp(Quat::IDENTITY, delta, blend))?,
        scale,
    }
    .checked()
}

fn quat_dot(left: Quat, right: Quat) -> f32 {
    let [x, y, z, w] = left.to_array();
    let [a, b, c, d] = right.to_array();
    // GLM groups the scalar component with X.
    (w * d + x * a) + (y * b + z * c)
}

fn normalize(rotation: Quat) -> Option<Quat> {
    let length = quat_dot(rotation, rotation).sqrt();
    if !length.is_finite() {
        return None;
    }
    let rotation = if length <= 0.0 {
        Quat::IDENTITY
    } else {
        rotation * length.recip()
    };
    rotation.is_finite().then_some(rotation)
}

fn slerp(left: Quat, mut right: Quat, blend: f32) -> Quat {
    let mut dot = quat_dot(left, right);
    if dot < 0.0 {
        right = -right;
        dot = -dot;
    }
    if dot > 1.0 - f32::EPSILON {
        left * (1.0 - blend) + right * blend
    } else {
        let angle = dot.acos();
        (left * ((1.0 - blend) * angle).sin() + right * (blend * angle).sin()) / angle.sin()
    }
}

// Match GLM's major-component branch and tie ordering for bind rotations.
fn quat_cast(rotation: Mat3) -> Quat {
    let [x, y, z] = rotation.to_cols_array_2d();
    let (a, b, c) = (x[0], y[1], z[2]);
    let candidates = [a + b + c, a - b - c, b - a - c, c - a - b];
    let mut largest = 0;
    for index in 1..candidates.len() {
        if candidates[index] > candidates[largest] {
            largest = index;
        }
    }
    let value = (candidates[largest] + 1.0).sqrt() * 0.5;
    let factor = 0.25 / value;
    let (xy, xz, yz) = (x[1] + y[0], z[0] + x[2], y[2] + z[1]);
    let (wx, wy, wz) = (y[2] - z[1], z[0] - x[2], x[1] - y[0]);
    match largest {
        0 => Quat::from_xyzw(wx * factor, wy * factor, wz * factor, value),
        1 => Quat::from_xyzw(value, xy * factor, xz * factor, wx * factor),
        2 => Quat::from_xyzw(xy * factor, value, yz * factor, wy * factor),
        _ => Quat::from_xyzw(xz * factor, yz * factor, value, wz * factor),
    }
}

fn skin_vertex(vertex: &MdlVertex, skin: &[Mat4]) -> Option<Vec3> {
    let position = Vec3::from_array(vertex.position);
    let mut result = Vec3::ZERO;
    let mut total = 0.0;
    if !skin.is_empty() {
        for (weight, bone) in vertex.weights.into_iter().zip(vertex.bones) {
            if weight > 0.0 {
                result += (skin[bone as usize] * position.extend(1.0)).truncate() * weight;
                total += weight;
            }
        }
    }
    if !total.is_finite() {
        return None;
    }
    let position = if total > 0.0 {
        result / total
    } else {
        position
    };
    position.is_finite().then_some(position)
}

fn check_skin_work(work: usize, bones: usize, max: usize) -> Result<(), PuppetError> {
    let work = work
        .checked_add(bones)
        .ok_or(PuppetError::Limit(PuppetLimit::FrameWork))?;
    bound(work, max, PuppetLimit::FrameWork)
}

fn bound(count: usize, max: usize, limit: PuppetLimit) -> Result<(), PuppetError> {
    if count > max {
        Err(PuppetError::Limit(limit))
    } else {
        Ok(())
    }
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), PuppetError> {
    if cancel.load(Ordering::Relaxed) {
        Err(PuppetError::Cancelled)
    } else {
        Ok(())
    }
}

fn reserved<T>(count: usize) -> Result<Vec<T>, PuppetError> {
    let mut items = Vec::new();
    items
        .try_reserve_exact(count)
        .map_err(|_| PuppetError::Allocation)?;
    Ok(items)
}
