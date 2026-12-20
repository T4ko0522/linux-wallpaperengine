use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use wallpaperengine_scene::input::{
    ErrorKind, InputLimits, ParseError, ParticleChild, ParticleControlPoint, ParticleDefinition,
    ParticleEmitter, ParticleInitializer, ParticleOperator, ParticleRenderer, ParticleSource,
    RawObject, RawParticleDefinition, ReadBudget, SettingValue, UserSetting,
};

fn limits() -> InputLimits {
    InputLimits {
        max_entries: 10000,
        max_string_bytes: 16384,
        max_table_bytes: 262144,
        max_index_bytes: 2097152,
        max_asset_bytes: 262144,
    }
}

fn parse(value: Value) -> Result<ParticleDefinition, ParseError> {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    RawParticleDefinition::parse(&serde_json::to_vec(&value).unwrap(), limits(), &mut budget)?
        .validate(&budget)
}

#[test]
fn definition_header_keeps_material_and_defaults_non_numeric_fields() {
    let definition = parse(json!({
        "material":"missing/material.json",
        "animationmode":"unresolved-mode",
        "sequencemultiplier":true,
        "maxcount":false,
        "starttime":12.9,
        "flags":4294967295u64
    }))
    .unwrap();
    assert_eq!(
        definition.material_reference.as_deref(),
        Some("missing/material.json")
    );
    assert_eq!(definition.animation_mode, "unresolved-mode");
    assert_eq!(definition.sequence_multiplier, 1.0);
    assert_eq!(definition.max_count, 100);
    assert_eq!(definition.start_time, 12);
    assert_eq!(definition.flags, u32::MAX);
    assert!(parse(json!({"flags":4294967296u64})).is_err());
    assert!(parse(json!({"maxcount":-1})).is_err());
    assert!(parse(json!({"maxcount":-1.5})).is_err());
}

#[test]
fn unsigned_fractional_values_truncate_before_range_check() {
    let definition = parse(json!({
        "maxcount":-0.75,
        "flags":4294967295.5,
        "emitter":[{"instantaneous":-0.5}]
    }))
    .unwrap();
    assert_eq!(definition.max_count, 0);
    assert_eq!(definition.flags, u32::MAX);
    assert_eq!(definition.emitters[0].instantaneous, 0);
}

#[test]
fn child_count_defaults_to_ten_and_preserves_explicit_values() {
    let definition = parse(json!({
        "children": [
            {"name":"missing.json", "type":"eventspawn"},
            {"name":"zero.json", "type":"eventdeath", "maxcount":0},
            {"name":"twenty.json", "type":"eventfollow", "maxcount":20},
            {"name":"static.json", "type":"static"}
        ]
    }))
    .unwrap();
    assert_eq!(definition.max_count, 100);
    assert_eq!(
        definition
            .children
            .iter()
            .map(|c| c.max_count)
            .collect::<Vec<_>>(),
        [10, 0, 20, 10]
    );
}

#[test]
fn rejects_invalid_values_in_known_structural_fields() {
    for input in [
        json!({"emitter":[{"origin":"1junk 2 3"}]}),
        json!({"emitter":[{"directions":[1.0, 1e100, 3.0]}]}),
        json!({"emitter":[{"instantaneous":-1}]}),
        json!({"renderer":[{"uvscrolling":1}]}),
        json!({"controlpoint":[{"offset":"1 2"}]}),
        json!({"controlpoint":[{"offset":"1 2 3 trailing"}]}),
        json!({"controlpoint":[{"offset":[1, 2, 3]}]}),
        json!({"children":[{"probability":"0.5"}]}),
    ] {
        assert!(parse(input.clone()).is_err(), "{input}");
    }
}

#[test]
fn validates_known_behaviors_and_ignores_fields_of_unknown_behaviors() {
    for input in [
        json!({"initializer":[{"name":"colorrandom","min":"#xyz"}]}),
        json!({"initializer":[{"name":"velocityrandom","max":[]}]}),
        json!({"operator":[{"name":"vortex_v2","controlpoint":{"value":2}}]}),
        json!({"operator":[{"name":"movement","drag":{"script":"x"}}]}),
        json!({"operator":[{"name":7}]}),
    ] {
        assert!(parse(input.clone()).is_err(), "{input}");
    }
    assert!(
        parse(json!({
            "initializer":[null,{"name":"future","min":[]}],
            "operator":[false,{"name":"future","controlpoint":{}}]
        }))
        .is_ok()
    );
}

fn setting_json(setting: &UserSetting) -> Value {
    let (ty, value) = match &setting.value {
        SettingValue::Null => (0, Value::Null),
        SettingValue::Bool(value) => (9, json!(value)),
        SettingValue::Int(value) => (8, json!(value)),
        SettingValue::Float(value) => (7, json!(value)),
        SettingValue::String(value) => (10, json!(value)),
        SettingValue::Vec2(value) => (6, json!(value.to_array())),
        SettingValue::Vec3(value) => (5, json!(value.to_array())),
        SettingValue::Vec4(value) => (4, json!(value.to_array())),
    };
    let properties: serde_json::Map<String, Value> = setting
        .script_properties
        .iter()
        .map(|(key, value)| (key.clone(), setting_json(value)))
        .collect();
    let condition = setting.reference.as_ref().and_then(|reference| {
        reference
            .condition
            .as_ref()
            .map(|condition| json!({"name":reference.name,"condition":condition}))
    });
    json!({
        "type":ty,
        "value":value,
        "script":setting.script,
        "properties":properties,
        "condition":condition,
    })
}

fn initializer_json(value: &ParticleInitializer) -> Value {
    match value {
        ParticleInitializer::ColorRandom { min, max } => json!({
            "kind":"colorrandom",
            "min":setting_json(min),
            "max":setting_json(max),
        }),
        ParticleInitializer::SizeRandom { min, max, exponent } => json!({
            "kind":"sizerandom",
            "min":setting_json(min),
            "max":setting_json(max),
            "exponent":setting_json(exponent),
        }),
        ParticleInitializer::AlphaRandom { min, max } => json!({
            "kind":"alpharandom",
            "min":setting_json(min),
            "max":setting_json(max),
        }),
        ParticleInitializer::LifetimeRandom { min, max } => json!({
            "kind":"lifetimerandom",
            "min":setting_json(min),
            "max":setting_json(max),
        }),
        ParticleInitializer::VelocityRandom { min, max } => json!({
            "kind":"velocityrandom",
            "min":setting_json(min),
            "max":setting_json(max),
        }),
        ParticleInitializer::RotationRandom { min, max } => json!({
            "kind":"rotationrandom",
            "min":setting_json(min),
            "max":setting_json(max),
        }),
        ParticleInitializer::AngularVelocityRandom { min, max, exponent } => json!({
            "kind":"angularvelocityrandom",
            "min":setting_json(min),
            "max":setting_json(max),
            "exponent":setting_json(exponent),
        }),
        ParticleInitializer::TurbulentVelocityRandom(value) => json!({
            "kind":"turbulentvelocityrandom",
            "speed_min":setting_json(&value.speed_min),
            "speed_max":setting_json(&value.speed_max),
            "scale":setting_json(&value.scale),
            "offset":setting_json(&value.offset),
            "forward":setting_json(&value.forward),
            "time_scale":setting_json(&value.time_scale),
            "phase_min":setting_json(&value.phase_min),
            "phase_max":setting_json(&value.phase_max),
            "right":setting_json(&value.right),
        }),
        ParticleInitializer::MapSequenceAroundControlPoint {
            control_point,
            count,
            speed_min,
            speed_max,
        } => json!({
            "kind":"mapsequencearoundcontrolpoint",
            "control_point":setting_json(control_point),
            "count":setting_json(count),
            "speed_min":setting_json(speed_min),
            "speed_max":setting_json(speed_max),
        }),
    }
}

fn operator_json(value: &ParticleOperator) -> Value {
    match value {
        ParticleOperator::Movement { drag, gravity } => json!({
            "kind":"movement",
            "drag":setting_json(drag),
            "gravity":setting_json(gravity),
        }),
        ParticleOperator::AngularMovement { drag, force } => json!({
            "kind":"angularmovement",
            "drag":setting_json(drag),
            "force":setting_json(force),
        }),
        ParticleOperator::AlphaFade {
            fade_in_time,
            fade_out_time,
        } => json!({
            "kind":"alphafade",
            "fade_in_time":setting_json(fade_in_time),
            "fade_out_time":setting_json(fade_out_time),
        }),
        ParticleOperator::SizeChange {
            start_time,
            end_time,
            start_value,
            end_value,
        } => json!({
            "kind":"sizechange",
            "start_time":setting_json(start_time),
            "end_time":setting_json(end_time),
            "start_value":setting_json(start_value),
            "end_value":setting_json(end_value),
        }),
        ParticleOperator::AlphaChange {
            start_time,
            end_time,
            start_value,
            end_value,
        } => json!({
            "kind":"alphachange",
            "start_time":setting_json(start_time),
            "end_time":setting_json(end_time),
            "start_value":setting_json(start_value),
            "end_value":setting_json(end_value),
        }),
        ParticleOperator::ColorChange {
            start_time,
            end_time,
            start_value,
            end_value,
        } => json!({
            "kind":"colorchange",
            "start_time":setting_json(start_time),
            "end_time":setting_json(end_time),
            "start_value":setting_json(start_value),
            "end_value":setting_json(end_value),
        }),
        ParticleOperator::Turbulence(value) => json!({
            "kind":"turbulence",
            "scale":setting_json(&value.scale),
            "speed_min":setting_json(&value.speed_min),
            "speed_max":setting_json(&value.speed_max),
            "time_scale":setting_json(&value.time_scale),
            "mask":setting_json(&value.mask),
            "phase_min":setting_json(&value.phase_min),
            "phase_max":setting_json(&value.phase_max),
            "audio_processing_mode":setting_json(&value.audio_processing_mode),
            "audio_processing_bounds":setting_json(&value.audio_processing_bounds),
            "audio_processing_exponent":setting_json(&value.audio_processing_exponent),
            "audio_processing_frequency_start":setting_json(&value.audio_processing_frequency_start),
            "audio_processing_frequency_end":setting_json(&value.audio_processing_frequency_end),
        }),
        ParticleOperator::Vortex(value) => json!({
            "kind":"vortex",
            "control_point":value.control_point,
            "flags":value.flags,
            "axis":setting_json(&value.axis),
            "offset":setting_json(&value.offset),
            "distance_inner":setting_json(&value.distance_inner),
            "distance_outer":setting_json(&value.distance_outer),
            "speed_inner":setting_json(&value.speed_inner),
            "speed_outer":setting_json(&value.speed_outer),
            "center_force":setting_json(&value.center_force),
            "ring_radius":setting_json(&value.ring_radius),
            "ring_width":setting_json(&value.ring_width),
            "ring_pull_distance":setting_json(&value.ring_pull_distance),
            "ring_pull_force":setting_json(&value.ring_pull_force),
            "audio_processing_mode":setting_json(&value.audio_processing_mode),
            "audio_processing_bounds":setting_json(&value.audio_processing_bounds),
            "audio_processing_exponent":setting_json(&value.audio_processing_exponent),
            "audio_processing_frequency_start":setting_json(&value.audio_processing_frequency_start),
            "audio_processing_frequency_end":setting_json(&value.audio_processing_frequency_end),
        }),
        ParticleOperator::ControlPointAttract {
            control_point,
            origin,
            scale,
            threshold,
        } => json!({
            "kind":"controlpointattract",
            "control_point":control_point,
            "origin":setting_json(origin),
            "scale":setting_json(scale),
            "threshold":setting_json(threshold),
        }),
        ParticleOperator::OscillateAlpha {
            frequency_min,
            frequency_max,
            scale_min,
            scale_max,
            phase_min,
            phase_max,
        } => json!({
            "kind":"oscillatealpha",
            "frequency_min":setting_json(frequency_min),
            "frequency_max":setting_json(frequency_max),
            "scale_min":setting_json(scale_min),
            "scale_max":setting_json(scale_max),
            "phase_min":setting_json(phase_min),
            "phase_max":setting_json(phase_max),
        }),
        ParticleOperator::OscillateSize {
            frequency_min,
            frequency_max,
            scale_min,
            scale_max,
            phase_min,
            phase_max,
        } => json!({
            "kind":"oscillatesize",
            "frequency_min":setting_json(frequency_min),
            "frequency_max":setting_json(frequency_max),
            "scale_min":setting_json(scale_min),
            "scale_max":setting_json(scale_max),
            "phase_min":setting_json(phase_min),
            "phase_max":setting_json(phase_max),
        }),
        ParticleOperator::OscillatePosition {
            frequency_min,
            frequency_max,
            scale_min,
            scale_max,
            phase_min,
            phase_max,
            mask,
        } => json!({
            "kind":"oscillateposition",
            "frequency_min":setting_json(frequency_min),
            "frequency_max":setting_json(frequency_max),
            "scale_min":setting_json(scale_min),
            "scale_max":setting_json(scale_max),
            "phase_min":setting_json(phase_min),
            "phase_max":setting_json(phase_max),
            "mask":setting_json(mask),
        }),
    }
}

fn emitter_json(value: &ParticleEmitter) -> Value {
    json!({
        "id": value.id,
        "name": value.name,
        "directions": value.directions.to_array(),
        "distance_min": value.distance_min.to_array(),
        "distance_max": value.distance_max.to_array(),
        "origin": value.origin.to_array(),
        "sign": value.sign.to_array(),
        "instantaneous": value.instantaneous,
        "speed_min": value.speed_min,
        "speed_max": value.speed_max,
        "rate": value.rate,
        "control_point": value.control_point,
        "flags": value.flags,
        "cone": value.cone,
        "delay": value.delay,
        "duration": value.duration,
        "audio_processing_bounds": value.audio_processing_bounds.to_array(),
        "audio_processing_exponent": value.audio_processing_exponent,
        "audio_processing_frequency_start": value.audio_processing_frequency_start,
        "audio_processing_frequency_end": value.audio_processing_frequency_end,
        "audio_processing_mode": value.audio_processing_mode,
        "min_periodic_delay": value.min_periodic_delay,
        "max_periodic_delay": value.max_periodic_delay,
        "min_periodic_duration": value.min_periodic_duration,
        "max_periodic_duration": value.max_periodic_duration,
    })
}

fn renderer_json(value: &ParticleRenderer) -> Value {
    json!({
        "name": value.name,
        "length": value.length,
        "max_length": value.max_length,
        "min_length": value.min_length,
        "subdivision": value.subdivision,
        "segments": value.segments,
        "uv_scale": value.uv_scale,
        "uv_scrolling": value.uv_scrolling,
        "uv_smoothing": value.uv_smoothing,
        "fade_alpha": value.fade_alpha,
        "fade_size": value.fade_size,
    })
}

fn control_point_json(value: &ParticleControlPoint) -> Value {
    json!({
        "id": value.id,
        "flags": value.flags,
        "offset": value.offset.to_array(),
        "lock_to_pointer": value.lock_to_pointer,
        "parent_control_point": value.parent_control_point,
    })
}

fn child_json(value: &ParticleChild) -> Value {
    json!({
        "kind": value.kind,
        "name": value.name,
        "max_count": value.max_count,
        "control_point_start_index": value.control_point_start_index,
        "set_control_points": value.set_control_points,
        "probability": value.probability,
        "angles": value.angles.to_array(),
        "origin": value.origin.to_array(),
        "scale": value.scale.to_array(),
        "particle_reference": value.particle_reference.as_deref().unwrap_or_default(),
    })
}

fn definition_json(definition: &ParticleDefinition) -> Value {
    json!({
        "material_reference": definition.material_reference,
        "animation_mode": definition.animation_mode,
        "sequence_multiplier": definition.sequence_multiplier,
        "max_count": definition.max_count,
        "start_time": definition.start_time,
        "flags": definition.flags,
        "emitters": definition.emitters.iter().map(emitter_json).collect::<Vec<_>>(),
        "initializers": definition.initializers.iter().map(initializer_json).collect::<Vec<_>>(),
        "operators": definition.operators.iter().map(operator_json).collect::<Vec<_>>(),
        "renderers": definition.renderers.iter().map(renderer_json).collect::<Vec<_>>(),
        "control_points": definition.control_points.iter().map(control_point_json).collect::<Vec<_>>(),
        "children": definition.children.iter().map(child_json).collect::<Vec<_>>(),
    })
}

#[test]
fn production_cpp_particle_definition_matches_corpus_with_material_load_stubbed() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "fixtures/input_particle_definition/cases.json"
    ))
    .unwrap();
    let expected: Vec<Value> = serde_json::from_str(include_str!(
        "fixtures/input_particle_definition/expected.json"
    ))
    .unwrap();
    assert_eq!(cases.len(), expected.len());
    assert!(!cases.is_empty());
    for (case, expected) in cases.iter().zip(expected) {
        let input = if let Some(source) = case["source"].as_array() {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(source[0].as_str().unwrap());
            let scene: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            let index = usize::try_from(source[1].as_u64().unwrap()).unwrap();
            let input = &scene["objects"][index]["particle"];
            assert_eq!(&case["input"], input, "{}", case["name"]);
            input.clone()
        } else {
            case["input"].clone()
        };
        let result = parse(input);
        if expected == "rejected" {
            assert_eq!(
                result.unwrap_err().kind,
                ErrorKind::InvalidHeader,
                "{}",
                case["name"]
            );
        } else {
            let definition = result.unwrap_or_else(|error| panic!("{}: {error}", case["name"]));
            assert_eq!(definition_json(&definition), expected, "{}", case["name"]);
        }
    }
}

#[test]
fn intentional_cpp_particle_definition_differences_have_explicit_rust_expectations() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "fixtures/input_particle_definition/differences.json"
    ))
    .unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let result = parse(case["input"].clone());
        match case["rust"].as_str().unwrap() {
            "rejected" => assert_eq!(
                result.unwrap_err().kind,
                ErrorKind::InvalidHeader,
                "{}",
                case["name"]
            ),
            "date string" => {
                let definition = result.unwrap();
                let ParticleOperator::Movement { drag, .. } = &definition.operators[0] else {
                    panic!("expected movement operator");
                };
                assert_eq!(drag.value, SettingValue::String("YYYY MM DD".into()));
            }
            "normalized color" => {
                let definition = result.unwrap();
                let ParticleInitializer::ColorRandom { min, .. } = &definition.initializers[0]
                else {
                    panic!("expected color initializer");
                };
                assert_eq!(
                    min.value,
                    SettingValue::Vec4(glam::Vec4::new(1.0, 128.0 / 255.0, 0.0, 1.0))
                );
            }
            other => panic!("unknown expectation {other}"),
        }
    }
}

#[test]
fn inline_and_standalone_definitions_share_validation_without_another_read_charge() {
    let input = json!({
        "material":"",
        "children":[{"particle":""},{"particle":2},{"particle":"../unresolved.json"}],
        "operator":[{"name":"movement","drag":{
            "value":0.25,"user":"drag","script":"tune","scriptproperties":{"factor":0.5}
        }}],
        "extension":{"data":[1,2]}
    });
    let cancel = AtomicBool::new(false);
    let bytes = serde_json::to_vec(&json!({"particle":input})).unwrap();
    let mut budget = ReadBudget::new(bytes.len() as u64, &cancel);
    let raw = RawObject::parse(&bytes, limits(), &mut budget).unwrap();
    assert_eq!(raw.as_json()["particle"], input);
    let object = raw.validate(&budget).unwrap();
    let ParticleSource::Inline(definition) = &object.particle().unwrap().source else {
        panic!("expected inline definition");
    };
    assert_eq!(budget.remaining(), 0);
    assert_eq!(definition.as_ref(), &parse(input).unwrap());
    assert_eq!(definition.material_reference.as_deref(), Some(""));
    assert_eq!(
        definition.children[0].particle_reference.as_deref(),
        Some("")
    );
    assert_eq!(definition.children[1].particle_reference, None);
    assert_eq!(
        definition.children[2].particle_reference.as_deref(),
        Some("../unresolved.json")
    );
    let ParticleOperator::Movement { drag, .. } = &definition.operators[0] else {
        panic!("expected movement operator");
    };
    assert_eq!(drag.reference.as_ref().unwrap().name, "drag");
    assert_eq!(drag.original_value, Some(json!(0.25)));
    assert_eq!(drag.script.as_deref(), Some("tune"));
    assert_eq!(
        drag.script_properties["factor"].value,
        SettingValue::Float(0.5)
    );
}

#[test]
fn standalone_definition_uses_shared_source_bounds_budget_and_cancellation() {
    let cancel = AtomicBool::new(false);
    let bytes = br#"{"children":[{"particle":"missing.json"}]}"#;
    let len = bytes.len() as u64;
    let mut budget = ReadBudget::new(len * 2 - 1, &cancel);
    let raw = RawParticleDefinition::parse(bytes, limits(), &mut budget).unwrap();
    assert_eq!(budget.remaining(), len - 1);
    assert_eq!(
        RawParticleDefinition::parse(bytes, limits(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::LimitExceeded
    );
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        raw.validate(&budget).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert_eq!(
        RawParticleDefinition::parse(bytes, limits(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    cancel.store(false, Ordering::Relaxed);
    let baseline = limits();
    for limit in [
        InputLimits {
            max_asset_bytes: len - 1,
            ..baseline
        },
        InputLimits {
            max_table_bytes: len - 1,
            ..baseline
        },
        InputLimits {
            max_entries: 1,
            ..baseline
        },
        InputLimits {
            max_string_bytes: 1,
            ..baseline
        },
        InputLimits {
            max_index_bytes: 1,
            ..baseline
        },
    ] {
        assert_eq!(
            RawParticleDefinition::parse(bytes, limit, &mut ReadBudget::new(len, &cancel))
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
    }
    let deep = format!("{{\"unknown\":{}0{}}}", "[".repeat(65), "]".repeat(65));
    assert_eq!(
        RawParticleDefinition::parse(
            deep.as_bytes(),
            baseline,
            &mut ReadBudget::new(4096, &cancel)
        )
        .unwrap_err()
        .kind,
        ErrorKind::LimitExceeded
    );
}

#[test]
fn control_point_requires_complete_decimal_components() {
    let definition = parse(json!({"controlpoint":[{"offset":"\t-1e-999  2\n3 "}]})).unwrap();
    let offset = definition.control_points[0].offset;
    assert_eq!(offset, glam::Vec3::new(-0.0, 2.0, 3.0));
    assert!(offset.x.is_sign_negative());
    for offset in ["0x1 2 3", "1e999 2 3", "1 2e 3", "1 2 3xyz"] {
        assert!(
            parse(json!({"controlpoint":[{"offset":offset}]})).is_err(),
            "{offset}"
        );
    }
}

#[test]
fn angular_velocity_default_preserves_positive_zero_axes() {
    let definition = parse(json!({"initializer":[{"name":"angularvelocityrandom"}]})).unwrap();
    let ParticleInitializer::AngularVelocityRandom { min, .. } = &definition.initializers[0] else {
        panic!("expected angular velocity initializer");
    };
    let SettingValue::Vec3(min) = min.value else {
        panic!("expected vec3 minimum");
    };
    assert_eq!(
        min.to_array().map(f32::to_bits),
        [0, 0, (-5.0_f32).to_bits()]
    );
}

#[test]
fn preserves_native_parent_control_point_and_child_path_fields() {
    let definition = parse(json!({
        "controlpoint":[{"id":1,"flags":4,"parentcontrolpoint":6}],
        "children":[{"name":"particles/presets/dripping_water_droplets.json","flags":1,"controlpointstartindex":3}]
    }))
    .unwrap();
    assert_eq!(definition.control_points[0].parent_control_point, 6);
    assert!(definition.children[0].set_control_points);
    assert_eq!(definition.children[0].control_point_start_index, 3);
    assert_eq!(
        definition.children[0].particle_reference.as_deref(),
        Some("particles/presets/dripping_water_droplets.json")
    );
}

#[test]
fn preserves_authored_vortex_audio_response_settings() {
    let definition = parse(json!({"operator":[{
        "name":"vortex",
        "audioprocessingmode":3,
        "audioprocessingexponent":0.5,
        "audioprocessingfrequencystart":2,
        "audioprocessingfrequencyend":5
    }]}))
    .unwrap();
    let ParticleOperator::Vortex(vortex) = &definition.operators[0] else {
        panic!("expected vortex");
    };
    assert_eq!(
        vortex.audio_processing_exponent.value,
        SettingValue::Float(0.5)
    );
    assert_eq!(
        vortex.audio_processing_frequency_start.value,
        SettingValue::Int(2)
    );
    assert_eq!(
        vortex.audio_processing_frequency_end.value,
        SettingValue::Int(5)
    );
}

#[test]
fn oscillators_use_original_frequency_defaults() {
    // Wallpaper Engine 2.8.42 supplies 1.0 when frequencymin is absent.
    for name in ["oscillatealpha", "oscillatesize", "oscillateposition"] {
        let definition = parse(json!({"operator":[{"name":name}]})).unwrap();
        let operator = &definition_json(&definition)["operators"][0];
        assert_eq!(operator["frequency_min"]["value"], 1.0, "{name}");
        assert_eq!(operator["phase_max"]["value"], json!(std::f32::consts::TAU));
        let explicit = parse(json!({"operator":[{"name":name,"frequencymin":0}]})).unwrap();
        assert_eq!(
            definition_json(&explicit)["operators"][0]["frequency_min"]["value"],
            0
        );
    }
}

#[test]
fn orthographic_particle_defaults_match_wallpaper_engine() {
    let definition = parse(json!({
        "initializer":[{"name":"sizerandom"},{"name":"velocityrandom"}],
        "operator":[{"name":"turbulence"},{"name":"controlpointattract"}]
    }))
    .unwrap();
    let actual = definition_json(&definition);
    assert_eq!(actual["initializers"][0]["min"]["value"], 5.0);
    assert_eq!(actual["initializers"][0]["max"]["value"], 50.0);
    assert_eq!(
        actual["initializers"][1]["min"]["value"],
        json!([-32.0, -32.0, 0.0])
    );
    assert_eq!(
        actual["initializers"][1]["max"]["value"],
        json!([32.0, 32.0, 0.0])
    );
    assert_eq!(actual["operators"][0]["time_scale"]["value"], 20.0);
    assert_eq!(actual["operators"][0]["scale"]["value"], json!(0.01f32));
    assert_eq!(actual["operators"][1]["scale"]["value"], 512.0);
    assert_eq!(actual["operators"][1]["threshold"]["value"], 512.0);
}
