use serde_json::{Value, json};
use wallpaperengine_protocol::*;

fn wallpaper() -> Value {
    json!({
        "source": {"kind":"playlist", "name":"夜", "catalog_path":"/steam/config.json"},
        "properties": [{"name":"speed","value":{"kind":"number","value":0.5}}],
        "raw_properties": [{"name":"color", "value":"1 0.5 0"}],
        "assets_override":"/custom/assets",
        "presentation":{"scaling":"fill", "clamp":"repeat"},
        "playback": {
            "idle_fps_limit":true, "fps":144, "web_render_scale":100, "hwdec":"nvdec-copy", "video_decode_size":"output", "volume":128, "layer":"overlay",
            "pause_on_fullscreen":false, "fullscreen_pause_only_active":true,
            "fullscreen_pause_per_output":true, "fullscreen_release_resources":true,
            "low_vram":{"enabled":true,"suspend_below_mib":1024,"suspend_after_secs":3,
                "resume_at_mib":4096,"resume_after_secs":20},
            "fullscreen_pause_ignore_app_ids":["firefox"], "audio_enabled":false,
            "automute":false, "audio_processing":false, "mouse_enabled":false,
            "parallax_enabled":false, "particles_enabled":false, "limit_scene_buffers":true, "mouse_trails_enabled":false,
            "dump_structure":true,
            "render_debug":[{"kind":"base_only"},{"kind":"no_solid_final"},{"kind":"pass_log"},
                {"kind":"object","id":-1},{"kind":"skip_object","id":2},{"kind":"skip_effect","id":3}]
        }
    })
}
fn request(w: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"version":VERSION,"message":{
        "type":"request","id":"r","scope":{"boot_id":"b","client_id":"c"},
        "operation":{"op":"select","target":{"kind":"span","outputs":["A","B"]},"wallpaper":w}
    }}))
    .unwrap()
}
#[test]
fn selection_and_saved_assignment_preserve_every_playback_option() {
    let input = wallpaper();
    let decoded = decode(&request(input.clone())).unwrap();
    assert_eq!(decode(&encode(&decoded).unwrap()[4..]).unwrap(), decoded);
    let Message::Request { operation, .. } = decoded.into_message() else {
        panic!()
    };
    let Operation::Select { target, wallpaper } = *operation else {
        panic!("unexpected operation")
    };
    let assignment = Assignment { target, wallpaper };
    let saved = serde_json::to_vec(&assignment).unwrap();
    let restored: Assignment = serde_json::from_slice(&saved).unwrap();
    assert_eq!(serde_json::to_value(&restored.wallpaper).unwrap(), input);
    assert_eq!(restored, assignment);
}

#[test]
fn omitted_options_use_cli_defaults() {
    let value: Wallpaper = serde_json::from_value(
        json!({"source":{"kind":"path","path":"/wallpaper"},"properties":[]}),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(value).unwrap(),
        json!({
            "source":{"kind":"path","path":"/wallpaper"}, "properties":[], "raw_properties":[],
            "assets_override":null, "presentation":{"scaling":"fill","clamp":"clamp"},
            "playback":{"idle_fps_limit":false,"fps":30,"web_render_scale":100,"hwdec":"auto","video_decode_size":"original","layer":"bottom", "pause_on_fullscreen":true,
                "fullscreen_pause_only_active":false,"fullscreen_pause_ignore_app_ids":[],
                "fullscreen_pause_per_output":false,"fullscreen_release_resources":false,
                "low_vram":{"enabled":false,"suspend_below_mib":2048,"suspend_after_secs":5,
                    "resume_at_mib":5120,"resume_after_secs":30},
                "audio_enabled":true,"volume":15,"automute":true,"audio_processing":true,
                "mouse_enabled":true,"parallax_enabled":true,"particles_enabled":true, "limit_scene_buffers":false,"mouse_trails_enabled":true,
                "dump_structure":false,"render_debug":[]}
        })
    );
}

#[test]
fn saved_playback_without_video_decode_size_uses_original() {
    let mut input = wallpaper();
    input["playback"]
        .as_object_mut()
        .unwrap()
        .remove("video_decode_size");
    let restored: Wallpaper = serde_json::from_value(input).unwrap();
    assert_eq!(
        restored.playback.video_decode_size,
        VideoDecodeSize::Original
    );
}

#[test]
fn invalid_options_are_rejected_on_wire_and_saved_assignment_load() {
    let cases = [
        ("/playback/fps", json!(0)),
        ("/playback/fps", json!(2147483648_u64)),
        ("/playback/fps", json!(-1)),
        ("/playback/fps", json!(1.5)),
        ("/playback/volume", json!(129)),
        ("/playback/volume", json!(-1)),
        ("/playback/hwdec", json!("bogus")),
        ("/playback/video_decode_size", json!("bogus")),
        ("/playback/layer", json!("bogus")),
        ("/playback/low_vram/suspend_below_mib", json!(0)),
        ("/playback/low_vram/resume_at_mib", json!(1024)),
        ("/playback/low_vram/resume_at_mib", json!(512)),
        ("/playback/low_vram/suspend_after_secs", json!(0)),
        ("/playback/low_vram/resume_after_secs", json!(0)),
        ("/playback/audio_enabled", json!("true")),
        (
            "/playback/render_debug",
            json!([{"kind":"object","id":2147483648_u64}]),
        ),
        (
            "/playback/render_debug",
            json!([{"kind":"base_only","id":1}]),
        ),
        (
            "/playback/fullscreen_pause_ignore_app_ids",
            json!(["a\u{0000}b"]),
        ),
        ("/presentation/scaling", json!("bogus")),
        ("/presentation/clamp", json!("bogus")),
        ("/assets_override", json!("")),
        ("/source/name", json!("")),
        ("/source/catalog_path", json!("")),
        ("/raw_properties/0/value", json!(false)),
        ("/raw_properties/0/value", json!("a\u{0000}b")),
        ("/raw_properties/0/name", json!("speed")),
        (
            "/raw_properties",
            json!([{"name":"a","value":"0"},{"name":"a","value":"1"}]),
        ),
        (
            "/properties",
            json!([{"name":"a","value":{"kind":"bool","value":true}}, {"name":"a","value":{"kind":"bool","value":false}}]),
        ),
    ];
    for (pointer, replacement) in cases {
        let mut w = wallpaper();
        *w.pointer_mut(pointer).unwrap() = replacement;
        assert!(
            decode(&request(w.clone())).is_err(),
            "accepted wire {pointer}: {w}"
        );
        assert!(
            serde_json::from_value::<Assignment>(
                json!({"target":{"kind":"independent","outputs":["A"]},"wallpaper":w})
            )
            .is_err(),
            "accepted saved {pointer}"
        );
    }
    for pointer in [
        "",
        "/source",
        "/playback",
        "/playback/low_vram",
        "/presentation",
        "/raw_properties/0",
    ] {
        let mut w = wallpaper();
        w.pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("unknown".into(), json!(true));
        assert!(
            decode(&request(w)).is_err(),
            "accepted unknown field at {pointer}"
        );
    }
    let mut w = wallpaper();
    w["source"]["path"] = json!("/contradictory-first-item");
    assert!(decode(&request(w)).is_err());
}
#[test]
fn numeric_boundaries_and_raw_strings_remain_distinct() {
    for (fps, volume) in [(1, 0), (2147483647, 128)] {
        let mut w = wallpaper();
        w["playback"]["fps"] = json!(fps);
        w["playback"]["volume"] = json!(volume);
        w["raw_properties"][0]["value"] = json!("false");
        assert!(decode(&request(w)).is_ok());
    }
    assert!(FrameRate::new(0).is_err());
    assert!(Volume::new(129).is_err());
    for n in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(FiniteNumber::new(n).is_err());
    }
    let mut w = wallpaper();
    w["raw_properties"][0]["value"] = json!("");
    assert!(decode(&request(w)).is_ok());
}
#[test]
fn local_construction_cannot_save_or_send_conflicting_or_oversized_raw_options() {
    let valid: Wallpaper = serde_json::from_value(wallpaper()).unwrap();
    let mut duplicate = valid.clone();
    duplicate.raw_properties[0].name = PropertyName::new("speed").unwrap();
    let mut raw_size = valid.clone();
    raw_size.raw_properties[0].value = "x".repeat(MAX_BODY_BYTES);
    let mut playback_size = valid.clone();
    playback_size.playback.fullscreen_pause_ignore_app_ids =
        vec!["x".repeat(MAX_BODY_BYTES / 2); 2];
    let mut count = valid.clone();
    count.playback.render_debug = vec![RenderDebug::BaseOnly {}; MAX_BODY_BYTES + 1];
    for w in [duplicate, raw_size, playback_size, count] {
        assert!(serde_json::to_vec(&w).is_err());
        assert!(
            validate(Message::Request {
                id: RequestId::new("r").unwrap(),
                scope: Some(ClientScope {
                    boot_id: BootId::new("b").unwrap(),
                    client_id: ClientId::new("c").unwrap()
                }),
                operation: Box::new(Operation::Select {
                    target: SelectionTarget::Independent {
                        outputs: vec![OutputId::new("A").unwrap()]
                    },
                    wallpaper: w
                })
            })
            .is_err()
        );
    }
}

#[test]
fn project_only_operations_reject_playlist_sources() {
    let source = wallpaper()["source"].clone();
    for operation in [
        json!({"op":"list_properties", "source":source}),
        json!({"op":"screenshot", "wallpaper":wallpaper(),"at_ms":0,"output_path":"/frame.png","size":{"width":1,"height":1}}),
    ] {
        let request = json!({"version":VERSION,"message":{"type":"request","id":"r","scope":{"boot_id":"b","client_id":"c"},"operation":operation}});
        assert!(decode(&serde_json::to_vec(&request).unwrap()).is_err());
    }
}

#[test]
fn explicit_initial_project_preserves_the_continuing_playlist() {
    for initial in [
        json!({"kind":"path","path":"/initial/override"}),
        json!({"kind":"workshop","id":"123"}),
    ] {
        let mut input = wallpaper();
        input["source"]["initial_project"] = initial.clone();
        let decoded = decode(&request(input.clone())).unwrap();
        assert_eq!(decode(&encode(&decoded).unwrap()[4..]).unwrap(), decoded);
        let Message::Request { operation, .. } = decoded.into_message() else {
            panic!()
        };
        let Operation::Select { target, wallpaper } = *operation else {
            panic!("unexpected operation")
        };
        let assignment = Assignment { target, wallpaper };
        let restored: Assignment =
            serde_json::from_slice(&serde_json::to_vec(&assignment).unwrap()).unwrap();
        assert_eq!(serde_json::to_value(restored.wallpaper).unwrap(), input);
        assert_eq!(input["source"]["name"], "夜");
        assert_eq!(input["source"]["initial_project"], initial);
    }
}

#[test]
fn initial_project_cannot_itself_be_a_playlist_or_an_ambiguous_project() {
    for initial in [
        json!({"kind":"playlist","name":"nested","catalog_path":"/config.json"}),
        json!({"kind":"path","path":"/initial","id":"123"}),
        json!({"kind":"workshop","id":"123","path":"/initial"}),
        json!({"kind":"path","path":""}),
    ] {
        let mut input = wallpaper();
        input["source"]["initial_project"] = initial;
        assert!(decode(&request(input.clone())).is_err());
        assert!(serde_json::from_value::<Wallpaper>(input).is_err());
    }
}

#[test]
fn web_render_scale_round_trips_and_rejects_out_of_range_values() {
    let mut input = wallpaper();
    input["playback"]["web_render_scale"] = json!(50);
    let decoded = decode(&request(input)).unwrap();
    let Message::Request { operation, .. } = decoded.into_message() else {
        panic!()
    };
    let Operation::Select {
        wallpaper: result, ..
    } = *operation
    else {
        panic!("unexpected operation")
    };
    assert_eq!(result.playback.web_render_scale.get(), 50);
    assert_eq!(result.playback.web_render_scale.scale_dimension(1919), 960);
    assert_eq!(result.playback.web_render_scale.scale_dimension(1), 1);
    assert_eq!(
        serde_json::to_value(&result).unwrap()["playback"]["web_render_scale"],
        json!(50)
    );
    for invalid in [json!(0), json!(101), json!(1.5), json!(-1)] {
        let mut input = wallpaper();
        input["playback"]["web_render_scale"] = invalid;
        assert!(decode(&request(input)).is_err());
    }
}

#[test]
fn saved_playback_without_mouse_trails_setting_keeps_trails_enabled() {
    let mut input = wallpaper();
    input["playback"]
        .as_object_mut()
        .unwrap()
        .remove("mouse_trails_enabled");
    let restored: Wallpaper = serde_json::from_value(input).unwrap();
    assert!(restored.playback.mouse_trails_enabled);
}

#[test]
fn explicit_options_preserve_default_valued_overrides_and_reject_unknown_keys() {
    let mut input = wallpaper();
    input["playback"]["fps"] = json!(30);
    input["explicit_options"] = json!(["fps", "scaling"]);
    let value: Wallpaper = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(
        value.overrides.explicit_options,
        ["fps".to_owned(), "scaling".to_owned()].into()
    );
    assert_eq!(serde_json::to_value(value).unwrap(), input);
    input["explicit_options"] = json!(["unknown"]);
    assert!(serde_json::from_value::<Wallpaper>(input).is_err());
}

#[test]
fn property_reset_round_trips_and_rejects_conflicting_edits() {
    let mut input = wallpaper();
    input["reset_properties"] = json!(["other"]);
    let value: Wallpaper = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(
        value.overrides.reset_properties,
        vec![PropertyName::new("other").unwrap()]
    );
    assert_eq!(serde_json::to_value(value).unwrap(), input);
    for names in [
        json!(["speed"]),
        json!(["color"]),
        json!(["other", "other"]),
    ] {
        input["reset_properties"] = names;
        assert!(serde_json::from_value::<Wallpaper>(input.clone()).is_err());
    }
}
