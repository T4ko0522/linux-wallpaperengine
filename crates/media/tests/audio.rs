use wallpaperengine_media::AudioMix;
#[test]
fn preparing_stays_silent_and_mute_overrides_gain() {
    let mut mix = AudioMix::new(0.8, false).unwrap();
    assert_eq!(mix.effective_percent(), 0.0);
    mix.set_gain(0.5).unwrap();
    assert!((mix.effective_percent() - 63.49604207872798).abs() < 1e-10);
    mix.set_muted(true);
    assert_eq!(mix.effective_percent(), 0.0);
    assert!(mix.set_gain(f64::NAN).is_err());
}

#[test]
fn linear_pcm_fade_keeps_the_existing_individual_volume_curve() {
    // These are the established gain=1 PCM levels after mpv's volume response.
    for (volume, baseline) in [
        (0., 0.),
        (15. / 128., 0.0016093254089355469),
        (0.5, 0.125),
        (0.8, 0.512),
        (1., 1.),
    ] {
        let mut mix = AudioMix::new(volume, false).unwrap();
        for gain in [0., 0.001, 0.125, 0.5, 1.] {
            mix.set_gain(gain).unwrap();
            let native_pcm_gain = (mix.effective_percent() / 100.).powi(3);
            assert!(
                (native_pcm_gain - baseline * gain).abs() < 1e-12,
                "volume={volume}, gain={gain}: native PCM gain={native_pcm_gain}"
            );
        }
        mix.set_muted(true);
        for gain in [1., 0.125, 0., 0.5] {
            mix.set_gain(gain).unwrap();
            assert_eq!(mix.effective_percent(), 0.);
        }
        mix.set_muted(false);
        assert!(((mix.effective_percent() / 100.).powi(3) - baseline * 0.5).abs() < 1e-12);
    }
}

#[test]
fn invalid_audio_values_leave_the_last_valid_mix_unchanged() {
    for invalid in [f64::NAN, f64::INFINITY, -0.01, 1.01] {
        assert!(AudioMix::new(invalid, false).is_err());
        let mut mix = AudioMix::new(0.8, false).unwrap();
        mix.set_gain(0.125).unwrap();
        let previous = mix.effective_percent();
        assert!(mix.set_gain(invalid).is_err());
        assert_eq!(mix.effective_percent(), previous);
    }
}
