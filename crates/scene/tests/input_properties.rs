use std::sync::atomic::AtomicBool;
use wallpaperengine_scene::input::{
    ComboValue, InputLimits, PropertyDefinition, PropertyKind, RawProperty, ReadBudget,
};
fn parse(s: &str) -> Option<PropertyDefinition> {
    let c = AtomicBool::new(false);
    let mut b = ReadBudget::new(65536, &c);
    let limits = InputLimits {
        max_entries: 1000,
        max_string_bytes: 4096,
        max_table_bytes: 65536,
        max_asset_bytes: 65536,
        max_index_bytes: 262144,
    };
    RawProperty::parse(s.as_bytes(), limits, &mut b)
        .unwrap()
        .validate("p".into())
        .unwrap()
}
#[test]
fn defaults_and_string_types_follow_cpp() {
    assert_eq!(
        parse(r#"{"type":"bool"}"#).unwrap().kind,
        PropertyKind::Boolean(false)
    );
    assert_eq!(
        parse(r#"{"type":"directory"}"#).unwrap().kind,
        PropertyKind::Directory("".into())
    );
    assert_eq!(
        parse(r#"{"type":"file","value":null}"#).unwrap().kind,
        PropertyKind::File("".into())
    );
    assert_eq!(
        parse(r#"{"type":"textinput"}"#).unwrap().kind,
        PropertyKind::TextInput("".into())
    );
    assert_eq!(
        parse(r#"{"type":"textinput","value":"{day}, {month} {date}"}"#)
            .unwrap()
            .kind,
        PropertyKind::TextInput("{day}, {month} {date}".into())
    );
    assert_eq!(
        parse(r#"{"type":"usershortcut","value":42}"#).unwrap().kind,
        PropertyKind::UserShortcut("42".into())
    );
    assert_eq!(
        parse(r#"{"type":"text","text":"caption"}"#).unwrap().text,
        "caption"
    );
    assert_eq!(
        parse(r#"{"type":"scenetexture","value":"a b"}"#)
            .unwrap()
            .kind,
        PropertyKind::SceneTexture("a b".into())
    );
    assert_eq!(
        parse(r#"{"type":"slider","value":0.25}"#).unwrap().kind,
        PropertyKind::Slider {
            value: 0.25,
            min: 0.,
            max: 0.,
            step: 0.
        }
    );
    for s in ["{}", r#"{"type":"group"}"#, r#"{"type":"future"}"#] {
        assert!(parse(s).is_none());
    }
}
#[test]
fn combo_preserves_large_integers_negative_zero_and_string_identity() {
    for (value, options, label) in [
        (
            "2",
            r#"[{"value":"2","label":"String"},{"value":2,"label":"Number"}]"#,
            "Number",
        ),
        (
            "-0.0",
            r#"[{"value":"0","label":"String"},{"value":0,"label":"Number"}]"#,
            "Number",
        ),
        (
            "9007199254740993",
            r#"[{"value":9007199254740992.0,"label":"Rounded"},{"value":9007199254740993,"label":"Exact"}]"#,
            "Exact",
        ),
        (
            r#""{day}, {month} {date}""#,
            r#"[{"value":"{day}, {month} {date}","label":"Date"}]"#,
            "Date",
        ),
    ] {
        let property = parse(&format!(
            r#"{{"type":"combo","value":{value},"options":{options}}}"#
        ))
        .unwrap();
        let PropertyKind::Combo {
            options,
            initial,
            selected,
        } = property.kind
        else {
            panic!()
        };
        assert_eq!(options[selected.unwrap()].label, label);
        if label == "Exact" {
            assert_eq!(initial, ComboValue::Unsigned(9007199254740993));
        }
        if value == "-0.0" {
            let ComboValue::Float(f) = initial else {
                panic!()
            };
            assert!(f.is_sign_negative());
        }
    }
}
#[test]
fn combo_stable_sort_and_fallback_match_cpp() {
    let p=parse(r#"{"type":"combo","value":2,"options":[null,{"value":"2","label":"first"},{"value":"2","label":"second"},{"value":"10","label":"ten"}]}"#).unwrap();
    let PropertyKind::Combo {
        options, selected, ..
    } = p.kind
    else {
        panic!()
    };
    assert_eq!(options[0].label, "ten");
    assert_eq!(options[selected.unwrap()].label, "first");
    let p = parse(r#"{"type":"combo","value":3,"options":[]}"#).unwrap();
    assert!(matches!(p.kind, PropertyKind::Combo { selected: None, .. }));
}
#[test]
fn color_matches_cpp_hex_and_float_integer_rules() {
    for (s, expected) in [
        ("#f008", [1., 0., 0., 136. / 255.]),
        (
            "#12ab3480",
            [18. / 255., 171. / 255., 52. / 255., 128. / 255.],
        ),
        ("255, 0, 0", [1., 0., 0., 1.]),
        ("1.0 0.5 0.0", [1., 0.5, 0., 1.]),
        ("#fff", [1.; 4]),
    ] {
        let p = parse(&format!(r#"{{"type":"color","value":"{s}"}}"#)).unwrap();
        assert_eq!(p.kind, PropertyKind::Color(expected));
    }
}
#[test]
fn color_properties_preserve_normalized_integer_components() {
    let property = parse(r#"{"type":"color","value":"1 1 1"}"#).unwrap();
    assert_eq!(property.kind, PropertyKind::Color([1.; 4]));
    assert_eq!(
        property.kind.with_raw_override("1 0 1 0").unwrap(),
        Some(PropertyKind::Color([1., 0., 1., 0.]))
    );
    assert_eq!(
        property.kind.with_raw_override("255 128 0").unwrap(),
        Some(PropertyKind::Color([1., 128. / 255., 0., 1.]))
    );
}

#[test]
fn malformed_known_properties_fail_validation() {
    for s in [
        r#"{"type":"bool","value":1}"#,
        r#"{"type":"slider"}"#,
        r#"{"type":"slider","value":1e100}"#,
        r##"{"type":"color","value":"#01ffzz"}"##,
        r#"{"type":"color","value":"nan 0.0 1.0"}"#,
        r#"{"type":"combo","value":true,"options":[]}"#,
        r#"{"type":"combo","value":1,"options":[{"value":1}]}"#,
        r#"{"type":"scenetexture"}"#,
    ] {
        let c = AtomicBool::new(false);
        let mut b = ReadBudget::new(65536, &c);
        let l = InputLimits {
            max_entries: 1000,
            max_string_bytes: 4096,
            max_table_bytes: 65536,
            max_asset_bytes: 65536,
            max_index_bytes: 262144,
        };
        assert!(
            RawProperty::parse(s.as_bytes(), l, &mut b)
                .unwrap()
                .validate("p".into())
                .is_err(),
            "{s}"
        );
    }
}
#[test]
fn shared_fixture_matches_current_cpp_oracle() {
    let input: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
        serde_json::from_str(include_str!("fixtures/input_project/properties.json")).unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/input_project/expected.json")).unwrap();
    let mut result = serde_json::Map::new();
    for (name, raw) in &input {
        if name == "badcolor" {
            continue;
        }
        let Some(p) = parse(raw.get()) else {
            result.insert(name.clone(), serde_json::json!("ignored"));
            continue;
        };
        let value = match p.kind {
            PropertyKind::Boolean(b) => serde_json::json!(b),
            PropertyKind::TextInput(s)
            | PropertyKind::UserShortcut(s)
            | PropertyKind::Directory(s) => serde_json::json!(s),
            PropertyKind::Slider { value, .. } => serde_json::json!(value),
            PropertyKind::Color(c) => serde_json::json!(c),
            PropertyKind::Combo {
                options,
                selected,
                initial,
            } => {
                let o = &options[selected.unwrap()];
                let mut value = serde_json::json!({"key":o.key,"label":o.label});
                if name == "roundtrip" {
                    let ComboValue::Float(initial) = initial else {
                        panic!("float fixture")
                    };
                    value["initial_bits"] = serde_json::json!(initial.to_bits());
                }
                value
            }
            _ => panic!("unexpected fixture kind"),
        };
        result.insert(name.clone(), value);
    }
    result.insert("badcolor".into(), serde_json::json!("rejected"));
    assert_eq!(serde_json::Value::Object(result), expected);
}
#[test]
fn combo_float_decoding_matches_cpp_bits() {
    let input: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
        serde_json::from_str(include_str!("fixtures/input_project/properties.json")).unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/input_project/expected.json")).unwrap();
    let PropertyKind::Combo {
        initial,
        options,
        selected,
    } = parse(input["roundtrip"].get()).unwrap().kind
    else {
        panic!("combo")
    };
    let ComboValue::Float(value) = initial else {
        panic!("float")
    };
    assert_eq!(
        value.to_bits(),
        expected["roundtrip"]["initial_bits"].as_u64().unwrap()
    );
    let option = &options[selected.unwrap()];
    assert_eq!(option.key, expected["roundtrip"]["key"]);
    assert_eq!(option.label, expected["roundtrip"]["label"]);
}
#[test]
fn text_input_json_dump_matches_cpp() {
    let input: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
        serde_json::from_str(include_str!("fixtures/input_project/properties.json")).unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/input_project/expected.json")).unwrap();
    for (name, raw) in input.iter().filter(|(name, _)| name.starts_with("text_")) {
        let value = match parse(raw.get()).unwrap().kind {
            PropertyKind::TextInput(s) | PropertyKind::UserShortcut(s) => s,
            _ => panic!("text input"),
        };
        assert_eq!(value, expected[name], "{name}");
    }
}
#[test]
fn unrecognized_property_shapes_are_ignored() {
    for raw in ["17", "[]", "null", r#"{"type":123}"#] {
        assert!(parse(raw).is_none(), "{raw}");
    }
}

#[test]
fn combo_override_keeps_the_authored_default_and_exact_option_values() {
    let property = parse(
        r#"{"type":"combo","value":9007199254740993,"options":[
            {"value":"2","label":"String"},
            {"value":2,"label":"Number"},
            {"value":9007199254740993,"label":"Default"},
            {"value":18446744073709551615,"label":"Largest"},
            {"value":-9223372036854775808,"label":"Smallest"}]}"#,
    )
    .unwrap();
    let authored = ComboValue::Unsigned(9007199254740993);
    for (raw, expected) in [
        ("18446744073709551615", ComboValue::Unsigned(u64::MAX)),
        ("-9223372036854775808", ComboValue::Signed(i64::MIN)),
        ("2", ComboValue::String("2".into())),
    ] {
        let Some(PropertyKind::Combo {
            options,
            initial,
            selected: Some(selected),
        }) = property.kind.with_raw_override(raw).unwrap()
        else {
            panic!("override must select an option");
        };
        assert_eq!(initial, authored);
        assert_eq!(options[selected].value, expected);
    }

    assert!(property.kind.with_raw_override("3").unwrap().is_none());
    let PropertyKind::Combo {
        options,
        initial,
        selected: Some(selected),
    } = property.kind
    else {
        panic!("authored default must remain selected");
    };
    assert_eq!(initial, authored);
    assert_eq!(options[selected].value, authored);
}

#[test]
fn slider_override_accepts_legacy_float_prefixes_and_rejects_out_of_range() {
    let property = parse(r#"{"type":"slider","value":0.125,"min":0,"max":1,"step":0.01}"#).unwrap();
    for (raw, expected) in [("  -3.5e-1 units", -0.35), ("2e", 2.0), ("-0x1.8p+1", -3.0)] {
        assert_eq!(
            property.kind.with_raw_override(raw).unwrap(),
            Some(PropertyKind::Slider {
                value: expected,
                min: 0.,
                max: 1.,
                step: 0.01,
            }),
            "{raw}"
        );
    }
    for raw in ["", "units", "1e100", "1e-40", "nan", "inf"] {
        assert!(property.kind.with_raw_override(raw).is_err(), "{raw}");
    }
    assert!(matches!(
        property.kind,
        PropertyKind::Slider { value: 0.125, .. }
    ));
}

#[test]
fn boolean_and_color_overrides_follow_the_definition() {
    let flag = parse(r#"{"type":"bool","value":true}"#).unwrap();
    for (raw, expected) in [("true", true), ("1", true), ("TRUE", false), (" 1", false)] {
        assert_eq!(
            flag.kind.with_raw_override(raw).unwrap(),
            Some(PropertyKind::Boolean(expected)),
            "{raw}"
        );
    }

    let color = parse(r##"{"type":"color","value":"#fff"}"##).unwrap();
    assert_eq!(
        color.kind.with_raw_override("#12ab3480").unwrap(),
        Some(PropertyKind::Color([
            18. / 255.,
            171. / 255.,
            52. / 255.,
            128. / 255.
        ]))
    );
    assert!(color.kind.with_raw_override("not a color").is_err());
}

#[test]
fn string_overrides_keep_the_exact_input_and_text_captions() {
    for (kind, raw, expected) in [
        (
            "textinput",
            "1 2 3",
            PropertyKind::TextInput("1 2 3".into()),
        ),
        (
            "usershortcut",
            "{day}, {month} {date}",
            PropertyKind::UserShortcut("{day}, {month} {date}".into()),
        ),
        (
            "directory",
            "/override",
            PropertyKind::Directory("/override".into()),
        ),
        ("file", "", PropertyKind::File("".into())),
        (
            "scenetexture",
            "a b",
            PropertyKind::SceneTexture("a b".into()),
        ),
    ] {
        let property = parse(&format!(r#"{{"type":"{kind}","value":"start"}}"#)).unwrap();
        assert_eq!(
            property.kind.with_raw_override(raw).unwrap(),
            Some(expected),
            "{kind}"
        );
    }
    let caption = parse(r#"{"type":"text","text":"Caption"}"#).unwrap();
    assert!(caption.kind.with_raw_override("1 2 3").unwrap().is_none());
    assert_eq!(caption.text, "Caption");
}
