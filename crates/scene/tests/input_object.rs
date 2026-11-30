use std::sync::atomic::AtomicBool;
use wallpaperengine_scene::input::{InputLimits, ObjectKind, RawObject, ReadBudget, SettingValue};
fn limits() -> InputLimits {
    InputLimits {
        max_entries: 10000,
        max_string_bytes: 16384,
        max_table_bytes: 262144,
        max_index_bytes: 2097152,
        max_asset_bytes: 262144,
    }
}
fn parse(v: serde_json::Value) -> wallpaperengine_scene::input::ObjectInput {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    RawObject::parse(&serde_json::to_vec(&v).unwrap(), limits(), &mut budget)
        .unwrap()
        .validate(&budget)
        .unwrap()
}
#[test]
fn common_defaults_and_coupled_identity_fallback() {
    let o = parse(serde_json::json!({"id":true,"name":3.8}));
    assert_eq!((o.common.id, o.common.name.as_str()), (-1, "3"));
    assert_eq!(o.kind(), ObjectKind::Base);
    assert_eq!(o.common.scale.value, SettingValue::Vec3(glam::Vec3::ONE));
    assert_eq!(o.common.origin.value, SettingValue::Vec3(glam::Vec3::ZERO));
    assert_eq!(o.common.visible.value, SettingValue::Bool(true));
    let o = parse(serde_json::json!({"id":true,"name":"ok"}));
    assert_eq!(o.common.id, 1);
}
#[test]
fn sound_is_typed_without_opening_assets_or_normalizing_playbackmode() {
    let o = parse(
        serde_json::json!({"sound":["missing.ogg","../sound.wav"],"playbackmode":"future-mode","startsilent":true}),
    );
    assert_eq!(o.kind(), ObjectKind::Sound);
    let s = o.sound().unwrap();
    assert_eq!(s.sounds, vec!["missing.ogg", "../sound.wav"]);
    assert!(s.start_silent);
    for value in [serde_json::Value::Null, false.into()] {
        assert!(
            !parse(serde_json::json!({"sound":[],"startsilent":value}))
                .sound()
                .unwrap()
                .start_silent
        );
    }
    assert_eq!(s.playbackmode.as_deref(), Some("future-mode"));
    assert!(
        parse(serde_json::json!({"sound":[]}))
            .sound()
            .unwrap()
            .sounds
            .is_empty()
    );
}
#[test]
fn classification_does_not_certify_unsupported_payloads() {
    use serde_json::json;
    for (v, kind) in [
        (
            json!({"image":"","sound":[2],"particle":{},"text":null}),
            ObjectKind::Image,
        ),
        (
            json!({"image":false,"sound":[],"particle":{}}),
            ObjectKind::Sound,
        ),
        (json!({"particle":{},"text":null}), ObjectKind::Particle),
        (
            json!({"particle":"a.json","text":null}),
            ObjectKind::Particle,
        ),
        (
            json!({"particle":"None","text":null,"light":null}),
            ObjectKind::Text,
        ),
        (
            json!({"particle":"","light":null,"shape":null}),
            ObjectKind::Light,
        ),
        (json!({"shape":null}), ObjectKind::Shape),
        (json!({"sound":null,"particle":false}), ObjectKind::Base),
    ] {
        let o = parse(v);
        assert_eq!(o.kind(), kind);
        assert_eq!(o.sound().is_some(), kind == ObjectKind::Sound);
    }
}

#[test]
fn direct_model_keeps_its_asset_reference_and_transform() {
    let object = parse(serde_json::json!({
        "id": 9,
        "name": "Ring",
        "model": "models/ring.mdl",
        "parent": 4,
        "origin": "0 0 0.02",
        "angles": "30 0 0",
        "visible": false
    }));

    assert_eq!(object.common.id, 9);
    assert_eq!(object.kind(), ObjectKind::Image);
    let image = object.image().unwrap();
    assert_eq!(image.model_reference, "models/ring.mdl");
    assert!(image.direct_mesh);
    assert_eq!(object.common.parent, Some(4));
    assert_eq!(
        object.common.origin.value,
        SettingValue::Vec3(glam::Vec3::new(0.0, 0.0, 0.02))
    );
    assert_eq!(object.common.visible.value, SettingValue::Bool(false));
}

#[test]
fn direct_model_does_not_override_existing_object_kinds() {
    let image = parse(serde_json::json!({"image":"card.json", "model":"ring.mdl"}));
    assert_eq!(image.kind(), ObjectKind::Image);
    assert_eq!(image.image().unwrap().model_reference, "card.json");
    assert!(!image.image().unwrap().direct_mesh);

    let sound = parse(serde_json::json!({"sound":[], "model":"ring.mdl"}));
    assert_eq!(sound.kind(), ObjectKind::Sound);
    let base = parse(serde_json::json!({"model":"ring.json"}));
    assert_eq!(base.kind(), ObjectKind::Base);
}
#[test]
fn common_values_keep_unbound_scripts_references_and_unknown_raw_data() {
    use serde_json::json;
    let v = json!({"unknown":{"opaque":[1]},"dependencies":[true,3.8,-2],"parent":4.9,"origin":{"value":"1 2 3","user":{"name":"offset","condition":"enabled"},"script":"not executed","scriptproperties":{"x":{"value":2}}},"angles":null,"scale":null});
    let cancel = AtomicBool::new(false);
    let mut b = ReadBudget::new(262144, &cancel);
    let r = RawObject::parse(&serde_json::to_vec(&v).unwrap(), limits(), &mut b).unwrap();
    assert_eq!(r.as_json(), &v);
    let c = r.validate(&b).unwrap().common;
    assert_eq!(c.dependencies, vec![1, 3, -2]);
    assert_eq!(c.parent, Some(4));
    assert_eq!(
        c.origin.value,
        SettingValue::Vec3(glam::Vec3::new(1., 2., 3.))
    );
    assert_eq!(c.origin.reference.unwrap().name, "offset");
    assert_eq!(c.origin.script.as_deref(), Some("not executed"));
    assert_eq!(c.origin.script_properties["x"].value, SettingValue::Int(2));
    assert_eq!(c.angles.value, SettingValue::Vec3(glam::Vec3::ZERO));
    assert!(
        parse(json!({"dependencies":{}}))
            .common
            .dependencies
            .is_empty()
    );
}
#[test]
fn invalid_values_and_integer_overflow_are_rejected_safely() {
    use serde_json::json;
    for v in [
        json!(null),
        json!([]),
        json!({"id":2147483648u64}),
        json!({"name":-2147483649i64}),
        json!({"parent":"1"}),
        json!({"dependencies":[null]}),
        json!({"sound":[1]}),
        json!({"sound":[],"playbackmode":true}),
        json!({"sound":[],"startsilent":1}),
        json!({"origin":{"script":"x"}}),
        json!({"visible":[]}),
        json!({"scale":"inf"}),
        json!({"angles":1e100}),
    ] {
        let cancel = AtomicBool::new(false);
        let mut b = ReadBudget::new(262144, &cancel);
        assert!(
            RawObject::parse(&serde_json::to_vec(&v).unwrap(), limits(), &mut b)
                .unwrap()
                .validate(&b)
                .is_err(),
            "{v}"
        );
    }
    for (id, expected) in [
        (serde_json::json!(2147483647), i32::MAX),
        (serde_json::json!(-2147483648i64), i32::MIN),
    ] {
        assert_eq!(parse(json!({"id":id,"name":"ok"})).common.id, expected);
    }
}
#[test]
fn bounded_input_cancel_and_cumulative_budget() {
    use std::sync::atomic::Ordering;
    use wallpaperengine_scene::input::ErrorKind;
    let cancel = AtomicBool::new(false);
    let mut b = ReadBudget::new(4, &cancel);
    let raw = RawObject::parse(b"{}", limits(), &mut b).unwrap();
    RawObject::parse(b"{}", limits(), &mut b).unwrap();
    assert_eq!(b.remaining(), 0);
    assert_eq!(
        RawObject::parse(b"{}", limits(), &mut b).unwrap_err().kind,
        ErrorKind::LimitExceeded
    );
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(raw.validate(&b).unwrap_err().kind, ErrorKind::Cancelled);
    assert_eq!(
        RawObject::parse(b"{}", limits(), &mut b).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    cancel.store(false, Ordering::Relaxed);
    for i in 0..5 {
        let mut l = limits();
        match i {
            0 => l.max_asset_bytes = 1,
            1 => l.max_table_bytes = 1,
            2 => l.max_entries = 1,
            3 => l.max_string_bytes = 1,
            _ => l.max_index_bytes = 1,
        };
        assert_eq!(
            RawObject::parse(br#"{"abc":1}"#, l, &mut ReadBudget::new(100, &cancel))
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
    }
    let deep = format!("{}0{}", "[".repeat(65), "]".repeat(65));
    assert_eq!(
        RawObject::parse(
            deep.as_bytes(),
            limits(),
            &mut ReadBudget::new(1000, &cancel)
        )
        .unwrap_err()
        .kind,
        ErrorKind::LimitExceeded
    );
    for bytes in [
        b"{\"id\":1e999}".as_slice(),
        b"{\"id\":18446744073709551616}",
        b"{\"sound\":[}",
    ] {
        assert!(RawObject::parse(bytes, limits(), &mut ReadBudget::new(1000, &cancel)).is_err());
    }
}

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
fn production_cpp_object_parser_matches_fixture_corpus() {
    use serde_json::{Value, json};
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_object/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_object/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    for (case, expected) in cases.iter().zip(expected) {
        let cancel = AtomicBool::new(false);
        let mut b = ReadBudget::new(262144, &cancel);
        let result = RawObject::parse(
            &serde_json::to_vec(&case["input"]).unwrap(),
            limits(),
            &mut b,
        )
        .and_then(|r| r.validate(&b));
        let actual = match result {
            Err(_) => json!("rejected"),
            Ok(o) => {
                let c = &o.common;
                let kind = match o.kind() {
                    ObjectKind::Image => "image",
                    ObjectKind::Sound => "sound",
                    ObjectKind::Particle => "particle",
                    ObjectKind::Text => "text",
                    ObjectKind::Light => "light",
                    ObjectKind::Shape => "shape",
                    ObjectKind::Base => "base",
                };
                json!({"kind":kind,"common":{"id":c.id,"name":c.name,"dependencies":c.dependencies,"parent":c.parent,"origin":setting_json(&c.origin),"scale":setting_json(&c.scale),"angles":setting_json(&c.angles),"visible":setting_json(&c.visible)},"sound":o.sound().map(|s|json!({"sounds":s.sounds,"playbackmode":s.playbackmode}))})
            }
        };
        assert_eq!(actual, expected, "{}", case["name"]);
    }
}
#[test]
fn negative_zero_lexeme_retains_shared_json_decoder_behavior() {
    let cancel = AtomicBool::new(false);
    let mut b = ReadBudget::new(100, &cancel);
    let o = RawObject::parse(br#"{"origin":-0}"#, limits(), &mut b)
        .unwrap()
        .validate(&b)
        .unwrap();
    assert_eq!(o.common.origin.value, SettingValue::Float(-0.0));
}
