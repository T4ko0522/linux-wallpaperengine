use wallpaperengine_app::cli::*;

#[test]
fn window_request_preserves_signed_position_and_resolves_caller_paths() {
    use std::path::Path;
    use wallpaperengine_protocol as p;

    let options = run(&[
        "./wallpaper",
        "--assets-dir",
        "assets",
        "--window",
        "-10x20x160x96",
        "--silent",
    ]);
    let p::Operation::Window {
        wallpaper,
        geometry,
    } = window_operation(&options, Path::new("/caller"), None).unwrap()
    else {
        panic!("expected a window request");
    };
    assert_eq!(geometry.position, Some(p::Position { x: -10, y: 20 }));
    assert_eq!(
        (geometry.size.width.get(), geometry.size.height.get()),
        (160, 96)
    );
    assert_eq!(
        wallpaper.assets_override.unwrap().as_str(),
        "/caller/assets"
    );
    assert_eq!(
        wallpaper.source,
        p::WallpaperSource::Path {
            path: p::FilePath::new("/caller/./wallpaper").unwrap()
        }
    );
    assert!(!wallpaper.playback.audio_enabled);
}

#[test]
fn scaling_defaults_to_fill_and_accepts_explicit_default() {
    assert_eq!(run(&["./wallpaper"]).default.scaling, Scaling::Fill);
    assert_eq!(
        run(&["./wallpaper", "--scaling", "default"])
            .default
            .scaling,
        Scaling::Default
    );
}

fn run(args: &[&str]) -> CliOptions {
    match parse_args(args).unwrap() {
        Command::Run(options) => *options,
        _ => panic!("expected operation"),
    }
}
#[test]
fn screenshot_uses_elapsed_milliseconds_and_separate_output() {
    let options = run(&[
        "123",
        "--screenshot",
        "0",
        "--screenshot-output",
        "shot.png",
    ]);
    assert_eq!(
        options.operation,
        Operation::Screenshot(Screenshot {
            elapsed_ms: 0,
            output: "shot.png".into(),
            geometry: None
        })
    );
    assert!(!options.playback.audio_enabled);
}

#[test]
fn screenshot_request_uses_caller_paths_and_window_dimensions() {
    use std::path::Path;
    use wallpaperengine_protocol as p;

    let options = run(&[
        "./wallpaper",
        "--assets-dir",
        "assets",
        "--window",
        "10x20x160x96",
        "--screenshot",
        "750",
        "--screenshot-output",
        "shots/frame.png",
    ]);
    let p::Operation::Screenshot {
        wallpaper,
        at_ms,
        output_path,
        size,
    } = screenshot_operation(&options, Path::new("/caller"), None).unwrap()
    else {
        panic!("expected screenshot request");
    };
    let p::WallpaperSource::Path { path } = wallpaper.source else {
        panic!("expected local wallpaper path");
    };
    assert_eq!(path.as_str(), "/caller/./wallpaper");
    assert_eq!(
        wallpaper.assets_override.unwrap().as_str(),
        "/caller/assets"
    );
    assert!(!wallpaper.playback.audio_enabled);
    assert_eq!(at_ms, p::Milliseconds(750));
    assert_eq!(output_path.as_str(), "/caller/shots/frame.png");
    assert_eq!((size.width.get(), size.height.get()), (160, 96));
}
#[test]
fn targets_inherit_defaults_and_following_options_modify_only_latest_target() {
    let options = run(&[
        "--scaling",
        "fit",
        "-r",
        "DP-1",
        "-b",
        "one",
        "--scaling",
        "fill",
        "--screen-span",
        "DP-2,DP-3",
        "--clamp",
        "repeat",
        "-b",
        "two",
    ]);
    assert_eq!(options.targets[0].selection.scaling, Scaling::Fill);
    assert_eq!(options.targets[1].selection.scaling, Scaling::Fit);
    assert_eq!(options.targets[0].selection.clamp, Clamp::Clamp);
    assert_eq!(options.targets[1].selection.clamp, Clamp::Repeat);
    assert_eq!(
        options.targets[0].selection.wallpaper,
        Some(Wallpaper::WorkshopId("one".into()))
    );
    assert_eq!(
        options.default.wallpaper,
        Some(Wallpaper::WorkshopId("two".into()))
    );
}
#[test]
fn duplicate_screens_and_invalid_arguments_fail() {
    for args in [
        vec!["-r", "a", "-r", "a"],
        vec!["--screen-span", "a,a"],
        vec!["--screen-span", "a,"],
        vec!["--screen-span", "a,b", "-r", "b"],
        vec!["--fps", "0"],
        vec!["--fps", "-1"],
        vec!["--fps", "12junk"],
        vec!["--fps", "4294967296"],
        vec!["--window", "0x0x0x1"],
        vec!["--window", "0x0x1x1junk"],
        vec!["--render-debug", "object=1junk"],
        vec!["--unknown"],
        vec!["--silent=false"],
        vec!["--property", "=value"],
        vec!["--hwdec", "bad"],
        vec!["--scaling", "bad"],
    ] {
        let mut input = vec!["123"];
        input.extend(args.clone());
        assert!(parse_args(input).is_err(), "accepted {args:?}");
    }
}
#[test]
fn screenshot_migration_and_special_operation_conflicts_are_errors() {
    for args in [
        vec!["--screenshot", "old.png"],
        vec!["--screenshot-delay", "5"],
        vec!["--screenshot", "-1", "--screenshot-output", "a.png"],
        vec!["--screenshot", "1"],
        vec!["--screenshot-output", "a.png"],
        vec!["--screenshot", "1", "--screenshot-output", "a.gif"],
        vec![
            "--screenshot",
            "1",
            "--screenshot-output",
            "a.png",
            "--list-properties",
        ],
        vec!["-r", "a", "--list-properties"],
        vec!["--window", "0x0x1x1", "--list-properties"],
        vec!["--silent", "--volume", "1"],
    ] {
        let mut input = vec!["123"];
        input.extend(args.clone());
        assert!(parse_args(input).is_err(), "accepted {args:?}");
    }
}
#[test]
fn playback_flags_and_properties_are_retained() {
    let o = run(&[
        "./wallpaper",
        "--fps=60",
        "--hwdec",
        "nvdec-copy",
        "--layer",
        "overlay",
        "--volume",
        "200",
        "--no-fullscreen-pause",
        "--fullscreen-pause-only-active",
        "--fullscreen-pause-ignore-appid",
        "one",
        "--fullscreen-pause-ignore-appid",
        "two",
        "--noautomute",
        "--no-audio-processing",
        "--disable-mouse",
        "--disable-parallax",
        "--disable-particles",
        "-z",
        "--property",
        "enabled",
        "--set-property",
        "text=a=b",
        "--render-debug",
        "skip-effect=42",
        "--assets-dir",
        "./assets",
    ]);
    assert_eq!(o.playback.fps, 60);
    assert_eq!(o.playback.volume, 128);
    assert_eq!(o.playback.hwdec, HardwareDecoder::NvdecCopy);
    assert_eq!(o.playback.layer, Layer::Overlay);
    assert!(!o.playback.pause_on_fullscreen);
    assert!(o.playback.fullscreen_pause_only_active);
    assert_eq!(o.playback.fullscreen_pause_ignore_app_ids, ["one", "two"]);
    assert!(!o.playback.automute);
    assert!(!o.playback.audio_processing);
    assert!(!o.playback.mouse_enabled);
    assert!(!o.playback.parallax_enabled);
    assert!(!o.playback.particles_enabled);
    assert!(o.playback.dump_structure);
    assert_eq!(o.playback.properties["enabled"], "1");
    assert_eq!(o.playback.properties["text"], "a=b");
    assert_eq!(o.playback.render_debug, [RenderDebug::SkipEffect(42)]);
    assert_eq!(o.assets_dir.unwrap().to_str(), Some("./assets"));
}
#[test]
fn help_and_double_dash_are_explicit() {
    assert_eq!(parse_args(["--help"]), Ok(Command::Help));
    assert_eq!(
        run(&["--", "-wallpaper"]).default.wallpaper,
        Some(Wallpaper::WorkshopId("-wallpaper".into()))
    );
    assert!(parse_args(["one", "two"]).is_err());
}
#[test]
fn playlist_background_assignment_preserves_argument_order() {
    let options = run(&[
        "--playlist",
        "default",
        "-r",
        "a",
        "--playlist",
        "first",
        "-b",
        "override",
        "-r",
        "b",
        "-b",
        "before",
        "--playlist",
        "second",
    ]);
    assert_eq!(
        options.default.wallpaper,
        Some(Wallpaper::WorkshopId("before".into()))
    );
    assert_eq!(
        options.targets[0].selection.wallpaper,
        Some(Wallpaper::WorkshopId("override".into()))
    );
    assert_eq!(
        options.targets[0].selection.playlist.as_deref(),
        Some("first")
    );
    assert_eq!(
        options.targets[1].selection.wallpaper,
        Some(Wallpaper::PlaylistFirst("second".into()))
    );
}
#[test]
fn missing_values_do_not_consume_the_next_short_flag() {
    for option in [
        "--screen-root",
        "--assets-dir",
        "--playlist",
        "--bg",
        "--property",
    ] {
        assert!(
            parse_args(["123", option, "-s"]).is_err(),
            "{option} consumed -s as a value"
        );
    }
}
#[test]
fn latest_window_playlist_supplies_initial_wallpaper() {
    let o = run(&["--playlist", "old", "--playlist", "new"]);
    assert_eq!(
        o.default.wallpaper,
        Some(Wallpaper::PlaylistFirst("new".into()))
    );
    let o = run(&["123", "--playlist", "new", "--bg", "456"]);
    assert_eq!(
        o.default.wallpaper,
        Some(Wallpaper::PlaylistFirst("new".into()))
    );
}
#[test]
fn nonrepeatable_options_and_signed_render_boundaries_are_validated() {
    for args in [
        vec!["-f", "30", "--fps", "60"],
        vec!["--assets-dir", "./a", "--assets-dir", "./b"],
        vec!["-s", "--silent"],
        vec!["-f", "2147483648"],
        vec!["-w", "0x0x2147483648x1"],
    ] {
        let mut input = vec!["123"];
        input.extend(args.clone());
        assert!(parse_args(input).is_err(), "accepted {args:?}");
    }
}
#[test]
fn screenshot_errors_include_the_new_syntax() {
    for args in [
        vec!["123", "--screenshot"],
        vec!["123", "--screenshot-output"],
        vec!["123", "--screenshot", "1", "--screenshot-output", "out.gif"],
    ] {
        let error = parse_args(args).unwrap_err().to_string();
        assert!(
            error.contains("--screenshot <ms> --screenshot-output <path>"),
            "{error}"
        );
    }
}
#[test]
fn screenshot_accepts_window_geometry_without_creating_a_window_operation() {
    for args in [
        vec![
            "123",
            "--window",
            "-10x20x640x480",
            "--screenshot",
            "250",
            "--screenshot-output",
            "shot.png",
        ],
        vec![
            "123",
            "--screenshot",
            "250",
            "--screenshot-output",
            "shot.png",
            "--window",
            "-10x20x640x480",
        ],
    ] {
        let options = run(&args);
        assert_eq!(
            options.operation,
            Operation::Screenshot(Screenshot {
                elapsed_ms: 250,
                output: "shot.png".into(),
                geometry: Some(Geometry {
                    x: -10,
                    y: 20,
                    width: 640,
                    height: 480
                }),
            })
        );
        assert!(options.targets.is_empty());
        assert!(!options.playback.audio_enabled);
    }
}
#[test]
fn span_playlist_preserves_explicit_initial_background_and_default_fallback() {
    let options = run(&["--screen-span", "A,B", "--bg", "111", "--playlist", "P"]);
    assert_eq!(
        options.targets[0].selection.wallpaper,
        Some(Wallpaper::WorkshopId("111".into()))
    );
    assert_eq!(options.targets[0].selection.playlist.as_deref(), Some("P"));
    let options = run(&[
        "111",
        "--screen-span",
        "A,B",
        "--playlist",
        "P",
        "-r",
        "C",
        "--bg",
        "222",
    ]);
    assert_eq!(options.targets[0].selection.wallpaper, None);
    assert_eq!(
        options.default.wallpaper,
        Some(Wallpaper::WorkshopId("222".into()))
    );
    let options = run(&["--screen-span", "A,B", "--playlist", "P", "--bg", "111"]);
    assert_eq!(
        options.targets[0].selection.wallpaper,
        Some(Wallpaper::WorkshopId("111".into()))
    );
}
#[test]
fn legacy_short_clusters_match_separate_options() {
    for (clustered, separate) in [
        (vec!["-sz", "123"], vec!["-s", "-z", "123"]),
        (vec!["-sf", "60", "123"], vec!["-s", "-f", "60", "123"]),
        (vec!["-fs", "60", "123"], vec!["-f", "60", "-s", "123"]),
        (
            vec!["-fvz", "60", "-1", "123"],
            vec!["-f", "60", "-v", "-1", "-z", "123"],
        ),
        (
            vec!["-zw", "-10x20x640x480", "123"],
            vec!["-z", "-w", "-10x20x640x480", "123"],
        ),
        (vec!["-rb", "DP-1", "123"], vec!["-r", "DP-1", "-b", "123"]),
        (vec!["-zb", "./壁紙"], vec!["-z", "-b", "./壁紙"]),
        (
            vec!["-zf", "2147483647", "123"],
            vec!["-z", "-f", "2147483647", "123"],
        ),
    ] {
        assert_eq!(
            parse_args(clustered.clone()).unwrap(),
            parse_args(separate).unwrap(),
            "{clustered:?}"
        );
    }
    assert_eq!(
        run(&["--", "-sf60"]).default.wallpaper,
        Some(Wallpaper::WorkshopId("-sf60".into()))
    );
}
#[test]
fn malformed_short_clusters_and_attached_values_are_explicit_errors() {
    for args in [
        vec!["123", "-sQ"],
        vec!["123", "-sλ"],
        vec!["123", "-ss"],
        vec!["123", "-sf"],
        vec!["123", "-sf", "-1"],
        vec!["123", "-sf", "0"],
        vec!["123", "-sf", "2147483648"],
        vec!["123", "-sf60z"],
        vec!["123", "-sf", "60", "--fps", "30"],
        vec!["123", "-zw", "-1x0x0x1"],
        vec!["123", "-sz=true"],
        vec!["123", "-sv", "20"],
        vec!["123", "-sf60"],
        vec!["123", "-f60"],
        vec!["123", "-v-1"],
        vec!["123", "-w-10x20x640x480"],
        vec!["123", "-rb", "DP-1"],
    ] {
        assert!(parse_args(args.clone()).is_err(), "accepted {args:?}");
    }
}

#[test]
fn desktop_mapping_preserves_options_and_resolves_caller_paths() {
    use wallpaperengine_protocol as p;
    let options = run(&[
        "--screen-root",
        "DP-9",
        "--bg",
        "./scene",
        "--assets-dir",
        "./assets",
        "--scaling",
        "fill",
        "--clamp",
        "border",
        "--set-property",
        "color=0.5 0 1",
        "--fps",
        "45",
        "--web-render-scale",
        "50",
        "--video-decode-size",
        "output",
    ]);
    let operation = desktop_operation(&options, std::path::Path::new("/caller"), None).unwrap();
    let p::Operation::Select { target, wallpaper } = operation else {
        panic!("select expected")
    };
    assert_eq!(
        target,
        p::SelectionTarget::Independent {
            outputs: vec![p::OutputId::new("DP-9").unwrap()]
        }
    );
    assert_eq!(
        wallpaper.source,
        p::WallpaperSource::Path {
            path: p::FilePath::new("/caller/./scene").unwrap()
        }
    );
    assert_eq!(
        wallpaper.assets_override.unwrap().as_str(),
        "/caller/./assets"
    );
    assert_eq!(wallpaper.presentation.scaling, p::Scaling::Fill);
    assert_eq!(wallpaper.presentation.clamp, p::Clamp::Border);
    assert_eq!(wallpaper.playback.fps.get(), 45);
    assert_eq!(wallpaper.playback.web_render_scale.get(), 50);
    assert_eq!(
        wallpaper.playback.video_decode_size,
        p::VideoDecodeSize::Output
    );
    assert_eq!(wallpaper.playback.layer, p::Layer::Bottom);
    assert!(wallpaper.playback.automute && wallpaper.playback.mouse_enabled);
    assert_eq!(wallpaper.raw_properties[0].value, "0.5 0 1");
    assert!(wallpaper.properties.is_empty());
}

#[test]
fn desktop_mapping_resolves_independent_wallpapers_and_a_shared_span() {
    use wallpaperengine_protocol as p;
    let options = run(&[
        "--assets-dir",
        "./assets",
        "--scaling",
        "stretch",
        "--screen-root",
        "DP-1",
        "--bg",
        "./scene",
        "--screen-root",
        "DP-2",
        "--bg",
        "./video",
        "--video-decode-size",
        "output",
        "--screen-root",
        "HDMI-A-1",
        "--bg",
        "./web",
    ]);
    let cwd = std::path::Path::new("/caller");
    let operations = desktop_operations(&options, cwd, None).unwrap();
    assert_eq!(operations.len(), 3);
    for (operation, (output, path, decode_size)) in operations.iter().zip([
        ("DP-1", "/caller/./scene", p::VideoDecodeSize::Original),
        ("DP-2", "/caller/./video", p::VideoDecodeSize::Output),
        ("HDMI-A-1", "/caller/./web", p::VideoDecodeSize::Original),
    ]) {
        let p::Operation::Select { target, wallpaper } = operation else {
            panic!("select expected")
        };
        assert_eq!(
            target,
            &p::SelectionTarget::Independent {
                outputs: vec![p::OutputId::new(output).unwrap()],
            }
        );
        assert_eq!(
            wallpaper.source,
            p::WallpaperSource::Path {
                path: p::FilePath::new(path).unwrap()
            },
        );
        assert_eq!(wallpaper.presentation.scaling, p::Scaling::Stretch);
        assert_eq!(wallpaper.playback.video_decode_size, decode_size);
    }

    let options = run(&[
        "--assets-dir",
        "./assets",
        "--screen-span",
        "DP-1,DP-2,HDMI-A-1",
        "--bg",
        "./video",
    ]);
    let operations = desktop_operations(&options, cwd, None).unwrap();
    let [p::Operation::Select { target, wallpaper }] = operations.as_slice() else {
        panic!("one span selection expected")
    };
    assert_eq!(
        target,
        &p::SelectionTarget::Span {
            outputs: ["DP-1", "DP-2", "HDMI-A-1"]
                .map(|name| p::OutputId::new(name).unwrap())
                .into(),
        }
    );
    assert_eq!(
        wallpaper.source,
        p::WallpaperSource::Path {
            path: p::FilePath::new("/caller/./video").unwrap()
        },
    );
}

#[test]
fn desktop_mapping_validates_later_targets_before_returning_any_selection() {
    let options = run(&[
        "--assets-dir",
        "./assets",
        "--screen-root",
        "DP-1",
        "--bg",
        "./scene",
        "--screen-root",
        "DP-2\0",
        "--bg",
        "./video",
    ]);
    assert!(desktop_operations(&options, std::path::Path::new("/caller"), None).is_err());
}

#[test]
fn web_render_scale_cli_accepts_percent_and_rejects_invalid_values() {
    use wallpaperengine_app::cli;
    for invalid in ["0", "101", "1.5", "-1"] {
        assert!(cli::parse_args(["--web-render-scale", invalid, "--bg", "/wallpaper"]).is_err());
    }
    let cli::Command::Run(options) =
        cli::parse_args(["--web-render-scale", "50", "--bg", "/wallpaper"]).unwrap()
    else {
        panic!("expected playback options");
    };
    assert_eq!(options.playback.web_render_scale, 50);
}

#[test]
fn video_decode_size_cli_defaults_to_original_and_rejects_unknown_modes() {
    use wallpaperengine_protocol::VideoDecodeSize;

    let original = run(&["--bg", "/wallpaper"]);
    assert_eq!(
        original.default.video_decode_size,
        VideoDecodeSize::Original
    );

    let explicit = run(&["--video-decode-size", "original", "--bg", "/wallpaper"]);
    assert_eq!(
        explicit.default.video_decode_size,
        VideoDecodeSize::Original
    );

    assert!(parse_args(["--video-decode-size", "unknown", "--bg", "/wallpaper"]).is_err());
}

#[test]
fn disabling_mouse_trails_preserves_other_input_settings_and_reaches_every_target() {
    use wallpaperengine_protocol as p;
    let defaults = run(&[
        "--assets-dir",
        "/assets",
        "--screen-root",
        "DP-1",
        "--bg",
        "/wallpaper",
    ]);
    let operation = desktop_operation(&defaults, std::path::Path::new("/caller"), None).unwrap();
    let p::Operation::Select { wallpaper, .. } = operation else {
        panic!()
    };
    assert!(wallpaper.playback.mouse_trails_enabled);

    let options = run(&[
        "--assets-dir",
        "/assets",
        "--disable-mouse-trails",
        "--screen-root",
        "DP-1",
        "--bg",
        "/first",
        "--screen-root",
        "DP-2",
        "--bg",
        "/second",
    ]);
    let operations = desktop_operations(&options, std::path::Path::new("/caller"), None).unwrap();
    assert_eq!(operations.len(), 2);
    for operation in operations {
        let p::Operation::Select { wallpaper, .. } = operation else {
            panic!()
        };
        assert!(!wallpaper.playback.mouse_trails_enabled);
        assert!(wallpaper.playback.mouse_enabled);
        assert!(wallpaper.playback.parallax_enabled);
        assert!(wallpaper.playback.particles_enabled);
    }
    assert!(parse_args(["--disable-mouse-trails=true", "--bg", "/wallpaper"]).is_err());
    assert!(
        parse_args([
            "--disable-mouse-trails",
            "--disable-mouse-trails",
            "--bg",
            "/wallpaper"
        ])
        .is_err()
    );
}

#[test]
fn selection_distinguishes_explicit_defaults_from_omitted_options() {
    use std::path::Path;
    use wallpaperengine_protocol as p;
    let options = run(&[
        "./wallpaper",
        "--assets-dir",
        "assets",
        "--fps",
        "30",
        "--scaling",
        "fill",
    ]);
    let p::Operation::Window { wallpaper, .. } =
        window_operation(&options, Path::new("/caller"), None).unwrap()
    else {
        panic!()
    };
    assert_eq!(
        wallpaper.overrides.explicit_options,
        ["fps".to_owned(), "scaling".to_owned()].into()
    );
    let options = run(&["./wallpaper", "--assets-dir", "assets"]);
    let p::Operation::Window { wallpaper, .. } =
        window_operation(&options, Path::new("/caller"), None).unwrap()
    else {
        panic!()
    };
    assert!(wallpaper.overrides.explicit_options.is_empty());
}

#[test]
fn selection_can_reset_saved_properties_without_supplying_a_value() {
    use std::path::Path;
    use wallpaperengine_protocol as p;
    let options = run(&[
        "./wallpaper",
        "--assets-dir",
        "assets",
        "--reset-property",
        "color",
    ]);
    let p::Operation::Window { wallpaper, .. } =
        window_operation(&options, Path::new("/caller"), None).unwrap()
    else {
        panic!()
    };
    assert_eq!(
        wallpaper.overrides.reset_properties,
        vec![p::PropertyName::new("color").unwrap()]
    );
    assert!(
        parse_args([
            "./wallpaper",
            "--reset-property",
            "color",
            "--set-property",
            "color=1 0 0"
        ])
        .is_err()
    );
}

#[test]
fn presentation_overrides_are_scoped_to_each_desktop_target() {
    use std::path::Path;
    use wallpaperengine_protocol as p;
    let options = run(&[
        "./wallpaper",
        "--assets-dir",
        "assets",
        "--fps",
        "30",
        "--screen-root",
        "DP-1",
        "--scaling",
        "fit",
        "--video-decode-size",
        "original",
        "--screen-root",
        "DP-2",
        "--clamp",
        "repeat",
    ]);
    let operations = desktop_operations(&options, Path::new("/caller"), None).unwrap();
    let p::Operation::Select {
        wallpaper: first, ..
    } = &operations[0]
    else {
        panic!()
    };
    let p::Operation::Select {
        wallpaper: second, ..
    } = &operations[1]
    else {
        panic!()
    };
    assert_eq!(
        first.overrides.explicit_options,
        [
            "fps".to_owned(),
            "scaling".to_owned(),
            "video_decode_size".to_owned()
        ]
        .into()
    );
    assert_eq!(
        second.overrides.explicit_options,
        ["fps".to_owned(), "clamp".to_owned()].into()
    );
}

#[test]
fn idle_frame_rate_limit_is_opt_in() {
    assert!(!run(&["./wallpaper"]).playback.idle_fps_limit);
    let options = run(&["./wallpaper", "--idle-fps-limit"]);
    assert!(options.playback.idle_fps_limit);
    assert!(options.playback.explicit_options.contains("idle_fps_limit"));
}

#[test]
fn playback_flags_record_their_explicit_configuration_fields() {
    let cases: &[(&[&str], &str)] = &[
        (&["-f", "30"], "fps"),
        (&["--web-render-scale", "100"], "web_render_scale"),
        (&["--hwdec", "auto"], "hwdec"),
        (&["--layer", "bottom"], "layer"),
        (&["--no-fullscreen-pause"], "pause_on_fullscreen"),
        (&["--suspend-on-low-vram"], "low_vram"),
        (
            &["--fullscreen-pause-only-active"],
            "fullscreen_pause_only_active",
        ),
        (
            &["--fullscreen-pause-ignore-appid", "firefox"],
            "fullscreen_pause_ignore_app_ids",
        ),
        (&["-v", "15"], "volume"),
        (&["-s"], "audio_enabled"),
        (&["--noautomute"], "automute"),
        (&["--no-audio-processing"], "audio_processing"),
        (&["--disable-particles"], "particles_enabled"),
        (&["--limit-scene-buffers"], "limit_scene_buffers"),
        (&["--disable-mouse-trails"], "mouse_trails_enabled"),
        (&["--disable-mouse"], "mouse_enabled"),
        (&["--disable-parallax"], "parallax_enabled"),
        (&["-z"], "dump_structure"),
        (&["--render-debug", "base-only"], "render_debug"),
    ];
    for (arguments, expected) in cases {
        let mut command = vec!["./wallpaper"];
        command.extend_from_slice(arguments);
        let options = run(&command);
        assert_eq!(
            options.playback.explicit_options,
            [(*expected).to_owned()].into(),
            "{arguments:?}"
        );
    }
}

#[test]
fn low_vram_suspension_is_opt_in_and_sends_both_thresholds_and_delays() {
    use std::path::Path;
    use wallpaperengine_protocol::{LowVramPolicy, Operation};

    assert!(!run(&["./wallpaper"]).playback.low_vram.enabled);
    let defaults = run(&["./wallpaper", "--suspend-on-low-vram"]);
    assert_eq!(
        defaults.playback.low_vram,
        LowVramPolicy {
            enabled: true,
            ..Default::default()
        }
    );
    let options = run(&[
        "--suspend-on-low-vram=1024,2,4096,15",
        "--screen-root",
        "DP-1",
        "--bg",
        "./wallpaper",
        "--assets-dir",
        "assets",
    ]);
    let operations = desktop_operations(&options, Path::new("/caller"), None).unwrap();
    let Operation::Select { wallpaper, .. } = &operations[0] else {
        panic!()
    };
    assert_eq!(
        wallpaper.playback.low_vram,
        LowVramPolicy {
            enabled: true,
            suspend_below_mib: 1024,
            suspend_after_secs: 2,
            resume_at_mib: 4096,
            resume_after_secs: 15,
        }
    );
    assert!(wallpaper.overrides.explicit_options.contains("low_vram"));

    for value in ["", "1,2,3", "1,2,3,4,5", "1,-2,3,4", "3,2,3,4", "1,0,3,4"] {
        let option = format!("--suspend-on-low-vram={value}");
        assert!(parse_args(["./wallpaper", &option]).is_err(), "{option}");
    }
}

#[test]
fn fullscreen_resource_policy_is_explicitly_selected() {
    let defaults = run(&["./wallpaper"]);
    assert!(!defaults.playback.fullscreen_pause_per_output);
    assert!(!defaults.playback.fullscreen_release_resources);
    let options = run(&[
        "./wallpaper",
        "--fullscreen-pause-per-output",
        "--fullscreen-release-resources",
    ]);
    assert!(options.playback.fullscreen_pause_per_output);
    assert!(options.playback.fullscreen_release_resources);
    assert!(
        options
            .playback
            .explicit_options
            .contains("fullscreen_pause_per_output")
    );
    assert!(
        options
            .playback
            .explicit_options
            .contains("fullscreen_release_resources")
    );
}
