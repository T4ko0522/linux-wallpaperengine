use glam::{Vec2, Vec4};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use wallpaperengine_scene::input::{
    ErrorKind, ImageAnimationLayer, ImageEffectPassOverride, ImageEffectReference, ImagePayload,
    InputLimits, ObjectInput, ObjectKind, ParseError, RawObject, ReadBudget, SettingValue,
    UserSetting,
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
fn validates_size_when_image_wins_dispatch() {
    assert!(parse(json!({"image":"", "sound":[], "size":[]})).is_err());
    let sound = parse(json!({"image":42, "sound":[], "size":[]})).unwrap();
    assert_eq!(sound.kind(), ObjectKind::Sound);
    assert!(sound.image().is_none());
    let image = parse(json!({"image":"", "sound":[42], "text":[]})).unwrap();
    assert_eq!(image.kind(), ObjectKind::Image);
    assert_eq!(image.image().unwrap().model_reference, "");
    assert!(image.sound().is_none());
    assert!(image.text().is_none());
}

#[test]
fn selected_image_requires_a_string_file_for_each_effect() {
    for effect in [json!({}), json!({"file": null}), json!({"file": 2})] {
        assert!(parse(json!({"image":"m", "effects":[effect]})).is_err());
    }
    assert!(parse(json!({"image":"m", "effects":[{"file":""}]})).is_ok());
}

#[test]
fn selected_image_requires_an_integer_compatible_layer_id() {
    for layer in [json!({}), json!({"id": null}), json!({"id": "2"})] {
        assert!(parse(json!({"image":"m", "animationlayers":[layer]})).is_err());
    }
    assert!(parse(json!({"image":"m", "animationlayers":[{"id": true}]})).is_ok());
}

#[test]
fn instance_texture_candidates_preserve_indices_and_object_empty_names() {
    let object = parse(json!({
        "image":"missing/model.json",
        "instance":{
            "textures":[null, "", {"name":""}, {"name":false}, "add", 4, {"name":"last"}],
            "usertextures":[{"name":"user"}]
        }
    }))
    .unwrap();
    let image = object.image().unwrap();
    assert_eq!(image.model_reference, "missing/model.json");
    let patch = image.instance_texture_patch.as_ref().unwrap();
    assert_eq!(
        patch.textures,
        [(2, String::new()), (4, "add".into()), (6, "last".into())].into()
    );
    assert_eq!(patch.user_textures, [(0, "user".into())].into());
}

#[test]
fn image_size_retains_authored_value_and_binding_metadata() {
    let object = parse(json!({
        "image":"unresolved",
        "scale":{"value":"2 3 4","user":"scale"},
        "angles":{"value":"0 1 2","script":"rotate"},
        "visible":{"value":false,"user":"show"},
        "size":{
            "value":"32 16 8 4",
            "user":{"name":"dimension","condition":"custom"},
            "script":"resize",
            "scriptproperties":{"label":{"value":"YYYY MM DD"}}
        }
    }))
    .unwrap();
    let image = object.image().unwrap();
    assert_eq!(
        image.size.value,
        SettingValue::Vec4(Vec4::new(32., 16., 8., 4.))
    );
    assert_eq!(image.size.original_value, Some(json!("32 16 8 4")));
    assert_eq!(image.size.script.as_deref(), Some("resize"));
    let reference = image.size.reference.as_ref().unwrap();
    assert_eq!(reference.name, "dimension");
    assert_eq!(reference.condition.as_deref(), Some("custom"));
    assert_eq!(
        image.size.script_properties["label"].value,
        SettingValue::String("YYYY MM DD".into())
    );
    assert_eq!(image.unbound_initial_size(), Vec2::new(32., 16.));
    assert_eq!(image.scale, object.common.scale);
    assert_eq!(image.angles, object.common.angles);
    assert_eq!(image.visible, object.common.visible);
}

#[test]
fn image_uses_shared_source_bounds_budget_and_cancellation() {
    let cancel = AtomicBool::new(false);
    let bytes = br#"{"image":"m","effects":[{"file":"e","passes":[{"combos":{"x":2}}]}]}"#;
    let length = bytes.len() as u64;
    let mut budget = ReadBudget::new(length * 2 - 1, &cancel);
    let raw = RawObject::parse(bytes, limits(), &mut budget).unwrap();
    assert_eq!(budget.remaining(), length - 1);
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
    for limits in [
        InputLimits {
            max_asset_bytes: length - 1,
            ..baseline
        },
        InputLimits {
            max_table_bytes: length - 1,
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
        let mut budget = ReadBudget::new(length, &cancel);
        assert_eq!(
            RawObject::parse(bytes, limits, &mut budget)
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
    }
    let deep = format!(
        "{{\"image\":\"m\",\"instance\":{{\"extension\":{}0{}}}}}",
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
            .map(|condition| json!({"name":reference.name, "condition":condition}))
    });
    json!({
        "type":ty,
        "value":value,
        "script":setting.script,
        "properties":properties,
        "condition":condition,
    })
}

fn pass_json(pass: &ImageEffectPassOverride) -> Value {
    let constants: serde_json::Map<String, Value> = pass
        .constants
        .iter()
        .map(|(key, value)| (key.clone(), setting_json(value)))
        .collect();
    json!({
        "id":pass.id,
        "combos":pass.combos,
        "constantshadervalues":constants,
        "textures":pass.textures,
        "usertextures":pass.user_textures,
    })
}

fn effect_json(effect: &ImageEffectReference) -> Value {
    json!({
        "id":effect.id,
        "name":effect.name,
        "visible":setting_json(&effect.visible),
        "file":effect.file_reference,
        "passes":effect.passes.iter().map(pass_json).collect::<Vec<_>>(),
    })
}

fn layer_json(layer: &ImageAnimationLayer) -> Value {
    json!({
        "id":layer.id,
        "additive":layer.additive,
        "rate":setting_json(&layer.rate),
        "visible":setting_json(&layer.visible),
        "blend":setting_json(&layer.blend),
        "animation":setting_json(&layer.animation),
    })
}

fn image_json(image: &ImagePayload) -> Value {
    let instance = image
        .instance_texture_patch
        .as_ref()
        .map(|patch| json!({"textures":patch.textures, "usertextures":patch.user_textures}));
    json!({
        "model_reference":image.model_reference,
        "scale":setting_json(&image.scale),
        "angles":setting_json(&image.angles),
        "visible":setting_json(&image.visible),
        "alpha":setting_json(&image.alpha),
        "color":setting_json(&image.color),
        "alignment":image.alignment,
        "initial_size":image.unbound_initial_size().to_array(),
        "parallaxDepth":setting_json(&image.parallax_depth),
        "colorBlendMode":setting_json(&image.color_blend_mode),
        "brightness":setting_json(&image.brightness),
        "effects":image.effects.iter().map(effect_json).collect::<Vec<_>>(),
        "animationlayers":image.animation_layers.iter().map(layer_json).collect::<Vec<_>>(),
        "instance":instance,
    })
}

#[test]
fn production_cpp_image_payload_matches_corpus_with_reference_loads_stubbed() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_image/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_image/expected.json")).unwrap();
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
        let object = parse(input).unwrap_or_else(|error| panic!("{}: {error}", case["name"]));
        let actual = image_json(object.image().unwrap());
        assert_eq!(actual, expected, "{}", case["name"]);
    }
}

#[test]
fn intentional_cpp_image_differences_have_explicit_rust_expectations() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_image/differences.json")).unwrap();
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
                let object = result.unwrap();
                let image = object.image().unwrap();
                for setting in [&image.size, &image.brightness] {
                    assert_eq!(setting.value, SettingValue::String("YYYY MM DD".into()));
                }
                assert_eq!(image.unbound_initial_size(), Vec2::ZERO);
            }
            "normalized color" => {
                let object = result.unwrap();
                assert_eq!(
                    object.image().unwrap().color.value,
                    SettingValue::Vec4(Vec4::new(1.0, 128.0 / 255.0, 0.0, 1.0))
                );
            }
            other => panic!("unknown expectation {other}"),
        }
    }
}
