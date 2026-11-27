use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use wallpaperengine_scene::input::{
    EffectCommand, EffectMetadata, EffectPass, EffectPassRoute, ErrorKind, InputLimits, ParseError,
    RawEffect, ReadBudget,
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

fn parse(value: Value) -> Result<EffectMetadata, ParseError> {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    RawEffect::parse(&serde_json::to_vec(&value).unwrap(), limits(), &mut budget)?.validate(&budget)
}

#[test]
fn passes_key_is_required_but_non_arrays_are_empty() {
    assert!(parse(json!({})).is_err());
    for passes in [json!(null), json!({}), json!("ignored"), json!([])] {
        assert!(parse(json!({"passes":passes})).unwrap().passes.is_empty());
    }
}

#[test]
fn any_nonnull_command_requires_both_string_endpoints() {
    for pass in [
        json!({"command":"copy","source":"src"}),
        json!({"command":[],"target":"dst"}),
        json!({"command":false,"source":"src","target":null}),
        json!({"command":12,"source":false,"target":"dst"}),
    ] {
        assert!(parse(json!({"passes":[pass.clone()]})).is_err(), "{pass}");
    }
    assert!(parse(json!({"passes":[{"command":null,"source":"src"}]})).is_ok());
}

#[test]
fn every_bind_requires_an_integer_compatible_index_and_a_string_name() {
    for bind in [
        json!({"index":2147483648u64,"name":"fbo"}),
        json!({"index":-2147483649.0,"name":"fbo"}),
        json!({"name":"fbo"}),
        json!({"index":null,"name":"fbo"}),
        json!({"index":0,"name":false}),
    ] {
        assert!(
            parse(json!({"passes":[{"bind":[bind.clone()]}]})).is_err(),
            "{bind}"
        );
    }
}

#[test]
fn fbos_require_string_names_and_finite_numeric_scales() {
    for fbo in [
        json!({}),
        json!({"name":null}),
        json!({"name":"f","scale":"1"}),
        json!({"name":"f","scale":1e100}),
        json!({"name":"f","unique":1}),
        json!({"name":"f","fit":0}),
        json!({"name":"f","fit":-1}),
        json!({"name":"f","fit":1.5}),
        json!({"name":"f","fit":"512"}),
        json!({"name":"f","fit":2147483648_u64}),
        json!({"name":"f","width":256,"height":0}),
        json!({"name":"f","width":1.5,"height":256}),
        json!({"name":"f","width":256,"height":2147483648_u64}),
    ] {
        assert!(
            parse(json!({"passes":[],"fbos":[fbo.clone()]})).is_err(),
            "{fbo}"
        );
    }
}

#[test]
fn raw_keeps_command_value_and_metadata_keeps_first_bind() {
    let input = json!({
        "passes":[{
            "material":"missing/material.json",
            "command":{"plugin":"custom"},
            "source":"",
            "target":"unresolved",
            "bind":[
                {"index":true,"name":"first"},
                {"index":1.9,"name":"duplicate"},
                {"index":-3,"name":"negative"}
            ]
        }]
    });
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    let bytes = serde_json::to_vec(&input).unwrap();
    let raw = RawEffect::parse(&bytes, limits(), &mut budget).unwrap();
    assert_eq!(raw.as_json(), &input);
    let effect = raw.validate(&budget).unwrap();
    let pass = &effect.passes[0];
    assert_eq!(
        pass.material_reference.as_deref(),
        Some("missing/material.json")
    );
    assert_eq!(
        pass.binds,
        [(1, "first".into()), (-3, "negative".into())].into()
    );
    assert_eq!(
        pass.route,
        EffectPassRoute::Command {
            command: EffectCommand::Swap,
            source: String::new(),
            target: "unresolved".into(),
        }
    );
    assert!(
        parse(json!({"passes":[{"bind":[
            {"index":1,"name":"first"}, {"index":true,"name":false}
        ]}]}))
        .is_err()
    );
}

#[test]
fn effect_uses_shared_source_bounds_budget_and_cancellation() {
    let cancel = AtomicBool::new(false);
    let bytes = br#"{"passes":[{"bind":[{"index":0,"name":"fbo"}]}]}"#;
    let len = bytes.len() as u64;
    let mut budget = ReadBudget::new(len * 2 - 1, &cancel);
    let raw = RawEffect::parse(bytes, limits(), &mut budget).unwrap();
    assert_eq!(budget.remaining(), len - 1);
    assert_eq!(
        RawEffect::parse(bytes, limits(), &mut budget)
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
        RawEffect::parse(bytes, limits(), &mut budget)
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
            RawEffect::parse(bytes, limit, &mut ReadBudget::new(len, &cancel))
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
        RawEffect::parse(
            deep.as_bytes(),
            baseline,
            &mut ReadBudget::new(4096, &cancel)
        )
        .unwrap_err()
        .kind,
        ErrorKind::LimitExceeded
    );
}

fn pass_json(pass: &EffectPass) -> Value {
    let (command, source, target) = match &pass.route {
        EffectPassRoute::Render { source, target } => (None, source.as_deref(), target.as_deref()),
        EffectPassRoute::Command {
            command,
            source,
            target,
        } => {
            let command = match command {
                EffectCommand::Copy => "copy",
                EffectCommand::Swap => "swap",
            };
            (Some(command), Some(source.as_str()), Some(target.as_str()))
        }
    };
    json!({
        "material":pass.material_reference,
        "bind":pass.binds,
        "command":command,
        "source":source,
        "target":target,
    })
}

fn effect_json(effect: &EffectMetadata) -> Value {
    let fbos: Vec<Value> = effect
        .fbos
        .iter()
        .map(|fbo| {
            let mut result = json!({
                "name":fbo.name,
                "format":fbo.format,
                "scale":fbo.scale,
                "unique":fbo.unique,
            });
            if let Some(fit) = fbo.fit {
                result["fit"] = json!(fit);
            }
            if let Some([width, height]) = fbo.extent {
                result["width"] = json!(width);
                result["height"] = json!(height);
            }
            result
        })
        .collect();
    json!({
        "name":effect.name,
        "description":effect.description,
        "group":effect.group,
        "preview":effect.preview,
        "dependencies":effect.dependencies,
        "passes":effect.passes.iter().map(pass_json).collect::<Vec<_>>(),
        "fbos":fbos,
    })
}

#[test]
fn production_cpp_effect_parser_matches_corpus_with_material_load_stubbed() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_effect/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_effect/expected.json")).unwrap();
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
            let effect = result.unwrap_or_else(|error| panic!("{}: {error}", case["name"]));
            assert_eq!(effect_json(&effect), expected, "{}", case["name"]);
        }
    }
}

#[test]
fn intentional_cpp_effect_differences_have_explicit_rust_expectations() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_effect/differences.json")).unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        assert_eq!(case["rust"], "rejected", "{}", case["name"]);
        assert_eq!(
            parse(case["input"].clone()).unwrap_err().kind,
            ErrorKind::InvalidHeader,
            "{}",
            case["name"]
        );
    }
}
