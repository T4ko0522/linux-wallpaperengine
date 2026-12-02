//! Material metadata. The caller supplies the source name and resolves assets.
use super::pass::{combo_map, constant_map, texture_map};
use super::project::{invalid, object, optional, parse_json, required, string};
use super::{InputLimits, ParseError, ReadBudget, UserSetting};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
pub struct MaterialMetadata {
    pub passes: Vec<MaterialPass>,
}

#[derive(Debug, PartialEq)]
pub struct MaterialPass {
    pub blending: BlendingMode,
    pub cull_mode: CullingMode,
    pub depth_test: DepthTestMode,
    pub depth_write: DepthWriteMode,
    /// Authored shader reference.
    pub shader: String,
    pub textures: BTreeMap<usize, String>,
    pub user_textures: BTreeMap<usize, String>,
    pub combos: BTreeMap<String, i32>,
    pub constants: BTreeMap<String, UserSetting>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlendingMode {
    Normal,
    Translucent,
    Additive,
    AlphaToCoverage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CullingMode {
    Disabled,
    Normal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepthTestMode {
    Disabled,
    Enabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepthWriteMode {
    Disabled,
    Enabled,
}

/// Bounded JSON retaining unknown fields and authored mode names.
#[derive(Debug)]
pub struct RawMaterial(Value);

impl RawMaterial {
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

    pub fn validate(self, budget: &ReadBudget<'_>) -> Result<MaterialMetadata, ParseError> {
        budget.checkpoint(0)?;
        let mut data = object(self.0)?;
        // The required key may have any JSON type. Native parses only arrays.
        let passes = data.remove("passes").ok_or_else(invalid)?;
        let passes = match passes {
            Value::Array(passes) => passes
                .into_iter()
                .map(|value| parse_pass(value, budget))
                .collect::<Result<_, _>>()?,
            _ => Vec::new(),
        };
        budget.checkpoint(0)?;
        Ok(MaterialMetadata { passes })
    }
}

fn parse_pass(value: Value, budget: &ReadBudget<'_>) -> Result<MaterialPass, ParseError> {
    budget.checkpoint(0)?;
    let mut data = object(value)?;
    Ok(MaterialPass {
        // Missing, null and unrecognized strings use the native defaults.
        blending: match mode(&mut data, "blending")?.as_deref() {
            Some("translucent") => BlendingMode::Translucent,
            Some("additive") => BlendingMode::Additive,
            Some("alphatocoverage") => BlendingMode::AlphaToCoverage,
            _ => BlendingMode::Normal,
        },
        cull_mode: match mode(&mut data, "cullmode")?.as_deref() {
            Some("normal") => CullingMode::Normal,
            _ => CullingMode::Disabled,
        },
        depth_test: match mode(&mut data, "depthtest")?.as_deref() {
            Some("enabled") => DepthTestMode::Enabled,
            _ => DepthTestMode::Disabled,
        },
        depth_write: match mode(&mut data, "depthwrite")?.as_deref() {
            Some("enabled") => DepthWriteMode::Enabled,
            _ => DepthWriteMode::Disabled,
        },
        shader: string(required(&mut data, "shader")?)?,
        textures: texture_map(data.remove("textures"), budget)?,
        user_textures: texture_map(data.remove("usertextures"), budget)?,
        combos: combo_map(data.remove("combos"), budget)?,
        constants: constant_map(data.remove("constantshadervalues"), budget)?,
    })
}

fn mode(data: &mut Map<String, Value>, key: &str) -> Result<Option<String>, ParseError> {
    optional(data, key).map(string).transpose()
}
