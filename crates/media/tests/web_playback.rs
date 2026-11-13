use std::time::{Duration, Instant};
use wallpaperengine_media::web::{
    Extent, Playback, PlaybackAudio, PlaybackFailure, RequestIdentity, SessionConfig, SharedBudget,
    StopProgress,
};

#[test]
fn invalid_start_is_asynchronous_and_reports_verified_local_cleanup() {
    let config = SessionConfig::new(
        "/missing/host".into(),
        "/missing/root".into(),
        Extent::new(4, 4).unwrap(),
    );
    let playback = Playback::start(
        RequestIdentity::new(7).unwrap(),
        config,
        SharedBudget::default(),
        PlaybackAudio::Silent,
    )
    .unwrap();
    let receipt = playback.stop_receipt();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !receipt.worker_finished() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(receipt.failure(), Some(PlaybackFailure::Startup));
    assert_eq!(receipt.poll(), StopProgress::Completed);
    assert_eq!(
        playback.poll().unwrap().audio,
        wallpaperengine_media::web::PlaybackAudioState::Stopped
    );
}
