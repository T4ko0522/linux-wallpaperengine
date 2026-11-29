use std::sync::atomic::AtomicBool;
use wallpaperengine_scene::input::{InputLimits, ProjectKind, RawProject, ReadBudget};
fn limits() -> InputLimits {
    InputLimits {
        max_entries: 1000,
        max_string_bytes: 4096,
        max_table_bytes: 65536,
        max_index_bytes: 262144,
        max_asset_bytes: 65536,
    }
}
#[test]
fn project_metadata_is_gl_free_and_case_insensitive() {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(65536, &cancel);
    let raw=RawProject::parse(br#"{"type":"ScEnE","title":"Clock","file":"scene.json","general":{"supportsaudioprocessing":true}}"#, limits(), &mut budget).unwrap();
    let project = raw.validate().unwrap();
    assert_eq!(project.kind, ProjectKind::Scene);
    assert_eq!(project.title, "Clock");
    assert_eq!(project.file, "scene.json");
    assert!(project.supports_audio_processing);
}
fn raw(s: &[u8]) -> Result<RawProject, wallpaperengine_scene::input::ParseError> {
    let cancel = AtomicBool::new(false);
    RawProject::parse(s, limits(), &mut ReadBudget::new(65536, &cancel))
}

#[test]
fn malformed_project_keeps_its_syntax_location() {
    let error = raw(b"{\n  \"file\": }").unwrap_err();
    assert!(error.offset > 0);
    assert!(error.to_string().contains("line 2 column 11"), "{error}");
}
#[test]
fn video_web_defaults_and_raw_script_are_preserved() {
    for (name, kind) in [("VIDEO", ProjectKind::Video), ("web", ProjectKind::Web)] {
        let source = format!(
            r#"{{"type":"{name}","title":"x","file":"x","script":"throw new Error('not executed');","general":null}}"#
        );
        let raw = raw(source.as_bytes()).unwrap();
        assert_eq!(raw.as_json()["script"], "throw new Error('not executed');");
        let p = raw.validate().unwrap();
        assert_eq!(p.kind, kind);
        assert!(!p.supports_audio_processing);
        assert!(p.properties.is_empty());
        assert!(p.workshop_id.is_none());
    }
}

#[test]
fn a_legacy_json_entry_is_recognized_as_a_scene() {
    let project = raw(br#"{"title":"Legacy scene","file":"legacy.JSON"}"#)
        .unwrap()
        .validate()
        .unwrap();
    assert_eq!(project.kind, ProjectKind::Scene);
}

#[test]
fn application_wallpaper_has_an_explicit_unsupported_diagnostic() {
    for source in [
        br#"{"title":"Legacy app","file":"wallpaper.EXE"}"#.as_slice(),
        br#"{"type":"application","title":"App","file":"wallpaper.exe"}"#,
    ] {
        let error = raw(source).unwrap().validate().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("application wallpapers are unsupported"),
            "{error}"
        );
    }
}
#[test]
fn required_fields_and_shapes_are_validated() {
    for s in [
        r#"{}"#,
        r#"{"type":"scene","title":"x"}"#,
        r#"{"type":"exe","title":"x","file":"x"}"#,
        r#"{"type":null,"title":"x","file":"legacy.json"}"#,
        r#"{"type":"scene","title":4,"file":"x"}"#,
        r#"{"type":"scene","title":"x","file":"x","general":[]}"#,
        r#"{"type":"scene","title":"x","file":"x","general":{"properties":[]}}"#,
    ] {
        assert!(raw(s.as_bytes()).unwrap().validate().is_err(), "{s}");
    }
}
#[test]
fn malformed_json_and_unrepresentable_numbers_are_rejected() {
    for s in [
        b"\xff".as_slice(),
        b"{",
        b"{}true",
        b"{\"x\":1e999}",
        b"{\"x\":18446744073709551616}",
        b"{\"x\":-9223372036854775809}",
    ] {
        assert!(raw(s).is_err(), "{s:?}");
    }
    let deep = format!("{}0{}", "[".repeat(65), "]".repeat(65));
    assert!(raw(deep.as_bytes()).is_err());
    let source = br#"{"type":"scene","title":"x","file":"x"}"#;
    for len in 0..source.len() {
        assert!(raw(&source[..len]).is_err());
    }
}
#[test]
fn budgets_limits_and_cancellation_fail_before_validation() {
    use wallpaperengine_scene::input::ErrorKind;
    let c = AtomicBool::new(false);
    let source = br#"{"type":"scene","title":"x","file":"x"}"#;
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
            max_string_bytes: 3,
            ..limits()
        },
        InputLimits {
            max_index_bytes: 10,
            ..limits()
        },
    ] {
        assert_eq!(
            RawProject::parse(source, l, &mut ReadBudget::new(65536, &c))
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
    }
    let mut b = ReadBudget::new(source.len() as u64, &c);
    RawProject::parse(source, limits(), &mut b).unwrap();
    assert_eq!(b.remaining(), 0);
    assert_eq!(
        RawProject::parse(source, limits(), &mut b)
            .unwrap_err()
            .kind,
        ErrorKind::LimitExceeded
    );
    let c = AtomicBool::new(true);
    assert_eq!(
        RawProject::parse(source, limits(), &mut ReadBudget::new(65536, &c))
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}
#[test]
fn properties_are_validated_and_unknown_groups_ignored() {
    let p=raw(br#"{"type":"scene","title":"x","file":"x","workshopid":9007199254740993,"general":{"properties":{"group":{"type":"group"},"format":{"type":"textinput","value":"{day}, {month} {date}"}}}}"#).unwrap().validate().unwrap();
    assert_eq!(p.workshop_id.as_deref(), Some("9007199254740993"));
    assert_eq!(p.properties.len(), 1);
    assert_eq!(p.properties[0].name, "format");
}
#[test]
fn properties_accept_typed_legacy_text_defaults() {
    use wallpaperengine_scene::input::PropertyKind;

    let project = raw(
        br#"{"type":"web","title":"x","file":"index.html","general":{"properties":{
          "rings":{"type":"bool","value":"true"},
          "bounce":{"type":"bool","value":"false"},
          "height":{"type":"slider","value":"150","min":0,"max":650}
        }}}"#,
    )
    .unwrap()
    .validate()
    .unwrap();
    let property = |name| {
        &project
            .properties
            .iter()
            .find(|p| p.name == name)
            .unwrap()
            .kind
    };
    assert_eq!(*property("rings"), PropertyKind::Boolean(true));
    assert_eq!(*property("bounce"), PropertyKind::Boolean(false));
    assert!(
        matches!(property("height"), PropertyKind::Slider { value, min, max, .. }
        if (*value, *min, *max) == (150.0, 0.0, 650.0))
    );
}

#[test]
fn property_text_defaults_reject_invalid_and_nonfinite_values() {
    for (kind, value) in [
        ("bool", "maybe"),
        ("slider", "150px"),
        ("slider", "NaN"),
        ("slider", "1e100"),
    ] {
        let source = serde_json::json!({
            "type":"web", "title":"x", "file":"index.html",
            "general":{"properties":{"p":{"type":kind,"value":value}}}
        });
        assert!(
            raw(source.to_string().as_bytes())
                .unwrap()
                .validate()
                .is_err(),
            "{source}"
        );
    }
}
#[test]
fn shared_metadata_fixture_matches_cpp_oracle() {
    let input: Vec<Box<serde_json::value::RawValue>> =
        serde_json::from_str(include_str!("fixtures/input_project/projects.json")).unwrap();
    let expected: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/input_project/projects-expected.json"
    ))
    .unwrap();
    let result:Vec<_>=input.into_iter().map(|v| {
  match raw(v.get().as_bytes()).unwrap().validate() {
   Err(_)=>serde_json::json!("rejected"),
   Ok(p)=>serde_json::json!({"type":match p.kind {ProjectKind::Scene=>"scene",ProjectKind::Web=>"web",ProjectKind::Video=>"video"},"title":p.title,"file":p.file,"workshopid":p.workshop_id,"audio":p.supports_audio_processing,"properties":p.properties.len()}),
  }
 }).collect();
    assert_eq!(serde_json::json!(result), expected);
}
#[test]
fn encoded_strings_and_index_boundaries_are_checked() {
    let c = AtomicBool::new(false);
    let source = br#""\u0061""#;
    let l = InputLimits {
        max_string_bytes: 6,
        max_entries: 1,
        max_index_bytes: source.len() as u64 + 128,
        ..limits()
    };
    assert_eq!(
        RawProject::parse(source, l, &mut ReadBudget::new(100, &c))
            .unwrap()
            .as_json(),
        "a"
    );
    for l in [
        InputLimits {
            max_string_bytes: 5,
            ..l
        },
        InputLimits {
            max_entries: 0,
            ..l
        },
        InputLimits {
            max_index_bytes: l.max_index_bytes - 1,
            ..l
        },
    ] {
        assert!(RawProject::parse(source, l, &mut ReadBudget::new(100, &c)).is_err());
    }
}
