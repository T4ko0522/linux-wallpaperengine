//! Scene input aggregation without asset resolution, binding or evaluation.
use super::project::{invalid, object, parse_json};
use super::{InputLimits, ObjectInput, ParseError, RawObject, ReadBudget, SceneSettings};
use serde_json::Value;

/// Parsed input sections. This is not a resolved or renderable Scene AST.
#[derive(Debug, PartialEq)]
pub struct SceneInput {
    pub settings: SceneSettings,
    /// Authored order; IDs, dependencies and parent links are not resolved here.
    pub objects: Vec<ObjectInput>,
}

/// One bounded JSON tree including unknown fields and unsupported payloads.
#[derive(Debug)]
pub struct RawScene(Value);
impl RawScene {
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
    ) -> Result<Self, ParseError> {
        super::project::decode_json(bytes, limits, budget).map(Self)
    }
    pub fn as_json(&self) -> &Value {
        &self.0
    }
    pub fn validate(self, budget: &ReadBudget<'_>) -> Result<SceneInput, ParseError> {
        budget.checkpoint(0)?;
        let mut root = object(self.0)?;
        let settings = super::scene_settings::parse_root(&mut root, budget)?;
        let source = root.remove("objects").ok_or_else(invalid)?;
        let objects = match source {
            Value::Null => Vec::new(),
            Value::Array(values) => values
                .into_iter()
                .map(|v| RawObject::validate_value(v, budget))
                .collect::<Result<_, _>>()?,
            // nlohmann iterates object values in key order, which serde's Map shares.
            Value::Object(values) => values
                .into_values()
                .map(|v| RawObject::validate_value(v, budget))
                .collect::<Result<_, _>>()?,
            // Native iterates scalars once; the shared Rust object validator
            // rejects non-object roots rather than certifying fallback metadata.
            value => vec![RawObject::validate_value(value, budget)?],
        };
        budget.checkpoint(0)?;
        Ok(SceneInput { settings, objects })
    }
}
