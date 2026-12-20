//! Authored particle behavior settings. Evaluation belongs to the runtime.
use super::project::invalid;
use super::scene_settings::{integer, parse_setting, parse_setting_color};
use super::{ParseError, ReadBudget, SettingValue, UserSetting};
use glam::{Vec2, Vec3, Vec4};
use serde_json::{Map, Value};
use std::f32::consts::TAU;

#[derive(Debug, PartialEq)]
pub enum ParticleInitializer {
    ColorRandom {
        min: UserSetting,
        max: UserSetting,
    },
    SizeRandom {
        min: UserSetting,
        max: UserSetting,
        exponent: UserSetting,
    },
    AlphaRandom {
        min: UserSetting,
        max: UserSetting,
    },
    LifetimeRandom {
        min: UserSetting,
        max: UserSetting,
    },
    VelocityRandom {
        min: UserSetting,
        max: UserSetting,
    },
    RotationRandom {
        min: UserSetting,
        max: UserSetting,
    },
    AngularVelocityRandom {
        min: UserSetting,
        max: UserSetting,
        exponent: UserSetting,
    },
    TurbulentVelocityRandom(Box<ParticleTurbulentVelocityRandom>),
    MapSequenceAroundControlPoint {
        control_point: UserSetting,
        count: UserSetting,
        speed_min: UserSetting,
        speed_max: Box<UserSetting>,
    },
}

#[derive(Debug, PartialEq)]
pub struct ParticleTurbulentVelocityRandom {
    pub speed_min: UserSetting,
    pub speed_max: UserSetting,
    pub scale: UserSetting,
    pub offset: UserSetting,
    pub forward: UserSetting,
    pub time_scale: UserSetting,
    pub phase_min: UserSetting,
    pub phase_max: UserSetting,
    pub right: UserSetting,
}

#[derive(Debug, PartialEq)]
pub enum ParticleOperator {
    Movement {
        drag: UserSetting,
        gravity: UserSetting,
    },
    AngularMovement {
        drag: UserSetting,
        force: UserSetting,
    },
    AlphaFade {
        fade_in_time: UserSetting,
        fade_out_time: UserSetting,
    },
    SizeChange {
        start_time: UserSetting,
        end_time: UserSetting,
        start_value: UserSetting,
        end_value: UserSetting,
    },
    AlphaChange {
        start_time: UserSetting,
        end_time: UserSetting,
        start_value: UserSetting,
        end_value: UserSetting,
    },
    ColorChange {
        start_time: UserSetting,
        end_time: UserSetting,
        start_value: UserSetting,
        end_value: UserSetting,
    },
    Turbulence(Box<ParticleTurbulence>),
    Vortex(Box<ParticleVortex>),
    ControlPointAttract {
        control_point: i32,
        origin: UserSetting,
        scale: UserSetting,
        threshold: UserSetting,
    },
    OscillateAlpha {
        frequency_min: UserSetting,
        frequency_max: UserSetting,
        scale_min: UserSetting,
        scale_max: UserSetting,
        phase_min: UserSetting,
        phase_max: UserSetting,
    },
    OscillateSize {
        frequency_min: UserSetting,
        frequency_max: UserSetting,
        scale_min: UserSetting,
        scale_max: UserSetting,
        phase_min: UserSetting,
        phase_max: UserSetting,
    },
    OscillatePosition {
        frequency_min: UserSetting,
        frequency_max: UserSetting,
        scale_min: UserSetting,
        scale_max: UserSetting,
        phase_min: UserSetting,
        phase_max: UserSetting,
        mask: Box<UserSetting>,
    },
}

#[derive(Debug, PartialEq)]
pub struct ParticleTurbulence {
    pub scale: UserSetting,
    pub speed_min: UserSetting,
    pub speed_max: UserSetting,
    pub time_scale: UserSetting,
    pub mask: UserSetting,
    pub phase_min: UserSetting,
    pub phase_max: UserSetting,
    pub audio_processing_mode: UserSetting,
    pub audio_processing_bounds: UserSetting,
    pub audio_processing_exponent: UserSetting,
    pub audio_processing_frequency_start: UserSetting,
    pub audio_processing_frequency_end: UserSetting,
}

#[derive(Debug, PartialEq)]
pub struct ParticleVortex {
    pub control_point: i32,
    pub flags: i32,
    pub axis: UserSetting,
    pub offset: UserSetting,
    pub distance_inner: UserSetting,
    pub distance_outer: UserSetting,
    pub speed_inner: UserSetting,
    pub speed_outer: UserSetting,
    pub center_force: UserSetting,
    pub ring_radius: UserSetting,
    pub ring_width: UserSetting,
    pub ring_pull_distance: UserSetting,
    pub ring_pull_force: UserSetting,
    pub audio_processing_mode: UserSetting,
    pub audio_processing_bounds: UserSetting,
    pub audio_processing_exponent: UserSetting,
    pub audio_processing_frequency_start: UserSetting,
    pub audio_processing_frequency_end: UserSetting,
}

pub(super) fn parse_initializer(
    value: &Value,
    budget: &ReadBudget<'_>,
) -> Result<Option<ParticleInitializer>, ParseError> {
    let data = BehaviorFields {
        value: value.as_object(),
        budget,
    };
    let behavior = match data.name()? {
        "colorrandom" => ParticleInitializer::ColorRandom {
            min: data.color("min", Vec4::W)?,
            max: data.color("max", Vec4::ONE)?,
        },
        "sizerandom" => ParticleInitializer::SizeRandom {
            min: data.setting("min", SettingValue::Float(5.0))?,
            max: data.setting("max", SettingValue::Float(50.0))?,
            exponent: data.setting("exponent", SettingValue::Float(1.0))?,
        },
        "alpharandom" => ParticleInitializer::AlphaRandom {
            min: data.setting("min", SettingValue::Float(0.05))?,
            max: data.setting("max", SettingValue::Float(1.0))?,
        },
        "lifetimerandom" => ParticleInitializer::LifetimeRandom {
            min: data.setting("min", SettingValue::Float(0.0))?,
            max: data.setting("max", SettingValue::Float(1.0))?,
        },
        "velocityrandom" => ParticleInitializer::VelocityRandom {
            min: data.setting("min", SettingValue::Vec3(Vec3::new(-32.0, -32.0, 0.0)))?,
            max: data.setting("max", SettingValue::Vec3(Vec3::new(32.0, 32.0, 0.0)))?,
        },
        "rotationrandom" => ParticleInitializer::RotationRandom {
            min: data.setting("min", SettingValue::Vec3(Vec3::ZERO))?,
            max: data.setting("max", SettingValue::Vec3(Vec3::Z * TAU))?,
        },
        "angularvelocityrandom" => ParticleInitializer::AngularVelocityRandom {
            min: data.setting("min", SettingValue::Vec3(Vec3::new(0.0, 0.0, -5.0)))?,
            max: data.setting("max", SettingValue::Vec3(Vec3::Z * 5.0))?,
            exponent: data.setting("exponent", SettingValue::Float(1.0))?,
        },
        "turbulentvelocityrandom" => ParticleInitializer::TurbulentVelocityRandom(Box::new(
            ParticleTurbulentVelocityRandom {
                speed_min: data.setting("speedmin", SettingValue::Float(100.0))?,
                speed_max: data.setting("speedmax", SettingValue::Float(250.0))?,
                scale: data.setting("scale", SettingValue::Float(1.0))?,
                offset: data.setting("offset", SettingValue::Float(0.0))?,
                forward: data.setting("forward", SettingValue::Vec3(Vec3::Y))?,
                time_scale: data.setting("timescale", SettingValue::Float(1.0))?,
                phase_min: data.setting("phasemin", SettingValue::Float(0.0))?,
                phase_max: data.setting("phasemax", SettingValue::Float(0.1))?,
                right: data.setting("right", SettingValue::Vec3(Vec3::Z))?,
            },
        )),
        "mapsequencearoundcontrolpoint" => ParticleInitializer::MapSequenceAroundControlPoint {
            control_point: data.setting("controlpoint", SettingValue::Int(0))?,
            count: data.setting("count", SettingValue::Int(1))?,
            speed_min: data.setting("speedmin", SettingValue::Vec3(Vec3::ZERO))?,
            speed_max: Box::new(data.setting("speedmax", SettingValue::Vec3(Vec3::splat(100.0)))?),
        },
        _ => return Ok(None),
    };
    Ok(Some(behavior))
}

pub(super) fn parse_operator(
    value: &Value,
    budget: &ReadBudget<'_>,
) -> Result<Option<ParticleOperator>, ParseError> {
    let data = BehaviorFields {
        value: value.as_object(),
        budget,
    };
    let behavior = match data.name()? {
        "movement" => ParticleOperator::Movement {
            drag: data.setting("drag", SettingValue::Float(0.0))?,
            gravity: data.setting("gravity", SettingValue::Vec3(Vec3::ZERO))?,
        },
        "angularmovement" => ParticleOperator::AngularMovement {
            drag: data.setting("drag", SettingValue::Float(0.0))?,
            force: data.setting("force", SettingValue::Vec3(Vec3::ZERO))?,
        },
        "alphafade" => ParticleOperator::AlphaFade {
            fade_in_time: data.setting("fadeintime", SettingValue::Float(0.5))?,
            fade_out_time: data.setting("fadeouttime", SettingValue::Float(0.5))?,
        },
        "sizechange" => ParticleOperator::SizeChange {
            start_time: data.setting("starttime", SettingValue::Float(0.0))?,
            end_time: data.setting("endtime", SettingValue::Float(1.0))?,
            start_value: data.setting("startvalue", SettingValue::Float(1.0))?,
            end_value: data.setting("endvalue", SettingValue::Float(0.0))?,
        },
        "alphachange" => ParticleOperator::AlphaChange {
            start_time: data.setting("starttime", SettingValue::Float(0.0))?,
            end_time: data.setting("endtime", SettingValue::Float(1.0))?,
            start_value: data.setting("startvalue", SettingValue::Float(1.0))?,
            end_value: data.setting("endvalue", SettingValue::Float(0.0))?,
        },
        "colorchange" => ParticleOperator::ColorChange {
            start_time: data.setting("starttime", SettingValue::Float(0.0))?,
            end_time: data.setting("endtime", SettingValue::Float(1.0))?,
            start_value: data.setting("startvalue", SettingValue::Vec3(Vec3::ONE))?,
            end_value: data.setting("endvalue", SettingValue::Vec3(Vec3::ONE))?,
        },
        "turbulence" => ParticleOperator::Turbulence(Box::new(ParticleTurbulence {
            scale: data.setting("scale", SettingValue::Float(0.01))?,
            speed_min: data.setting("speedmin", SettingValue::Float(500.0))?,
            speed_max: data.setting("speedmax", SettingValue::Float(1000.0))?,
            time_scale: data.setting("timescale", SettingValue::Float(20.0))?,
            mask: data.setting("mask", SettingValue::Vec3(Vec3::new(1.0, 1.0, 0.0)))?,
            phase_min: data.setting("phasemin", SettingValue::Float(0.0))?,
            phase_max: data.setting("phasemax", SettingValue::Float(0.0))?,
            audio_processing_mode: data.setting("audioprocessingmode", SettingValue::Int(0))?,
            audio_processing_bounds: data
                .setting("audioprocessingbounds", SettingValue::Vec2(Vec2::Y))?,
            audio_processing_exponent: data
                .setting("audioprocessingexponent", SettingValue::Float(1.0))?,
            audio_processing_frequency_start: data
                .setting("audioprocessingfrequencystart", SettingValue::Int(0))?,
            audio_processing_frequency_end: data
                .setting("audioprocessingfrequencyend", SettingValue::Int(15))?,
        })),
        "vortex" | "vortex_v2" => ParticleOperator::Vortex(Box::new(ParticleVortex {
            control_point: data.integer("controlpoint", 0)?,
            flags: data.integer("flags", 0)?,
            axis: data.setting("axis", SettingValue::Vec3(Vec3::Z))?,
            offset: data.setting("offset", SettingValue::Vec3(Vec3::ZERO))?,
            distance_inner: data.setting("distanceinner", SettingValue::Float(500.0))?,
            distance_outer: data.setting("distanceouter", SettingValue::Float(650.0))?,
            speed_inner: data.setting("speedinner", SettingValue::Float(2500.0))?,
            speed_outer: data.setting("speedouter", SettingValue::Float(0.0))?,
            center_force: data.setting("centerforce", SettingValue::Float(1.0))?,
            ring_radius: data.setting("ringradius", SettingValue::Float(300.0))?,
            ring_width: data.setting("ringwidth", SettingValue::Float(50.0))?,
            ring_pull_distance: data.setting("ringpulldistance", SettingValue::Float(50.0))?,
            ring_pull_force: data.setting("ringpullforce", SettingValue::Float(10.0))?,
            audio_processing_mode: data.setting("audioprocessingmode", SettingValue::Int(0))?,
            audio_processing_bounds: data
                .setting("audioprocessingbounds", SettingValue::Vec2(Vec2::Y))?,
            audio_processing_exponent: data
                .setting("audioprocessingexponent", SettingValue::Float(2.0))?,
            audio_processing_frequency_start: data
                .setting("audioprocessingfrequencystart", SettingValue::Int(0))?,
            audio_processing_frequency_end: data
                .setting("audioprocessingfrequencyend", SettingValue::Int(1))?,
        })),
        "controlpointattract" => ParticleOperator::ControlPointAttract {
            control_point: data.integer("controlpoint", 0)?,
            origin: data.setting("origin", SettingValue::Vec3(Vec3::ZERO))?,
            scale: data.setting("scale", SettingValue::Float(512.0))?,
            threshold: data.setting("threshold", SettingValue::Float(512.0))?,
        },
        "oscillatealpha" => ParticleOperator::OscillateAlpha {
            frequency_min: data.setting("frequencymin", SettingValue::Float(1.0))?,
            frequency_max: data.setting("frequencymax", SettingValue::Float(10.0))?,
            scale_min: data.setting("scalemin", SettingValue::Float(0.0))?,
            scale_max: data.setting("scalemax", SettingValue::Float(1.0))?,
            phase_min: data.setting("phasemin", SettingValue::Float(0.0))?,
            phase_max: data.setting("phasemax", SettingValue::Float(TAU))?,
        },
        "oscillatesize" => ParticleOperator::OscillateSize {
            frequency_min: data.setting("frequencymin", SettingValue::Float(1.0))?,
            frequency_max: data.setting("frequencymax", SettingValue::Float(10.0))?,
            scale_min: data.setting("scalemin", SettingValue::Float(0.8))?,
            scale_max: data.setting("scalemax", SettingValue::Float(1.2))?,
            phase_min: data.setting("phasemin", SettingValue::Float(0.0))?,
            phase_max: data.setting("phasemax", SettingValue::Float(TAU))?,
        },
        "oscillateposition" => ParticleOperator::OscillatePosition {
            frequency_min: data.setting("frequencymin", SettingValue::Float(1.0))?,
            frequency_max: data.setting("frequencymax", SettingValue::Float(5.0))?,
            scale_min: data.setting("scalemin", SettingValue::Float(0.0))?,
            scale_max: data.setting("scalemax", SettingValue::Float(10.0))?,
            phase_min: data.setting("phasemin", SettingValue::Float(0.0))?,
            phase_max: data.setting("phasemax", SettingValue::Float(TAU))?,
            mask: Box::new(data.setting("mask", SettingValue::Vec3(Vec3::new(1.0, 1.0, 0.0)))?),
        },
        _ => return Ok(None),
    };
    Ok(Some(behavior))
}

struct BehaviorFields<'a, 'b, 'c> {
    value: Option<&'a Map<String, Value>>,
    budget: &'b ReadBudget<'c>,
}

impl<'a> BehaviorFields<'a, '_, '_> {
    fn get(&self, key: &str) -> Option<&'a Value> {
        self.value?.get(key).filter(|value| !value.is_null())
    }

    fn name(&self) -> Result<&'a str, ParseError> {
        match self.get("name") {
            None => Ok(""),
            Some(Value::String(value)) => Ok(value),
            _ => Err(invalid()),
        }
    }

    fn setting(&self, key: &str, default: SettingValue) -> Result<UserSetting, ParseError> {
        match self.get(key) {
            Some(value) => parse_setting(value.clone(), self.budget),
            None => Ok(UserSetting::default_value(default)),
        }
    }

    fn color(&self, key: &str, default: Vec4) -> Result<UserSetting, ParseError> {
        match self.get(key) {
            Some(value) => parse_setting_color(value.clone(), self.budget, true),
            None => Ok(UserSetting::default_value(SettingValue::Vec4(default))),
        }
    }

    fn integer(&self, key: &str, default: i32) -> Result<i32, ParseError> {
        match self.get(key) {
            None => Ok(default),
            Some(value @ (Value::Bool(_) | Value::Number(_))) => integer(value.clone()),
            _ => Err(invalid()),
        }
    }
}
