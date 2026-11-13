//! Shared input conversions for material passes and Image pass overrides.
use super::scene_settings::{integer, parse_setting};
use super::{ParseError, ReadBudget, UserSetting};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn combo_map(
    value: Option<Value>,
    budget: &ReadBudget<'_>,
) -> Result<BTreeMap<String, i32>, ParseError> {
    map(value, budget, integer)
}

pub(super) fn constant_map(
    value: Option<Value>,
    budget: &ReadBudget<'_>,
) -> Result<BTreeMap<String, UserSetting>, ParseError> {
    map(value, budget, |value| parse_setting(value, budget))
}

fn map<T>(
    value: Option<Value>,
    budget: &ReadBudget<'_>,
    parse: impl Fn(Value) -> Result<T, ParseError>,
) -> Result<BTreeMap<String, T>, ParseError> {
    let Some(Value::Object(values)) = value else {
        return Ok(BTreeMap::new());
    };
    values
        .into_iter()
        .map(|(name, value)| {
            budget.checkpoint(0)?;
            Ok((name, parse(value)?))
        })
        .collect()
}

pub(super) fn texture_map(
    value: Option<Value>,
    budget: &ReadBudget<'_>,
) -> Result<BTreeMap<usize, String>, ParseError> {
    let mut textures = BTreeMap::new();
    if let Some(Value::Array(values)) = value {
        for (index, value) in values.into_iter().enumerate() {
            budget.checkpoint(0)?;
            let name = match value {
                Value::String(name) if !name.is_empty() => name,
                Value::Object(mut m) => match m.remove("name") {
                    Some(Value::String(name)) => name,
                    _ => continue,
                },
                _ => continue,
            };
            textures.insert(index, name);
        }
    }
    Ok(textures)
}
