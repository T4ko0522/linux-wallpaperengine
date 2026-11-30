use super::project::{invalid, object, optional, parse_json, required, string};
use super::{InputLimits, ParseError, ReadBudget};
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq)]
pub enum ComboValue {
    String(String),
    Signed(i64),
    Unsigned(u64),
    Float(f64),
}
impl ComboValue {
    pub fn key(&self) -> String {
        match self {
            Self::String(s) => s.clone(),
            Self::Signed(n) => n.to_string(),
            Self::Unsigned(n) => n.to_string(),
            Self::Float(n) if *n == 0.0 => "0".into(),
            Self::Float(n) if n.fract() == 0.0 => format!("{n:.0}"),
            Self::Float(n) => {
                // std::format's default general format picks the shorter form,
                // preferring fixed on ties; exponents carry a sign and two digits.
                let fixed = n.to_string();
                let scientific = format!("{n:e}");
                let Some((mantissa, exponent)) = scientific.split_once('e') else {
                    return fixed;
                };
                let exponent: i32 = exponent.parse().expect("float exponent digits");
                let scientific = format!("{mantissa}e{exponent:+03}");
                if scientific.len() < fixed.len() {
                    scientific
                } else {
                    fixed
                }
            }
        }
    }
    fn from_json(v: Value) -> Result<Self, ParseError> {
        match v {
            Value::String(s) => Ok(Self::String(s)),
            Value::Number(n) => {
                if let Some(n) = n.as_u64() {
                    Ok(Self::Unsigned(n))
                } else if let Some(n) = n.as_i64() {
                    Ok(Self::Signed(n))
                } else {
                    Ok(Self::Float(
                        n.as_f64().filter(|n| n.is_finite()).ok_or_else(invalid)?,
                    ))
                }
            }
            _ => Err(invalid()),
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct ComboOption {
    pub value: ComboValue,
    pub key: String,
    pub label: String,
}
#[derive(Debug, Clone, PartialEq)]
pub enum PropertyKind {
    Boolean(bool),
    Slider {
        value: f32,
        min: f32,
        max: f32,
        step: f32,
    },
    Color([f32; 4]),
    Combo {
        options: Vec<ComboOption>,
        initial: ComboValue,
        selected: Option<usize>,
    },
    Text,
    TextInput(String),
    UserShortcut(String),
    File(String),
    Directory(String),
    SceneTexture(String),
}
impl PropertyKind {
    /// Apply a CLI string to a separate current value, leaving the definition intact.
    /// An unmatched combo key and a display-only text property return `None`.
    pub fn with_raw_override(&self, raw: &str) -> Result<Option<Self>, ParseError> {
        let kind = match self {
            Self::Boolean(_) => Self::Boolean(matches!(raw, "true" | "1")),
            Self::Slider { min, max, step, .. } => Self::Slider {
                value: parse_slider_override(raw)?,
                min: *min,
                max: *max,
                step: *step,
            },
            Self::Color(_) => Self::Color(parse_property_color(raw)?),
            Self::Combo {
                options, initial, ..
            } => {
                let Some(index) = options.iter().position(|option| option.key == raw) else {
                    return Ok(None);
                };
                Self::Combo {
                    options: options.clone(),
                    initial: initial.clone(),
                    selected: Some(index),
                }
            }
            Self::Text => return Ok(None),
            Self::TextInput(_) => Self::TextInput(raw.into()),
            Self::UserShortcut(_) => Self::UserShortcut(raw.into()),
            Self::File(_) => Self::File(raw.into()),
            Self::Directory(_) => Self::Directory(raw.into()),
            Self::SceneTexture(_) => Self::SceneTexture(raw.into()),
        };
        Ok(Some(kind))
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyDefinition {
    pub name: String,
    pub text: String,
    pub kind: PropertyKind,
}
#[derive(Debug)]
pub struct RawProperty(Value);
impl RawProperty {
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
    /// Groups and unknown kinds are ignored as in PropertyParser.cpp.
    pub fn validate(self, name: String) -> Result<Option<PropertyDefinition>, ParseError> {
        parse_property(name, self.0)
    }
}
pub(crate) fn parse_properties(v: Option<Value>) -> Result<Vec<PropertyDefinition>, ParseError> {
    let Some(v) = v else {
        return Ok(Vec::new());
    };
    object(v)?
        .into_iter()
        .filter_map(|(name, v)| parse_property(name, v).transpose())
        .collect()
}
fn text(m: &mut Map<String, Value>, key: &str) -> Result<String, ParseError> {
    optional(m, key)
        .map(string)
        .unwrap_or_else(|| Ok(String::new()))
}
fn number(v: Value) -> Result<f32, ParseError> {
    let n = v.as_f64().ok_or_else(invalid)? as f32;
    if n.is_finite() { Ok(n) } else { Err(invalid()) }
}
fn optional_number(m: &mut Map<String, Value>, key: &str) -> Result<f32, ParseError> {
    optional(m, key).map(number).unwrap_or(Ok(0.0))
}
fn slider_default(value: Value) -> Result<f32, ParseError> {
    match value {
        Value::String(value) => value
            .parse::<f32>()
            .ok()
            .filter(|number| number.is_finite())
            .ok_or_else(invalid),
        value => number(value),
    }
}
/// Parse an override using the scene renderer's numeric conversion rules.
pub fn parse_slider_override(raw: &str) -> Result<f32, ParseError> {
    use std::{
        ffi::{CString, c_char, c_int, c_void},
        io, ptr,
    };
    // Linux libc's C locale accepts the same numeric prefixes as std::stof
    // (including hexadecimal floats), without changing the daemon's locale.
    type Locale = *mut c_void;
    const LC_NUMERIC_MASK: c_int = 1 << 1;
    unsafe extern "C" {
        fn newlocale(mask: c_int, name: *const c_char, base: Locale) -> Locale;
        fn strtof_l(s: *const c_char, end: *mut *mut c_char, locale: Locale) -> f32;
        fn freelocale(locale: Locale);
        fn __errno_location() -> *mut c_int;
    }
    let input = CString::new(raw).map_err(|_| invalid())?;
    // SAFETY: the locale name is NUL-terminated and a null base creates an
    // owned locale. A failed creation returns null.
    let locale = unsafe { newlocale(LC_NUMERIC_MASK, c"C".as_ptr(), ptr::null_mut()) };
    if locale.is_null() {
        return Err(ParseError::io(0, io::Error::last_os_error()));
    }
    let mut end = ptr::null_mut();
    // SAFETY: input is live and NUL-terminated, end is writable, and locale is
    // valid until freed below. errno points to this thread's own libc storage.
    let (value, failed) = unsafe {
        let errno = __errno_location();
        let previous = *errno;
        *errno = 0;
        let value = strtof_l(input.as_ptr(), &mut end, locale);
        let failed = *errno != 0;
        freelocale(locale);
        *errno = previous;
        (value, failed)
    };
    if failed || ptr::eq(end, input.as_ptr()) || !value.is_finite() {
        return Err(invalid());
    }
    Ok(value)
}
fn parse_property(name: String, v: Value) -> Result<Option<PropertyDefinition>, ParseError> {
    // C++ optional("type") treats non-objects and missing/null type alike;
    // unsupported type values do not invalidate the other properties.
    let Value::Object(mut m) = v else {
        return Ok(None);
    };
    let Some(Value::String(ty)) = optional(&mut m, "type") else {
        return Ok(None);
    };
    if !matches!(
        ty.as_str(),
        "bool"
            | "slider"
            | "color"
            | "combo"
            | "text"
            | "textinput"
            | "usershortcut"
            | "file"
            | "directory"
            | "scenetexture"
    ) {
        return Ok(None);
    }
    let text = text(&mut m, "text")?;
    let kind = match ty.as_str() {
        "bool" => PropertyKind::Boolean(match optional(&mut m, "value") {
            None => false,
            Some(Value::Bool(v)) => v,
            Some(Value::String(value)) => match value.as_str() {
                "true" => true,
                "false" => false,
                _ => return Err(invalid()),
            },
            _ => return Err(invalid()),
        }),
        "slider" => PropertyKind::Slider {
            value: slider_default(required(&mut m, "value")?)?,
            min: optional_number(&mut m, "min")?,
            max: optional_number(&mut m, "max")?,
            step: optional_number(&mut m, "step")?,
        },
        "color" => PropertyKind::Color(parse_property_color(&string(required(&mut m, "value")?)?)?),
        "combo" => {
            let Value::Array(raw_options) = required(&mut m, "options")? else {
                return Err(invalid());
            };
            let mut options = Vec::new();
            for option in raw_options {
                let Value::Object(mut o) = option else {
                    continue;
                };
                let value = ComboValue::from_json(required(&mut o, "value")?)?;
                options.push(ComboOption {
                    key: value.key(),
                    value,
                    label: string(required(&mut o, "label")?)?,
                });
            }
            options.sort_by(|a, b| a.key.cmp(&b.key));
            let initial = ComboValue::from_json(required(&mut m, "value")?)?;
            let key = initial.key();
            let is_string = matches!(initial, ComboValue::String(_));
            let selected = options
                .iter()
                .position(|o| o.key == key && matches!(o.value, ComboValue::String(_)) == is_string)
                .or_else(|| options.iter().position(|o| o.key == key));
            PropertyKind::Combo {
                options,
                initial,
                selected,
            }
        }
        "text" => PropertyKind::Text,
        "textinput" | "usershortcut" => {
            let value = match optional(&mut m, "value") {
                None => String::new(),
                Some(Value::String(s)) => s,
                Some(v) => property_json_text(&v),
            };
            if ty == "textinput" {
                PropertyKind::TextInput(value)
            } else {
                PropertyKind::UserShortcut(value)
            }
        }
        "file" => PropertyKind::File(self::text(&mut m, "value")?),
        "directory" => PropertyKind::Directory(self::text(&mut m, "value")?),
        "scenetexture" => PropertyKind::SceneTexture(string(required(&mut m, "value")?)?),
        _ => unreachable!(),
    };
    Ok(Some(PropertyDefinition { name, text, kind }))
}
pub(super) fn parse_color(s: &str) -> Result<[f32; 4], ParseError> {
    parse_color_components(s, false)
}

fn parse_property_color(s: &str) -> Result<[f32; 4], ParseError> {
    parse_color_components(s, true)
}

fn parse_color_components(s: &str, normalized_integers: bool) -> Result<[f32; 4], ParseError> {
    if let Some(digits) = s.strip_prefix('#') {
        let (bits, alpha) = match digits.len() {
            3 => (4, false),
            4 => (4, true),
            6 => (8, false),
            8 => (8, true),
            _ => return Err(invalid()),
        };
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let packed = u32::from_str_radix(digits, 16).map_err(|_| invalid())?;
        let mask = (1u32 << bits) - 1;
        let red = if alpha { 3 } else { 2 };
        let component = |offset| ((packed >> (offset * bits)) & mask) as f32 / mask as f32;
        return Ok([
            component(red),
            component(red - 1),
            component(red - 2),
            if alpha { component(0) } else { 1.0 },
        ]);
    }
    let mut color = [0.0, 0.0, 0.0, 1.0];
    let mut count = 0;
    for token in s
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
    {
        if count == 4 {
            return Err(invalid());
        }
        let n = if s.contains('.') {
            token.parse::<f32>().map_err(|_| invalid())?
        } else {
            token.parse::<i32>().map_err(|_| invalid())? as f32
        };
        if !n.is_finite() {
            return Err(invalid());
        }
        color[count] = n;
        count += 1;
    }
    if count < 3 {
        return Err(invalid());
    }
    let normalized = normalized_integers && color[..count].iter().all(|n| (0.0..=1.0).contains(n));
    if !s.contains('.') && !normalized {
        for component in &mut color[..count] {
            *component /= 255.0;
        }
    }
    Ok(color)
}

/// Match nlohmann's compact dump at the textinput/usershortcut boundary.
/// Numeric text becomes a script-visible string, so exponent spelling matters.
fn property_json_text(value: &Value) -> String {
    fn append(value: &Value, out: &mut String) {
        match value {
            Value::Number(n) if n.is_f64() => {
                let n = n.as_f64().expect("JSON float");
                if n == 0.0 {
                    out.push_str(if n.is_sign_negative() { "-0.0" } else { "0.0" });
                    return;
                }
                let scientific = format!("{n:e}");
                let (mantissa, exponent) =
                    scientific.split_once('e').expect("finite float exponent");
                let exponent: i32 = exponent.parse().expect("float exponent digits");
                // nlohmann detail/conversions/to_chars.hpp: min_exp=-4,
                // max_exp=digits10 (15 for double), n=exponent+1.
                if (-4..15).contains(&exponent) {
                    let fixed = n.to_string();
                    out.push_str(&fixed);
                    if !fixed.contains('.') {
                        out.push_str(".0");
                    }
                } else {
                    use std::fmt::Write;
                    write!(out, "{mantissa}e{exponent:+03}").expect("String write");
                }
            }
            Value::Array(values) => {
                out.push('[');
                for (i, value) in values.iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    append(value, out);
                }
                out.push(']');
            }
            Value::Object(values) => {
                out.push('{');
                for (i, (key, value)) in values.iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    out.push_str(&serde_json::to_string(key).expect("JSON string"));
                    out.push(':');
                    append(value, out);
                }
                out.push('}');
            }
            _ => out.push_str(&value.to_string()),
        }
    }
    let mut output = String::new();
    append(value, &mut output);
    output
}
