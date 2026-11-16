//! Optional .tex-json input. Discovery and mutation of decoded textures are separate.
use super::project::{invalid, parse_json};
use super::scene_settings::{integer, number};
use super::{InputLimits, ParseError, ReadBudget, TexSpritesheet};
use serde_json::{Map, Value};

#[derive(Debug, PartialEq)]
pub struct TexMetadata {
    /// First authored sequence for a loose sheet without compiled frames.
    pub spritesheet_sequence: Option<TexSpritesheetSequence>,
}
#[derive(Debug, PartialEq)]
pub struct TexSpritesheetSequence {
    pub frames: i32,
    pub width: f32,
    pub height: f32,
    pub duration: f32,
}
impl TexSpritesheetSequence {
    /// Return a candidate update; None means preserve the texture's existing grid.
    pub fn for_texture_size(
        &self,
        width: u32,
        height: u32,
    ) -> Result<Option<TexSpritesheet>, ParseError> {
        if !self.width.is_finite() || !self.height.is_finite() || !self.duration.is_finite() {
            return Err(invalid());
        }
        if self.frames <= 0 || self.width <= 0.0 || self.height <= 0.0 || width == 0 || height == 0
        {
            return Ok(None);
        }
        Ok(Some(TexSpritesheet {
            cols: grid_dimension(width, self.width)?,
            rows: grid_dimension(height, self.height)?,
            frames: self.frames as u32,
            duration: self.duration,
        }))
    }
}
/// Bounded JSON retaining every sequence and unknown metadata.
#[derive(Debug)]
pub struct RawTexMetadata(Value);
impl RawTexMetadata {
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
        super::project::decode_json(bytes, limits, budget).map(|(value, _)| Self(value))
    }
    pub fn as_json(&self) -> &Value {
        &self.0
    }
    /// Decode the selected authored sequence. Other entries remain raw JSON.
    pub fn sequence(
        &self,
        index: usize,
        budget: &ReadBudget<'_>,
    ) -> Result<Option<TexSpritesheetSequence>, ParseError> {
        budget.checkpoint(0)?;
        self.0
            .get("spritesheetsequences")
            .and_then(Value::as_array)
            .and_then(|sequences| sequences.get(index))
            .map(|v| {
                let data = v.as_object().ok_or_else(invalid)?;
                Ok(TexSpritesheetSequence {
                    frames: data.get("frames").cloned().map(integer).unwrap_or(Ok(0))?,
                    width: float(data, "width", 0.0)?,
                    height: float(data, "height", 0.0)?,
                    duration: float(data, "duration", 1.0)?,
                })
            })
            .transpose()
    }

    pub fn validate(self, budget: &ReadBudget<'_>) -> Result<TexMetadata, ParseError> {
        Ok(TexMetadata {
            spritesheet_sequence: self.sequence(0, budget)?,
        })
    }
}
fn float(data: &Map<String, Value>, key: &str, default: f32) -> Result<f32, ParseError> {
    match data.get(key) {
        None => Ok(default),
        Some(Value::Number(v)) => number(v),
        Some(Value::Bool(v)) => Ok(f32::from(u8::from(*v))),
        _ => Err(invalid()),
    }
}

fn grid_dimension(texture_size: u32, frame_size: f32) -> Result<u32, ParseError> {
    let rounded = (texture_size as f32 / frame_size).round();
    if !rounded.is_finite() || f64::from(rounded) > f64::from(u32::MAX) {
        return Err(invalid());
    }
    Ok(rounded as u32)
}
