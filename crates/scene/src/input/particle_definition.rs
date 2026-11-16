//! Particle definition metadata. Material and child particle references remain unresolved.
use super::model::component;
use super::particle_behavior::{parse_initializer, parse_operator};
use super::project::invalid;
use super::scene_settings::{integer, number};
use super::{ParseError, ParticleInitializer, ParticleOperator, ReadBudget};
use glam::{IVec3, Vec2, Vec3};
use serde_json::{Map, Value};

#[derive(Debug, PartialEq)]
pub struct ParticleDefinition {
    pub material_reference: Option<String>,
    pub animation_mode: String,
    pub sequence_multiplier: f32,
    pub max_count: u32,
    pub start_time: u32,
    pub flags: u32,
    pub emitters: Vec<ParticleEmitter>,
    pub initializers: Vec<ParticleInitializer>,
    pub operators: Vec<ParticleOperator>,
    pub renderers: Vec<ParticleRenderer>,
    pub control_points: Vec<ParticleControlPoint>,
    pub children: Vec<ParticleChild>,
}

#[derive(Debug, PartialEq)]
pub struct ParticleEmitter {
    pub id: i32,
    pub name: String,
    pub directions: Vec3,
    pub distance_min: Vec3,
    pub distance_max: Vec3,
    pub origin: Vec3,
    pub sign: IVec3,
    pub instantaneous: u32,
    pub speed_min: f32,
    pub speed_max: f32,
    pub rate: f32,
    pub control_point: i32,
    pub flags: u32,
    pub cone: f32,
    pub delay: f32,
    pub duration: f32,
    pub audio_processing_bounds: Vec2,
    pub audio_processing_exponent: f32,
    pub audio_processing_frequency_start: i32,
    pub audio_processing_frequency_end: i32,
    pub audio_processing_mode: i32,
    pub min_periodic_delay: f32,
    pub max_periodic_delay: f32,
    pub min_periodic_duration: f32,
    pub max_periodic_duration: f32,
}

#[derive(Debug, PartialEq)]
pub struct ParticleRenderer {
    pub name: String,
    pub length: f32,
    pub max_length: f32,
    pub min_length: f32,
    pub subdivision: f32,
    pub segments: f32,
    pub uv_scale: f32,
    pub uv_scrolling: bool,
    pub uv_smoothing: bool,
    pub fade_alpha: bool,
    pub fade_size: bool,
}

#[derive(Debug, PartialEq)]
pub struct ParticleControlPoint {
    pub id: i32,
    pub flags: u32,
    pub offset: Vec3,
    pub lock_to_pointer: bool,
    pub parent_control_point: i32,
}

#[derive(Debug, PartialEq)]
pub struct ParticleChild {
    pub kind: String,
    pub name: String,
    pub max_count: i32,
    pub control_point_start_index: i32,
    pub set_control_points: bool,
    pub probability: f32,
    pub angles: Vec3,
    pub origin: Vec3,
    pub scale: Vec3,
    pub particle_reference: Option<String>,
}

pub(super) fn parse(
    data: &Map<String, Value>,
    budget: &ReadBudget<'_>,
) -> Result<ParticleDefinition, ParseError> {
    budget.checkpoint(0)?;
    let emitters = collection(data, "emitter", budget, parse_emitter)?;
    let initializers = behaviors(data, "initializer", budget, parse_initializer)?;
    let operators = behaviors(data, "operator", budget, parse_operator)?;
    let mut renderers = collection(data, "renderer", budget, parse_renderer)?;
    if renderers.is_empty() {
        renderers.push(parse_renderer(Fields(None))?);
    }
    let data_fields = Fields(Some(data));
    let definition = ParticleDefinition {
        material_reference: data_fields.string("material").map(str::to_owned),
        animation_mode: data_fields.string_or("animationmode", "sequence"),
        sequence_multiplier: match data.get("sequencemultiplier") {
            Some(Value::Number(value)) => number(value)?,
            _ => 1.0,
        },
        max_count: header_unsigned(data, "maxcount", 100)?,
        start_time: header_unsigned(data, "starttime", 0)?,
        flags: header_unsigned(data, "flags", 0)?,
        emitters,
        initializers,
        operators,
        renderers,
        control_points: collection(data, "controlpoint", budget, parse_control_point)?,
        children: collection(data, "children", budget, parse_child)?,
    };
    budget.checkpoint(0)?;
    Ok(definition)
}

fn behaviors<T>(
    data: &Map<String, Value>,
    field: &str,
    budget: &ReadBudget<'_>,
    parse: impl Fn(&Value, &ReadBudget<'_>) -> Result<Option<T>, ParseError>,
) -> Result<Vec<T>, ParseError> {
    let Some(values) = data.get(field).and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut behaviors = Vec::new();
    for value in values {
        budget.checkpoint(0)?;
        if let Some(behavior) = parse(value, budget)? {
            behaviors.push(behavior);
        }
    }
    Ok(behaviors)
}

fn collection<T>(
    data: &Map<String, Value>,
    field: &str,
    budget: &ReadBudget<'_>,
    parse: impl Fn(Fields<'_>) -> Result<T, ParseError>,
) -> Result<Vec<T>, ParseError> {
    let Some(values) = data.get(field).and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    values
        .iter()
        .map(|value| {
            budget.checkpoint(0)?;
            parse(Fields(value.as_object()))
        })
        .collect()
}

fn parse_emitter(data: Fields<'_>) -> Result<ParticleEmitter, ParseError> {
    let sign = match data
        .get("sign")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    {
        Some([x, y, z, ..]) => IVec3::new(
            integer(x.clone())?,
            integer(y.clone())?,
            integer(z.clone())?,
        ),
        _ => IVec3::ZERO,
    };
    let audio_processing_bounds = match data.get("audioprocessingbounds") {
        Some(Value::String(value)) => {
            Vec2::from_array(vector_components(value.split(' '), component)?)
        }
        Some(Value::Array(values)) => match values.as_slice() {
            [x, y, ..] => Vec2::new(arithmetic_float(x)?, arithmetic_float(y)?),
            _ => Vec2::new(0.8, 1.0),
        },
        _ => Vec2::new(0.8, 1.0),
    };
    Ok(ParticleEmitter {
        id: data.integer("id", -1)?,
        name: data.string_or("name", ""),
        directions: data.vec3("directions", Vec3::new(1.0, 1.0, 0.0))?,
        distance_min: data.vec3("distancemin", Vec3::ZERO)?,
        distance_max: data.vec3("distancemax", Vec3::new(256.0, 256.0, 0.0))?,
        origin: data.vec3("origin", Vec3::ZERO)?,
        sign,
        instantaneous: data.unsigned("instantaneous", 0)?,
        speed_min: data.float("speedmin", 0.0)?,
        speed_max: data.float("speedmax", 0.0)?,
        rate: data.float("rate", 10.0)?,
        control_point: data.integer("controlpoint", 0)?,
        flags: data.unsigned("flags", 0)?,
        cone: data.float("cone", 0.0)?,
        delay: data.float("delay", 0.0)?,
        duration: data.float("duration", 0.0)?,
        audio_processing_bounds,
        audio_processing_exponent: data.float("audioprocessingexponent", 2.0)?,
        audio_processing_frequency_start: data.integer("audioprocessingfrequencystart", 0)?,
        audio_processing_frequency_end: data.integer("audioprocessingfrequencyend", 1)?,
        audio_processing_mode: data.integer("audioprocessingmode", 0)?,
        min_periodic_delay: data.float("minperiodicdelay", 1.0)?,
        max_periodic_delay: data.float("maxperiodicdelay", 2.0)?,
        min_periodic_duration: data.float("minperiodicduration", 2.0)?,
        max_periodic_duration: data.float("maxperiodicduration", 3.0)?,
    })
}

fn parse_renderer(data: Fields<'_>) -> Result<ParticleRenderer, ParseError> {
    let name = data.string("name").unwrap_or("sprite");
    Ok(ParticleRenderer {
        name: name.into(),
        length: data.float("length", if name == "ropetrail" { 1.0 } else { 0.05 })?,
        max_length: data.float("maxlength", 10.0)?,
        min_length: data.float("minlength", 0.0)?,
        subdivision: data.float("subdivision", if name == "rope" { 4.0 } else { 1.0 })?,
        segments: data.float("segments", 4.0)?,
        uv_scale: data.float("uvscale", 1.0)?,
        uv_scrolling: data.boolean("uvscrolling", false)?,
        uv_smoothing: data.boolean("uvsmoothing", true)?,
        fade_alpha: data.boolean("fadealpha", false)?,
        fade_size: data.boolean("fadesize", false)?,
    })
}

fn parse_control_point(data: Fields<'_>) -> Result<ParticleControlPoint, ParseError> {
    let offset = match data.get("offset") {
        None => Vec3::ZERO,
        Some(Value::String(value)) => {
            // This native field uses stream extraction, which accepts runs of
            // whitespace. Require a complete decimal triple instead of a prefix.
            Vec3::from_array(vector_components(value.split_ascii_whitespace(), |part| {
                let magnitude = part.trim_start_matches(['+', '-']);
                if magnitude.starts_with("0x") || magnitude.starts_with("0X") {
                    return Err(invalid());
                }
                component(part)
            })?)
        }
        Some(Value::Number(value)) => Vec3::splat(number(value)?),
        // The generic native glm conversion accepts numbers and strings.
        _ => return Err(invalid()),
    };
    Ok(ParticleControlPoint {
        id: data.integer("id", -1)?,
        flags: data.unsigned("flags", 0)?,
        offset,
        lock_to_pointer: data.boolean("locktopointer", false)?,
        parent_control_point: data.integer("parentcontrolpoint", 0)?,
    })
}

fn parse_child(data: Fields<'_>) -> Result<ParticleChild, ParseError> {
    let name = data.string_or("name", "");
    let particle_reference = match data.string("particle") {
        Some(path) if !path.is_empty() => Some(path.to_owned()),
        _ if name.ends_with(".json") => Some(name.clone()),
        path => path.map(str::to_owned),
    };
    Ok(ParticleChild {
        kind: data.string_or("type", "static"),
        name,
        max_count: data.integer("maxcount", 10)?,
        control_point_start_index: data.integer("controlpointstartindex", 0)?,
        set_control_points: data.unsigned("flags", 0)? & 1 != 0,
        probability: data.float("probability", 1.0)?,
        angles: data.vec3("angles", Vec3::ZERO)?,
        origin: data.vec3("origin", Vec3::ZERO)?,
        scale: data.vec3("scale", Vec3::ONE)?,
        particle_reference,
    })
}

// Native optional field lookups return defaults for null/non-object elements.
struct Fields<'a>(Option<&'a Map<String, Value>>);

impl<'a> Fields<'a> {
    fn get(&self, field: &str) -> Option<&'a Value> {
        self.0?.get(field).filter(|value| !value.is_null())
    }

    fn string(&self, field: &str) -> Option<&'a str> {
        self.get(field).and_then(Value::as_str)
    }

    fn string_or(&self, field: &str, default: &str) -> String {
        self.string(field).unwrap_or(default).to_owned()
    }

    fn integer(&self, field: &str, default: i32) -> Result<i32, ParseError> {
        self.get(field).cloned().map(integer).unwrap_or(Ok(default))
    }

    fn unsigned(&self, field: &str, default: u32) -> Result<u32, ParseError> {
        match self.get(field) {
            None => Ok(default),
            Some(Value::Bool(value)) => Ok(u32::from(*value)),
            Some(Value::Number(value)) => unsigned_number(value),
            _ => Err(invalid()),
        }
    }

    fn float(&self, field: &str, default: f32) -> Result<f32, ParseError> {
        self.get(field).map(arithmetic_float).unwrap_or(Ok(default))
    }

    fn boolean(&self, field: &str, default: bool) -> Result<bool, ParseError> {
        match self.get(field) {
            None => Ok(default),
            Some(Value::Bool(value)) => Ok(*value),
            _ => Err(invalid()),
        }
    }

    fn vec3(&self, field: &str, default: Vec3) -> Result<Vec3, ParseError> {
        match self.get(field) {
            Some(Value::String(value)) => Ok(Vec3::from_array(vector_components(
                value.split(' '),
                component,
            )?)),
            Some(Value::Number(value)) => Ok(Vec3::splat(number(value)?)),
            Some(Value::Array(values)) => match values.as_slice() {
                [x, y, z, ..] => Ok(Vec3::new(
                    arithmetic_float(x)?,
                    arithmetic_float(y)?,
                    arithmetic_float(z)?,
                )),
                _ => Ok(default),
            },
            _ => Ok(default),
        }
    }
}

fn vector_components<'a, const N: usize>(
    mut parts: impl Iterator<Item = &'a str>,
    parse: impl Fn(&str) -> Result<f32, ParseError>,
) -> Result<[f32; N], ParseError> {
    let mut values = [0.0; N];
    for value in &mut values {
        *value = parse(parts.next().ok_or_else(invalid)?)?;
    }
    if parts.next().is_some() {
        return Err(invalid());
    }
    Ok(values)
}

fn arithmetic_float(value: &Value) -> Result<f32, ParseError> {
    match value {
        Value::Bool(value) => Ok(f32::from(u8::from(*value))),
        Value::Number(value) => number(value),
        _ => Err(invalid()),
    }
}

fn header_unsigned(
    data: &Map<String, Value>,
    field: &str,
    default: u32,
) -> Result<u32, ParseError> {
    match data.get(field) {
        Some(Value::Number(value)) => unsigned_number(value),
        _ => Ok(default),
    }
}

fn unsigned_number(value: &serde_json::Number) -> Result<u32, ParseError> {
    if let Some(value) = value.as_u64() {
        return u32::try_from(value).map_err(|_| invalid());
    }
    if let Some(value) = value.as_i64() {
        return u32::try_from(value).map_err(|_| invalid());
    }
    let value = value.as_f64().ok_or_else(invalid)?.trunc();
    if !(0.0..=f64::from(u32::MAX)).contains(&value) {
        return Err(invalid());
    }
    Ok(value as u32)
}
