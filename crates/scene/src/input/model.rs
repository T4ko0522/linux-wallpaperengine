//! Model JSON metadata only; material and puppet paths are not opened or resolved.
use super::project::{invalid, object, optional, parse_json, required, string};
use super::{InputLimits, ParseError, ReadBudget};
use glam::Vec2;
use serde_json::Value;

/// Validated metadata from ModelParser.cpp, independent of material/MDL loading.
/// The source filename belongs to the caller, not the JSON document.
#[derive(Debug, PartialEq)]
pub struct ModelMetadata {
    pub material: String,
    pub direct_mesh: bool,
    pub solidlayer: bool,
    pub fullscreen: bool,
    pub passthrough: bool,
    pub autosize: bool,
    pub nopadding: bool,
    /// Signed author values; interpretation as dimensions belongs to the consumer.
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub puppet: Option<String>,
    pub cropoffset: Vec2,
}

/// Owned JSON tree retaining unknown fields. Validation consumes this representation.
/// Uses the shared JSON depth/token/string/source limits and cumulative read budget;
/// these are input/payload bounds, not a process-wide heap limit.
#[derive(Debug)]
pub struct RawModel(Value);
impl RawModel {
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
    pub fn validate(self) -> Result<ModelMetadata, ParseError> {
        let mut data = object(self.0)?;
        Ok(ModelMetadata {
            material: string(required(&mut data, "material")?)?,
            direct_mesh: false,
            solidlayer: boolean(optional(&mut data, "solidlayer"))?,
            fullscreen: boolean(optional(&mut data, "fullscreen"))?,
            passthrough: boolean(optional(&mut data, "passthrough"))?,
            autosize: boolean(optional(&mut data, "autosize"))?,
            nopadding: boolean(optional(&mut data, "nopadding"))?,
            width: optional(&mut data, "width").map(integer).transpose()?,
            height: optional(&mut data, "height").map(integer).transpose()?,
            puppet: optional(&mut data, "puppet").map(string).transpose()?,
            cropoffset: optional(&mut data, "cropoffset")
                .map(vector)
                .transpose()?
                .unwrap_or(Vec2::ZERO),
        })
    }
}
fn boolean(value: Option<Value>) -> Result<bool, ParseError> {
    match value {
        None => Ok(false),
        Some(Value::Bool(v)) => Ok(v),
        _ => Err(invalid()),
    }
}
fn integer(value: Value) -> Result<i32, ParseError> {
    // nlohmann's int conversion accepts bool and truncates floats toward zero.
    // Reject out-of-range results instead of reproducing C++ overflow/undefined casts.
    match value {
        Value::Bool(v) => Ok(i32::from(v)),
        Value::Number(n) => {
            if let Some(v) = n.as_i64() {
                return i32::try_from(v).map_err(|_| invalid());
            }
            if let Some(v) = n.as_u64() {
                return i32::try_from(v).map_err(|_| invalid());
            }
            let v = n.as_f64().ok_or_else(invalid)?.trunc();
            if !v.is_finite() || v < f64::from(i32::MIN) || v > f64::from(i32::MAX) {
                return Err(invalid());
            }
            Ok(v as i32)
        }
        _ => Err(invalid()),
    }
}
fn finite(v: f32) -> Result<f32, ParseError> {
    if v.is_finite() { Ok(v) } else { Err(invalid()) }
}
pub(super) fn vector(value: Value) -> Result<Vec2, ParseError> {
    match value {
        Value::Number(n) => {
            // Preserve direct integer→float rounding; f64 first can double-round.
            let value = if let Some(v) = n.as_i64() {
                v as f32
            } else if let Some(v) = n.as_u64() {
                v as f32
            } else {
                n.as_f64().ok_or_else(invalid)? as f32
            };
            Ok(Vec2::splat(finite(value)?))
        }
        Value::String(s) => {
            // VectorBuilder requires exactly one ASCII space for vec2. Unlike strtof,
            // require complete numeric components, rejecting junk and nonfinite values.
            let (x, y) = s.split_once(' ').ok_or_else(invalid)?;
            if y.contains(' ') {
                return Err(invalid());
            }
            Ok(Vec2::new(component(x)?, component(y)?))
        }
        _ => Err(invalid()),
    }
}
pub(super) fn component(s: &str) -> Result<f32, ParseError> {
    use std::{
        ffi::{CString, c_char, c_int, c_void},
        io, ptr,
    };
    // Match strtof's decimal/hex rounding in a private C locale, but require
    // complete input and finite output. Do not change the process locale.
    type Locale = *mut c_void;
    const LC_NUMERIC_MASK: c_int = 1 << 1;
    unsafe extern "C" {
        fn newlocale(mask: c_int, name: *const c_char, base: Locale) -> Locale;
        fn strtof_l(s: *const c_char, end: *mut *mut c_char, locale: Locale) -> f32;
        fn freelocale(locale: Locale);
        fn __errno_location() -> *mut c_int;
    }
    let input =
        CString::new(s.trim_matches(|c: char| c.is_ascii_whitespace())).map_err(|_| invalid())?;
    // SAFETY: C string is terminated, null base requests an owned locale.
    let locale = unsafe { newlocale(LC_NUMERIC_MASK, c"C".as_ptr(), ptr::null_mut()) };
    if locale.is_null() {
        return Err(ParseError::io(0, io::Error::last_os_error()));
    }
    let mut end = ptr::null_mut();
    // SAFETY: input and writable end live throughout conversion; locale is
    // released exactly once. errno is thread-local. The end pointer is compared
    // with the input's terminating NUL (within its allocated buffer), never read.
    let (value, complete, overflow) = unsafe {
        let errno = __errno_location();
        let previous = *errno;
        *errno = 0;
        let value = strtof_l(input.as_ptr(), &mut end, locale);
        let overflow = *errno != 0 && value.abs() == f32::MAX;
        let complete = !ptr::eq(end, input.as_ptr())
            && ptr::eq(end, input.as_ptr().add(input.as_bytes().len()));
        freelocale(locale);
        *errno = previous;
        (value, complete, overflow)
    };
    // Underflow to zero/subnormal is intentional. Directed rounding can return
    // finite MAX on overflow, so retain that range error as well as finite().
    if !complete || overflow {
        return Err(invalid());
    }
    finite(value)
}
