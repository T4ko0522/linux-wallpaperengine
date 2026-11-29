//! File JSON is bounded before allocation and kept separate from validated metadata.
use super::property::{PropertyDefinition, parse_properties};
use super::{CheckedReader, ErrorKind, InputLimits, ParseError, ReadBudget};
use serde_json::Value;
use std::{
    io::{self, Cursor},
    path::Path,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectKind {
    Scene,
    Video,
    Web,
}
#[derive(Debug, PartialEq)]
pub struct ProjectMetadata {
    pub kind: ProjectKind,
    pub title: String,
    pub file: String,
    /// Missing IDs remain absent; runtime identity generation is not parsing.
    pub workshop_id: Option<String>,
    pub supports_audio_processing: bool,
    pub properties: Vec<PropertyDefinition>,
}
/// Owned file representation, including unknown fields and script source as data.
/// Construction goes through bounded parsing; validation consumes the raw document.
#[derive(Debug)]
pub struct RawProject(Value);
impl RawProject {
    pub fn parse(
        bytes: &[u8],
        limits: InputLimits,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Self, ParseError> {
        parse_json(bytes, limits, budget).map(Self)
    }
    pub fn as_json(&self) -> &Value {
        &self.0
    }
    /// Returns the Workshop dependency declared by a preset.
    pub fn dependency(&self) -> Result<Option<&str>, ParseError> {
        match self.0.get("dependency") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(id)) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) => {
                Ok(Some(id))
            }
            _ => Err(invalid()),
        }
    }

    /// Apply a preset over a fully resolved project, preserving property definitions.
    pub fn apply_preset(&mut self, preset: &RawProject) -> Result<Vec<String>, ParseError> {
        let preset = preset.0.as_object().ok_or_else(invalid)?;
        let project = self.0.as_object_mut().ok_or_else(invalid)?;
        for key in ["title", "preview", "workshopid"] {
            if let Some(value) = preset.get(key) {
                project.insert(key.to_owned(), value.clone());
            }
        }
        let Some(values) = preset.get("preset").filter(|value| !value.is_null()) else {
            return Ok(Vec::new());
        };
        let values = values.as_object().ok_or_else(invalid)?;
        let Some(properties) = project
            .get_mut("general")
            .and_then(Value::as_object_mut)
            .and_then(|general| general.get_mut("properties"))
            .and_then(Value::as_object_mut)
        else {
            return Ok(Vec::new());
        };
        let mut applied = Vec::new();
        for (name, value) in values {
            if value.is_null() {
                continue;
            }
            if let Some(property) = properties.get_mut(name).and_then(Value::as_object_mut) {
                property.insert("value".to_owned(), value.clone());
                applied.push(name.clone());
            }
        }
        Ok(applied)
    }
    pub fn validate(self) -> Result<ProjectMetadata, ParseError> {
        let mut data = object(self.0)?;
        let title = string(required(&mut data, "title")?)?;
        let file = string(required(&mut data, "file")?)?;
        let project_type = data
            .remove("type")
            .map(string)
            .transpose()?
            .map(|kind| kind.to_ascii_lowercase());
        // Older projects have an entry file but no explicit kind.
        let extension = Path::new(&file).extension().and_then(|ext| ext.to_str());
        let kind = match project_type.as_deref() {
            Some("scene") => ProjectKind::Scene,
            Some("video") => ProjectKind::Video,
            Some("web") => ProjectKind::Web,
            Some("application" | "exe") => return Err(unsupported_application(&file)),
            None if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("json")) => {
                ProjectKind::Scene
            }
            None if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("exe")) => {
                return Err(unsupported_application(&file));
            }
            _ => return Err(invalid()),
        };
        let workshop_id = match optional(&mut data, "workshopid") {
            None => None,
            Some(Value::String(s)) => Some(s),
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Some(n.to_string()),
            Some(Value::Number(_)) => return Err(invalid()),
            // C++ logs an unsupported ID shape and keeps the generated runtime ID.
            // Metadata leaves runtime identity generation to its caller.
            Some(_) => None,
        };
        let mut general = match optional(&mut data, "general") {
            None => serde_json::Map::new(),
            Some(v) => object(v)?,
        };
        let supports_audio_processing = match optional(&mut general, "supportsaudioprocessing") {
            None => false,
            Some(Value::Bool(v)) => v,
            _ => return Err(invalid()),
        };
        let properties = parse_properties(optional(&mut general, "properties"))?;
        Ok(ProjectMetadata {
            kind,
            title,
            file,
            workshop_id,
            supports_audio_processing,
            properties,
        })
    }
}
fn unsupported_application(file: &str) -> ParseError {
    unsupported(format!("application wallpapers are unsupported: {file:?}"))
}

pub(super) fn unsupported(detail: String) -> ParseError {
    ParseError::with_detail(0, ErrorKind::Io(io::ErrorKind::Unsupported), detail)
}

pub(crate) fn invalid() -> ParseError {
    ParseError::new(0, ErrorKind::InvalidHeader)
}
pub(crate) fn object(v: Value) -> Result<serde_json::Map<String, Value>, ParseError> {
    if let Value::Object(m) = v {
        Ok(m)
    } else {
        Err(invalid())
    }
}
pub(crate) fn optional(m: &mut serde_json::Map<String, Value>, key: &str) -> Option<Value> {
    m.remove(key).filter(|v| !v.is_null())
}
pub(crate) fn required(
    m: &mut serde_json::Map<String, Value>,
    key: &str,
) -> Result<Value, ParseError> {
    optional(m, key).ok_or_else(invalid)
}
pub(crate) fn string(v: Value) -> Result<String, ParseError> {
    if let Value::String(s) = v {
        Ok(s)
    } else {
        Err(invalid())
    }
}

/// JSON uses max_asset/table_bytes for source bytes, max_entries for total lexical
/// values/keys, max_string_bytes for encoded string payloads, max_index_bytes for
/// a conservative payload estimate (128 bytes/token plus source bytes). This is
/// not an allocator/RSS accounting guarantee. Escapes count in their file form.
pub(crate) fn parse_json(
    bytes: &[u8],
    limits: InputLimits,
    budget: &mut ReadBudget<'_>,
) -> Result<Value, ParseError> {
    budget.checkpoint(0)?;
    let len = bytes.len() as u64;
    if len > limits.max_asset_bytes || len > limits.max_table_bytes {
        return Err(ParseError::new(0, ErrorKind::LimitExceeded));
    }
    // Charge the caller's cumulative read budget without allocating another input copy.
    let mut reader = CheckedReader::new(Cursor::new(bytes), budget)?;
    reader.check_available(len)?;
    let mut scratch = [0; 4096];
    while reader.position() < len {
        let n = (len - reader.position()).min(scratch.len() as u64) as usize;
        reader.read_exact(&mut scratch[..n])?;
    }
    decode_json(bytes, limits, budget).map(|(value, _)| value)
}

// The caller already charged the source bytes through the asset reader. Return
// the lexical payload estimate so aggregate callers can enforce the same bound.
pub(super) fn decode_json(
    bytes: &[u8],
    limits: InputLimits,
    budget: &ReadBudget<'_>,
) -> Result<(Value, u64), ParseError> {
    budget.checkpoint(0)?;
    let len = bytes.len() as u64;
    if len > limits.max_asset_bytes || len > limits.max_table_bytes || len > limits.max_index_bytes
    {
        return Err(ParseError::new(0, ErrorKind::LimitExceeded));
    }
    let mut i = 0;
    let mut tokens = 0u64;
    let mut payload = len;
    let mut depth = 0u32;
    while i < bytes.len() {
        if i % 4096 == 0 {
            budget.checkpoint(len)?;
        }
        let start = i;
        let invalid_token = || ParseError::new(start as u64, ErrorKind::InvalidHeader);
        match bytes[i] {
            b' ' | b'\n' | b'\r' | b'\t' | b',' | b':' => {
                i += 1;
                continue;
            }
            b'}' | b']' => {
                depth = depth.checked_sub(1).ok_or_else(invalid_token)?;
                i += 1;
                continue;
            }
            b'{' | b'[' => {
                depth += 1;
                if depth > 64 {
                    return Err(ParseError::new(i as u64, ErrorKind::LimitExceeded));
                }
                i += 1;
            }
            b'"' => {
                i += 1;
                let payload = i;
                while i < bytes.len() && bytes[i] != b'"' {
                    budget.checkpoint(len)?;
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                    if i - payload > limits.max_string_bytes as usize {
                        return Err(ParseError::new(start as u64, ErrorKind::LimitExceeded));
                    }
                }
                if i >= bytes.len() {
                    return Err(ParseError::with_detail(
                        start as u64,
                        ErrorKind::InvalidHeader,
                        "unterminated JSON string".into(),
                    ));
                }
                i += 1;
            }
            _ => {
                while i < bytes.len()
                    && !matches!(
                        bytes[i],
                        b' ' | b'\n' | b'\r' | b'\t' | b',' | b':' | b']' | b'}'
                    )
                {
                    if i % 4096 == 0 {
                        budget.checkpoint(len)?;
                    }
                    i += 1;
                }
                let token = std::str::from_utf8(&bytes[start..i]).map_err(|_| invalid_token())?;
                if matches!(bytes[start], b'-' | b'0'..=b'9') {
                    if token.contains(['.', 'e', 'E']) {
                        if !token
                            .parse::<f64>()
                            .map_err(|_| invalid_token())?
                            .is_finite()
                        {
                            return Err(invalid_token());
                        }
                    } else if token.starts_with('-') {
                        token.parse::<i64>().map_err(|_| invalid_token())?;
                    } else {
                        token.parse::<u64>().map_err(|_| invalid_token())?;
                    }
                }
            }
        }
        tokens += 1;
        payload = payload
            .checked_add(128)
            .ok_or_else(|| ParseError::new(start as u64, ErrorKind::LimitExceeded))?;
        if tokens > u64::from(limits.max_entries) || payload > limits.max_index_bytes {
            return Err(ParseError::new(start as u64, ErrorKind::LimitExceeded));
        }
    }
    budget.checkpoint(len)?;
    // This is the stored JSON decoding boundary. serde_json's float_roundtrip
    // feature is required: its default significand path can change combo keys.
    let value = serde_json::from_slice(bytes).map_err(|error| {
        let line_offset: usize = bytes
            .split_inclusive(|byte| *byte == b'\n')
            .take(error.line().saturating_sub(1))
            .map(<[u8]>::len)
            .sum();
        let offset = (line_offset + error.column().saturating_sub(1)).min(bytes.len());
        ParseError::with_detail(offset as u64, ErrorKind::InvalidHeader, error.to_string())
    })?;
    budget.checkpoint(len)?;
    Ok((value, payload))
}
