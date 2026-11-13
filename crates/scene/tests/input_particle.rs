use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use wallpaperengine_scene::input::{
    ErrorKind, InputLimits, ObjectInput, ObjectKind, ParseError, ParticlePayload, ParticleSource,
    RawObject, ReadBudget, SettingValue, UserSetting,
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

fn parse(value: Value) -> Result<ObjectInput, ParseError> {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    RawObject::parse(&serde_json::to_vec(&value).unwrap(), limits(), &mut budget)?.validate(&budget)
}

#[test]
fn validates_parallax_only_when_particle_wins_dispatch() {
    assert!(parse(json!({"particle":{},"text":[],"parallaxDepth":[]})).is_err());
    assert!(parse(json!({"sound":[],"particle":{},"parallaxDepth":[]})).is_ok());
    assert!(parse(json!({"particle":"None","text":"valid","parallaxDepth":[]})).is_ok());
}

#[test]
fn validates_only_known_settings_inside_a_present_instance_override() {
    assert!(parse(json!({"particle":{},"instanceoverride":{"alpha":[]}})).is_err());
    assert!(parse(json!({"particle":{},"instanceoverride":{"extension":[]}})).is_ok());
    assert!(parse(json!({"particle":{},"instanceoverride":[{"alpha":[]}]})).is_ok());
}

#[test]
fn raw_keeps_inline_json_and_validated_particle_keeps_unbound_settings() {
    let definition = json!({
        "renderer":[{"name":"sprite","orientation":{"unsupported":true}}],
        "operator":null,
        "unknown":{"script":"unexecuted"}
    });
    let input = json!({
        "particle":definition.clone(),
        "scale":{"value":"1 2 3","user":"size"},
        "angles":{"value":"1 0 0","script":"rotate"},
        "visible":{"value":false,"user":"show"},
        "instanceoverride":{"color":{"value":"#abc","user":"tint"}}
    });
    let bytes = serde_json::to_vec(&input).unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(bytes.len() as u64, &cancel);
    let raw = RawObject::parse(&bytes, limits(), &mut budget).unwrap();
    assert_eq!(raw.as_json()["particle"], definition);
    let object = raw.validate(&budget).unwrap();
    assert_eq!(budget.remaining(), 0);
    assert_eq!(object.kind(), ObjectKind::Particle);
    let particle = object.particle().unwrap();
    let ParticleSource::Inline(definition) = &particle.source else {
        panic!("expected inline definition");
    };
    assert_eq!(definition.renderers[0].name, "sprite");
    assert_eq!(particle.scale, object.common.scale);
    assert_eq!(particle.angles, object.common.angles);
    assert_eq!(particle.visible, object.common.visible);
    let color = &particle.instance_override.color;
    assert_eq!(color.value, SettingValue::String("#abc".into()));
    assert_eq!(color.original_value, Some(json!("#abc")));
    assert_eq!(color.reference.as_ref().unwrap().name, "tint");
}

#[test]
fn wrapper_selection_preserves_priority_and_reference_text() {
    for (input, expected) in [
        (
            json!({"image":"","particle":{},"instanceoverride":{"alpha":[]}}),
            ObjectKind::Image,
        ),
        (
            json!({"sound":[],"particle":{},"instanceoverride":{"alpha":[]}}),
            ObjectKind::Sound,
        ),
        (json!({"text":"ok","particle":""}), ObjectKind::Text),
        (json!({"text":"ok","particle":"None"}), ObjectKind::Text),
        (json!({"text":"ok","particle":[]}), ObjectKind::Text),
    ] {
        let object = parse(input).unwrap();
        assert_eq!(object.kind(), expected);
        assert!(object.particle().is_none());
    }
    let object = parse(json!({"particle":" ../missing/None ","text":[]})).unwrap();
    assert_eq!(object.kind(), ObjectKind::Particle);
    assert!(object.text().is_none());
    assert_eq!(
        object.particle().unwrap().source,
        ParticleSource::Reference(" ../missing/None ".into())
    );
}

#[test]
fn particle_uses_shared_source_bounds_budget_and_cancellation() {
    let cancel = AtomicBool::new(false);
    let bytes = br#"{"particle":{"unknown":[null,{"script":"ignored"}]}}"#;
    let len = bytes.len() as u64;
    let mut budget = ReadBudget::new(len * 2 - 1, &cancel);
    let raw = RawObject::parse(bytes, limits(), &mut budget).unwrap();
    assert_eq!(budget.remaining(), len - 1);
    assert_eq!(
        RawObject::parse(bytes, limits(), &mut budget)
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
        RawObject::parse(bytes, limits(), &mut budget)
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
            RawObject::parse(bytes, limit, &mut ReadBudget::new(len, &cancel))
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
    }
    let deep = format!(
        "{{\"particle\":{{\"unknown\":{}0{}}}}}",
        "[".repeat(65),
        "]".repeat(65)
    );
    assert_eq!(
        RawObject::parse(
            deep.as_bytes(),
            baseline,
            &mut ReadBudget::new(4096, &cancel)
        )
        .unwrap_err()
        .kind,
        ErrorKind::LimitExceeded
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

fn particle_json(particle: &ParticlePayload) -> Value {
    let file = match &particle.source {
        ParticleSource::Reference(path) => path.as_str(),
        ParticleSource::Inline(_) => "",
    };
    let overrides = &particle.instance_override;
    json!({
        "particle_file":file,
        "scale":setting_json(&particle.scale),
        "angles":setting_json(&particle.angles),
        "visible":setting_json(&particle.visible),
        "parallaxDepth":setting_json(&particle.parallax_depth),
        "instanceoverride":{
            "enabled":setting_json(&overrides.enabled),
            "alpha":setting_json(&overrides.alpha),
            "size":setting_json(&overrides.size),
            "lifetime":setting_json(&overrides.lifetime),
            "rate":setting_json(&overrides.rate),
            "speed":setting_json(&overrides.speed),
            "count":setting_json(&overrides.count),
            "color":setting_json(&overrides.color),
            "colorn":setting_json(&overrides.colorn),
        },
    })
}

#[test]
fn production_cpp_particle_wrapper_matches_corpus() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_particle/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_particle/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    assert!(!cases.is_empty());
    for (case, expected) in cases.iter().zip(expected) {
        let input = if let Some(source) = case["source"].as_array() {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(source[0].as_str().unwrap());
            let scene: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            let index = usize::try_from(source[1].as_u64().unwrap()).unwrap();
            assert_eq!(case["input"], scene["objects"][index], "{}", case["name"]);
            scene["objects"][index].clone()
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
            let object = result.unwrap_or_else(|error| panic!("{}: {error}", case["name"]));
            let particle = object.particle().unwrap();
            assert_eq!(particle_json(particle), expected, "{}", case["name"]);
        }
    }
}

#[test]
fn intentional_cpp_particle_wrapper_differences_have_explicit_rust_expectations() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_particle/differences.json")).unwrap();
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
            "date string" => assert_eq!(
                result
                    .unwrap()
                    .particle()
                    .unwrap()
                    .instance_override
                    .color
                    .value,
                SettingValue::String("YYYY MM DD".into()),
                "{}",
                case["name"]
            ),
            other => panic!("unknown expectation {other}"),
        }
    }
}
