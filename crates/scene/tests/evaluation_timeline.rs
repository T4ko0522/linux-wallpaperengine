use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;
use wallpaperengine_scene::{
    evaluation::PreparedTimeline,
    input::{InputLimits, RawSceneSettings, ReadBudget, UserSetting},
};

static CANCEL: AtomicBool = AtomicBool::new(false);

fn read_budget() -> ReadBudget<'static> {
    ReadBudget::new(262144, &CANCEL)
}

fn parse_setting(animation: Value) -> UserSetting {
    let scene = json!({
        "camera": {"center": 0, "eye": "0 0 1", "up": "0 1 0"},
        "general": {"bloomstrength": {"value": 0, "animation": animation}},
        "objects": []
    });
    let limits = InputLimits {
        max_entries: 10000,
        max_string_bytes: 16384,
        max_table_bytes: 262144,
        max_index_bytes: 2097152,
        max_asset_bytes: 262144,
    };
    let mut budget = read_budget();
    RawSceneSettings::parse(&serde_json::to_vec(&scene).unwrap(), limits, &mut budget)
        .unwrap()
        .validate(&budget)
        .unwrap()
        .general
        .bloomstrength
}

// Reduced from Workshop 3320489297 objects[84].effects[0].passes[0]
// .constantshadervalues.multiply. Handles are explicitly disabled in the source.
fn single_timeline() -> Value {
    json!({
        "c0": [
            {"frame": 0, "value": 1, "front": {"enabled": false, "x": 0.51111108, "y": 0}},
            {"frame": 38, "value": 0, "back": {"enabled": false, "x": -0.51111108, "y": 0}}
        ],
        "options": {"fps": 30, "length": 45, "mode": "single", "wraploop": null}
    })
}

#[test]
fn samples_linear_intervals_in_seconds_and_holds_the_last_key() {
    let prepared = PreparedTimeline::compile(&parse_setting(single_timeline()), 2, &read_budget())
        .unwrap()
        .unwrap();
    assert_eq!(prepared.sample(0.0).unwrap(), [Some(1.0), None, None, None]);
    let sample = prepared.sample(19.0 / 30.0).unwrap();
    assert!((sample[0].unwrap() - 0.5).abs() < 1e-12);
    assert_eq!(sample[1..], [None, None, None]);
    for time in [38.0 / 30.0, 1.5, 200.0] {
        assert_eq!(
            prepared.sample(time).unwrap(),
            [Some(0.0), None, None, None]
        );
    }
    assert_eq!(prepared.key_count(), 2);
}

#[test]
fn single_timeline_retains_out_of_range_keys_without_extending_playback() {
    let setting = parse_setting(json!({
        "c0": [{"frame":0,"value":3}, {"frame":118,"value":1}],
        "options":{"fps":18,"length":90,"mode":"single","wraploop":null}
    }));
    let timeline = PreparedTimeline::compile(&setting, 2, &read_budget())
        .unwrap()
        .unwrap();
    assert_eq!(timeline.key_count(), 2);
    assert_eq!(timeline.sample(0.0).unwrap()[0], Some(3.0));
    let end = 3.0 - 2.0 * 90.0 / 118.0;
    assert!((timeline.sample(5.0).unwrap()[0].unwrap() - end).abs() < 1e-12);
    assert_eq!(
        timeline.sample(10.0).unwrap(),
        timeline.sample(5.0).unwrap()
    );
}

#[test]
fn event_markers_do_not_disable_linear_position_sampling() {
    let mut animation = single_timeline();
    animation["options"]["events"] = json!([{"frame": 19, "name": "trigger"}]);
    let prepared = PreparedTimeline::compile(&parse_setting(animation), 2, &read_budget())
        .unwrap()
        .unwrap();
    assert_eq!(prepared.sample(19.0 / 30.0).unwrap()[0], Some(0.5));
}

#[test]
fn step_on_a_key_holds_the_preceding_value_until_the_key() {
    let mut animation = single_timeline();
    animation["c0"][1]["step"] = json!(true);
    let prepared = PreparedTimeline::compile(&parse_setting(animation), 2, &read_budget())
        .unwrap()
        .unwrap();
    assert_eq!(prepared.sample(19.0 / 30.0).unwrap()[0], Some(1.0));
    assert_eq!(prepared.sample(37.0 / 30.0).unwrap()[0], Some(1.0));
    assert_eq!(prepared.sample(37.5 / 30.0).unwrap()[0], Some(0.5));
    assert_eq!(prepared.sample(38.0 / 30.0).unwrap()[0], Some(0.0));
}

#[test]
fn omitted_handle_switch_defaults_to_enabled() {
    let mut implicit = single_timeline();
    implicit["c0"][0]["front"] = json!({"x": 1.0, "y": 2.0});
    let mut explicit = implicit.clone();
    explicit["c0"][0]["front"]["enabled"] = json!(true);
    let prepare = |animation| {
        PreparedTimeline::compile(&parse_setting(animation), 2, &read_budget())
            .unwrap()
            .unwrap()
    };
    let time = 19.0 / 30.0;
    let sampled = prepare(implicit).sample(time).unwrap();
    assert_eq!(sampled, prepare(explicit).sample(time).unwrap());
    assert_ne!(sampled[0], Some(0.5));
}

#[test]
fn loop_restarts_at_the_boundary_and_mirror_reverses() {
    for (mode, samples) in [
        (
            "loop",
            [(0.0, 1.0), (1.5, 1.0), (2.25, 31.0 / 76.0), (3.0, 1.0)],
        ),
        (
            "mirror",
            [(0.0, 1.0), (1.5, 0.0), (2.25, 31.0 / 76.0), (3.0, 1.0)],
        ),
    ] {
        let mut animation = single_timeline();
        animation["options"]["mode"] = json!(mode);
        let track = PreparedTimeline::compile(&parse_setting(animation), 2, &read_budget())
            .unwrap()
            .unwrap();
        for (time, expected) in samples {
            let actual = track.sample(time).unwrap()[0].unwrap();
            assert!(
                (actual - expected).abs() < 1e-12,
                "{mode} at {time}: {actual}"
            );
        }
    }
}

#[test]
fn cubic_handles_offset_time_and_value_independently() {
    let mut animation = single_timeline();
    animation["c0"][0]["front"] = json!({"enabled": true, "x": 0.25, "y": 1.0});
    animation["c0"][1]["back"] = json!({"enabled": true, "x": -0.75, "y": 1.0});
    animation["c0"][1]["frame"] = json!(32);
    let track = PreparedTimeline::compile(&parse_setting(animation), 2, &read_budget())
        .unwrap()
        .unwrap();
    // The runtime scales authored X offsets by half the key interval.
    // At t=1/2 the control polygon (0, 1/8, 5/8, 1) gives 13/32 in time
    // and (1, 2, 1, 0) gives 5/4 in value.
    let sample = track.sample(13.0 / 30.0).unwrap();
    assert!((sample[0].unwrap() - 1.25).abs() < 1e-12);
    let left = track.sample(12.0 / 30.0).unwrap()[0].unwrap();
    let between = track.sample(12.5 / 30.0).unwrap()[0].unwrap();
    assert!((between - (left + 1.25) / 2.0).abs() < 1e-12);
}

#[test]
fn wrapped_loop_interpolates_between_the_last_and_first_key() {
    let mut animation = single_timeline();
    animation["options"]["mode"] = json!("loop");
    animation["options"]["wraploop"] = json!(true);
    animation["c0"][0]["frame"] = json!(10);
    animation["c0"][1]["frame"] = json!(30);
    let setting = parse_setting(animation);
    assert!(matches!(
        PreparedTimeline::compile(&setting, 2, &read_budget()),
        Err(wallpaperengine_scene::evaluation::TimelineError::LimitExceeded)
    ));
    let track = PreparedTimeline::compile(&setting, 3, &read_budget())
        .unwrap()
        .unwrap();
    for (frame, expected) in [
        (10.0, 1.0),
        (30.0, 0.0),
        (35.0, 1.0 / 3.0),
        (0.0, 1.0),
        (5.0, 1.0),
    ] {
        let actual = track.sample(frame / 30.0).unwrap()[0].unwrap();
        assert!((actual - expected).abs() < 1e-12, "frame {frame}: {actual}");
    }
}

#[test]
fn tracks_with_preview_values_and_missing_handles_still_sample() {
    let mut animation = single_timeline();
    animation["previewvalue"] = json!(0.7);
    animation["c0"][1].as_object_mut().unwrap().remove("back");
    let track = PreparedTimeline::compile(&parse_setting(animation), 2, &read_budget())
        .unwrap()
        .unwrap();
    assert_eq!(track.sample(19.0 / 30.0).unwrap()[0], Some(0.5));
}

#[test]
fn linked_tracks_leave_the_static_value_available() {
    let mut animation = single_timeline();
    animation["options"]["parent"] = json!("other");
    assert!(
        PreparedTimeline::compile(&parse_setting(animation), 2, &read_budget())
            .unwrap()
            .is_none()
    );
}

#[test]
fn obvious_unsupported_timing_skips_preparation_without_using_the_key_budget() {
    let mut animation = single_timeline();
    animation["options"]["mode"] = json!("unknown");
    let setting = parse_setting(animation);
    assert!(
        PreparedTimeline::compile(&setting, 0, &read_budget())
            .unwrap()
            .is_none()
    );
}

#[test]
fn key_budget_and_cancellation_are_enforced_before_preparing_tracks() {
    use wallpaperengine_scene::evaluation::TimelineError;

    let mut animation = single_timeline();
    animation["c1"] = json!([{"frame": 0, "value": 3}]);
    let setting = parse_setting(animation);
    assert_eq!(
        PreparedTimeline::compile(&setting, 2, &read_budget()).unwrap_err(),
        TimelineError::LimitExceeded
    );
    let prepared = PreparedTimeline::compile(&setting, 3, &read_budget())
        .unwrap()
        .unwrap();
    assert_eq!(
        prepared.sample(0.0).unwrap(),
        [Some(1.0), Some(3.0), None, None]
    );
    assert_eq!(prepared.key_count(), 3);
    assert_eq!(
        PreparedTimeline::compile(
            &setting,
            3,
            &ReadBudget::new(262144, &AtomicBool::new(true))
        )
        .unwrap_err(),
        TimelineError::Cancelled
    );
}

#[test]
fn invalid_timing_and_duplicate_frames_are_rejected() {
    use wallpaperengine_scene::evaluation::TimelineError;

    let prepared = PreparedTimeline::compile(&parse_setting(single_timeline()), 2, &read_budget())
        .unwrap()
        .unwrap();
    for time in [-1.0, f64::INFINITY, f64::NAN] {
        assert_eq!(
            prepared.sample(time).unwrap_err(),
            TimelineError::InvalidTime
        );
    }
    for (option, value) in [("fps", json!(0)), ("length", json!("45"))] {
        let mut animation = single_timeline();
        animation["options"][option] = value;
        assert_eq!(
            PreparedTimeline::compile(&parse_setting(animation), 2, &read_budget()).unwrap_err(),
            TimelineError::InvalidInput
        );
    }
    let mut animation = single_timeline();
    animation["c0"][1]["frame"] = json!(0);
    assert_eq!(
        PreparedTimeline::compile(&parse_setting(animation), 2, &read_budget()).unwrap_err(),
        TimelineError::InvalidInput
    );
}

#[test]
fn null_smoothing_on_authored_alpha_does_not_disable_the_track() {
    // The object alpha track in Workshop 3660962877 has a null smoothing field.
    let setting = parse_setting(json!({
        "c0": [
            {"frame": 0, "value": 0},
            {"frame": 297, "value": 0},
            {"frame": 334, "value": 0.82999998},
            {"frame": 488, "value": 0.81999999},
            {"frame": 555, "value": 0}
        ],
        "options": {"fps": 30, "length": 600, "mode": "single", "smoothing": null, "wraploop": null}
    }));
    let prepared = PreparedTimeline::compile(&setting, 5, &read_budget())
        .unwrap()
        .expect("null smoothing leaves authored interpolation enabled");
    assert_eq!(prepared.sample(0.0).unwrap()[0], Some(0.0));
    assert!((prepared.sample(12.0).unwrap()[0].unwrap() - 0.829).abs() < 0.002);
    assert_eq!(prepared.sample(20.0).unwrap()[0], Some(0.0));
}

#[test]
fn interpolating_extreme_finite_values_keeps_a_finite_component() {
    let mut animation = single_timeline();
    animation["c0"][0]["value"] = json!(f64::MAX);
    animation["c0"][1]["value"] = json!(f64::MIN);
    let prepared = PreparedTimeline::compile(&parse_setting(animation), 2, &read_budget())
        .unwrap()
        .unwrap();
    assert!(!prepared.values_fit_f32());
    assert_eq!(prepared.sample(19.0 / 30.0).unwrap()[0], Some(0.0));
}
