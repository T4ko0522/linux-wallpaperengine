//! Camera/general input only. No object validation, property binding or script execution.
use super::project::{invalid, object, optional, parse_json, required, string};
use super::{InputLimits, ParseError, ReadBudget, Timeline};
use glam::{Vec2, Vec3, Vec4};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, Clone, PartialEq)]
pub enum SettingValue {
    Null,
    Bool(bool),
    Int(i32),
    Float(f32),
    String(String),
    Vec2(Vec2),
    Vec3(Vec3),
    Vec4(Vec4),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingReference {
    pub name: String,
    pub condition: Option<String>,
}
/// Unbound setting. Original JSON values and script metadata survive conversion.
/// Unknown wrapper fields outside the timeline are discarded by validation;
/// RawSceneSettings retains them.
#[derive(Debug, Clone, PartialEq)]
pub struct UserSetting {
    pub value: SettingValue,
    pub original_value: Option<Value>,
    pub reference: Option<SettingReference>,
    pub script: Option<String>,
    pub script_properties: BTreeMap<String, UserSetting>,
    raw_metadata: Option<Arc<RawSettingMetadata>>,
}

#[derive(Debug, PartialEq)]
struct RawSettingMetadata {
    script_properties: Option<Value>,
    timeline: Option<Value>,
}

impl UserSetting {
    pub(super) fn default_value(value: SettingValue) -> Self {
        Self {
            value,
            original_value: None,
            reference: None,
            script: None,
            script_properties: BTreeMap::new(),
            raw_metadata: None,
        }
    }

    /// Includes inactive/non-object properties, which C++ does not interpret.
    pub fn script_properties_raw(&self) -> Option<&Value> {
        self.raw_metadata.as_ref()?.script_properties.as_ref()
    }

    pub fn timeline_raw(&self) -> Option<&Value> {
        self.raw_metadata.as_ref()?.timeline.as_ref()
    }

    pub(crate) fn timeline_channels(
        &self,
        budget: &ReadBudget<'_>,
    ) -> Result<Option<super::timeline::TimelineChannels>, ParseError> {
        self.timeline_raw()
            .map(|raw| super::timeline::parse_channels(raw, budget))
            .transpose()
    }

    /// Decode timeline metadata without changing the static setting or binding.
    pub fn timeline<'a>(
        &'a self,
        budget: &ReadBudget<'_>,
    ) -> Result<Option<Timeline<'a>>, ParseError> {
        self.timeline_raw()
            .map(|raw| super::timeline::parse(raw, budget))
            .transpose()
    }
}
#[derive(Debug, PartialEq)]
pub struct CameraSettings {
    pub center: Vec3,
    pub eye: Vec3,
    pub up: Vec3,
    pub nearz: UserSetting,
    pub farz: UserSetting,
    pub fov: UserSetting,
}
#[derive(Debug, PartialEq)]
pub struct SceneProjection {
    pub width: i32,
    pub height: i32,
    pub is_auto: bool,
}
#[derive(Debug, PartialEq)]
pub struct GeneralSettings {
    pub camerapreview: bool,
    pub zoom: Option<UserSetting>,
    pub ambientcolor: UserSetting,
    pub skylightcolor: UserSetting,
    pub clearcolor: UserSetting,
    pub camerafade: UserSetting,
    pub bloom: UserSetting,
    pub bloomstrength: UserSetting,
    pub bloomthreshold: UserSetting,
    pub cameraparallax: UserSetting,
    pub cameraparallaxamount: UserSetting,
    pub cameraparallaxdelay: UserSetting,
    pub cameraparallaxmouseinfluence: UserSetting,
    pub camerashake: UserSetting,
    pub camerashakeamplitude: UserSetting,
    pub camerashakeroughness: UserSetting,
    pub camerashakespeed: UserSetting,
}
#[derive(Debug, PartialEq)]
pub struct SceneSettings {
    pub camera: CameraSettings,
    pub general: GeneralSettings,
    pub projection: SceneProjection,
}
/// Bounded source tree, including objects and unknown fields. Validation consumes
/// the tree and returns camera/general only; it does not certify a complete scene.
#[derive(Debug)]
pub struct RawSceneSettings(Value);
impl RawSceneSettings {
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
    pub fn validate(self, budget: &ReadBudget<'_>) -> Result<SceneSettings, ParseError> {
        budget.checkpoint(0)?;
        parse_root(&mut object(self.0)?, budget)
    }
}

/// Consume the settings sections of an already bounded scene JSON tree.
pub(super) fn parse_root(
    root: &mut Map<String, Value>,
    budget: &ReadBudget<'_>,
) -> Result<SceneSettings, ParseError> {
    budget.checkpoint(0)?;
    let mut camera = object(required(root, "camera")?)?;
    let mut general = object(required(root, "general")?)?;
    // Only presence is checked here, as by parseScene; object parsing is separate.
    if !root.contains_key("objects") {
        return Err(invalid());
    }
    let projection = match optional(&mut general, "orthogonalprojection") {
        None => SceneProjection {
            width: 0,
            height: 0,
            is_auto: true,
        },
        Some(value) => {
            let mut p = object(value)?;
            if boolean(optional(&mut p, "auto"))? {
                SceneProjection {
                    width: 0,
                    height: 0,
                    is_auto: true,
                }
            } else {
                SceneProjection {
                    width: integer(required(&mut p, "width")?)?,
                    height: integer(required(&mut p, "height")?)?,
                    is_auto: false,
                }
            }
        }
    };
    Ok(SceneSettings {
        camera: CameraSettings {
            center: vector3(required(&mut camera, "center")?)?,
            eye: vector3(required(&mut camera, "eye")?)?,
            up: vector3(required(&mut camera, "up")?)?,
            nearz: setting(budget, &mut camera, "nearz", SettingValue::Float(0.0))?,
            farz: setting(budget, &mut camera, "farz", SettingValue::Float(1000.0))?,
            fov: setting(budget, &mut camera, "fov", SettingValue::Float(50.0))?,
        },
        general: GeneralSettings {
            camerapreview: boolean(optional(&mut general, "camerapreview"))?,
            zoom: optional(&mut general, "zoom")
                .map(|value| parse_setting(value, budget))
                .transpose()?,
            ambientcolor: setting(
                budget,
                &mut general,
                "ambientcolor",
                SettingValue::Vec3(Vec3::ZERO),
            )?,
            skylightcolor: setting(
                budget,
                &mut general,
                "skylightcolor",
                SettingValue::Vec3(Vec3::ZERO),
            )?,
            clearcolor: setting(
                budget,
                &mut general,
                "clearcolor",
                SettingValue::Vec3(Vec3::ONE),
            )?,
            camerafade: setting(
                budget,
                &mut general,
                "camerafade",
                SettingValue::Bool(false),
            )?,
            bloom: setting(budget, &mut general, "bloom", SettingValue::Bool(false))?,
            bloomstrength: setting(
                budget,
                &mut general,
                "bloomstrength",
                SettingValue::Float(0.0),
            )?,
            bloomthreshold: setting(
                budget,
                &mut general,
                "bloomthreshold",
                SettingValue::Float(0.0),
            )?,
            cameraparallax: setting(
                budget,
                &mut general,
                "cameraparallax",
                SettingValue::Bool(false),
            )?,
            cameraparallaxamount: setting(
                budget,
                &mut general,
                "cameraparallaxamount",
                SettingValue::Float(1.0),
            )?,
            cameraparallaxdelay: setting(
                budget,
                &mut general,
                "cameraparallaxdelay",
                SettingValue::Float(0.0),
            )?,
            cameraparallaxmouseinfluence: setting(
                budget,
                &mut general,
                "cameraparallaxmouseinfluence",
                SettingValue::Float(1.0),
            )?,
            camerashake: setting(
                budget,
                &mut general,
                "camerashake",
                SettingValue::Bool(false),
            )?,
            camerashakeamplitude: setting(
                budget,
                &mut general,
                "camerashakeamplitude",
                SettingValue::Float(0.0),
            )?,
            camerashakeroughness: setting(
                budget,
                &mut general,
                "camerashakeroughness",
                SettingValue::Float(0.0),
            )?,
            camerashakespeed: setting(
                budget,
                &mut general,
                "camerashakespeed",
                SettingValue::Float(0.0),
            )?,
        },
        projection,
    })
}
pub(super) fn setting(
    budget: &ReadBudget<'_>,
    m: &mut Map<String, Value>,
    key: &str,
    default: SettingValue,
) -> Result<UserSetting, ParseError> {
    optional(m, key)
        .map(|value| parse_setting(value, budget))
        .unwrap_or_else(|| Ok(UserSetting::default_value(default)))
}
pub(super) fn parse_setting(
    data: Value,
    budget: &ReadBudget<'_>,
) -> Result<UserSetting, ParseError> {
    parse_setting_color(data, budget, false)
}
pub(super) fn parse_setting_color(
    data: Value,
    budget: &ReadBudget<'_>,
    color: bool,
) -> Result<UserSetting, ParseError> {
    budget.checkpoint(0)?;
    let (value, reference, script, props, timeline_raw) = if let Value::Object(mut m) = data {
        // require() in C++ accepts explicit null; only a missing key is invalid.
        let value = m.remove("value").ok_or_else(invalid)?;
        let reference = match optional(&mut m, "user") {
            None => None,
            Some(Value::String(name)) => Some(SettingReference {
                name,
                condition: None,
            }),
            Some(v) => {
                let mut r = object(v)?;
                Some(SettingReference {
                    name: string(required(&mut r, "name")?)?,
                    condition: Some(string(required(&mut r, "condition")?)?),
                })
            }
        };
        let script = optional(&mut m, "script").map(string).transpose()?;
        (
            value,
            reference,
            script,
            m.remove("scriptproperties"),
            m.remove("animation"),
        )
    } else {
        (data, None, None, None, None)
    };
    let (script_properties, script_properties_raw) = match (script.is_some(), props) {
        (true, Some(Value::Object(properties))) => {
            let parsed = properties
                .into_iter()
                .map(|(name, property)| Ok((name, parse_setting(property, budget)?)))
                .collect::<Result<BTreeMap<_, _>, ParseError>>()?;
            (parsed, None)
        }
        (_, raw) => (BTreeMap::new(), raw),
    };
    Ok(UserSetting {
        value: match &value {
            Value::String(s) if color => {
                SettingValue::Vec4(Vec4::from_array(super::property::parse_color(s)?))
            }
            _ => dynamic(&value)?,
        },
        original_value: Some(value),
        reference,
        script,
        script_properties,
        raw_metadata: (script_properties_raw.is_some() || timeline_raw.is_some()).then(|| {
            Arc::new(RawSettingMetadata {
                script_properties: script_properties_raw,
                timeline: timeline_raw,
            })
        }),
    })
}
pub(super) fn number(n: &serde_json::Number) -> Result<f32, ParseError> {
    finite(if let Some(v) = n.as_i64() {
        v as f32
    } else if let Some(v) = n.as_u64() {
        v as f32
    } else {
        n.as_f64().ok_or_else(invalid)? as f32
    })
}
fn vector3(v: Value) -> Result<Vec3, ParseError> {
    match v {
        Value::Number(n) => Ok(Vec3::splat(number(&n)?)),
        Value::String(s) => {
            let v = components(&s)?;
            if v.len() != 3 {
                return Err(invalid());
            }
            Ok(Vec3::new(v[0], v[1], v[2]))
        }
        _ => Err(invalid()),
    }
}
fn components(s: &str) -> Result<Vec<f32>, ParseError> {
    let v: Vec<_> = s.split(' ').take(5).collect();
    if !(2..=4).contains(&v.len()) {
        return Err(invalid());
    }
    v.into_iter().map(component).collect()
}
fn dynamic(v: &Value) -> Result<SettingValue, ParseError> {
    Ok(match v {
        Value::Null => SettingValue::Null,
        Value::Bool(b) => SettingValue::Bool(*b),
        Value::Number(n) if n.is_i64() || n.is_u64() => SettingValue::Int(integer(v.clone())?),
        Value::Number(n) => SettingValue::Float(number(n)?),
        Value::String(s) if s.contains('\0') => return Err(invalid()),
        Value::String(s) if s.contains(' ') => {
            // #733: an authored date format is text, not a zero-filled vector.
            let mut values = Vec::new();
            let mut invalid_number = false;
            for part in s.split(' ') {
                match numeric(part.trim_matches(|c: char| c.is_ascii_whitespace()))? {
                    NumericToken::Finite { value: n, .. } => {
                        if values.len() < 5 {
                            values.push(n);
                        }
                    }
                    NumericToken::Text => return Ok(SettingValue::String(s.clone())),
                    NumericToken::NonFinite => invalid_number = true,
                }
            }
            if invalid_number {
                return Err(invalid());
            }
            match values.as_slice() {
                [x, y] => SettingValue::Vec2(Vec2::new(*x, *y)),
                [x, y, z] => SettingValue::Vec3(Vec3::new(*x, *y, *z)),
                [x, y, z, w] => SettingValue::Vec4(Vec4::new(*x, *y, *z, *w)),
                _ => return Err(invalid()),
            }
        }
        Value::String(s) => match numeric(s)? {
            NumericToken::Finite {
                value,
                range_error: false,
            } => SettingValue::Float(value),
            NumericToken::NonFinite => return Err(invalid()),
            // std::stof throws on underflow; its catch path preserves the text.
            _ => SettingValue::String(s.clone()),
        },
        // An explicitly wrapped object has no native scalar representation.
        // Keep its authored JSON and a Null default, which the binding can replace.
        Value::Object(_) => SettingValue::Null,
        Value::Array(_) => return Err(invalid()),
    })
}
fn boolean(value: Option<Value>) -> Result<bool, ParseError> {
    match value {
        None => Ok(false),
        Some(Value::Bool(v)) => Ok(v),
        _ => Err(invalid()),
    }
}
pub(super) fn integer(value: Value) -> Result<i32, ParseError> {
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
fn component(s: &str) -> Result<f32, ParseError> {
    match numeric(s.trim_matches(|c: char| c.is_ascii_whitespace()))? {
        NumericToken::Finite { value, .. } => Ok(value),
        _ => Err(invalid()),
    }
}
enum NumericToken {
    Text,
    Finite { value: f32, range_error: bool },
    NonFinite,
}
/// Classify complete C-locale numbers separately from text so that vector
/// inference can examine the whole string before rejecting a nonfinite token.
fn numeric(s: &str) -> Result<NumericToken, ParseError> {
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
    let input = CString::new(s).map_err(|_| invalid())?;
    // SAFETY: C string is terminated, null base requests an owned locale.
    let locale = unsafe { newlocale(LC_NUMERIC_MASK, c"C".as_ptr(), ptr::null_mut()) };
    if locale.is_null() {
        return Err(ParseError::io(0, io::Error::last_os_error()));
    }
    let mut end = ptr::null_mut();
    // SAFETY: input and writable end live throughout conversion; locale is
    // released exactly once. errno is thread-local. The end pointer is compared
    // with the input's terminating NUL (within its allocated buffer), never read.
    let (value, complete, range_error) = unsafe {
        let errno = __errno_location();
        let previous = *errno;
        *errno = 0;
        let value = strtof_l(input.as_ptr(), &mut end, locale);
        let range_error = *errno != 0;
        let complete = !ptr::eq(end, input.as_ptr())
            && ptr::eq(end, input.as_ptr().add(input.as_bytes().len()));
        freelocale(locale);
        *errno = previous;
        (value, complete, range_error)
    };
    if !complete {
        return Ok(NumericToken::Text);
    }
    // Reject finite MAX overflow under directed rounding as well as Inf/NaN.
    if !value.is_finite() || (range_error && value.abs() == f32::MAX) {
        return Ok(NumericToken::NonFinite);
    }
    Ok(NumericToken::Finite { value, range_error })
}
