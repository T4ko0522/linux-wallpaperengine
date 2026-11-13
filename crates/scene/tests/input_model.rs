use std::sync::atomic::AtomicBool;
use wallpaperengine_scene::input::{InputLimits, RawModel, ReadBudget};
fn limits() -> InputLimits {
    InputLimits {
        max_entries: 1000,
        max_string_bytes: 4096,
        max_table_bytes: 65536,
        max_index_bytes: 262144,
        max_asset_bytes: 65536,
    }
}
fn raw(s: &[u8]) -> Result<RawModel, wallpaperengine_scene::input::ParseError> {
    RawModel::parse(
        s,
        limits(),
        &mut ReadBudget::new(65536, &AtomicBool::new(false)),
    )
}
#[test]
fn material_path_and_defaults_are_metadata_without_asset_loading() {
    let m = raw(br#"{"material":"missing/material.json"}"#)
        .unwrap()
        .validate()
        .unwrap();
    assert_eq!(m.material, "missing/material.json");
    assert!(!m.solidlayer && !m.fullscreen && !m.passthrough && !m.autosize && !m.nopadding);
    assert_eq!((m.width, m.height, m.puppet), (None, None, None));
    assert_eq!(m.cropoffset, glam::Vec2::ZERO);
}

fn normalized(m: wallpaperengine_scene::input::ModelMetadata) -> serde_json::Value {
    serde_json::json!({"material":m.material,"solidlayer":m.solidlayer,"fullscreen":m.fullscreen,"passthrough":m.passthrough,"autosize":m.autosize,"nopadding":m.nopadding,"width":m.width,"height":m.height,"puppet":m.puppet,"cropoffset":m.cropoffset.to_array()})
}
#[test]
fn cpp_metadata_oracle_matches_defaults_conversions_shapes_and_real_fixtures() {
    let inputs: Vec<Box<serde_json::value::RawValue>> =
        serde_json::from_str(include_str!("fixtures/input_model/models.json")).unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/input_model/expected.json")).unwrap();
    for (i, input) in inputs.iter().enumerate() {
        let result = raw(input.get().as_bytes())
            .unwrap()
            .validate()
            .map(normalized)
            .unwrap_or(serde_json::json!("rejected"));
        assert_eq!(result, expected[i], "case {i}: {}", input.get());
    }
}
#[test]
fn raw_unknown_fields_and_paths_are_preserved_without_execution() {
    let input = br#"{"material":"../outside.json","puppet":"/missing.mdl","extension":{"script":"throw new Error()","n":9007199254740993}}"#;
    let r = raw(input).unwrap();
    assert_eq!(
        r.as_json()["extension"]["n"].as_u64(),
        Some(9007199254740993)
    );
    assert_eq!(r.as_json()["extension"]["script"], "throw new Error()");
    let m = r.validate().unwrap();
    assert_eq!(m.material, "../outside.json");
    assert_eq!(m.puppet.as_deref(), Some("/missing.mdl"));
}
#[test]
fn signed_integer_limits_and_truncation_are_explicit() {
    for (number, expected) in [
        ("-0.9", 0),
        ("2147483647.9", i32::MAX),
        ("-2147483648.9", i32::MIN),
        ("true", 1),
        ("false", 0),
    ] {
        let s = format!(r#"{{"material":"x","width":{number}}}"#);
        assert_eq!(
            raw(s.as_bytes()).unwrap().validate().unwrap().width,
            Some(expected)
        );
    }
    for number in [
        "2147483648",
        "-2147483649",
        "18446744073709551615",
        "-9223372036854775808",
        "2147483648.0",
        "-2147483649.0",
        "1e100",
        "\"24\"",
        "[]",
        "{}",
    ] {
        let s = format!(r#"{{"material":"x","width":{number}}}"#);
        assert!(raw(s.as_bytes()).unwrap().validate().is_err(), "{number}");
    }
}
#[test]
fn cropoffset_rejects_nonfinite_overflow_and_partial_components() {
    for value in [
        "1e39",
        r#""0x1p+1junk 2""#,
        r#""0x1p+999 2""#,
        r#""0x1p+1 2\u0000junk""#,
        r#""NaN 1""#,
        r#""inf 2""#,
        r#""1e39 2""#,
        r#""1junk 2""#,
        r#""1 2junk""#,
        r#"" 2""#,
        r#""1 ""#,
        r#""1\t2""#,
        r#""1 2 3""#,
        "true",
        "{}",
    ] {
        let s = format!(r#"{{"material":"x","cropoffset":{value}}}"#);
        assert!(raw(s.as_bytes()).unwrap().validate().is_err(), "{value}");
    }
    let m = raw(br#"{"material":"x","cropoffset":"-0 1e-50"}"#)
        .unwrap()
        .validate()
        .unwrap();
    assert!(m.cropoffset.x.is_sign_negative());
    assert_eq!(m.cropoffset.y, 0.0);
}
#[test]
fn source_bounds_cumulative_reads_and_cancellation_are_enforced() {
    use wallpaperengine_scene::input::ErrorKind;
    let source = br#"{"material":"x"}"#;
    let cancel = AtomicBool::new(false);
    let exact = InputLimits {
        max_asset_bytes: source.len() as u64,
        max_table_bytes: source.len() as u64,
        max_entries: 3,
        max_string_bytes: 8,
        max_index_bytes: source.len() as u64 + 384,
    };
    let mut budget = ReadBudget::new(source.len() as u64, &cancel);
    RawModel::parse(source, exact, &mut budget).unwrap();
    assert_eq!(budget.remaining(), 0);
    assert_eq!(
        RawModel::parse(source, exact, &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::LimitExceeded
    );
    for l in [
        InputLimits {
            max_asset_bytes: exact.max_asset_bytes - 1,
            ..exact
        },
        InputLimits {
            max_table_bytes: exact.max_table_bytes - 1,
            ..exact
        },
        InputLimits {
            max_entries: 2,
            ..exact
        },
        InputLimits {
            max_string_bytes: 7,
            ..exact
        },
        InputLimits {
            max_index_bytes: exact.max_index_bytes - 1,
            ..exact
        },
    ] {
        assert_eq!(
            RawModel::parse(source, l, &mut ReadBudget::new(65536, &cancel))
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
    }
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        RawModel::parse(source, limits(), &mut ReadBudget::new(65536, &cancel))
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}
#[test]
fn json_depth_and_numeric_limits_apply_even_to_unknown_fields() {
    for source in [
        b"\xff".as_slice(),
        b"{}true",
        br#"{"material":"x","unknown":1e999}"#,
        br#"{"material":"x","unknown":18446744073709551616}"#,
    ] {
        assert!(raw(source).is_err());
    }
    for depth in [64, 65] {
        let s = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
        assert_eq!(raw(s.as_bytes()).is_ok(), depth == 64);
    }
    for s in [b"null".as_slice(), b"[]", b"1", b"true"] {
        assert!(raw(s).unwrap().validate().is_err());
    }
}
#[test]
fn repository_authored_size_and_puppet_model_fixtures_remain_readable() {
    let rectangle = raw(include_bytes!(
        "../../../tests/rewrite/fixtures/authored-size/models/rectangle.json"
    ))
    .unwrap()
    .validate()
    .unwrap();
    assert_eq!((rectangle.width, rectangle.height), (Some(24), Some(16)));
    assert_eq!(rectangle.material, "materials/rectangle.json");
    let card = raw(include_bytes!(
        "../../../tests/rewrite/fixtures/puppet-effects/models/card.json"
    ))
    .unwrap()
    .validate()
    .unwrap();
    assert_eq!((card.width, card.height), (Some(32), Some(32)));
    assert_eq!(card.puppet.as_deref(), Some("models/card.mdl"));
}
#[test]
fn scalar_cropoffset_preserves_floating_negative_zero() {
    let m = raw(br#"{"material":"x","cropoffset":-0.0}"#)
        .unwrap()
        .validate()
        .unwrap();
    assert!(m.cropoffset.x.is_sign_negative());
}
#[test]
#[cfg(target_arch = "x86_64")]
fn hex_overflow_is_rejected_even_when_rounding_toward_zero() {
    unsafe extern "C" {
        fn fegetround() -> std::ffi::c_int;
        fn fesetround(mode: std::ffi::c_int) -> std::ffi::c_int;
    }
    // Linux x86_64 fenv constants. fenv is thread-local; restore before asserting.
    let result = unsafe {
        let previous = fegetround();
        assert_eq!(fesetround(0xc00), 0);
        let result = raw(br#"{"material":"x","cropoffset":"0x1p+999 2"}"#)
            .unwrap()
            .validate();
        assert_eq!(fesetround(previous), 0);
        result
    };
    assert!(result.is_err());
}
