use wallpaperengine_media::AudioMix;
#[test]
fn preparing_stays_silent_and_mute_overrides_gain() {
    let mut mix = AudioMix::new(0.8, false).unwrap();
    assert_eq!(mix.effective_percent(), 0.0);
    mix.set_gain(0.5).unwrap();
    assert_eq!(mix.effective_percent(), 40.0);
    mix.set_muted(true);
    assert_eq!(mix.effective_percent(), 0.0);
    assert!(mix.set_gain(f64::NAN).is_err());
}
