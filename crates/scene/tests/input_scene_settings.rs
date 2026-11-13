use std::sync::atomic::AtomicBool;
use wallpaperengine_scene::input::{InputLimits, RawSceneSettings, ReadBudget, SettingValue};
fn limits() -> InputLimits {
    InputLimits {
        max_entries: 10000,
        max_string_bytes: 16384,
        max_table_bytes: 262144,
        max_index_bytes: 2097152,
        max_asset_bytes: 262144,
    }
}
fn raw(v: &serde_json::Value) -> RawSceneSettings {
    RawSceneSettings::parse(
        &serde_json::to_vec(v).unwrap(),
        limits(),
        &mut ReadBudget::new(262144, &AtomicBool::new(false)),
    )
    .unwrap()
}
fn scene() -> serde_json::Value {
    serde_json::json!({"camera":{"center":0,"eye":"0 0 1","up":"0 1 0"},"general":{},"objects":[]})
}
#[test]
fn required_camera_and_scene_defaults() {
    let s = raw(&scene()).validate(&budget()).unwrap();
    assert_eq!(s.camera.center, glam::Vec3::ZERO);
    assert!(s.projection.is_auto);
    assert_eq!((s.projection.width, s.projection.height), (0, 0));
    assert_eq!(s.camera.fov.value, SettingValue::Float(50.0));
    assert_eq!(
        s.general.clearcolor.value,
        SettingValue::Vec3(glam::Vec3::ONE)
    );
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
#[test]
fn current_cpp_scene_and_dynamic_parsers_match_fixture_corpus() {
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/input_scene_settings/scenes.json")).unwrap();
    let expected: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/input_scene_settings/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    for (i, (case, expected)) in cases.iter().zip(expected).enumerate() {
        let actual = raw(case)
            .validate(&budget())
            .map(normalized)
            .unwrap_or(serde_json::json!("rejected"));
        assert_eq!(actual, expected, "case {i}");
    }
}
#[test]
fn references_original_values_and_inactive_script_properties_survive_without_binding() {
    let mut v = scene();
    v["general"]["bloom"] = serde_json::json!({"value":null,"user":{"name":"missing","condition":"enabled"},"script":"return value","scriptproperties":{"nested":{"value":"HH:mm","user":"format"}},"unknown":42});
    v["extension"] = serde_json::json!({"keep":[1,2]});
    let raw = raw(&v);
    assert_eq!(raw.as_json(), &v);
    let s = raw.validate(&budget()).unwrap().general.bloom;
    assert_eq!(s.value, SettingValue::Null);
    assert_eq!(s.original_value, Some(serde_json::Value::Null));
    let reference = s.reference.unwrap();
    assert_eq!(reference.name, "missing");
    assert_eq!(reference.condition.as_deref(), Some("enabled"));
    let nested = &s.script_properties["nested"];
    assert_eq!(nested.value, SettingValue::String("HH:mm".into()));
    assert_eq!(nested.reference.as_ref().unwrap().name, "format");
    assert_eq!(s.script_properties_raw, None);
    v["general"]["bloom"] =
        serde_json::json!({"value":true,"scriptproperties":{"inactive":{"noValue":1}}});
    let s = crate::raw(&v).validate(&budget()).unwrap().general.bloom;
    assert!(s.script_properties.is_empty());
    assert_eq!(
        s.script_properties_raw,
        Some(v["general"]["bloom"]["scriptproperties"].clone())
    );
}
#[test]
fn required_fields_and_strict_vector_shapes_are_rejected() {
    for key in ["camera", "general", "objects"] {
        let mut v = scene();
        v.as_object_mut().unwrap().remove(key);
        assert!(raw(&v).validate(&budget()).is_err(), "{key}");
    }
    for key in ["center", "eye", "up"] {
        for invalid in [
            serde_json::json!(null),
            serde_json::json!(true),
            serde_json::json!([1, 2, 3]),
            serde_json::json!("1 2"),
            serde_json::json!("1 2 3 4"),
            serde_json::json!("1junk 2 3"),
            serde_json::json!("1  2"),
            serde_json::json!("nan 0 0"),
            serde_json::json!("1e99 0 0"),
        ] {
            let mut v = scene();
            v["camera"][key] = invalid;
            assert!(raw(&v).validate(&budget()).is_err(), "{key}: {v}");
        }
    }
}
#[test]
fn missing_values_bad_references_and_nonfinite_settings_are_rejected() {
    for invalid in [
        serde_json::json!({}),
        serde_json::json!({"value":true,"user":42}),
        serde_json::json!({"value":true,"user":{"name":"a"}}),
        serde_json::json!({"value":[],"script":""}),
        serde_json::json!({"value":true,"script":false}),
        serde_json::json!(2147483648u64),
        serde_json::json!(1e99),
        serde_json::json!("NaN"),
        serde_json::json!("inf"),
        serde_json::json!("1 2 3 4 5"),
    ] {
        let mut v = scene();
        v["general"]["bloom"] = invalid;
        assert!(raw(&v).validate(&budget()).is_err(), "{v}");
    }
}
#[test]
fn projection_defaults_and_numeric_conversion_bounds() {
    for (input, expected) in [
        (serde_json::json!({"auto":true,"width":null}), (0, 0, true)),
        (
            serde_json::json!({"width":-1.9,"height":true}),
            (-1, 1, false),
        ),
    ] {
        let mut v = scene();
        v["general"]["orthogonalprojection"] = input;
        let p = raw(&v).validate(&budget()).unwrap().projection;
        assert_eq!((p.width, p.height, p.is_auto), expected);
    }
    for input in [
        serde_json::json!({}),
        serde_json::json!({"width":null,"height":1}),
        serde_json::json!({"width":2147483648u64,"height":1}),
        serde_json::json!({"width":1,"height":1,"auto":1}),
    ] {
        let mut v = scene();
        v["general"]["orthogonalprojection"] = input;
        assert!(raw(&v).validate(&budget()).is_err());
    }
}
#[test]
fn bounded_json_cancel_depth_strings_tokens_and_payload() {
    use wallpaperengine_scene::input::ErrorKind;
    let bytes = serde_json::to_vec(&scene()).unwrap();
    let cancel = AtomicBool::new(true);
    assert_eq!(
        RawSceneSettings::parse(&bytes, limits(), &mut ReadBudget::new(262144, &cancel))
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    let cancel = AtomicBool::new(false);
    assert!(RawSceneSettings::parse(&bytes, limits(), &mut ReadBudget::new(1, &cancel)).is_err());
    for l in [
        InputLimits {
            max_asset_bytes: 1,
            ..limits()
        },
        InputLimits {
            max_table_bytes: 1,
            ..limits()
        },
        InputLimits {
            max_entries: 1,
            ..limits()
        },
        InputLimits {
            max_index_bytes: 1,
            ..limits()
        },
        InputLimits {
            max_string_bytes: 1,
            ..limits()
        },
    ] {
        assert_eq!(
            RawSceneSettings::parse(&bytes, l, &mut ReadBudget::new(262144, &cancel))
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
    }
    let deep = format!("{}0{}", "[".repeat(65), "]".repeat(65));
    assert_eq!(
        RawSceneSettings::parse(
            deep.as_bytes(),
            limits(),
            &mut ReadBudget::new(262144, &cancel)
        )
        .unwrap_err()
        .kind,
        ErrorKind::LimitExceeded
    );
}
#[test]
fn scalar_numeric_strings_preserve_stof_underflow_text_but_reject_nonfinite() {
    for (input, expected) in [
        ("0x1p-2", SettingValue::Float(0.25)),
        ("1e-99", SettingValue::String("1e-99".into())),
        ("\t2", SettingValue::Float(2.0)),
        ("2\t", SettingValue::String("2\t".into())),
        ("12junk", SettingValue::String("12junk".into())),
    ] {
        let mut v = scene();
        v["general"]["bloom"] = serde_json::json!(input);
        assert_eq!(
            raw(&v).validate(&budget()).unwrap().general.bloom.value,
            expected,
            "{input}"
        );
    }
    for input in ["\tNaN", "-INFINITY", "0x1p9999", "nan(payload)"] {
        let mut v = scene();
        v["general"]["bloom"] = serde_json::json!(input);
        assert!(raw(&v).validate(&budget()).is_err(), "{input}");
    }
    let mut v = scene();
    v["camera"]["center"] = serde_json::json!("0x1p-2 -0x1p1 1e-99");
    assert_eq!(
        raw(&v).validate(&budget()).unwrap().camera.center,
        glam::Vec3::new(0.25, -2.0, 0.0)
    );
}
#[test]
fn date_formats_with_spaces_survive_as_script_property_text() {
    let mut v = scene();
    v["general"]["bloom"] = serde_json::json!({"value":true,"script":"return true","scriptproperties":{"format":"{day}, {month} {date}"}});
    let s = raw(&v).validate(&budget()).unwrap().general.bloom;
    assert_eq!(
        s.script_properties["format"].value,
        SettingValue::String("{day}, {month} {date}".into())
    );
}

fn budget() -> ReadBudget<'static> {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    ReadBudget::new(262144, &CANCEL)
}
#[test]
fn validation_observes_cancellation_after_raw_parse() {
    let v = raw(&scene());
    let cancelled = AtomicBool::new(true);
    assert_eq!(
        v.validate(&ReadBudget::new(262144, &cancelled))
            .unwrap_err()
            .kind,
        wallpaperengine_scene::input::ErrorKind::Cancelled
    );
}
#[test]
fn general_requires_object_but_objects_are_not_validated_by_settings_boundary() {
    for value in [
        serde_json::json!(null),
        serde_json::json!([]),
        serde_json::json!(1),
    ] {
        let mut v = scene();
        v["general"] = value;
        assert!(raw(&v).validate(&budget()).is_err());
    }
    let mut v = scene();
    v["objects"] = serde_json::Value::Null;
    assert!(raw(&v).validate(&budget()).is_ok());
}
#[test]
fn nested_active_properties_keep_each_payload_once_without_raw_ancestor_copies() {
    let mut setting = serde_json::json!({"value":"leaf","extension":"x".repeat(12000)});
    for _ in 0..25 {
        setting = serde_json::json!({"value":0,"script":"return value","scriptproperties":{"child":setting}});
    }
    let mut v = scene();
    v["general"]["bloom"] = setting;
    let s = raw(&v).validate(&budget()).unwrap();
    let mut node = &s.general.bloom;
    for _ in 0..25 {
        assert!(node.script_properties_raw.is_none());
        assert_eq!(node.original_value, Some(serde_json::json!(0)));
        node = &node.script_properties["child"];
    }
    assert_eq!(node.value, SettingValue::String("leaf".into()));
    assert!(node.script_properties.is_empty());
}
#[test]
fn text_containing_nonfinite_tokens_does_not_depend_on_token_order() {
    for text in ["NaN date", "date NaN", "0x1p9999 hours", "hours 0x1p9999"] {
        let mut v = scene();
        v["general"]["bloom"] = serde_json::json!(text);
        assert_eq!(
            raw(&v).validate(&budget()).unwrap().general.bloom.value,
            SettingValue::String(text.into())
        );
    }
    for text in ["NaN 1", "1 NaN", "0x1p9999 2", "2 0x1p9999"] {
        let mut v = scene();
        v["general"]["bloom"] = serde_json::json!(text);
        assert!(raw(&v).validate(&budget()).is_err());
    }
}
