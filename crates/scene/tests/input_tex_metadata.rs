use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;
use wallpaperengine_scene::input::{InputLimits, RawTexMetadata, ReadBudget};
fn limits() -> InputLimits {
    InputLimits {
        max_entries: 10000,
        max_string_bytes: 16384,
        max_table_bytes: 262144,
        max_index_bytes: 2097152,
        max_asset_bytes: 262144,
    }
}
fn parse(
    value: Value,
) -> Result<wallpaperengine_scene::input::TexMetadata, wallpaperengine_scene::input::ParseError> {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    RawTexMetadata::parse(&serde_json::to_vec(&value).unwrap(), limits(), &mut budget)?
        .validate(&budget)
}
#[test]
fn only_first_sequence_supplies_an_optional_spritesheet_patch() {
    let metadata=parse(json!({"spritesheetsequences":[{"frames":6,"width":32,"height":16,"duration":2}, {"invalid":true}]})).unwrap();
    let s = metadata.spritesheet_sequence.unwrap();
    let patch = s.for_texture_size(96, 32).unwrap().unwrap();
    assert_eq!(
        (patch.cols, patch.rows, patch.frames, patch.duration),
        (3, 2, 6, 2.0)
    );
    assert!(parse(json!({})).unwrap().spritesheet_sequence.is_none());
}
#[test]
fn rejects_grid_rounding_outside_u32_instead_of_saturating() {
    let s = parse(json!({"spritesheetsequences":[{"frames":6,"width":1,"height":1}]}))
        .unwrap()
        .spritesheet_sequence
        .unwrap();
    assert!(s.for_texture_size(u32::MAX, 32).is_err());
    let s = parse(json!({"spritesheetsequences":[{"frames":6,"width":32,"height":1e-40}]}))
        .unwrap()
        .spritesheet_sequence
        .unwrap();
    assert!(s.for_texture_size(96, u32::MAX).is_err());
}

#[test]
fn selects_an_authored_sequence_and_clamps_the_shader_neighbor_at_the_last_frame() {
    let input = br#"{"spritesheetsequences":[
        {"frames":2,"width":32,"height":32,"duration":1},
        {"frames":4,"width":16,"height":32,"duration":2}
    ]}"#;
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    let raw = RawTexMetadata::parse(input, limits(), &mut budget).unwrap();
    let selected = raw.sequence(1, &budget).unwrap().unwrap();
    let sheet = selected.for_texture_size(64, 32).unwrap().unwrap();
    assert_eq!((sheet.cols, sheet.rows, sheet.frames), (4, 1, 4));
    let sample = sheet.sample_loop(0.875, 2.0).unwrap();
    assert_eq!((sample.frame, sample.next_frame, sample.blend), (3, 3, 0.5));
    let wrapped = sheet.sample_loop(1.0, 2.0).unwrap();
    assert_eq!(
        (wrapped.frame, wrapped.next_frame, wrapped.blend),
        (0, 1, 0.0)
    );
    assert!(raw.sequence(2, &budget).unwrap().is_none());
}

#[test]
fn sampling_rejects_invalid_timing_and_grid_and_keeps_single_frame_constant() {
    let mut sheet = wallpaperengine_scene::input::TexSpritesheet {
        cols: 1,
        rows: 1,
        frames: 1,
        duration: 1.0,
    };
    let sample = sheet.sample_loop(0.8, 1.0).unwrap();
    assert_eq!((sample.frame, sample.next_frame, sample.blend), (0, 0, 0.0));
    assert!(sheet.sample_loop(-0.1, 1.0).is_none());
    assert!(sheet.sample_loop(0.1, f32::NAN).is_none());
    assert!(sheet.sample_loop(0.1, 0.0).is_none());
    sheet.frames = 2;
    assert!(sheet.sample_loop(0.1, 1.0).is_none());
    sheet.frames = 1;
    sheet.duration = 0.0;
    assert!(sheet.sample_loop(0.1, 1.0).is_none());
}

fn patch_json(
    metadata: wallpaperengine_scene::input::TexMetadata,
    width: u32,
    height: u32,
) -> Result<Value, wallpaperengine_scene::input::ParseError> {
    let patch = metadata
        .spritesheet_sequence
        .map(|s| s.for_texture_size(width, height))
        .transpose()?
        .flatten();
    Ok(patch
        .map(|p| json!({"columns":p.cols,"rows":p.rows,"frames":p.frames,"duration":p.duration}))
        .unwrap_or(Value::Null))
}
#[test]
fn production_cpp_optional_metadata_patches_match_without_loading_a_texture() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_tex_metadata/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_tex_metadata/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    for (case, expected) in cases.iter().zip(expected) {
        let width = u32::try_from(case["texture_width"].as_u64().unwrap()).unwrap();
        let height = u32::try_from(case["texture_height"].as_u64().unwrap()).unwrap();
        assert_eq!(
            patch_json(parse(case["input"].clone()).unwrap(), width, height).unwrap(),
            expected,
            "{}",
            case["name"]
        );
    }
}
#[test]
fn native_ignored_errors_and_unsafe_casts_have_explicit_rust_error_stages() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_tex_metadata/differences.json")).unwrap();
    for case in cases {
        let cancel = AtomicBool::new(false);
        let mut budget = ReadBudget::new(262144, &cancel);
        let bytes = case["raw_json"]
            .as_str()
            .map(|s| s.as_bytes().to_vec())
            .unwrap_or_else(|| serde_json::to_vec(&case["input"]).unwrap());
        let actual = match RawTexMetadata::parse(&bytes, limits(), &mut budget) {
            Err(_) => "parse",
            Ok(raw) => match raw.validate(&budget) {
                Err(_) => "validate",
                Ok(metadata) => {
                    let width = u32::try_from(case["texture_width"].as_u64().unwrap()).unwrap();
                    let height = u32::try_from(case["texture_height"].as_u64().unwrap()).unwrap();
                    assert!(
                        patch_json(metadata, width, height).is_err(),
                        "{}",
                        case["name"]
                    );
                    "project"
                }
            },
        };
        assert_eq!(actual, case["rust_stage"], "{}", case["name"]);
    }
}
#[test]
fn raw_metadata_retains_unread_sequences_and_projection_rechecks_public_values() {
    let input = json!({"spritesheetsequences":[{"frames":0,"width":-1,"height":1,"duration":-2},{"unknown":[1]}],"extension":true});
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    let raw =
        RawTexMetadata::parse(&serde_json::to_vec(&input).unwrap(), limits(), &mut budget).unwrap();
    assert_eq!(raw.as_json(), &input);
    let mut s = raw.validate(&budget).unwrap().spritesheet_sequence.unwrap();
    assert_eq!(
        (s.frames, s.width, s.height, s.duration),
        (0, -1.0, 1.0, -2.0)
    );
    assert!(s.for_texture_size(16, 16).unwrap().is_none());
    s.width = f32::NAN;
    assert!(s.for_texture_size(16, 16).is_err());
    s.width = 1.0;
    s.duration = f32::INFINITY;
    assert!(s.for_texture_size(16, 16).is_err());
}
#[test]
fn optional_metadata_still_obeys_source_bounds_cancellation_and_cumulative_budget() {
    use std::sync::atomic::Ordering;
    use wallpaperengine_scene::input::ErrorKind;
    let bytes = br#"{"spritesheetsequences":[{"frames":1}]}"#;
    let len = bytes.len() as u64;
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(len * 2 - 1, &cancel);
    let raw = RawTexMetadata::parse(bytes, limits(), &mut budget).unwrap();
    assert_eq!(budget.remaining(), len - 1);
    assert_eq!(
        RawTexMetadata::parse(bytes, limits(), &mut budget)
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
        RawTexMetadata::parse(bytes, limits(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    cancel.store(false, Ordering::Relaxed);
    for which in 0..5 {
        let mut l = limits();
        match which {
            0 => l.max_asset_bytes = 1,
            1 => l.max_table_bytes = 1,
            2 => l.max_entries = 1,
            3 => l.max_string_bytes = 1,
            _ => l.max_index_bytes = 1,
        };
        assert_eq!(
            RawTexMetadata::parse(bytes, l, &mut ReadBudget::new(len, &cancel))
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
    }
    let deep = format!("{}0{}", "[".repeat(65), "]".repeat(65));
    assert_eq!(
        RawTexMetadata::parse(
            deep.as_bytes(),
            limits(),
            &mut ReadBudget::new(4096, &cancel)
        )
        .unwrap_err()
        .kind,
        ErrorKind::LimitExceeded
    );
}
