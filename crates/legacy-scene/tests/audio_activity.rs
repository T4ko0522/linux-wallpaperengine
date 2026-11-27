use legacy_scene::media::AudioActivity;
use std::{
    fs::File,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        mpsc::{self, RecvTimeoutError},
    },
    time::Duration,
};

struct Playback(Child);

impl Drop for Playback {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "requires pacat and an isolated PulseAudio server with a null sink"]
fn external_playback_notifies_on_state_changes() {
    let sink = std::env::var("LWE_AUDIO_ACTIVITY_TEST_SINK").expect("name of private null sink");
    let server = std::env::var("PULSE_SERVER").expect("private PulseAudio socket");
    assert!(server.starts_with("unix:"));
    let (wake, events) = mpsc::sync_channel(4);
    let activity = AudioActivity::new(Arc::new(move || {
        let _ = wake.try_send(());
    }))
    .unwrap();
    assert_eq!(
        events.recv_timeout(Duration::from_millis(600)),
        Err(RecvTimeoutError::Timeout)
    );
    assert!(!activity.playing());

    let external = Playback(
        Command::new("pacat")
            .args(["--playback", "--raw", "--device", &sink])
            .stdin(File::open("/dev/zero").unwrap())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    events.recv_timeout(Duration::from_secs(4)).unwrap();
    assert!(activity.playing());
    assert_eq!(
        events.recv_timeout(Duration::from_millis(600)),
        Err(RecvTimeoutError::Timeout)
    );

    drop(external);
    events.recv_timeout(Duration::from_secs(4)).unwrap();
    assert!(!activity.playing());
    drop(activity);
    assert_eq!(
        events.recv_timeout(Duration::from_secs(1)),
        Err(RecvTimeoutError::Disconnected)
    );
}
