use wallpaperengine_media::web::{AudioGain, AudioStream};

#[test]
fn rejects_invalid_identity_and_gain() {
    assert!(AudioStream::new(0, 1).is_err());
    assert!(AudioStream::new(1, 0).is_err());
    assert!(AudioGain::new(f32::NAN, 1.0, false).is_err());
    assert!(AudioGain::new(1.0, 1.1, false).is_err());
}

fn probe(mode: &str) {
    let binary =
        std::env::var_os("LWE_AUDIO_MAIN_PROBE").expect("build dedicated main fixture first");
    assert!(
        std::process::Command::new(binary)
            .arg(mode)
            .status()
            .unwrap()
            .success()
    );
}
#[test]
#[ignore = "requires dedicated private PulseAudio and main-thread probe"]
fn isolated_cef_to_sdl_sink() {
    probe("cef");
}
#[test]
#[ignore = "requires SDL dummy and main-thread probe"]
fn main_service_lifecycle_contracts() {
    probe("contracts");
}
#[test]
#[ignore = "requires deliberately invalid SDL driver and main-thread probe"]
fn main_service_native_open_failure() {
    probe("open-failure");
}
