use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;
use wallpaperengine_scene::input::{InputLimits, RawScene, ReadBudget};

fn scene(objects: Value) -> Value {
    json!({"camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},"general":{},"objects":objects})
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
#[test]
fn scene_validates_settings_and_objects_from_one_read() {
    let cancel = AtomicBool::new(false);
    let bytes = serde_json::to_vec(&scene(
        json!([{"id":7,"name":"tone","sound":["missing.ogg"]}]),
    ))
    .unwrap();
    let mut budget = ReadBudget::new(bytes.len() as u64, &cancel);
    let parsed = RawScene::parse(&bytes, limits(), &mut budget)
        .unwrap()
        .validate(&budget)
        .unwrap();
    assert_eq!(budget.remaining(), 0);
    assert_eq!(parsed.objects.len(), 1);
    assert_eq!(parsed.objects[0].common.id, 7);
    assert_eq!(parsed.objects[0].sound().unwrap().sounds, ["missing.ogg"]);
    assert!(parsed.settings.projection.is_auto);
}

#[test]
fn scene_rejects_invalid_inline_particle_only_when_particle_is_selected() {
    let definition = json!({"renderer":[{"length":"invalid"}]});
    assert!(parse(scene(json!([{"particle":definition.clone()}]))).is_err());
    for higher_priority in [
        json!({"image":"missing/model.json","particle":definition.clone()}),
        json!({"sound":[],"particle":definition.clone()}),
    ] {
        assert!(parse(scene(json!([higher_priority]))).is_ok());
    }
    let referenced = parse(scene(json!([{"particle":"missing/particle.json"}]))).unwrap();
    assert_eq!(
        referenced.objects[0].particle().unwrap().source,
        wallpaperengine_scene::input::ParticleSource::Reference("missing/particle.json".into())
    );
}

fn parse(
    value: Value,
) -> Result<wallpaperengine_scene::input::SceneInput, wallpaperengine_scene::input::ParseError> {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    RawScene::parse(&serde_json::to_vec(&value).unwrap(), limits(), &mut budget)?.validate(&budget)
}
#[test]
fn preserves_object_order_and_unresolved_links_without_normalizing_ids() {
    let value = scene(json!([
        {"id":3,"name":"child","parent":9,"dependencies":[3,9,9],"sound":[]},
        {"id":9,"name":"parent","parent":3},
        {"id":3,"name":"duplicate"}
    ]));
    let parsed = parse(value).unwrap();
    assert_eq!(
        parsed
            .objects
            .iter()
            .map(|o| o.common.id)
            .collect::<Vec<_>>(),
        [3, 9, 3]
    );
    assert_eq!(parsed.objects[0].common.parent, Some(9));
    assert_eq!(parsed.objects[0].common.dependencies, [3, 9, 9]);
    assert_eq!(parsed.objects[1].common.parent, Some(3));
}
#[test]
fn matches_native_collection_iteration_without_certifying_scalar_objects() {
    assert!(parse(scene(Value::Null)).unwrap().objects.is_empty());
    let parsed = parse(scene(json!({"z":{"id":9},"a":{"id":1}}))).unwrap();
    assert_eq!(
        parsed
            .objects
            .iter()
            .map(|o| o.common.id)
            .collect::<Vec<_>>(),
        [1, 9]
    );
    for value in [json!(1), json!(false), json!("text"), json!([null])] {
        assert!(parse(scene(value)).is_err());
    }
}
#[test]
fn rejects_missing_sections_and_selected_payload_errors() {
    for key in ["camera", "general", "objects"] {
        let mut input = scene(json!([]));
        input.as_object_mut().unwrap().remove(key);
        assert!(parse(input).is_err(), "{key}");
    }
    for bad in [
        json!({"sound":[false]}),
        json!({"image":"m","effects":[{}]}),
        json!({"text":[]}),
        json!({"particle":"p","instanceoverride":{"alpha":[]}}),
    ] {
        assert!(parse(scene(json!([{}, bad]))).is_err());
    }
    for key in ["camera", "general"] {
        let mut input = scene(json!([]));
        input[key] = json!([]);
        assert!(parse(input).is_err());
    }
}
#[test]
fn raw_preserves_unknown_sections_and_unsupported_payloads() {
    use wallpaperengine_scene::input::ObjectKind;
    let mut input = scene(json!([{"light":{"future":[1]}},{"shape":null}]));
    input["future"] = json!({"opaque":true});
    let bytes = serde_json::to_vec(&input).unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(bytes.len() as u64, &cancel);
    let raw = RawScene::parse(&bytes, limits(), &mut budget).unwrap();
    assert_eq!(raw.as_json(), &input);
    let parsed = raw.validate(&budget).unwrap();
    assert_eq!(parsed.objects[0].kind(), ObjectKind::Light);
    assert_eq!(parsed.objects[1].kind(), ObjectKind::Shape);
}
#[test]
fn applies_limits_to_the_whole_scene_and_keeps_one_cumulative_charge() {
    use std::sync::atomic::Ordering;
    use wallpaperengine_scene::input::ErrorKind;
    let bytes = serde_json::to_vec(&scene(json!([{"sound":[]}]))).unwrap();
    let cancel = AtomicBool::new(false);
    let len = bytes.len() as u64;
    let mut budget = ReadBudget::new(len * 2 - 1, &cancel);
    let raw = RawScene::parse(&bytes, limits(), &mut budget).unwrap();
    assert_eq!(budget.remaining(), len - 1);
    assert_eq!(
        RawScene::parse(&bytes, limits(), &mut budget)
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
        RawScene::parse(&bytes, limits(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    cancel.store(false, Ordering::Relaxed);
    for which in 0..5 {
        let mut limit = limits();
        match which {
            0 => limit.max_asset_bytes = len - 1,
            1 => limit.max_table_bytes = 1,
            2 => limit.max_entries = 1,
            3 => limit.max_string_bytes = 1,
            _ => limit.max_index_bytes = 1,
        };
        assert_eq!(
            RawScene::parse(&bytes, limit, &mut ReadBudget::new(len, &cancel))
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
    }
    let deep = format!("{{\"unknown\":{}0{}}}", "[".repeat(65), "]".repeat(65));
    assert_eq!(
        RawScene::parse(
            deep.as_bytes(),
            limits(),
            &mut ReadBudget::new(4096, &cancel)
        )
        .unwrap_err()
        .kind,
        ErrorKind::LimitExceeded
    );
}

use wallpaperengine_scene::input::SettingValue;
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
fn normalized(s: wallpaperengine_scene::input::SceneSettings) -> serde_json::Value {
    let mut r = serde_json::json!({"center":s.camera.center.to_array(),"eye":s.camera.eye.to_array(),"up":s.camera.up.to_array(),"projection":[s.projection.width,s.projection.height,s.projection.is_auto],"camerapreview":s.general.camerapreview});
    r["ambientcolor"] = setting_json(&s.general.ambientcolor);
    r["skylightcolor"] = setting_json(&s.general.skylightcolor);
    r["clearcolor"] = setting_json(&s.general.clearcolor);
    r["camerafade"] = setting_json(&s.general.camerafade);
    r["bloom"] = setting_json(&s.general.bloom);
    r["bloomstrength"] = setting_json(&s.general.bloomstrength);
    r["bloomthreshold"] = setting_json(&s.general.bloomthreshold);
    r["cameraparallax"] = setting_json(&s.general.cameraparallax);
    r["cameraparallaxamount"] = setting_json(&s.general.cameraparallaxamount);
    r["cameraparallaxdelay"] = setting_json(&s.general.cameraparallaxdelay);
    r["cameraparallaxmouseinfluence"] = setting_json(&s.general.cameraparallaxmouseinfluence);
    r["camerashake"] = setting_json(&s.general.camerashake);
    r["camerashakeamplitude"] = setting_json(&s.general.camerashakeamplitude);
    r["camerashakeroughness"] = setting_json(&s.general.camerashakeroughness);
    r["camerashakespeed"] = setting_json(&s.general.camerashakespeed);
    r["nearz"] = setting_json(&s.camera.nearz);
    r["farz"] = setting_json(&s.camera.farz);
    r["fov"] = setting_json(&s.camera.fov);
    r
}
fn object_json(o: &wallpaperengine_scene::input::ObjectInput) -> Value {
    use wallpaperengine_scene::input::ObjectKind;
    let kind = match o.kind() {
        ObjectKind::Image => "image",
        ObjectKind::Sound => "sound",
        ObjectKind::Particle => "particle",
        ObjectKind::Text => "text",
        ObjectKind::Light => "light",
        ObjectKind::Shape => "shape",
        ObjectKind::Base => "base",
    };
    let c = &o.common;
    json!({"kind":kind,"common":{"id":c.id,"name":c.name,"dependencies":c.dependencies,"parent":c.parent,"origin":setting_json(&c.origin),"scale":setting_json(&c.scale),"angles":setting_json(&c.angles),"visible":setting_json(&c.visible)},"sound":o.sound().map(|s|json!({"sounds":s.sounds,"playbackmode":s.playbackmode}))})
}
#[test]
fn production_scene_composition_matches_cpp_settings_and_object_metadata() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_scene/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_scene/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    for (case, expected) in cases.iter().zip(expected) {
        if let Some(source) = case["source"].as_str() {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(source);
            let original: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(original, case["input"], "source drift: {source}");
        }
        let actual = match parse(case["input"].clone()) {
            Ok(s) => {
                json!({"settings":normalized(s.settings),"objects":s.objects.iter().map(object_json).collect::<Vec<_>>()})
            }
            Err(_) => json!("rejected"),
        };
        assert_eq!(actual, expected, "{}", case["name"]);
    }
}
#[test]
fn strict_object_and_settings_boundaries_have_explicit_native_differences() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_scene/differences.json")).unwrap();
    for case in cases {
        assert_eq!(case["rust"], "rejected");
        assert!(parse(case["input"].clone()).is_err(), "{}", case["name"]);
    }
}
