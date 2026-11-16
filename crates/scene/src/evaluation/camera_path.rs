use super::{FrameKey, FrameObjectOutput, TimelineError, timeline::PreparedChannel};
use crate::input::{CameraPath, CameraPathMode, ReadBudget, TimelineKey};
use glam::{DMat3, DQuat, DVec3, Quat, Vec3};
use std::{collections::hash_map::RandomState, hash::BuildHasher, sync::Mutex};

pub(super) struct CameraPaths {
    tracks: Mutex<Vec<CameraPathTrack>>,
    random: RandomState,
}

pub(super) struct CameraPathTrack {
    slot: usize,
    paths: Vec<PreparedPath>,
    remaining: Vec<usize>,
    clock: Option<(u64, f32)>,
    current: Option<usize>,
    elapsed: f64,
    finished: bool,
    reversing: bool,
    draws: u64,
}

struct PreparedPath {
    fps: f64,
    duration: f64,
    mode: CameraPathMode,
    paused: bool,
    center: [PreparedChannel; 3],
    eye: [PreparedChannel; 3],
    up: [PreparedChannel; 3],
    zoom: PreparedChannel,
}

pub(super) struct CameraPose {
    pub origin: Vec3,
    pub up: DVec3,
    pub back: DVec3,
    pub zoom: f32,
}

impl CameraPose {
    pub(super) fn orientation(&self) -> Quat {
        let Some(right) = self.up.cross(self.back).try_normalize() else {
            return Quat::IDENTITY;
        };
        let up = self.back.cross(right).normalize();
        DQuat::from_mat3(&DMat3::from_cols(right, up, self.back))
            .as_quat()
            .normalize()
    }
}

impl CameraPaths {
    pub(super) fn new(tracks: Vec<CameraPathTrack>) -> Self {
        Self {
            tracks: Mutex::new(tracks),
            random: RandomState::new(),
        }
    }

    pub(super) fn sample(
        &self,
        key: FrameKey,
        time: f32,
        objects: &[FrameObjectOutput],
        selected: Option<usize>,
        mut pose: CameraPose,
    ) -> CameraPose {
        let mut tracks = self
            .tracks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for track in tracks.iter_mut() {
            if let Some(path) = track.advance(
                key,
                time,
                objects[track.slot].transform().visible,
                &self.random,
            ) && Some(track.slot) == selected
            {
                pose = track.paths[path].sample(track.elapsed, pose);
            }
        }
        pose
    }

    pub(super) fn retained_bytes(&self) -> usize {
        let tracks = self
            .tracks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tracks.capacity() * size_of::<CameraPathTrack>()
            + tracks
                .iter()
                .map(CameraPathTrack::retained_bytes)
                .sum::<usize>()
    }
}

impl CameraPathTrack {
    pub(super) fn compile(
        slot: usize,
        paths: &[CameraPath],
        remaining_keys: &mut usize,
        budget: &ReadBudget<'_>,
    ) -> Result<Option<Self>, TimelineError> {
        *remaining_keys = remaining_keys
            .checked_sub(paths.len())
            .ok_or(TimelineError::LimitExceeded)?;
        let mut prepared = Vec::new();
        let mut remaining = Vec::new();
        prepared
            .try_reserve_exact(paths.len())
            .map_err(|_| TimelineError::Allocation)?;
        remaining
            .try_reserve_exact(paths.len())
            .map_err(|_| TimelineError::Allocation)?;
        for path in paths {
            budget.checkpoint(0)?;
            match PreparedPath::compile(path, remaining_keys, budget) {
                Ok(path) => prepared.push(path),
                Err(TimelineError::InvalidInput) => {}
                Err(error) => return Err(error),
            }
        }
        Ok((!prepared.is_empty()).then_some(Self {
            slot,
            paths: prepared,
            remaining,
            clock: None,
            current: None,
            elapsed: 0.0,
            finished: false,
            reversing: false,
            draws: 0,
        }))
    }

    fn advance(
        &mut self,
        key: FrameKey,
        time: f32,
        visible: bool,
        random: &RandomState,
    ) -> Option<usize> {
        let new_frame = self.clock.is_none_or(|(frame, _)| frame != key.frame_id);
        let delta = if new_frame {
            let previous = self.clock.replace((key.frame_id, time));
            f64::from(time) - previous.map_or(0.0, |(_, time)| f64::from(time))
        } else {
            0.0
        };
        if !visible {
            return None;
        }
        if self.current.is_none() || (new_frame && self.finished) {
            self.select(random);
        }
        let path = &self.paths[self.current.expect("nonempty camera paths")];
        if !path.paused && new_frame {
            let delta = delta.max(0.0);
            let elapsed = self.elapsed + delta;
            self.elapsed = match path.mode {
                CameraPathMode::Single => {
                    self.finished = elapsed >= path.duration;
                    elapsed.min(path.duration)
                }
                CameraPathMode::Loop => elapsed.rem_euclid(path.duration),
                CameraPathMode::Mirror if self.reversing => {
                    let elapsed = self.elapsed - delta;
                    if elapsed <= 0.0 {
                        self.reversing = false;
                        -(elapsed % path.duration)
                    } else {
                        elapsed
                    }
                }
                CameraPathMode::Mirror if elapsed >= path.duration => {
                    self.reversing = true;
                    path.duration - elapsed % path.duration
                }
                CameraPathMode::Mirror => elapsed,
            };
        }
        self.current
    }

    fn select(&mut self, random: &RandomState) {
        let new_cycle = self.remaining.is_empty();
        if new_cycle {
            self.remaining.extend(0..self.paths.len());
        }
        let count = self.remaining.len();
        let exclude = self.current.filter(|_| new_cycle && count > 1);
        let seed = random.hash_one((self.slot, self.draws));
        self.draws = self.draws.wrapping_add(1);
        let mut selected = (seed % (count - usize::from(exclude.is_some())) as u64) as usize;
        if exclude.is_some_and(|previous| selected >= previous) {
            selected += 1;
        }
        self.current = Some(self.remaining.swap_remove(selected));
        self.elapsed = 0.0;
        self.finished = false;
        self.reversing = false;
    }

    fn retained_bytes(&self) -> usize {
        self.paths.capacity() * size_of::<PreparedPath>()
            + self.remaining.capacity() * size_of::<usize>()
            + self
                .paths
                .iter()
                .map(PreparedPath::retained_bytes)
                .sum::<usize>()
    }
}

impl PreparedPath {
    fn compile(
        path: &CameraPath,
        remaining_keys: &mut usize,
        budget: &ReadBudget<'_>,
    ) -> Result<Self, TimelineError> {
        let vectors = [&path.center, &path.eye, &path.up];
        let mut retained_keys = vectors
            .iter()
            .flat_map(|vector| vector.iter().flatten())
            .map(Vec::len)
            .sum::<usize>()
            + path.zoom.len();
        if retained_keys > *remaining_keys {
            return Err(TimelineError::LimitExceeded);
        }
        let mut compile = |keys: &[TimelineKey]| {
            let output = PreparedChannel::compile(
                keys,
                path.length,
                path.wrap_loop,
                None,
                &mut retained_keys,
                *remaining_keys,
                budget,
            )?;
            if !output.values_fit_f32() {
                return Err(TimelineError::InvalidInput);
            }
            Ok(output)
        };
        let mut compile_vector =
            |channels: &[Option<Vec<TimelineKey>>; 3]| -> Result<_, TimelineError> {
                let [x, y, z] = channels
                    .each_ref()
                    .map(|keys| keys.as_deref().unwrap_or_default());
                Ok([compile(x)?, compile(y)?, compile(z)?])
            };
        let center = compile_vector(&path.center)?;
        let eye = compile_vector(&path.eye)?;
        let up = compile_vector(&path.up)?;
        let zoom = compile(&path.zoom)?;
        *remaining_keys -= retained_keys;
        Ok(Self {
            fps: f64::from(path.fps),
            duration: f64::from(path.length as f32 / path.fps),
            mode: path.mode,
            paused: path.start_paused,
            center,
            eye,
            up,
            zoom,
        })
    }

    fn sample(&self, elapsed: f64, base: CameraPose) -> CameraPose {
        let frame = elapsed * self.fps;
        let vector = |channels: &[PreparedChannel; 3], mut value: DVec3| {
            for (component, channel) in value.as_mut().iter_mut().zip(channels) {
                if let Some(sample) = channel.sample(frame) {
                    *component = sample;
                }
            }
            value
        };
        let base_eye = base.origin.as_dvec3();
        let eye = vector(&self.eye, base_eye);
        let center = vector(&self.center, base_eye - base.back * 5.0);
        let up = vector(&self.up, base.up);
        let back = (eye - center).try_normalize().unwrap_or(base.back);
        let up = up.try_normalize().unwrap_or(base.up);
        let (up, back) = if up.cross(back).length_squared() > f64::EPSILON {
            (up, back)
        } else {
            (base.up, base.back)
        };
        let zoom = self
            .zoom
            .sample(frame)
            .map(|value| value as f32)
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(1.0);
        CameraPose {
            origin: eye.as_vec3(),
            up,
            back,
            zoom,
        }
    }

    fn retained_bytes(&self) -> usize {
        self.center
            .iter()
            .chain(&self.eye)
            .chain(&self.up)
            .chain([&self.zoom])
            .map(PreparedChannel::retained_bytes)
            .sum()
    }
}
