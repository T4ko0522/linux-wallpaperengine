use wallpaperengine_scene::evaluation::select_texture_animation_frame;

#[test]
fn compiler_authored_sequences_keep_their_frame_times_and_loop_boundary() {
    let durations = [1.0, 2.0, 2.0];
    let samples = [0.0, 1.0, 1.0001, 3.0, 3.0001, 4.9999, 5.0, 6.0];
    let selected = samples.map(|time| select_texture_animation_frame(time, &durations, &durations));
    assert_eq!(
        selected,
        [
            Some(0),
            Some(0),
            Some(1),
            Some(1),
            Some(2),
            Some(2),
            Some(0),
            Some(0)
        ]
    );
}

#[test]
fn override_texture_uses_the_renderable_cycle_and_can_have_an_uncovered_tail() {
    assert_eq!(
        select_texture_animation_frame(3.5, &[5.0], &[1.0, 2.0]),
        None
    );
    assert_eq!(
        select_texture_animation_frame(5.0, &[5.0], &[1.0, 2.0]),
        Some(0)
    );
    assert_eq!(
        select_texture_animation_frame(3.5, &[2.0], &[1.0, 2.0]),
        Some(1)
    );
}

#[test]
fn invalid_or_empty_animation_does_not_select_a_frame() {
    for time in [f64::NAN, f64::INFINITY] {
        assert_eq!(select_texture_animation_frame(time, &[1.0], &[1.0]), None);
    }
    for durations in [vec![f32::NAN], vec![f32::INFINITY]] {
        assert_eq!(
            select_texture_animation_frame(0.0, &durations, &[1.0]),
            None
        );
    }
    assert_eq!(select_texture_animation_frame(0.0, &[1.0], &[]), None);
    assert_eq!(
        select_texture_animation_frame(0.0, &[1.0], &[f32::NAN]),
        None
    );
}

#[test]
fn zero_cycle_and_zero_frame_durations_preserve_the_first_frame() {
    assert_eq!(select_texture_animation_frame(0.0, &[], &[1.0]), Some(0));
    assert_eq!(select_texture_animation_frame(1.0, &[0.0], &[0.0]), Some(0));
    assert_eq!(
        select_texture_animation_frame(0.0, &[1.0], &[0.0, 1.0]),
        Some(0)
    );
    assert_eq!(
        select_texture_animation_frame(-0.5, &[1.0], &[0.0, 1.0]),
        Some(0)
    );
}
