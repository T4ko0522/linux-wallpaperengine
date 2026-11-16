use super::{
    Pose, PuppetError, PuppetLimit, apply_additive, apply_blend, bind, bound, checkpoint, reserved,
    sample,
};
use crate::input::{Mdl, MdlIkGroup, MdlIkRule};
use glam::{Mat3, Mat4, Quat, Vec3};
use serde::Deserialize;
use std::{ops::Range, sync::atomic::AtomicBool};

const MAX_PASSES: usize = 10;
const TARGET_DISTANCE_SQUARED: f32 = 0.1;
const POLE_NORMAL_SQUARED: f32 = 0.01;

#[derive(Debug)]
pub(super) struct PreparedIk {
    root: usize,
    fixed_root: bool,
    subgroups: Vec<Range<usize>>,
    rules: Vec<PreparedRule>,
    descendants: Vec<usize>,
}

#[derive(Debug)]
struct PreparedRule {
    chain: [usize; 3],
    lengths: [f32; 2],
    edges: [Vec3; 2],
    basis: [Mat3; 2],
    target: usize,
    pole: Option<(usize, Pose)>,
    rest: Pose,
    reach: f32,
    minimum_distance: f32,
    joint_limits: Option<JointLimits>,
    terminal: Terminal,
}

#[derive(Default, Deserialize)]
struct BoneSettings {
    #[serde(default)]
    ikce: bool,
    ikrminl: Option<f32>,
    ikrmaxl: Option<f32>,
    #[serde(default)]
    ikfe: bool,
    #[serde(default)]
    ikr: bool,
    #[serde(default)]
    ikrd: f32,
}

#[derive(Debug)]
struct Terminal {
    copy_parent: bool,
    rotate_distance: Option<f32>,
}

#[derive(Debug, Clone, Copy)]
struct JointLimits {
    min: f32,
    max: f32,
}

impl JointLimits {
    fn apply(self, direction: Vec3, incoming: Vec3) -> Vec3 {
        let xy = Vec3::new(direction.x, direction.y, 0.0);
        let xy_length = xy.length();
        let Some(incoming) = incoming.try_normalize() else {
            return direction;
        };
        if xy_length == 0.0 || !xy_length.is_finite() {
            return direction;
        }
        let basis = Quat::from_rotation_arc(Vec3::X, incoming);
        let local = basis.conjugate() * (xy / xy_length);
        let angle = local.y.atan2(local.x);
        let mut correction = 0.0;
        if angle < self.min {
            correction = self.min - angle;
        }
        if angle > self.max {
            let upper = self.max - angle;
            if correction == 0.0 || upper.abs() < correction.abs() {
                correction = upper;
            }
        }
        if correction == 0.0 {
            return direction;
        }
        let adjusted = basis * (Quat::from_rotation_z(correction) * local) * xy_length;
        Vec3::new(adjusted.x, adjusted.y, direction.z)
    }
}

impl PreparedIk {
    pub(super) fn compile_groups(
        model: &Mdl,
        cancel: &AtomicBool,
    ) -> Result<Vec<Self>, PuppetError> {
        if model.ik_groups.is_empty() {
            return Ok(Vec::new());
        }
        let mut groups = reserved(model.ik_groups.len().min(model.bones.len()))?;
        let mut selected = reserved(model.bones.len())?;
        selected.resize(model.bones.len(), None);
        // The MDL loader stores one group index per root, overwriting it in file order.
        for group in &model.ik_groups {
            checkpoint(cancel)?;
            let Some(slot) = selected.get_mut(group.root_bone as usize) else {
                return Ok(Vec::new());
            };
            *slot = Some(group);
        }
        let mut owners = reserved(model.bones.len())?;
        owners.resize(model.bones.len(), None);
        // The slots follow the bone order used by the native solver.
        for group in selected.into_iter().flatten() {
            checkpoint(cancel)?;
            let Some(ik) = Self::compile_group(model, group, cancel)? else {
                return Ok(Vec::new());
            };
            if ik.bones().any(|bone| owners[bone].is_some()) {
                return Ok(Vec::new());
            }
            for bone in ik.bones() {
                owners[bone] = Some(ik.root());
            }
            groups.push(ik);
        }
        for group in &mut groups {
            if !group.prepare_descendants(model, &owners, cancel)? {
                return Ok(Vec::new());
            }
        }
        Ok(groups)
    }

    fn root(&self) -> usize {
        self.root
    }

    fn bones(&self) -> impl Iterator<Item = usize> + '_ {
        std::iter::once(self.root()).chain(
            self.rules
                .iter()
                .flat_map(|rule| rule.chain.iter().copied()),
        )
    }

    fn compile_group(
        model: &Mdl,
        group: &MdlIkGroup,
        cancel: &AtomicBool,
    ) -> Result<Option<Self>, PuppetError> {
        let root = group.root_bone as usize;
        let Some(root_bone) = model.bones.get(root) else {
            return Ok(None);
        };
        if group.subgroups.is_empty() {
            return Ok(None);
        }
        let mut subgroups = reserved(group.subgroups.len())?;
        let mut rules = Vec::new();
        for subgroup in &group.subgroups {
            checkpoint(cancel)?;
            let start = rules.len();
            if subgroup.rules.is_empty() || (subgroup.bone as usize) < root {
                return Ok(None);
            }
            for input in &subgroup.rules {
                checkpoint(cancel)?;
                let Some(rule) = PreparedRule::compile(model, group, subgroup.bone, input) else {
                    return Ok(None);
                };
                rules.try_reserve(1).map_err(|_| PuppetError::Allocation)?;
                rules.push(rule);
            }
            subgroups.push(start..rules.len());
        }
        Ok(Some(Self {
            root,
            fixed_root: root_bone.parent >= 0,
            subgroups,
            rules,
            descendants: Vec::new(),
        }))
    }

    fn prepare_descendants(
        &mut self,
        model: &Mdl,
        owners: &[Option<usize>],
        cancel: &AtomicBool,
    ) -> Result<bool, PuppetError> {
        let mut affected = reserved(model.bones.len())?;
        for (index, bone) in model.bones.iter().enumerate() {
            checkpoint(cancel)?;
            let on_chain = owners[index] == Some(self.root);
            let follows_chain = bone.parent >= 0 && affected[bone.parent as usize];
            if follows_chain && !on_chain {
                if bone.flags & 2 != 0 && !owners[index].is_some_and(|root| root > self.root) {
                    return Ok(false);
                }
                self.descendants
                    .try_reserve(1)
                    .map_err(|_| PuppetError::Allocation)?;
                self.descendants.push(index);
            }
            affected.push(on_chain || follows_chain);
        }
        Ok(true)
    }

    pub(super) fn check_work(
        groups: &[Self],
        sample_count: usize,
        bone_count: usize,
        work: usize,
        max_work: usize,
    ) -> Result<(), PuppetError> {
        if groups.is_empty() {
            return Ok(());
        }
        let total = || {
            let rule_work = sample_count.checked_mul(4)?.checked_add(MAX_PASSES * 4)?;
            groups
                .iter()
                .try_fold(work.checked_add(bone_count)?, |work, group| {
                    let copy_work = if group.rules.len() > 1 { bone_count } else { 0 };
                    work.checked_add(rule_work.checked_mul(group.rules.len())?)?
                        .checked_add(copy_work)?
                        .checked_add(group.descendants.len())
                })
        };
        bound(
            total().ok_or(PuppetError::Limit(PuppetLimit::FrameWork))?,
            max_work,
            PuppetLimit::FrameWork,
        )
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.descendants.capacity() * size_of::<usize>()
            + self.rules.capacity() * size_of::<PreparedRule>()
            + self.subgroups.capacity() * size_of::<Range<usize>>()
    }

    pub(super) fn scratch_bytes(&self, bone_count: usize) -> usize {
        if self.rules.len() == 1 {
            0
        } else {
            self.rules.len() * size_of::<RuleState>() + bone_count * size_of::<Vec3>()
        }
    }

    pub(super) fn apply(
        &self,
        model: &Mdl,
        samples: &[(usize, f32, f32, bool)],
        poses: &[Pose],
        world: &mut [Mat4],
        cancel: &AtomicBool,
    ) -> Result<(), PuppetError> {
        let root = self.root();
        let original_root = self.fixed_root.then(|| world[root].w_axis.truncate());
        if let [rule] = self.rules.as_slice() {
            let mut state = rule.sample(model, samples, world, cancel)?;
            if !self.solve(
                std::slice::from_mut(&mut state),
                original_root,
                None,
                cancel,
            )? {
                return Ok(());
            }
            rule.write_pose(&state, world, true);
        } else {
            let mut states = reserved(self.rules.len())?;
            for rule in &self.rules {
                states.push(rule.sample(model, samples, world, cancel)?);
            }
            let mut positions = reserved(world.len())?;
            positions.extend(world.iter().map(|matrix| matrix.w_axis.truncate()));
            if !self.solve(&mut states, original_root, Some(&mut positions), cancel)? {
                return Ok(());
            }
            for range in &self.subgroups {
                let rules = &self.rules[range.clone()];
                let states = &states[range.clone()];
                let mut correction = Quat::IDENTITY;
                let weight = 1.0 / rules.len() as f32;
                for (rule, state) in rules.iter().zip(states) {
                    checkpoint(cancel)?;
                    rule.write_pose(state, world, rules.len() == 1);
                    if rules.len() > 1 {
                        let outgoing = (state.points[1] - state.points[0]).normalize();
                        let rotation = Quat::from_rotation_arc(rule.edges[0], outgoing);
                        correction = super::slerp(correction, rotation, weight);
                    }
                }
                if rules.len() > 1 {
                    let root = rules[0].chain[0];
                    world[root] = Mat4::from_mat3(rules[0].basis[0] * Mat3::from_quat(correction));
                    world[root].w_axis = positions[root].extend(1.0);
                }
            }
        }
        for &bone in &self.descendants {
            checkpoint(cancel)?;
            let parent = model.bones[bone].parent as usize;
            world[bone] = world[parent] * poses[bone].local_matrix();
        }
        Ok(())
    }
}

impl PreparedRule {
    fn compile(
        model: &Mdl,
        group: &MdlIkGroup,
        subgroup_root: u32,
        rule: &MdlIkRule,
    ) -> Option<Self> {
        let &[root, middle, tip] = rule.chain.as_slice() else {
            return None;
        };
        if subgroup_root != root
            || rule.reference_key != tip
            || rule.flags != 1
            || !rule.minimum_distance.is_finite()
            || !rule.reach.is_finite()
            || rule.reach <= 0.0
        {
            return None;
        }
        let chain = [root as usize, middle as usize, tip as usize];
        let [a, b, c] = chain;
        let [root_bone, middle_bone, tip_bone] = [
            model.bones.get(a)?,
            model.bones.get(b)?,
            model.bones.get(c)?,
        ];
        if middle_bone.parent != root as i32
            || tip_bone.parent != middle as i32
            || [root_bone, middle_bone, tip_bone]
                .iter()
                .any(|bone| bone.flags & 2 == 0)
        {
            return None;
        }
        let find_element = |kind| {
            model
                .auxiliary_elements
                .iter()
                .rposition(|input| input.reference_key == tip && input.kind == kind)
        };
        let target = find_element(0)?;
        let pole = find_element(1);
        if !group.auxiliary_indices.contains(&(target as u32)) {
            return None;
        }
        let settings = |bone: &crate::input::MdlBone| -> Option<BoneSettings> {
            let offset = model.source().offset();
            let start = usize::try_from(bone.metadata.start.checked_sub(offset)?).ok()?;
            let end = usize::try_from(bone.metadata.end.checked_sub(offset)?).ok()?;
            let metadata = model.source().bytes().get(start..end)?;
            if metadata.is_empty() {
                Some(BoneSettings::default())
            } else {
                serde_json::from_slice(metadata).ok()
            }
        };
        let tip_settings = settings(tip_bone)?;
        let middle_settings = settings(middle_bone)?;
        // Only the middle bone is constrained during the two passes.
        let joint_limits = if middle_settings.ikce {
            let min = middle_settings.ikrminl.filter(|value| value.is_finite())?;
            let max = middle_settings.ikrmaxl.filter(|value| value.is_finite())?;
            Some(JointLimits { min, max })
        } else {
            None
        };
        let direction = |from, to| -> Option<Vec3> {
            let entries: &Vec<crate::input::MdlBoneDirection> = model.bone_directions.get(from)?;
            let entry = entries.iter().find(|entry| entry.target_bone == to)?;
            Vec3::from_array(entry.direction).try_normalize()
        };
        let basis = |bone: &crate::input::MdlBone| {
            let m = Mat4::from_cols_array(&bone.inverse_bind_world).inverse();
            m.is_finite().then(|| Mat3::from_mat4(m))
        };
        let rest = |index: usize| {
            let mut pose = bind(Mat4::from_cols_array(
                &model.auxiliary_elements[index].bind_local,
            ))?;
            pose.scale = Vec3::ONE;
            Some(pose)
        };
        let lengths = [*model.bone_lengths.get(b)?, *model.bone_lengths.get(c)?];
        if lengths
            .iter()
            .any(|&length| !length.is_finite() || length <= 0.0)
        {
            return None;
        }
        Some(Self {
            chain,
            lengths,
            edges: [direction(a, middle)?, direction(b, tip)?],
            basis: [basis(root_bone)?, basis(middle_bone)?],
            target,
            pole: match pole {
                Some(index) => Some((index, rest(index)?)),
                None => None,
            },
            rest: rest(target)?,
            reach: rule.reach,
            minimum_distance: rule.minimum_distance,
            joint_limits,
            terminal: Terminal {
                copy_parent: tip_settings.ikfe,
                rotate_distance: (tip_settings.ikr
                    && tip_settings.ikrd > 0.0
                    && tip_settings.ikrd.is_finite())
                .then_some(tip_settings.ikrd),
            },
        })
    }

    fn sample(
        &self,
        model: &Mdl,
        samples: &[(usize, f32, f32, bool)],
        world: &[Mat4],
        cancel: &AtomicBool,
    ) -> Result<RuleState, PuppetError> {
        let mut target = self.rest;
        let mut pole = self.pole.map(|(_, rest)| rest);
        for &(clip, position, blend, additive) in samples {
            checkpoint(cancel)?;
            let pole_sample = pole
                .as_mut()
                .zip(self.pole)
                .map(|(pose, (index, rest))| (pose, index, rest));
            for (pose, element, rest) in
                std::iter::once((&mut target, self.target, self.rest)).chain(pole_sample)
            {
                let track = &model.clips[clip].auxiliary_tracks[element].frames;
                let invalid = || PuppetError::InvalidAuxiliaryFrame {
                    clip,
                    element,
                    frame: position as usize,
                };
                let mut sampled = sample(track, position).ok_or_else(invalid)?;
                sampled.scale = Vec3::ONE;
                *pose = if additive {
                    apply_additive(*pose, sampled, rest, blend)
                } else {
                    apply_blend(*pose, sampled, blend)
                }
                .ok_or_else(invalid)?;
            }
        }
        Ok(RuleState {
            points: self.chain.map(|index| world[index].w_axis.truncate()),
            target,
            pole: pole.map(|pose| pose.position),
        })
    }

    fn write_pose(&self, state: &RuleState, world: &mut [Mat4], write_root: bool) {
        let [root, middle, tip] = self.chain;
        let points = state.points;
        let target = state.target;
        let first = usize::from(!write_root);
        for (index, bone) in [root, middle].into_iter().enumerate().skip(first) {
            let direction = (points[index + 1] - points[index]).normalize();
            let correction = Quat::from_rotation_arc(self.edges[index], direction);
            world[bone] = Mat4::from_mat3(self.basis[index] * Mat3::from_quat(correction));
        }
        let basis = if self.terminal.copy_parent {
            Mat3::from_mat4(world[middle])
        } else {
            let delta = target.position - points[2];
            let basis = Mat3::from_quat(target.rotation);
            let basis = Mat3::from_cols(
                normalize_terminal_axis(basis.x_axis),
                normalize_terminal_axis(basis.y_axis),
                normalize_terminal_axis(basis.z_axis),
            );
            match self.terminal.rotate_distance {
                Some(distance) if delta.length_squared() > 1.0 => {
                    let aim = Quat::from_rotation_arc(Vec3::X, delta.normalize());
                    Mat3::from_quat(super::slerp(
                        super::quat_cast(basis),
                        aim,
                        ((delta.length() - 1.0) / distance).min(1.0),
                    ))
                }
                _ => basis,
            }
        };
        world[tip] = Mat4::from_mat3(basis);
        for (bone, point) in self.chain.into_iter().zip(points).skip(first) {
            world[bone].w_axis = point.extend(1.0);
        }
    }
}

struct RuleState {
    points: [Vec3; 3],
    target: Pose,
    pole: Option<Vec3>,
}

impl RuleState {
    fn read_positions(&mut self, rule: &PreparedRule, shared: Option<&[Vec3]>) {
        if let Some(shared) = shared {
            self.points = rule.chain.map(|bone| shared[bone]);
        }
    }

    fn write_positions(&self, rule: &PreparedRule, shared: Option<&mut [Vec3]>) {
        if let Some(shared) = shared {
            for (bone, point) in rule.chain.into_iter().zip(self.points) {
                shared[bone] = point;
            }
        }
    }

    fn destination(&self, minimum_distance: f32) -> Option<(Vec3, f32)> {
        let offset = self.target.position - self.points[0];
        let distance = offset.length();
        let mut destination = self.target.position;
        if distance < minimum_distance {
            destination += offset.try_normalize()? * (minimum_distance - distance);
        }
        Some((destination, distance.max(minimum_distance)))
    }
}

impl PreparedIk {
    fn solve(
        &self,
        states: &mut [RuleState],
        original_root: Option<Vec3>,
        mut shared: Option<&mut [Vec3]>,
        cancel: &AtomicBool,
    ) -> Result<bool, PuppetError> {
        for _ in 0..MAX_PASSES {
            checkpoint(cancel)?;
            for range in self.subgroups.iter().rev() {
                let rules = &self.rules[range.clone()];
                let states = &mut states[range.clone()];
                let mut sum = Vec3::ZERO;
                for (rule, state) in rules.iter().zip(states.iter_mut()).rev() {
                    checkpoint(cancel)?;
                    state.read_positions(rule, shared.as_deref());
                    let Some((destination, distance)) = state.destination(rule.minimum_distance)
                    else {
                        return Ok(false);
                    };
                    let valid = if distance >= rule.reach {
                        extend_to_target(&mut state.points, &rule.lengths, destination)
                    } else {
                        backward(
                            &mut state.points,
                            &rule.lengths,
                            destination,
                            rule.reach,
                            state.pole,
                            rule.joint_limits,
                        )
                    };
                    if !valid {
                        return Ok(false);
                    }
                    sum += state.points[0];
                    state.write_positions(rule, shared.as_deref_mut());
                }
                if let Some(positions) = shared.as_deref_mut() {
                    positions[rules[0].chain[0]] = sum / rules.len() as f32;
                }
            }
            let mut converged = true;
            for (rule, state) in self.rules.iter().zip(states.iter_mut()) {
                checkpoint(cancel)?;
                state.read_positions(rule, shared.as_deref());
                let mut root = state.points[0];
                if rule.chain[0] == self.root
                    && let Some(original_root) = original_root
                {
                    root = original_root;
                }
                if !forward(&mut state.points, &rule.lengths, root, rule.joint_limits) {
                    return Ok(false);
                }
                converged &= state.points[2].distance_squared(state.target.position)
                    <= TARGET_DISTANCE_SQUARED;
                state.write_positions(rule, shared.as_deref_mut());
            }
            if converged {
                break;
            }
        }
        for (rule, state) in self.rules.iter().zip(states) {
            state.read_positions(rule, shared.as_deref());
        }
        Ok(true)
    }
}

fn normalize_terminal_axis(axis: Vec3) -> Vec3 {
    // The terminal basis uses one Newton step of the original inverse square root.
    let length_squared = axis.length_squared();
    let estimated = f32::from_bits(0x5f37_5a86 - (length_squared.to_bits() >> 1));
    let inverse_length = (1.5 - (length_squared * 0.5 * estimated) * estimated) * estimated;
    axis * inverse_length
}

fn extend_to_target(points: &mut [Vec3; 3], lengths: &[f32; 2], target: Vec3) -> bool {
    let Some(axis) = (target - points[0]).try_normalize() else {
        return false;
    };
    points[2] = target;
    for (index, length) in lengths.iter().enumerate().rev() {
        points[index] = points[index + 1] - axis * *length;
    }
    points.iter().all(|point| point.is_finite())
}

/// The fixed-root reachable branch. The distance floor moves the destination
/// while the convergence check still measures against the authored target.
#[cfg(test)]
fn solve_reachable(
    points: &mut [Vec3; 3],
    lengths: &[f32; 2],
    reach: f32,
    (destination, target): (Vec3, Vec3),
    pole: Option<Vec3>,
    joint_limits: Option<JointLimits>,
) -> bool {
    let last = points.len() - 1;
    if lengths
        .iter()
        .any(|&length| !length.is_finite() || length <= 0.0)
        || !reach.is_finite()
        || !destination.is_finite()
        || !target.is_finite()
        || points.iter().any(|point| !point.is_finite())
    {
        return false;
    }
    let root = points[0];
    for _ in 0..MAX_PASSES {
        if !backward(points, lengths, destination, reach, pole, joint_limits)
            || !forward(points, lengths, root, joint_limits)
        {
            return false;
        }
        if points[last].distance_squared(target) <= TARGET_DISTANCE_SQUARED {
            break;
        }
    }
    true
}

fn backward(
    points: &mut [Vec3; 3],
    lengths: &[f32; 2],
    destination: Vec3,
    reach: f32,
    pole: Option<Vec3>,
    joint_limits: Option<JointLimits>,
) -> bool {
    let last = points.len() - 1;
    let root = points[0];
    let plane = pole
        .zip((destination - root).try_normalize())
        .map(|(pole, axis)| {
            let direction = (pole - destination).reject_from_normalized(axis);
            let normal = axis.cross(direction);
            let normal =
                (normal.length_squared() > POLE_NORMAL_SQUARED).then(|| normal.normalize());
            (direction, normal)
        });

    points[last] = destination;
    let mut covered = 0.0;
    for (index, &length) in lengths.iter().enumerate().rev() {
        let mut direction = points[index] - points[index + 1];
        if index == 1
            && let Some(limits) = joint_limits
        {
            let Some(outgoing) = (-direction).try_normalize() else {
                return false;
            };
            direction = -limits.apply(outgoing, points[1] - points[0]);
        }
        if let Some((pole, normal)) = plane
            && (index + 1 == last || covered + length < reach * 0.5)
        {
            if let Some(normal) = normal {
                direction = direction.reject_from_normalized(normal);
            }
            let dot = direction.dot(pole);
            if dot < 0.0 {
                direction -= pole * (2.0 * dot);
            }
        }
        let Some(direction) = direction.try_normalize() else {
            return false;
        };
        points[index] = points[index + 1] + direction * length;
        covered += length;
    }

    points.iter().all(|point| point.is_finite())
}

fn forward(
    points: &mut [Vec3; 3],
    lengths: &[f32; 2],
    root: Vec3,
    joint_limits: Option<JointLimits>,
) -> bool {
    points[0] = root;
    for (index, &length) in lengths.iter().enumerate() {
        let Some(mut direction) = (points[index + 1] - points[index]).try_normalize() else {
            return false;
        };
        if index == 1
            && let Some(limits) = joint_limits
        {
            direction = limits.apply(direction, points[1] - points[0]);
        }
        points[index + 1] = points[index] + direction * length;
    }

    points.iter().all(|point| point.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joint_limits_use_the_incoming_bone_as_the_axis() {
        let limits = JointLimits {
            min: -0.1,
            max: 0.1,
        };
        let limited = limits.apply(Vec3::new(-0.8, 0.0, 0.6), Vec3::Y);
        let expected = Vec3::new(-0.8 * 0.1_f32.sin(), 0.8 * 0.1_f32.cos(), 0.6);
        assert!(limited.distance(expected) < 1.0e-6, "{limited:?}");
    }

    #[test]
    fn inverted_limits_choose_the_nearest_boundary() {
        let limits = JointLimits {
            min: 2.0,
            max: -1.0,
        };
        let limited = limits.apply(Vec3::X, Vec3::X);
        assert!(limited.distance(Vec3::new(1.0_f32.cos(), -1.0_f32.sin(), 0.0)) < 1.0e-6);
    }

    #[test]
    fn reachable_solver_keeps_a_joint_with_zero_limits_straight() {
        let target = Vec3::new(6.0, 0.0, 0.0);
        let mut points = [Vec3::ZERO, Vec3::new(3.0, 4.0, 0.0), target];
        assert!(solve_reachable(
            &mut points,
            &[5.0, 5.0],
            10.0,
            (target, target),
            None,
            Some(JointLimits { min: 0.0, max: 0.0 }),
        ));
        assert!(points[0].distance(points[2]) > 9.999);
        assert!((points[2] - points[1]).distance(points[1] - points[0]) < 1.0e-5);
    }

    #[test]
    fn reachable_chain_reflects_the_bend_toward_the_pole() {
        let root = Vec3::ZERO;
        let target = Vec3::new(6.0, 0.0, 0.0);
        let mut points = [root, Vec3::new(3.0, -4.0, 0.0), target];
        assert!(solve_reachable(
            &mut points,
            &[5.0, 5.0],
            10.0,
            (target, target),
            Some(Vec3::new(6.0, 1.0, 0.0)),
            None,
        ));
        assert_eq!(points, [root, Vec3::new(3.0, 4.0, 0.0), target]);
    }

    #[test]
    fn collapsed_chain_keeps_a_finite_pose() {
        let mut points = [Vec3::ZERO; 3];
        assert!(!solve_reachable(
            &mut points,
            &[5.0, 5.0],
            10.0,
            (Vec3::ZERO, Vec3::ZERO),
            None,
            None,
        ));
        assert!(points.iter().all(|point| point.is_finite()));
    }

    #[test]
    fn extended_chain_keeps_the_tip_on_the_target() {
        let mut points = [Vec3::ZERO, Vec3::Y, Vec3::Y * 2.0];
        assert!(extend_to_target(&mut points, &[2.0, 3.0], Vec3::X * 9.0));
        assert_eq!(points, [Vec3::X * 4.0, Vec3::X * 6.0, Vec3::X * 9.0]);
    }
}
