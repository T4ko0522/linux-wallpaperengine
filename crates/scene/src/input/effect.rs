//! Effect metadata with unresolved material and framebuffer references.
use super::project::{invalid, object, optional, parse_json, required, string};
use super::scene_settings::{integer, number};
use super::{InputLimits, ParseError, ReadBudget};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
pub struct EffectMetadata {
    pub name: String,
    pub description: String,
    pub group: String,
    pub preview: String,
    pub dependencies: Vec<String>,
    pub passes: Vec<EffectPass>,
    pub fbos: Vec<EffectFbo>,
}

#[derive(Debug, PartialEq)]
pub struct EffectPass {
    /// Authored material path, resolved by the caller.
    pub material_reference: Option<String>,
    /// Unresolved framebuffer names indexed by signed native texture slots.
    pub binds: BTreeMap<i32, String>,
    pub route: EffectPassRoute,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EffectPassRoute {
    Render {
        source: Option<String>,
        target: Option<String>,
    },
    Command {
        command: EffectCommand,
        source: String,
        target: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectCommand {
    Copy,
    Swap,
}

#[derive(Debug, PartialEq)]
pub struct EffectFbo {
    pub name: String,
    pub format: String,
    pub scale: f32,
    pub unique: bool,
    /// Maximum length of the scaled target's longer side, in pixels.
    pub fit: Option<u32>,
    /// Explicit width and height in pixels, independent of the layer size.
    pub extent: Option<[u32; 2]>,
}

/// Bounded JSON retaining unknown fields and authored command values.
#[derive(Debug)]
pub struct RawEffect(Value);

impl RawEffect {
    pub fn parse(
        bytes: &[u8],
        limits: InputLimits,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Self, ParseError> {
        parse_json(bytes, limits, budget).map(Self)
    }

    pub(super) fn decode_read(
        bytes: &[u8],
        limits: InputLimits,
        budget: &ReadBudget<'_>,
    ) -> Result<(Self, u64), ParseError> {
        let (value, payload) = super::project::decode_json(bytes, limits, budget)?;
        Ok((Self(value), payload))
    }
    pub fn as_json(&self) -> &Value {
        &self.0
    }

    pub fn validate(self, budget: &ReadBudget<'_>) -> Result<EffectMetadata, ParseError> {
        budget.checkpoint(0)?;
        let mut data = object(self.0)?;
        let effect = EffectMetadata {
            name: optional_string(&mut data, "name")?.unwrap_or_default(),
            description: optional_string(&mut data, "description")?.unwrap_or_default(),
            group: optional_string(&mut data, "group")?.unwrap_or_default(),
            preview: optional_string(&mut data, "preview")?.unwrap_or_default(),
            dependencies: array(data.remove("dependencies"), budget, |value, _| {
                string(value)
            })?,
            // Explicit null is present and, like other non-arrays, gives no passes.
            passes: array(
                Some(data.remove("passes").ok_or_else(invalid)?),
                budget,
                parse_pass,
            )?,
            fbos: array(data.remove("fbos"), budget, |value, _| parse_fbo(value))?,
        };
        budget.checkpoint(0)?;
        Ok(effect)
    }
}

fn parse_fbo(value: Value) -> Result<EffectFbo, ParseError> {
    let mut data = object(value)?;
    let extent = optional(&mut data, "width")
        .zip(optional(&mut data, "height"))
        .map(|(width, height)| -> Result<_, ParseError> {
            Ok([parse_pixels(width)?, parse_pixels(height)?])
        })
        .transpose()?;
    Ok(EffectFbo {
        name: string(required(&mut data, "name")?)?,
        format: optional_string(&mut data, "format")?.unwrap_or_else(|| "rgba8888".into()),
        scale: match optional(&mut data, "scale") {
            None => 1.0,
            Some(Value::Bool(value)) => f32::from(u8::from(value)),
            Some(Value::Number(value)) => number(&value)?,
            _ => return Err(invalid()),
        },
        unique: match optional(&mut data, "unique") {
            None => false,
            Some(Value::Bool(value)) => value,
            _ => return Err(invalid()),
        },
        fit: optional(&mut data, "fit").map(parse_pixels).transpose()?,
        extent,
    })
}

fn parse_pixels(value: Value) -> Result<u32, ParseError> {
    let value = value.as_u64().ok_or_else(invalid)?;
    if (1..=i32::MAX as u64).contains(&value) {
        Ok(value as u32)
    } else {
        Err(invalid())
    }
}

fn parse_pass(value: Value, budget: &ReadBudget<'_>) -> Result<EffectPass, ParseError> {
    // All native lookups on a non-object pass fall back to their defaults.
    let mut data = match value {
        Value::Object(data) => data,
        _ => Map::new(),
    };
    let material_reference = optional_string(&mut data, "material")?;
    let binds = parse_binds(data.remove("bind"), budget)?;
    let route = match optional(&mut data, "command") {
        Some(value) => EffectPassRoute::Command {
            command: if value == "copy" {
                EffectCommand::Copy
            } else {
                EffectCommand::Swap
            },
            source: string(required(&mut data, "source")?)?,
            target: string(required(&mut data, "target")?)?,
        },
        None => EffectPassRoute::Render {
            source: optional_string(&mut data, "source")?,
            target: optional_string(&mut data, "target")?,
        },
    };
    Ok(EffectPass {
        material_reference,
        binds,
        route,
    })
}

fn parse_binds(
    value: Option<Value>,
    budget: &ReadBudget<'_>,
) -> Result<BTreeMap<i32, String>, ParseError> {
    let mut binds = BTreeMap::new();
    if let Some(Value::Array(values)) = value {
        for value in values {
            budget.checkpoint(0)?;
            let mut bind = object(value)?;
            let index = integer(required(&mut bind, "index")?)?;
            let name = string(required(&mut bind, "name")?)?;
            // Native emplace validates each entry and keeps the first index.
            binds.entry(index).or_insert(name);
        }
    }
    Ok(binds)
}

fn optional_string(data: &mut Map<String, Value>, key: &str) -> Result<Option<String>, ParseError> {
    optional(data, key).map(string).transpose()
}

fn array<T>(
    value: Option<Value>,
    budget: &ReadBudget<'_>,
    parse: impl Fn(Value, &ReadBudget<'_>) -> Result<T, ParseError>,
) -> Result<Vec<T>, ParseError> {
    let Some(Value::Array(values)) = value else {
        return Ok(Vec::new());
    };
    values
        .into_iter()
        .map(|value| {
            budget.checkpoint(0)?;
            parse(value, budget)
        })
        .collect()
}
