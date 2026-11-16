//! Authored timeline metadata. Evaluation interprets the handles and playback options.
use super::project::invalid;
use super::{ParseError, ReadBudget};
use serde_json::Value;

#[derive(Debug, PartialEq)]
pub struct Timeline<'a> {
    /// Components c0 through c3, retaining the authored key order.
    pub channels: [Option<Vec<TimelineKey>>; 4],
    pub options: TimelineOptions<'a>,
}

#[derive(Debug, PartialEq)]
pub struct TimelineOptions<'a> {
    pub fps: u32,
    pub length: u32,
    pub mode: &'a str,
    pub start_paused: Option<bool>,
    pub wrap_loop: Option<bool>,
    pub name: Option<&'a str>,
    pub events: Vec<TimelineEvent<'a>>,
}

#[derive(Debug, PartialEq)]
pub struct TimelineKey {
    pub frame: u32,
    pub value: f64,
    /// Hold the preceding key's value until this frame.
    pub step: bool,
    pub back: Option<TimelineHandle>,
    pub front: Option<TimelineHandle>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimelineHandle {
    pub enabled: bool,
    pub x: f64,
    pub y: f64,
    pub magic: Option<bool>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TimelineEvent<'a> {
    pub frame: u32,
    pub name: &'a str,
    /// The entire event object passed to SceneScript.
    pub payload: &'a Value,
}

pub(super) fn parse<'a>(
    raw: &'a Value,
    budget: &ReadBudget<'_>,
) -> Result<Timeline<'a>, ParseError> {
    budget.checkpoint(0)?;
    let channels = parse_channels(raw, budget)?;
    let options = &raw["options"];
    let fps = count(&options["fps"])?;
    let length = count(&options["length"])?;
    let mode = string(&options["mode"])?;
    let events = optional(options, "events")
        .map(|events| {
            list(events, budget, |event| {
                Ok(TimelineEvent {
                    frame: count(&event["frame"])?,
                    name: string(&event["name"])?,
                    payload: event,
                })
            })
        })
        .transpose()?
        .unwrap_or_default();
    Ok(Timeline {
        channels,
        options: TimelineOptions {
            fps,
            length,
            mode,
            start_paused: optional(options, "startpaused").map(boolean).transpose()?,
            wrap_loop: optional(options, "wraploop").map(boolean).transpose()?,
            name: optional(options, "name").map(string).transpose()?,
            events,
        },
    })
}

pub(crate) type TimelineChannels = [Option<Vec<TimelineKey>>; 4];

pub(super) fn parse_channels(
    raw: &Value,
    budget: &ReadBudget<'_>,
) -> Result<TimelineChannels, ParseError> {
    let mut channels = [None, None, None, None];
    for (slot, name) in channels.iter_mut().zip(["c0", "c1", "c2", "c3"]) {
        *slot = optional(raw, name)
            .map(|channel| parse_channel(channel, budget))
            .transpose()?;
    }
    Ok(channels)
}

pub(super) fn parse_channel(
    channel: &Value,
    budget: &ReadBudget<'_>,
) -> Result<Vec<TimelineKey>, ParseError> {
    list(channel, budget, |key| parse_key(key, count(&key["frame"])?))
}

pub(super) fn parse_key(key: &Value, frame: u32) -> Result<TimelineKey, ParseError> {
    Ok(TimelineKey {
        frame,
        value: number(&key["value"])?,
        step: key.get("step").and_then(Value::as_bool) == Some(true),
        back: optional(key, "back").map(handle).transpose()?,
        front: optional(key, "front").map(handle).transpose()?,
    })
}

fn handle(value: &Value) -> Result<TimelineHandle, ParseError> {
    let fields = value.as_object().ok_or_else(invalid)?;
    let enabled = fields
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let component = |name| fields.get(name).and_then(Value::as_f64).unwrap_or(0.0);
    Ok(TimelineHandle {
        enabled,
        x: component("x"),
        y: component("y"),
        magic: optional(value, "magic").map(boolean).transpose()?,
    })
}

fn list<'a, T>(
    value: &'a Value,
    budget: &ReadBudget<'_>,
    parse: impl Fn(&'a Value) -> Result<T, ParseError>,
) -> Result<Vec<T>, ParseError> {
    value
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|entry| {
            budget.checkpoint(0)?;
            parse(entry)
        })
        .collect()
}

fn optional<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    value.get(name).filter(|value| !value.is_null())
}

fn count(value: &Value) -> Result<u32, ParseError> {
    u32::try_from(value.as_u64().ok_or_else(invalid)?).map_err(|_| invalid())
}

fn number(value: &Value) -> Result<f64, ParseError> {
    value
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or_else(invalid)
}

fn boolean(value: &Value) -> Result<bool, ParseError> {
    value.as_bool().ok_or_else(invalid)
}

fn string(value: &Value) -> Result<&str, ParseError> {
    value.as_str().ok_or_else(invalid)
}
