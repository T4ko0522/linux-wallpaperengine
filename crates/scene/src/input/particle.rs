//! Particle object metadata with validated inline definitions or unresolved references.
use super::project::{invalid, optional, parse_json};
use super::scene_settings::setting;
use super::{
    InputLimits, ObjectMetadata, ParseError, ParticleDefinition, ReadBudget, SettingValue,
    UserSetting,
};
use glam::{Vec2, Vec3};
use serde_json::{Map, Value};

#[derive(Debug, PartialEq)]
pub struct ParticlePayload {
    pub source: ParticleSource,
    pub scale: UserSetting,
    pub angles: UserSetting,
    pub visible: UserSetting,
    pub parallax_depth: UserSetting,
    pub instance_override: ParticleInstanceOverride,
}

#[derive(Debug, PartialEq)]
pub struct ParticleInstanceOverride {
    pub enabled: UserSetting,
    pub alpha: UserSetting,
    pub size: UserSetting,
    pub lifetime: UserSetting,
    pub rate: UserSetting,
    pub speed: UserSetting,
    pub count: UserSetting,
    pub color: UserSetting,
    pub colorn: UserSetting,
}

#[derive(Debug, PartialEq)]
pub enum ParticleSource {
    Reference(String),
    Inline(Box<ParticleDefinition>),
}

/// Bounded JSON object whose particle definition fields are unvalidated.
#[derive(Debug, PartialEq)]
pub struct RawParticleDefinition(Value);

impl RawParticleDefinition {
    pub fn parse(
        bytes: &[u8],
        limits: InputLimits,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Self, ParseError> {
        Self::from_value(parse_json(bytes, limits, budget)?)
    }

    fn from_value(value: Value) -> Result<Self, ParseError> {
        if value.is_object() {
            Ok(Self(value))
        } else {
            Err(invalid())
        }
    }

    pub(super) fn decode_read(
        bytes: &[u8],
        limits: InputLimits,
        budget: &ReadBudget<'_>,
    ) -> Result<(Self, u64), ParseError> {
        let (value, payload) = super::project::decode_json(bytes, limits, budget)?;
        Ok((Self::from_value(value)?, payload))
    }
    pub fn as_json(&self) -> &Value {
        &self.0
    }

    pub fn validate(&self, budget: &ReadBudget<'_>) -> Result<ParticleDefinition, ParseError> {
        super::particle_definition::parse(self.0.as_object().ok_or_else(invalid)?, budget)
    }
}

pub(super) fn parse(
    data: &mut Map<String, Value>,
    common: &ObjectMetadata,
    budget: &ReadBudget<'_>,
) -> Result<ParticlePayload, ParseError> {
    let source = match data.remove("particle") {
        Some(Value::String(path)) => ParticleSource::Reference(path),
        Some(Value::Object(definition)) => ParticleSource::Inline(Box::new(
            super::particle_definition::parse(&definition, budget)?,
        )),
        _ => return Err(invalid()),
    };
    Ok(ParticlePayload {
        source,
        scale: common.scale.clone(),
        angles: common.angles.clone(),
        visible: common.visible.clone(),
        parallax_depth: setting(
            budget,
            data,
            "parallaxDepth",
            SettingValue::Vec2(Vec2::ZERO),
        )?,
        instance_override: parse_instance_override(optional(data, "instanceoverride"), budget)?,
    })
}

fn parse_instance_override(
    value: Option<Value>,
    budget: &ReadBudget<'_>,
) -> Result<ParticleInstanceOverride, ParseError> {
    let present = value.is_some();
    let mut data = match value {
        Some(Value::Object(data)) => data,
        _ => Map::new(),
    };
    let scalar = SettingValue::Float(1.0);
    // Any non-null override selects the vector color defaults, even when the
    // override is not an object and all of its field lookups fall back.
    let color = if present {
        SettingValue::Vec3(Vec3::ONE)
    } else {
        scalar.clone()
    };
    Ok(ParticleInstanceOverride {
        enabled: setting(budget, &mut data, "enabled", SettingValue::Bool(present))?,
        alpha: setting(budget, &mut data, "alpha", scalar.clone())?,
        size: setting(budget, &mut data, "size", scalar.clone())?,
        lifetime: setting(budget, &mut data, "lifetime", scalar.clone())?,
        rate: setting(budget, &mut data, "rate", scalar.clone())?,
        speed: setting(budget, &mut data, "speed", scalar.clone())?,
        count: setting(budget, &mut data, "count", scalar)?,
        color: setting(budget, &mut data, "color", color.clone())?,
        colorn: setting(budget, &mut data, "colorn", color)?,
    })
}
