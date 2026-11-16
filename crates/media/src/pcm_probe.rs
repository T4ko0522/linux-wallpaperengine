//! Explicit opt-in probe of the real mpv audio seam on a private Pulse sink.
use super::*;
use std::{fs, io::Write, path::PathBuf, time::Instant};

#[test]
#[ignore = "requires LWE_VIDEO_PCM_PROBE_DIR and an isolated /tmp/lwe-av-pulse-* Pulse server"]
fn private_pcm_linear_fade_preserves_volume_and_mute() {
    let server = std::env::var("PULSE_SERVER").expect("private Pulse server required");
    assert!(server.starts_with("unix:/tmp/lwe-av-pulse-"));
    assert_eq!(std::env::var("PULSE_SINK").unwrap(), "lwe_test");
    let root = PathBuf::from(std::env::var_os("LWE_VIDEO_PCM_PROBE_DIR").unwrap());
    assert!(root.is_absolute());
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join("controls.jsonl"))
        .unwrap();
    let mut log = std::io::BufWriter::new(file);
    let mut mark = |event: &str, volume: f64, gain: f64, muted: bool, frequency: u32| {
        let mut clock = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        assert_eq!(
            unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut clock) },
            0
        );
        serde_json::to_writer(&mut log, &serde_json::json!({"event":event,"mono_ns":clock.tv_sec as u64*1_000_000_000+clock.tv_nsec as u64,"volume":volume,"gain":gain,"muted":muted,"frequency":frequency})).unwrap();
        writeln!(log).unwrap();
    };
    fn hold(session: &mut VideoSession<'_>, duration: Duration) {
        let until = Instant::now() + duration;
        while Instant::now() < until {
            session.update().unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(session.controls_idle());
    }
    fn set(session: &mut VideoSession<'_>, volume: f64, gain: f64, muted: bool) {
        session.set_audio(volume, gain, muted).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while !session.controls_idle() {
            session.update().unwrap();
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            session
                .mpv
                .as_ref()
                .unwrap()
                .get_property::<bool>("mute")
                .unwrap(),
            muted
        );
    }
    fn ramp(session: &mut VideoSession<'_>, volume: f64, muted: bool, falling: bool) {
        let start = Instant::now();
        let mut final_sent = false;
        loop {
            session.update().unwrap();
            let elapsed = (start.elapsed().as_secs_f64() / 0.300).min(1.);
            if session.controls_idle() {
                let gain = if falling { 1. - elapsed } else { elapsed };
                session.set_audio(volume, gain, muted).unwrap();
                if elapsed == 1. {
                    final_sent = true;
                }
            }
            if final_sent && session.controls_idle() {
                break;
            }
            // The final command is acknowledged on the next iteration.
            if final_sent {
                let until = Instant::now() + Duration::from_secs(3);
                while !session.controls_idle() {
                    session.update().unwrap();
                    assert!(Instant::now() < until);
                    std::thread::sleep(Duration::from_millis(1));
                }
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            session
                .mpv
                .as_ref()
                .unwrap()
                .get_property::<bool>("mute")
                .unwrap(),
            muted
        );
    }
    for (volume, frequency) in [(1., 400), (0.5, 800), (15. / 128., 1200)] {
        let bytes = fs::read(root.join(format!("tone-{frequency}.wav"))).unwrap();
        let mut session = VideoSession::base(
            MemoryAsset::new(Arc::from(bytes)),
            volume,
            false,
            AudioOutput::System,
            "null",
        )
        .unwrap();
        session.load().unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !session.loaded {
            session.update().unwrap();
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
        // This is an audio-only control probe; actual Video readiness is tested
        // by the app's GL/window tests and playlist PCM measurements.
        session.state = State::Ready;
        session.play().unwrap();
        loop {
            session.update().unwrap();
            if let Ok(format) = session
                .mpv
                .as_ref()
                .unwrap()
                .get_property::<String>("audio-out-params/format")
            {
                assert_eq!(format, "float");
                assert_eq!(
                    session
                        .mpv
                        .as_ref()
                        .unwrap()
                        .get_property::<String>("current-ao")
                        .unwrap(),
                    "pulse"
                );
                break;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
        hold(&mut session, Duration::from_millis(600));
        mark("rise", volume, 0., false, frequency);
        ramp(&mut session, volume, false, false);
        mark("steady", volume, 1., false, frequency);
        hold(&mut session, Duration::from_millis(800));
        mark("fall", volume, 1., false, frequency);
        ramp(&mut session, volume, false, true);
        mark("zero", volume, 0., false, frequency);
        hold(&mut session, Duration::from_millis(600));
        if frequency == 800 {
            set(&mut session, volume, 1., false);
            hold(&mut session, Duration::from_millis(700));
            mark("mute", volume, 1., true, frequency);
            set(&mut session, volume, 1., true);
            hold(&mut session, Duration::from_millis(500));
            ramp(&mut session, volume, true, true);
            ramp(&mut session, volume, true, false);
            hold(&mut session, Duration::from_millis(500));
            mark("unmute_low", volume, 0.125, false, frequency);
            set(&mut session, volume, 0.125, false);
            hold(&mut session, Duration::from_millis(800));
            mark("unmute_full", volume, 1., false, frequency);
            set(&mut session, volume, 1., false);
            hold(&mut session, Duration::from_millis(800));
        }
        session.begin_stop().unwrap();
        let mut receipt = session.into_stop_receipt();
        let until = Instant::now() + Duration::from_secs(3);
        while !receipt.poll().unwrap() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
        mark("stopped", volume, 0., true, frequency);
    }
    log.flush().unwrap();
}
