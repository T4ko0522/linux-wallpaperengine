//! Unbound Image input. References are retained without opening assets.
use super::pass::{combo_map, constant_map, texture_map};
use super::project::{invalid, object, optional, required, string};
use super::scene_settings::{integer, parse_setting_color, setting};
use super::{ObjectMetadata, ParseError, ReadBudget, SettingValue, UserSetting};
use glam::{Vec2, Vec4};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
pub struct ImagePayload {
    pub model_reference: String,
    pub direct_mesh: bool,
    pub scale: UserSetting,
    pub angles: UserSetting,
    pub visible: UserSetting,
    pub alpha: UserSetting,
    pub color: UserSetting,
    pub alignment: String,
    pub size: UserSetting,
    pub parallax_depth: UserSetting,
    pub color_blend_mode: UserSetting,
    pub brightness: UserSetting,
    pub effects: Vec<ImageEffectReference>,
    pub animation_layers: Vec<ImageAnimationLayer>,
    pub instance_texture_patch: Option<InstanceTexturePatch>,
}

impl ImagePayload {
    /// Project the unbound authored/default size as native getVec2 does with
    /// empty Properties. The setting still retains its binding metadata.
    pub fn unbound_initial_size(&self) -> Vec2 {
        match &self.size.value {
            SettingValue::Null | SettingValue::String(_) => Vec2::ZERO,
            SettingValue::Bool(value) => Vec2::splat(f32::from(u8::from(*value))),
            SettingValue::Int(value) => Vec2::splat(*value as f32),
            SettingValue::Float(value) => Vec2::splat(*value),
            SettingValue::Vec2(value) => *value,
            SettingValue::Vec3(value) => value.truncate(),
            SettingValue::Vec4(value) => value.truncate().truncate(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct ImageEffectReference {
    pub id: i32,
    pub name: String,
    pub visible: UserSetting,
    pub file_reference: String,
    pub passes: Vec<ImageEffectPassOverride>,
}

#[derive(Debug, PartialEq)]
pub struct ImageEffectPassOverride {
    pub id: i32,
    pub combos: BTreeMap<String, i32>,
    pub constants: BTreeMap<String, UserSetting>,
    pub textures: BTreeMap<usize, String>,
    pub user_textures: BTreeMap<usize, String>,
}

#[derive(Debug, PartialEq)]
pub struct ImageAnimationLayer {
    pub id: i32,
    pub additive: bool,
    pub rate: UserSetting,
    pub visible: UserSetting,
    pub blend: UserSetting,
    pub animation: UserSetting,
}

/// Texture entries to insert if the resolved model has a first material pass.
/// Existing entries in that pass take precedence over these candidates.
#[derive(Debug, PartialEq)]
pub struct InstanceTexturePatch {
    pub textures: BTreeMap<usize, String>,
    pub user_textures: BTreeMap<usize, String>,
}

pub(super) fn parse(
    m: &mut Map<String, Value>,
    common: &ObjectMetadata,
    direct_mesh: bool,
    budget: &ReadBudget<'_>,
) -> Result<ImagePayload, ParseError> {
    let model_reference = string(required(m, if direct_mesh { "model" } else { "image" })?)?;
    let alpha = setting(budget, m, "alpha", SettingValue::Float(1.0))?;
    let color = optional(m, "color")
        .map(|value| parse_setting_color(value, budget, true))
        .unwrap_or_else(|| Ok(UserSetting::default_value(SettingValue::Vec4(Vec4::ONE))))?;
    // The native parser evaluates the fallback even if horizontalalign is present.
    let fallback = optional(m, "alignment")
        .map(string)
        .transpose()?
        .unwrap_or_else(|| "center".into());
    let alignment = optional(m, "horizontalalign")
        .map(string)
        .transpose()?
        .unwrap_or(fallback);

    Ok(ImagePayload {
        model_reference,
        direct_mesh,
        scale: common.scale.clone(),
        angles: common.angles.clone(),
        visible: common.visible.clone(),
        alpha,
        color,
        alignment,
        size: setting(budget, m, "size", SettingValue::Vec2(Vec2::ZERO))?,
        parallax_depth: setting(budget, m, "parallaxDepth", SettingValue::Vec2(Vec2::ZERO))?,
        color_blend_mode: setting(budget, m, "colorBlendMode", SettingValue::Int(0))?,
        brightness: setting(budget, m, "brightness", SettingValue::Float(1.0))?,
        effects: array(m.remove("effects"), budget, parse_effect)?,
        animation_layers: array(m.remove("animationlayers"), budget, parse_animation_layer)?,
        instance_texture_patch: instance_texture_patch(m.remove("instance"), budget)?,
    })
}

fn parse_animation_layer(
    value: Value,
    budget: &ReadBudget<'_>,
) -> Result<ImageAnimationLayer, ParseError> {
    let mut m = object(value)?;
    Ok(ImageAnimationLayer {
        id: integer(required(&mut m, "id")?)?,
        additive: match optional(&mut m, "additive") {
            None => false,
            Some(Value::Bool(value)) => value,
            _ => return Err(invalid()),
        },
        rate: setting(budget, &mut m, "rate", SettingValue::Float(1.0))?,
        visible: setting(budget, &mut m, "visible", SettingValue::Bool(false))?,
        blend: setting(budget, &mut m, "blend", SettingValue::Float(1.0))?,
        animation: setting(budget, &mut m, "animation", SettingValue::Int(0))?,
    })
}

fn instance_texture_patch(
    value: Option<Value>,
    budget: &ReadBudget<'_>,
) -> Result<Option<InstanceTexturePatch>, ParseError> {
    let Some(Value::Object(mut m)) = value else {
        return Ok(None);
    };
    Ok(Some(InstanceTexturePatch {
        textures: texture_map(m.remove("textures"), budget)?,
        user_textures: texture_map(m.remove("usertextures"), budget)?,
    }))
}

fn parse_effect(value: Value, budget: &ReadBudget<'_>) -> Result<ImageEffectReference, ParseError> {
    let mut m = object(value)?;
    Ok(ImageEffectReference {
        id: optional(&mut m, "id")
            .map(integer)
            .transpose()?
            .unwrap_or(-1),
        name: optional(&mut m, "name")
            .map(string)
            .transpose()?
            .unwrap_or_else(|| "Effect without name".into()),
        visible: setting(budget, &mut m, "visible", SettingValue::Bool(true))?,
        passes: array(m.remove("passes"), budget, parse_effect_pass)?,
        file_reference: string(required(&mut m, "file")?)?,
    })
}

fn parse_effect_pass(
    value: Value,
    budget: &ReadBudget<'_>,
) -> Result<ImageEffectPassOverride, ParseError> {
    // All native lookups on a non-object pass fall back to their defaults.
    let mut m = match value {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    Ok(ImageEffectPassOverride {
        id: optional(&mut m, "id")
            .map(integer)
            .transpose()?
            .unwrap_or(-1),
        combos: combo_map(m.remove("combos"), budget)?,
        constants: constant_map(m.remove("constantshadervalues"), budget)?,
        textures: texture_map(m.remove("textures"), budget)?,
        user_textures: texture_map(m.remove("usertextures"), budget)?,
    })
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
