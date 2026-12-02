use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use wallpaperengine_scene::input::{
    BlendingMode, CullingMode, DepthTestMode, DepthWriteMode, ErrorKind, InputLimits,
    MaterialMetadata, MaterialPass, ParseError, RawMaterial, ReadBudget, SettingValue, UserSetting,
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

fn parse(value: Value) -> Result<MaterialMetadata, ParseError> {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    RawMaterial::parse(&serde_json::to_vec(&value).unwrap(), limits(), &mut budget)?
        .validate(&budget)
}

#[test]
fn passes_key_is_required_but_non_arrays_are_empty() {
    assert!(parse(json!({})).is_err());
    assert!(parse(json!([])).is_err());
    for passes in [json!(null), json!({}), json!("ignored"), json!([])] {
        assert!(parse(json!({"passes":passes})).unwrap().passes.is_empty());
    }
}

#[test]
fn every_pass_requires_a_string_shader() {
    for pass in [
        json!(null),
        json!({}),
        json!({"shader":null}),
        json!({"shader":2}),
    ] {
        assert!(parse(json!({"passes":[{"shader":"first"}, pass]})).is_err());
    }
    assert_eq!(
        parse(json!({"passes":[{"shader":""}]}))
            .unwrap()
            .passes
            .len(),
        1
    );
}

#[test]
fn mode_values_must_be_strings_or_null() {
    for field in ["blending", "cullmode", "depthtest", "depthwrite"] {
        let mut pass = json!({"shader":"s"});
        pass[field] = json!(false);
        assert!(parse(json!({"passes":[pass]})).is_err(), "{field}");
    }
}

#[test]
fn rejects_invalid_shader_constants_and_combo_overflow() {
    for (field, value) in [
        ("combos", json!({"x":2147483648u64})),
        ("combos", json!({"x":-2147483649.0})),
        ("constantshadervalues", json!({"x":[]})),
        ("constantshadervalues", json!({"x":"inf"})),
    ] {
        let mut pass = json!({"shader":"s"});
        pass[field] = value;
        assert!(parse(json!({"passes":[pass.clone()]})).is_err(), "{pass}");
    }
}

#[test]
fn raw_preserves_authored_modes_and_unknown_fields_before_typed_fallback() {
    let input = json!({
        "passes":[
            {
                "shader":"missing/shader",
                "blending":"Additive",
                "cullmode":"future",
                "depthtest":null,
                "depthwrite":"other",
                "extension":{"script":"throw new Error()"}
            },
            {"shader":"", "blending":"additive", "cullmode":"normal", "depthtest":"enabled", "depthwrite":"enabled"}
        ],
        "filename":"ignored"
    });
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    let bytes = serde_json::to_vec(&input).unwrap();
    let raw = RawMaterial::parse(&bytes, limits(), &mut budget).unwrap();
    assert_eq!(raw.as_json(), &input);
    let material = raw.validate(&budget).unwrap();
    let [first, second] = material.passes.as_slice() else {
        panic!("expected both passes");
    };
    assert_eq!(first.shader, "missing/shader");
    assert_eq!(first.blending, BlendingMode::Normal);
    assert_eq!(first.cull_mode, CullingMode::Disabled);
    assert_eq!(first.depth_test, DepthTestMode::Disabled);
    assert_eq!(first.depth_write, DepthWriteMode::Disabled);
    assert_eq!(second.shader, "");
    assert_eq!(second.blending, BlendingMode::Additive);
    assert_eq!(second.cull_mode, CullingMode::Normal);
    assert_eq!(second.depth_test, DepthTestMode::Enabled);
    assert_eq!(second.depth_write, DepthWriteMode::Enabled);
}

#[test]
fn pass_keeps_texture_slots_and_unbound_constant_metadata() {
    let material = parse(json!({
        "passes":[{
            "shader":"s",
            "textures":["", null, {"name":""}, "missing/texture", {"name":true}],
            "usertextures":[null, {"name":"user"}],
            "combos":{"Bool":true,"Truncated":-1.75},
            "constantshadervalues":{
                "color":{"value":"0.5 0.25 1","user":"tint","script":"tune","scriptproperties":{"opacity":0.5}},
                "null":null
            }
        }]
    }))
    .unwrap();
    let pass = &material.passes[0];
    assert_eq!(
        pass.textures,
        [(2, String::new()), (3, "missing/texture".into())].into()
    );
    assert_eq!(pass.user_textures, [(1, "user".into())].into());
    assert_eq!(
        pass.combos,
        [("Bool".into(), 1), ("Truncated".into(), -1)].into()
    );
    let constant = &pass.constants["color"];
    assert_eq!(
        constant.value,
        SettingValue::Vec3(glam::Vec3::new(0.5, 0.25, 1.0))
    );
    assert_eq!(constant.original_value, Some(json!("0.5 0.25 1")));
    assert_eq!(constant.reference.as_ref().unwrap().name, "tint");
    assert_eq!(constant.script.as_deref(), Some("tune"));
    assert_eq!(
        constant.script_properties["opacity"].value,
        SettingValue::Float(0.5)
    );
    assert_eq!(pass.constants["null"].value, SettingValue::Null);
    assert_eq!(pass.constants["null"].original_value, Some(Value::Null));
}

#[test]
fn material_uses_shared_source_bounds_budget_and_cancellation() {
    let cancel = AtomicBool::new(false);
    let bytes = br#"{"passes":[{"shader":"s","constantshadervalues":{"x":2}}]}"#;
    let len = bytes.len() as u64;
    let mut budget = ReadBudget::new(len * 2 - 1, &cancel);
    let raw = RawMaterial::parse(bytes, limits(), &mut budget).unwrap();
    assert_eq!(budget.remaining(), len - 1);
    assert_eq!(
        RawMaterial::parse(bytes, limits(), &mut budget)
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
        RawMaterial::parse(bytes, limits(), &mut budget)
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
            RawMaterial::parse(bytes, limit, &mut ReadBudget::new(len, &cancel))
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
    }
    let deep = format!(
        "{{\"passes\":null,\"extension\":{}0{}}}",
        "[".repeat(65),
        "]".repeat(65)
    );
    assert_eq!(
        RawMaterial::parse(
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

fn pass_json(pass: &MaterialPass) -> Value {
    let blending = match pass.blending {
        BlendingMode::Normal => 1,
        BlendingMode::Translucent => 2,
        BlendingMode::Additive => 3,
        BlendingMode::AlphaToCoverage => 4,
    };
    let cull = match pass.cull_mode {
        CullingMode::Normal => 1,
        CullingMode::Disabled => 2,
    };
    let depth_test = match pass.depth_test {
        DepthTestMode::Disabled => 1,
        DepthTestMode::Enabled => 2,
    };
    let depth_write = match pass.depth_write {
        DepthWriteMode::Disabled => 1,
        DepthWriteMode::Enabled => 2,
    };
    let constants: serde_json::Map<String, Value> = pass
        .constants
        .iter()
        .map(|(key, value)| (key.clone(), setting_json(value)))
        .collect();
    json!({
        "blending":blending,
        "cullmode":cull,
        "depthtest":depth_test,
        "depthwrite":depth_write,
        "shader":pass.shader,
        "textures":pass.textures,
        "usertextures":pass.user_textures,
        "combos":pass.combos,
        "constantshadervalues":constants,
    })
}

#[test]
fn production_cpp_material_parser_matches_corpus() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_material/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_material/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    assert!(!cases.is_empty());
    for (case, expected) in cases.iter().zip(expected) {
        let input = if let Some(source) = case["source"].as_str() {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(source);
            let input: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(case["input"], input, "{}", case["name"]);
            input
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
            let material = result.unwrap_or_else(|error| panic!("{}: {error}", case["name"]));
            let actual =
                json!({"passes":material.passes.iter().map(pass_json).collect::<Vec<_>>()});
            assert_eq!(actual, expected, "{}", case["name"]);
        }
    }
}

#[test]
fn intentional_cpp_material_differences_have_explicit_rust_expectations() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_material/differences.json")).unwrap();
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
                result.unwrap().passes[0].constants["format"].value,
                SettingValue::String("YYYY MM DD".into()),
                "{}",
                case["name"]
            ),
            other => panic!("unknown expectation {other}"),
        }
    }
}
