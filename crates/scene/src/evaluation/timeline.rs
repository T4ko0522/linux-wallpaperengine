//! Sampling for self-contained timelines.
use crate::input::{
    ErrorKind, ParseError, ReadBudget, SettingValue, TimelineHandle, TimelineKey, UserSetting,
};
use serde_json::Value;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineError {
    InvalidInput,
    LimitExceeded,
    Allocation,
    Cancelled,
    InvalidTime,
}

impl From<ParseError> for TimelineError {
    fn from(error: ParseError) -> Self {
        match error.kind {
            ErrorKind::Cancelled => Self::Cancelled,
            ErrorKind::LimitExceeded => Self::LimitExceeded,
            ErrorKind::Allocation => Self::Allocation,
            _ => Self::InvalidInput,
        }
    }
}

impl fmt::Display for TimelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "timeline: {self:?}")
    }
}

impl std::error::Error for TimelineError {}

#[derive(Debug)]
struct PreparedKey {
    frame: u32,
    value: f64,
    step: bool,
    back: Option<TimelineHandle>,
    front: Option<TimelineHandle>,
}

#[derive(Debug)]
enum Playback {
    Single,
    Loop,
    Mirror,
}

#[derive(Debug)]
pub struct PreparedTimeline {
    fps: u32,
    last_frame: u32,
    playback: Playback,
    start_paused: bool,
    channels: [PreparedChannel; 4],
}

impl PreparedTimeline {
    /// Returns `None` for settings without a timeline or outside the supported
    /// shape. Keys in each populated channel end at or before the authored length.
    pub fn compile(
        setting: &UserSetting,
        max_keys: usize,
        budget: &ReadBudget<'_>,
    ) -> Result<Option<Self>, TimelineError> {
        Self::compile_with_link(setting, max_keys, budget, None)
    }

    pub(crate) fn compile_with_link(
        setting: &UserSetting,
        max_keys: usize,
        budget: &ReadBudget<'_>,
        linked_start_paused: Option<bool>,
    ) -> Result<Option<Self>, TimelineError> {
        budget.checkpoint(0)?;
        let Some(raw) = setting.timeline_raw() else {
            return Ok(None);
        };
        if setting.reference.is_some() {
            return Ok(None);
        }
        let raw = raw.as_object().ok_or(TimelineError::InvalidInput)?;
        let names = ["c0", "c1", "c2", "c3"];
        if raw.keys().any(|name| {
            name != "options"
                && name != "previewvalue"
                && name != "relative"
                && !names.contains(&name.as_str())
        }) {
            return Ok(None);
        }
        // The native loader uses the member's presence and adds the authored
        // vector to each populated channel before preparing its keys.
        let offsets = if raw.contains_key("relative") {
            let SettingValue::Vec3(base) = setting.value else {
                return Ok(None);
            };
            [Some(base.x), Some(base.y), Some(base.z), None]
        } else {
            [None; 4]
        };
        let options = raw
            .get("options")
            .and_then(Value::as_object)
            .ok_or(TimelineError::InvalidInput)?;
        if options.keys().any(|name| {
            ![
                "fps",
                "length",
                "mode",
                "startpaused",
                "wraploop",
                "name",
                "events",
                "children",
            ]
            .contains(&name.as_str())
                && !(name == "parent" && (linked_start_paused.is_some() || options[name].is_null()))
                && !(name == "smoothing" && options[name].is_null())
        }) {
            return Ok(None);
        }
        if options.get("children").is_some_and(|children| {
            !children.as_array().is_some_and(|children| {
                children.iter().all(|child| {
                    child
                        .get("key")
                        .and_then(Value::as_str)
                        .is_some_and(|key| !key.is_empty())
                })
            })
        }) {
            return Ok(None);
        }
        let playback = match options.get("mode").and_then(Value::as_str) {
            Some("single") => Playback::Single,
            Some("loop") => Playback::Loop,
            Some("mirror") => Playback::Mirror,
            Some(_) => return Ok(None),
            None => return Err(TimelineError::InvalidInput),
        };
        let start_paused = linked_start_paused
            .unwrap_or_else(|| options.get("startpaused").and_then(Value::as_bool) == Some(true));
        let wrap_loop = matches!(playback, Playback::Loop)
            && options.get("wraploop").and_then(Value::as_bool) == Some(true);

        let mut key_count = 0;
        for name in names {
            let Some(keys) = raw.get(name).filter(|value| !value.is_null()) else {
                continue;
            };
            let keys = keys.as_array().ok_or(TimelineError::InvalidInput)?;
            if keys.len() > max_keys - key_count {
                return Err(TimelineError::LimitExceeded);
            }
            key_count += keys.len();
        }

        if key_count == 0 {
            return Ok(None);
        }
        let count = |name| {
            options
                .get(name)
                .and_then(Value::as_u64)
                .and_then(|value| u32::try_from(value).ok())
                .ok_or(TimelineError::InvalidInput)
        };
        let fps = count("fps")?;
        let last_frame = count("length")?;
        if fps == 0
            || ["startpaused", "wraploop"].iter().any(|name| {
                options
                    .get(*name)
                    .is_some_and(|value| !value.is_null() && !value.is_boolean())
            })
            || options
                .get("name")
                .is_some_and(|value| !value.is_null() && !value.is_string())
        {
            return Err(TimelineError::InvalidInput);
        }
        let authored_channels = setting
            .timeline_channels(budget)?
            .ok_or(TimelineError::InvalidInput)?;

        let mut channels = std::array::from_fn(|_| PreparedChannel::default());
        let mut retained_keys = key_count;
        for ((output, keys), offset) in channels.iter_mut().zip(authored_channels).zip(offsets) {
            *output = PreparedChannel::compile(
                keys.as_deref().unwrap_or_default(),
                last_frame,
                wrap_loop,
                offset,
                &mut retained_keys,
                max_keys,
                budget,
            )?;
        }
        Ok(Some(Self {
            fps,
            last_frame,
            playback,
            start_paused,
            channels,
        }))
    }

    /// Samples elapsed seconds from the beginning of the timeline. Empty
    /// channels preserve the caller's value.
    pub fn sample(&self, time: f64) -> Result<[Option<f64>; 4], TimelineError> {
        if !time.is_finite() || time < 0.0 {
            return Err(TimelineError::InvalidTime);
        }
        let fps = f64::from(self.fps);
        let last = f64::from(self.last_frame);
        let duration = last / fps;
        let frame = match self.playback {
            Playback::Single => (time * fps).min(last),
            _ => self.playback_position(time, duration) * fps,
        };
        Ok(self.sample_frame(frame))
    }

    pub(crate) fn sample_frame_clock(&self, time: f32) -> Result<[Option<f64>; 4], TimelineError> {
        if !time.is_finite() || time < 0.0 {
            return Err(TimelineError::InvalidTime);
        }
        let fps = f64::from(self.fps);
        let whole_frame = (f64::from(time) * fps).round();
        // Native event delivery compares elapsed time with each cue rounded
        // to f32. At the same instant, sample that exact frame, including at
        // the end-to-start discontinuity of a non-wrapping loop.
        if (whole_frame / fps) as f32 == time {
            let frame = self.playback_position(whole_frame, f64::from(self.last_frame));
            Ok(self.sample_frame(frame))
        } else {
            self.sample(f64::from(time))
        }
    }

    fn playback_position(&self, elapsed: f64, length: f64) -> f64 {
        if length == 0.0 {
            return 0.0;
        }
        match self.playback {
            Playback::Single => elapsed.min(length),
            Playback::Loop => elapsed.rem_euclid(length),
            Playback::Mirror => {
                let cycle = elapsed.rem_euclid(2.0 * length);
                cycle.min(2.0 * length - cycle)
            }
        }
    }

    fn sample_frame(&self, frame: f64) -> [Option<f64>; 4] {
        std::array::from_fn(|index| self.channels[index].sample(frame))
    }

    pub fn starts_paused(&self) -> bool {
        self.start_paused
    }

    pub fn key_count(&self) -> usize {
        self.channels.iter().map(PreparedChannel::len).sum()
    }

    /// Heap storage retained by the prepared timeline. Inline ownership is
    /// accounted for by the caller.
    pub fn retained_bytes(&self) -> usize {
        self.channels
            .iter()
            .map(PreparedChannel::retained_bytes)
            .sum()
    }

    pub fn values_fit_f32(&self) -> bool {
        self.channels.iter().all(PreparedChannel::values_fit_f32)
    }
}

#[derive(Debug, Default)]
pub(super) struct PreparedChannel(Vec<PreparedKey>);

impl PreparedChannel {
    pub(super) fn compile(
        keys: &[TimelineKey],
        last_frame: u32,
        wrap_loop: bool,
        offset: Option<f32>,
        retained_keys: &mut usize,
        max_keys: usize,
        budget: &ReadBudget<'_>,
    ) -> Result<Self, TimelineError> {
        for (left, right) in keys.iter().zip(keys.iter().skip(1)) {
            budget.checkpoint(0)?;
            if left.frame >= right.frame {
                return Err(TimelineError::InvalidInput);
            }
        }
        let retained = if wrap_loop {
            keys.partition_point(|key| key.frame <= last_frame)
        } else {
            keys.len()
        };
        *retained_keys -= keys.len() - retained;
        let keys = &keys[..retained];
        let append_wrap_key =
            wrap_loop && keys.len() > 1 && keys.last().is_some_and(|key| key.frame < last_frame);
        if append_wrap_key {
            if *retained_keys == max_keys {
                return Err(TimelineError::LimitExceeded);
            }
            *retained_keys += 1;
        }
        let mut output = Vec::new();
        output
            .try_reserve_exact(keys.len() + usize::from(append_wrap_key))
            .map_err(|_| TimelineError::Allocation)?;
        output.extend(keys.iter().map(|key| PreparedKey {
            frame: key.frame,
            value: offset.map_or(key.value, |base| f64::from(key.value as f32 + base)),
            step: key.step,
            back: key.back.filter(|handle| handle.enabled && !key.step),
            front: key.front.filter(|handle| handle.enabled && !key.step),
        }));
        if wrap_loop && output.len() > 1 {
            let first = &output[0];
            let terminal = PreparedKey {
                frame: last_frame,
                value: first.value,
                step: !append_wrap_key && output.last().is_some_and(|key| key.step),
                front: None,
                back: first.front.map(|handle| TimelineHandle {
                    x: -handle.x,
                    y: -handle.y,
                    ..handle
                }),
            };
            if append_wrap_key {
                output.push(terminal);
            } else {
                *output.last_mut().expect("nonempty channel") = terminal;
            }
        }
        Ok(Self(output))
    }

    pub(super) fn sample(&self, frame: f64) -> Option<f64> {
        let lower_frame = frame.floor();
        let lower = sample_channel(&self.0, lower_frame)?;
        let weight = frame - lower_frame;
        if weight == 0.0 {
            return Some(lower);
        }
        let upper = sample_channel(&self.0, lower_frame + 1.0)?;
        Some(lerp(lower, upper, weight))
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.0.capacity() * size_of::<PreparedKey>()
    }

    pub(super) fn values_fit_f32(&self) -> bool {
        self.0.iter().all(|key| {
            let limit = f64::from(f32::MAX);
            key.value.abs() <= limit
                && [key.back, key.front]
                    .into_iter()
                    .flatten()
                    .all(|handle| (key.value + handle.y).abs() <= limit)
        })
    }
}

/// Resolve reciprocal links within one roster of settings.
pub(crate) fn linked_start_paused<'a>(
    mut key: &'a str,
    setting: &'a UserSetting,
    max_settings: usize,
    lookup: impl Fn(&str) -> Option<&'a UserSetting>,
) -> Option<bool> {
    fn options(setting: &UserSetting) -> Option<&Value> {
        setting.timeline_raw()?.get("options")
    }
    let mut child = options(setting)?;
    let mut parent_key = child.get("parent")?;
    for _ in 1..max_settings {
        let parent_name = parent_key["key"]
            .as_str()
            .filter(|name| !name.is_empty() && *name != key)?;
        let parent = options(lookup(parent_name)?)?;
        let reciprocal = parent["children"].as_array().is_some_and(|children| {
            children
                .iter()
                .any(|entry| entry["key"].as_str() == Some(key))
        });
        let matching_clock = ["fps", "length", "mode"]
            .iter()
            .all(|option| parent[*option] == child[*option])
            && parent["wraploop"].as_bool().unwrap_or(false)
                == child["wraploop"].as_bool().unwrap_or(false);
        if !reciprocal || !matching_clock {
            return None;
        }
        let Some(next) = parent.get("parent").filter(|value| !value.is_null()) else {
            return Some(parent["startpaused"].as_bool() == Some(true));
        };
        key = parent_name;
        child = parent;
        parent_key = next;
    }
    None
}

fn sample_channel(keys: &[PreparedKey], frame: f64) -> Option<f64> {
    let first = keys.first()?;
    let upper = keys.partition_point(|key| f64::from(key.frame) <= frame);
    match (upper.checked_sub(1).map(|i| &keys[i]), keys.get(upper)) {
        (Some(left), Some(right)) if !right.step => {
            let fraction = (frame - f64::from(left.frame)) / f64::from(right.frame - left.frame);
            Some(interpolate(left, right, fraction))
        }
        (None, _) => Some(first.value),
        (Some(left), _) => Some(left.value),
    }
}

fn interpolate(left: &PreparedKey, right: &PreparedKey, fraction: f64) -> f64 {
    if fraction <= 0.0 {
        return left.value;
    }
    if fraction >= 1.0 {
        return right.value;
    }
    if left.front.is_some() || right.back.is_some() {
        let x1 = left.front.map_or(0.0, |handle| 0.5 * handle.x);
        let x2 = right.back.map_or(1.0, |handle| 1.0 + 0.5 * handle.x);
        let y1 = left
            .front
            .map_or(left.value, |handle| left.value + handle.y);
        let y2 = right
            .back
            .map_or(right.value, |handle| right.value + handle.y);
        let mut low = 0.0;
        let mut high = 1.0;
        for _ in 0..48 {
            let mid = (low + high) * 0.5;
            if cubic([0.0, x1, x2, 1.0], mid) < fraction {
                low = mid;
            } else {
                high = mid;
            }
        }
        cubic([left.value, y1, y2, right.value], (low + high) * 0.5)
    } else {
        lerp(left.value, right.value, fraction)
    }
}

fn cubic([a, b, c, d]: [f64; 4], t: f64) -> f64 {
    let ab = lerp(a, b, t);
    let bc = lerp(b, c, t);
    let cd = lerp(c, d, t);
    lerp(lerp(ab, bc, t), lerp(bc, cd, t), t)
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    // A finite pair with opposite signs can overflow when taking the difference.
    if a.is_sign_negative() == b.is_sign_negative() {
        a + t * (b - a)
    } else {
        (1.0 - t) * a + t * b
    }
}
