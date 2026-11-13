use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;
use wallpaperengine_scene::input::{InputLimits, ObjectInput, ParseError, RawObject, ReadBudget};
fn parse(v: Value) -> Result<ObjectInput, ParseError> {
    let cancel = AtomicBool::new(false);
    let mut b = ReadBudget::new(262144, &cancel);
    RawObject::parse(&serde_json::to_vec(&v).unwrap(), limits(), &mut b)?.validate(&b)
}
#[test]
fn validates_text_only_when_selected() {
    assert!(parse(json!({"text":[]})).is_err());
    assert!(parse(json!({"image":"a", "text":[]})).is_ok());
    assert!(parse(json!({"sound":[], "text":[]})).is_ok());
    assert!(parse(json!({"particle":{}, "text":[]})).is_ok());
}

fn limits() -> InputLimits {
    InputLimits {
        max_entries: 10000,
        max_string_bytes: 16384,
        max_table_bytes: 262144,
        max_index_bytes: 2097152,
        max_asset_bytes: 262144,
    }
}

use wallpaperengine_scene::input::{ErrorKind, SettingValue};
fn setting_json(s: &wallpaperengine_scene::input::UserSetting) -> serde_json::Value {
    use serde_json::json;
    let (ty, v) = match &s.value {
        SettingValue::Null => (0, json!(null)),
        SettingValue::Bool(v) => (9, json!(v)),
        SettingValue::Int(v) => (8, json!(v)),
        SettingValue::Float(v) => (7, json!(v)),
        SettingValue::String(v) => (10, json!(v)),
        SettingValue::Vec2(v) => (6, json!(v.to_array())),
        SettingValue::Vec3(v) => (5, json!(v.to_array())),
        SettingValue::Vec4(v) => (4, json!(v.to_array())),
    };
    let props: serde_json::Map<String, serde_json::Value> = s
        .script_properties
        .iter()
        .map(|(k, v)| (k.clone(), setting_json(v)))
        .collect();
    let condition = s.reference.as_ref().and_then(|r| {
        r.condition
            .as_ref()
            .map(|c| json!({"name":r.name,"condition":c}))
    });
    json!({"type":ty,"value":v,"script":s.script,"properties":props,"condition":condition})
}

#[test]
fn production_cpp_text_payload_matches_corpus() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_text/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_text/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    for (case, expected) in cases.iter().zip(expected) {
        let o = parse(case["input"].clone()).unwrap();
        let t = o.text().unwrap();
        let actual = json!({"text":setting_json(&t.text), "font":t.font, "pointsize":setting_json(&t.pointsize), "size":t.size.to_array(), "scale":setting_json(&t.scale), "color":setting_json(&t.color), "alpha":setting_json(&t.alpha), "visible":setting_json(&t.visible), "alignment":t.alignment,"verticalalign":t.verticalalign,"padding":t.padding.to_array()});
        assert_eq!(actual, expected, "{}", case["name"]);
    }
}
#[test]
fn defaults_null_and_original_settings_are_preserved() {
    let o = parse(json!({"text":null})).unwrap();
    let t = o.text().unwrap();
    assert_eq!(t.text.value, SettingValue::Null);
    assert_eq!(t.text.original_value, Some(Value::Null));
    assert_eq!(t.pointsize.value, SettingValue::Float(32.0));
    assert_eq!(t.alpha.value, SettingValue::Float(1.0));
    assert_eq!(t.color.value, SettingValue::Vec4(glam::Vec4::ONE));
    assert_eq!(t.scale, o.common.scale);
    assert_eq!(t.visible, o.common.visible);
    let o = parse(json!({"text":{"value":"YYYY MM DD", "user":{"name":"clock","condition":"on"}, "script":"x", "scriptproperties":{"format":{"value":"YYYY MM DD"}}}, "scale":{"value":2,"user":"s"},"visible":{"value":false,"script":"v"},"color":{"value":"#abc","user":"c"}})).unwrap();
    let t = o.text().unwrap();
    assert_eq!(t.text.value, SettingValue::String("YYYY MM DD".into()));
    assert_eq!(
        t.text.script_properties["format"].value,
        SettingValue::String("YYYY MM DD".into())
    );
    assert_eq!(t.color.original_value, Some(json!("#abc")));
    assert_eq!(t.color.reference.as_ref().unwrap().name, "c");
    assert_eq!(t.scale, o.common.scale);
    assert_eq!(t.visible, o.common.visible);
    assert_eq!(
        t.text.reference.as_ref().unwrap().condition.as_deref(),
        Some("on")
    );
}
#[test]
fn rejects_unsafe_numbers_vectors_and_invalid_settings() {
    for (key, value) in [
        ("padding", json!("bad")),
        ("padding", json!("12junk")),
        ("padding", json!("inf")),
        ("padding", json!("nan")),
        ("padding", json!("1e100")),
        ("padding", json!("1junk 2")),
        ("size", json!("2")),
        ("size", json!("1 2 3")),
        ("size", json!("inf 2")),
        ("size", json!([])),
        ("size", json!(1e100)),
        ("font", json!(2)),
        ("horizontalalign", json!(2)),
        ("verticalalign", json!(false)),
        ("text", json!({"script":"x"})),
        ("pointsize", json!(2147483648u64)),
        ("alpha", json!("inf")),
        ("color", json!("#xyz")),
        ("color", json!("1.0 inf 0.0")),
        (
            "color",
            json!({"value":"#fff","script":"x","scriptproperties":{"bad":[]}}),
        ),
    ] {
        let mut v = json!({"text":"F"});
        v[key] = value;
        assert!(parse(v.clone()).is_err(), "{v}");
    }
    assert!(parse(json!({"text":"F","horizontalalign":"left","alignment":1})).is_err());
}
#[test]
fn text_uses_shared_source_bounds_budget_and_cancellation() {
    use std::sync::atomic::Ordering;
    let cancel = AtomicBool::new(false);
    let bytes = br#"{"text":{"value":"F","script":"x","scriptproperties":{"v":1}}}"#;
    let mut b = ReadBudget::new(bytes.len() as u64, &cancel);
    let raw = RawObject::parse(bytes, limits(), &mut b).unwrap();
    assert_eq!(b.remaining(), 0);
    assert_eq!(
        RawObject::parse(bytes, limits(), &mut b).unwrap_err().kind,
        ErrorKind::LimitExceeded
    );
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(raw.validate(&b).unwrap_err().kind, ErrorKind::Cancelled);
    cancel.store(false, Ordering::Relaxed);
    for i in 0..5 {
        let mut l = limits();
        match i {
            0 => l.max_asset_bytes = 1,
            1 => l.max_entries = 1,
            2 => l.max_string_bytes = 1,
            3 => l.max_table_bytes = 1,
            _ => l.max_index_bytes = 1,
        };
        assert_eq!(
            RawObject::parse(bytes, l, &mut ReadBudget::new(1000, &cancel))
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
    }
}

#[test]
fn intentional_native_differences_have_explicit_rust_expectations() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_text/differences.json")).unwrap();
    for case in cases {
        let result = parse(case["input"].clone());
        match case["rust"].as_str().unwrap() {
            "rejected" => assert!(result.is_err(), "{}", case["name"]),
            "preserved text" => assert_eq!(
                result.unwrap().text().unwrap().text.value,
                SettingValue::String("YYYY MM DD".into())
            ),
            "normalized separators with alpha 1" => {
                let o = result.unwrap();
                let SettingValue::Vec4(c) = o.text().unwrap().color.value else {
                    panic!("expected color")
                };
                assert_eq!(c.w, 1.0);
                assert_eq!(c.z, 0.0);
                assert_eq!(c.x, 1.0);
                assert_eq!(
                    c.y,
                    if case["input"]["color"] == "255, 128, 0" {
                        128.0 / 255.0
                    } else {
                        0.0
                    }
                );
            }
            other => panic!("unknown expectation {other}"),
        }
    }
}
