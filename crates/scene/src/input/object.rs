//! Common object metadata and Image/Sound/Particle/Text input without asset loading.
use super::project::{invalid, object, optional, parse_json, string, unsupported};
use super::scene_settings::{integer, setting};
use super::{InputLimits, ParseError, ReadBudget, SettingValue, UserSetting};
use glam::{Vec2, Vec3};
use serde_json::Value;

/// Classification follows native dispatch priority, not payload validity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    Image,
    Sound,
    Particle,
    Text,
    Light,
    Shape,
    Base,
}
#[derive(Debug, PartialEq)]
pub struct ObjectMetadata {
    pub id: i32,
    pub name: String,
    pub dependencies: Vec<i32>,
    pub parent: Option<i32>,
    pub origin: UserSetting,
    pub scale: UserSetting,
    pub angles: UserSetting,
    pub visible: UserSetting,
    pub group_parallax_depth: Option<UserSetting>,
}
#[derive(Debug, PartialEq)]
pub struct SoundPayload {
    pub sounds: Vec<String>,
    pub playbackmode: Option<String>,
    pub start_silent: bool,
}
/// Common metadata and the selected Image, Sound, Particle or Text input.
/// Particle inline definitions are validated alongside the object. Other kinds
/// retain common metadata only. Validation performs no asset I/O.
#[derive(Debug, PartialEq)]
pub struct ObjectInput {
    pub common: ObjectMetadata,
    kind: ObjectKind,
    image: Option<super::ImagePayload>,
    sound: Option<SoundPayload>,
    particle: Option<super::ParticlePayload>,
    text: Option<super::TextPayload>,
    camera_zoom: Option<UserSetting>,
    camera_path: Option<String>,
}
impl ObjectInput {
    pub fn image(&self) -> Option<&super::ImagePayload> {
        self.image.as_ref()
    }
    pub fn text(&self) -> Option<&super::TextPayload> {
        self.text.as_ref()
    }
    pub fn particle(&self) -> Option<&super::ParticlePayload> {
        self.particle.as_ref()
    }
    pub fn kind(&self) -> ObjectKind {
        self.kind
    }
    pub fn sound(&self) -> Option<&SoundPayload> {
        self.sound.as_ref()
    }
    pub fn camera_zoom(&self) -> Option<&UserSetting> {
        self.camera_zoom.as_ref()
    }
    pub(crate) fn camera_path(&self) -> Option<&str> {
        self.camera_path.as_deref()
    }
}
/// Bounded JSON including unknown and unsupported payload fields.
#[derive(Debug)]
pub struct RawObject(Value);
impl RawObject {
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
    pub fn validate(self, budget: &ReadBudget<'_>) -> Result<ObjectInput, ParseError> {
        Self::validate_value(self.0, budget)
    }
    /// Validate an object already covered by a containing JSON input's bounds.
    pub(super) fn validate_value(
        value: Value,
        budget: &ReadBudget<'_>,
    ) -> Result<ObjectInput, ParseError> {
        budget.checkpoint(0)?;
        let mut m = object(value)?;
        let kind = if m.get("image").is_some_and(Value::is_string) {
            ObjectKind::Image
        } else if m.get("sound").is_some_and(Value::is_array) {
            ObjectKind::Sound
        } else if m.get("particle").is_some_and(|v| {
            v.is_object() || v.as_str().is_some_and(|s| !s.is_empty() && s != "None")
        }) {
            ObjectKind::Particle
        } else if m.contains_key("text") {
            ObjectKind::Text
        } else if m.contains_key("light") {
            ObjectKind::Light
        } else if m.contains_key("shape") {
            ObjectKind::Shape
        } else {
            ObjectKind::Base
        };
        if kind == ObjectKind::Base
            && let Some(model) = m.get("model").and_then(Value::as_str)
            && std::path::Path::new(model)
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("mdl"))
        {
            return Err(unsupported(format!(
                "legacy 3D model scene objects are unsupported: {model:?}"
            )));
        }
        // The native catch covers id AND name. A bool id survives only if the
        // first attempt succeeds; fallback accepts numeric ids only.
        // Reject numeric overflow even on the fallback path (native casts unsafe).
        let id_value = m.remove("id");
        let name_value = m.remove("name");
        let numeric_id = id_value
            .as_ref()
            .filter(|v| v.is_number())
            .map(|v| integer(v.clone()))
            .transpose()?;
        let (id, name) = match (id_value.as_ref(), name_value.as_ref()) {
            (Some(v), Some(Value::String(name))) if v.is_number() || v.is_boolean() => {
                (integer(v.clone())?, name.clone())
            }
            _ => (
                numeric_id.unwrap_or(-1),
                match name_value {
                    Some(Value::String(s)) => s,
                    Some(v @ Value::Number(_)) => integer(v)?.to_string(),
                    _ => "unknown".into(),
                },
            ),
        };
        let dependencies = match m.remove("dependencies") {
            Some(Value::Array(values)) => values
                .into_iter()
                .map(|v| {
                    budget.checkpoint(0)?;
                    integer(v)
                })
                .collect::<Result<_, _>>()?,
            _ => Vec::new(),
        };
        let group_parallax_depth = if !matches!(kind, ObjectKind::Image | ObjectKind::Particle)
            && m.get("parallaxDepth").is_some_and(|value| !value.is_null())
        {
            Some(setting(
                budget,
                &mut m,
                "parallaxDepth",
                SettingValue::Vec2(Vec2::ZERO),
            )?)
        } else {
            None
        };
        let common = ObjectMetadata {
            id,
            name,
            dependencies,
            parent: optional(&mut m, "parent").map(integer).transpose()?,
            origin: setting(budget, &mut m, "origin", SettingValue::Vec3(Vec3::ZERO))?,
            scale: setting(budget, &mut m, "scale", SettingValue::Vec3(Vec3::ONE))?,
            angles: setting(budget, &mut m, "angles", SettingValue::Vec3(Vec3::ZERO))?,
            visible: setting(budget, &mut m, "visible", SettingValue::Bool(true))?,
            group_parallax_depth,
        };
        let image = if kind == ObjectKind::Image {
            Some(super::image::parse(&mut m, &common, budget)?)
        } else {
            None
        };
        let sound = if kind == ObjectKind::Sound {
            let Some(Value::Array(values)) = m.remove("sound") else {
                return Err(invalid());
            };
            Some(SoundPayload {
                sounds: values
                    .into_iter()
                    .map(|v| {
                        budget.checkpoint(0)?;
                        string(v)
                    })
                    .collect::<Result<_, _>>()?,
                playbackmode: optional(&mut m, "playbackmode").map(string).transpose()?,
                start_silent: match optional(&mut m, "startsilent") {
                    None => false,
                    Some(Value::Bool(value)) => value,
                    _ => return Err(invalid()),
                },
            })
        } else {
            None
        };
        let particle = if kind == ObjectKind::Particle {
            Some(super::particle::parse(&mut m, &common, budget)?)
        } else {
            None
        };
        let text = if kind == ObjectKind::Text {
            Some(super::text::parse(&mut m, &common, budget)?)
        } else {
            None
        };
        let camera_zoom =
            if kind == ObjectKind::Base && m.get("camera").is_some_and(Value::is_string) {
                Some(setting(budget, &mut m, "zoom", SettingValue::Float(1.0))?)
            } else {
                None
            };
        let camera_path = camera_zoom
            .as_ref()
            .and_then(|_| m.remove("path"))
            .and_then(|value| match value {
                Value::String(path) if !path.is_empty() => Some(path),
                _ => None,
            });
        budget.checkpoint(0)?;
        Ok(ObjectInput {
            common,
            kind,
            image,
            sound,
            particle,
            text,
            camera_zoom,
            camera_path,
        })
    }
}
