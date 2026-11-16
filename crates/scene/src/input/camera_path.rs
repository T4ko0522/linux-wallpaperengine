use super::project::{decode_json, invalid};
use super::timeline::parse_key;
use super::{ErrorKind, InputLimits, ParseError, ReadBudget, TimelineKey};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraPathMode {
    Loop,
    Mirror,
    Single,
}

#[derive(Debug, PartialEq)]
pub struct CameraPath {
    pub fps: f32,
    pub length: u32,
    pub mode: CameraPathMode,
    pub random: bool,
    pub start_paused: bool,
    pub wrap_loop: bool,
    pub center: [Option<Vec<TimelineKey>>; 3],
    pub eye: [Option<Vec<TimelineKey>>; 3],
    pub up: [Option<Vec<TimelineKey>>; 3],
    pub zoom: Vec<TimelineKey>,
    pub fov: Vec<TimelineKey>,
}

pub(super) fn decode_camera_paths(
    bytes: &[u8],
    limits: InputLimits,
    budget: &ReadBudget<'_>,
) -> Result<(Vec<CameraPath>, u64), ParseError> {
    let (root, payload) = decode_json(bytes, limits, budget)?;
    let Some(entries) = root.get("paths").and_then(Value::as_array) else {
        return Ok((Vec::new(), payload));
    };
    let mut paths = Vec::new();
    for entry in entries {
        budget.checkpoint(0)?;
        match parse_path(entry, budget) {
            Ok(path) => paths.push(path),
            Err(error) if error.kind == ErrorKind::InvalidHeader => {}
            Err(error) => return Err(error),
        }
    }
    Ok((paths, payload))
}

fn parse_path(entry: &Value, budget: &ReadBudget<'_>) -> Result<CameraPath, ParseError> {
    let options = entry["options"].as_object().ok_or_else(invalid)?;
    let number = |key| options.get(key).and_then(Value::as_f64).ok_or_else(invalid);
    let fps = number("fps")? as f32;
    let length = number("length")?.trunc();
    let duration = length as f32 / fps;
    if !fps.is_finite()
        || fps <= 0.0
        || !(1.0..=f64::from(i32::MAX)).contains(&length)
        || !duration.is_finite()
        || duration <= 0.0
    {
        return Err(invalid());
    }
    let mode = match options.get("mode").and_then(Value::as_str) {
        Some("mirror") => CameraPathMode::Mirror,
        Some("single") => CameraPathMode::Single,
        _ => CameraPathMode::Loop,
    };
    let enabled = |key| options.get(key).and_then(Value::as_bool) == Some(true);
    let channel = |value| path_channel(value, budget);
    let vector = |name: &str| {
        let mut channels = [None, None, None];
        for (slot, key) in channels.iter_mut().zip(["c0", "c1", "c2"]) {
            *slot = channel(entry.get(name).and_then(|value| value.get(key)))?;
        }
        Ok(channels)
    };
    Ok(CameraPath {
        fps,
        length: length as u32,
        mode,
        random: enabled("random"),
        start_paused: enabled("startpaused"),
        wrap_loop: enabled("wraploop"),
        center: vector("center")?,
        eye: vector("eye")?,
        up: vector("up")?,
        zoom: channel(entry.get("zoom"))?.unwrap_or_default(),
        fov: channel(entry.get("fov"))?.unwrap_or_default(),
    })
}

fn path_channel(
    value: Option<&Value>,
    budget: &ReadBudget<'_>,
) -> Result<Option<Vec<TimelineKey>>, ParseError> {
    let Some(entries) = value.and_then(Value::as_array) else {
        return Ok(None);
    };
    let mut keys: Vec<TimelineKey> = Vec::new();
    for key in entries {
        budget.checkpoint(0)?;
        let Some(frame) = key["frame"].as_f64().map(f64::trunc) else {
            continue;
        };
        if !(0.0..=f64::from(i32::MAX)).contains(&frame) {
            continue;
        }
        let frame = frame as u32;
        if keys.last().is_some_and(|previous| previous.frame >= frame) {
            continue;
        }
        if let Ok(key) = parse_key(key, frame) {
            keys.push(key);
        }
    }
    Ok(Some(keys))
}
