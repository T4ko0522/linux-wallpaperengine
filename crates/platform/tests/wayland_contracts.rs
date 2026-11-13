use wallpaperengine_platform::wayland::bind_version;
#[test]
fn advertised_versions_bound_and_missing_globals_diagnosed() {
    assert_eq!(bind_version("wl_output", Some(3), 1, 4).unwrap(), 3);
    assert_eq!(bind_version("wl_output", Some(7), 1, 4).unwrap(), 4);
    assert!(bind_version("zwlr_layer_shell_v1", None, 1, 4).is_err());
    assert!(bind_version("wl_compositor", Some(2), 3, 6).is_err());
}

#[test]
fn configure_is_logical_size_and_scale_is_checked_separately() {
    use wallpaperengine_platform::wayland::BufferSize;
    let size = BufferSize::new((1080, 1920), 2).unwrap();
    assert_eq!(size.logical, (1080, 1920));
    assert_eq!(size.pixels, (2160, 3840));
    assert!(BufferSize::new((0, 100), 1).is_err());
    assert!(BufferSize::new((u32::MAX, 100), 2).is_err());
    assert!(BufferSize::new((100, 100), 0).is_err());
}

#[test]
fn frame_gate_rejects_duplicates_old_generations_and_limits_fast_outputs() {
    use std::time::Duration;
    use wallpaperengine_platform::wayland::FrameGate;
    let mut old = FrameGate::new(41, 60).unwrap();
    let token = old.present(Duration::ZERO).unwrap();
    assert!(old.present(Duration::from_secs(1)).is_none());
    assert!(old.complete(token));
    assert!(!old.complete(token));
    assert!(old.present(Duration::from_millis(3)).is_none());
    assert!(old.present(Duration::from_millis(17)).is_some());
    let mut new = FrameGate::new(42, 30).unwrap();
    let fresh = new.present(Duration::ZERO).unwrap();
    assert!(!new.complete(token));
    assert!(new.complete(fresh));
    assert!(new.present(Duration::from_millis(17)).is_none());
    assert!(FrameGate::new(1, 0).is_err());
}

#[test]
fn frame_ready_before_deadline_exposes_timer_wakeup() {
    use std::time::Duration;
    use wallpaperengine_platform::wayland::FrameGate;
    let mut gate = FrameGate::new(1, 30).unwrap();
    let token = gate.present(Duration::ZERO).unwrap();
    assert_eq!(gate.deadline(), None);
    gate.complete(token);
    assert_eq!(gate.deadline(), Some(Duration::from_secs_f64(1.0 / 30.0)));
}
#[test]
fn preferred_scale_received_before_configure_is_preserved() {
    use wallpaperengine_platform::wayland::SurfaceConfiguration;
    let mut configuration = SurfaceConfiguration::default();
    configuration.preferred_scale(2).unwrap();
    assert_eq!(
        configuration.configure((1080, 1920), 1).unwrap().pixels,
        (2160, 3840)
    );
    assert_eq!(configuration.configure((1200, 800), 3).unwrap().scale, 2);
    assert!(configuration.preferred_scale(0).is_err());
    assert_eq!(configuration.configure((1200, 800), 1).unwrap().scale, 2);
}
