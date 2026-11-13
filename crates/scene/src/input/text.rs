//! Unbound Text input. Font resolution, layout and script evaluation are separate.
use super::model::{component, vector};
use super::project::{invalid, optional, string};
use super::scene_settings::{parse_setting, parse_setting_color, setting};
use super::{ObjectMetadata, ParseError, ReadBudget, SettingValue, UserSetting};
use glam::{Vec2, Vec4};
use serde_json::{Map, Value};

#[derive(Debug, PartialEq)]
pub struct TextPayload {
    pub text: UserSetting,
    pub font: String,
    pub pointsize: UserSetting,
    pub size: Vec2,
    pub scale: UserSetting,
    pub color: UserSetting,
    pub alpha: UserSetting,
    pub visible: UserSetting,
    pub alignment: String,
    pub verticalalign: String,
    pub padding: Vec2,
}
pub(super) fn parse(
    m: &mut Map<String, Value>,
    common: &ObjectMetadata,
    budget: &ReadBudget<'_>,
) -> Result<TextPayload, ParseError> {
    // The required text key accepts explicit null, unlike optional settings.
    let text = parse_setting(m.remove("text").ok_or_else(invalid)?, budget)?;
    let color = optional(m, "color")
        .map(|v| parse_setting_color(v, budget, true))
        .unwrap_or_else(|| Ok(UserSetting::default_value(SettingValue::Vec4(Vec4::ONE))))?;
    // Native evaluates the alignment fallback even when horizontalalign exists.
    let fallback = optional(m, "alignment")
        .map(string)
        .transpose()?
        .unwrap_or_else(|| "center".into());
    Ok(TextPayload {
        text,
        font: optional(m, "font")
            .map(string)
            .transpose()?
            .unwrap_or_default(),
        pointsize: setting(budget, m, "pointsize", SettingValue::Float(32.0))?,
        size: optional(m, "size")
            .map(vector)
            .transpose()?
            .unwrap_or(Vec2::ZERO),
        scale: common.scale.clone(),
        color,
        alpha: setting(budget, m, "alpha", SettingValue::Float(1.0))?,
        visible: common.visible.clone(),
        alignment: optional(m, "horizontalalign")
            .map(string)
            .transpose()?
            .unwrap_or(fallback),
        verticalalign: optional(m, "verticalalign")
            .map(string)
            .transpose()?
            .unwrap_or_else(|| "center".into()),
        padding: match optional(m, "padding") {
            Some(Value::String(s)) if !s.contains(' ') => Vec2::splat(component(&s)?),
            Some(v @ (Value::String(_) | Value::Number(_))) => vector(v)?,
            _ => Vec2::ZERO,
        },
    })
}
