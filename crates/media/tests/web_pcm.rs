use wallpaperengine_media::web::PcmGain;

#[test]
fn pcm_starts_silent_and_mute_overrides_gain() {
    let mut gain = PcmGain::default();
    assert_eq!(gain.sample(0.75), 0.0);
    gain.set_gain(0.5).unwrap();
    assert_eq!(gain.sample(0.75), 0.375);
    gain.set_muted(true);
    gain.set_gain(1.0).unwrap();
    assert_eq!(gain.sample(0.75), 0.0);
    assert!(gain.set_gain(f32::NAN).is_err());
    assert!(gain.set_gain(-0.1).is_err());
    assert!(gain.set_gain(1.1).is_err());
}

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use wallpaperengine_media::web::{Extent, Session, SessionConfig, SharedBudget, StopReason};
fn session(budget: SharedBudget) -> Session {
    let host = std::env::var_os("WALLPAPERENGINE_WEB_HOST").expect("dedicated CEF host");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/web-host/fixtures/pcm");
    let mut config = SessionConfig::new(host.into(), root, Extent::new(32, 32).unwrap());
    config.slot_capacity = 64 * 64 * 4;
    Session::spawn(config, budget).unwrap()
}
fn stop(session: &mut Session) {
    session.request_stop().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(report) = session.poll().unwrap() {
            assert_eq!(
                report.reason,
                StopReason::Graceful,
                "{:?}",
                session.failure()
            );
            assert!(session.failure().is_none());
            break;
        }
        assert!(Instant::now() < deadline, "{:?}", session.failure());
        std::thread::sleep(Duration::from_millis(1));
    }
}
#[test]
#[ignore = "requires fixed CEF host and isolated audio environment"]
fn live_440hz_pcm_is_contiguous_across_resize_and_stops_before_receipt() {
    let budget = SharedBudget::default();
    let mut session = session(budget.clone());
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut count = 0;
    let mut crossings = 0;
    let mut previous = 0.0;
    let mut energy = 0.0;
    let mut stream = None;
    let gain = PcmGain::default();
    let mut output = [1.0; 960];
    while count < 120 {
        assert!(session.poll().unwrap().is_none(), "{:?}", session.failure());
        while let Some(packet) = session.next_pcm().unwrap() {
            assert_eq!(packet.sequence(), count + 1);
            assert_eq!(
                *stream.get_or_insert(packet.generation()),
                packet.generation()
            );
            packet.process(&gain, &mut output);
            assert!(output.iter().all(|&v| v == 0.0));
            // The capture can begin with silence while WebAudio starts. Measure
            // the final one-second window, keeping all 120 transport packets checked.
            for &value in packet.samples()[..480].iter().filter(|_| count >= 20) {
                if previous <= 0.0 && value > 0.0 {
                    crossings += 1;
                }
                previous = value;
                energy += f64::from(value).powi(2);
            }
            count += 1;
            if count == 40 {
                session.resize(Extent::new(48, 48).unwrap()).unwrap();
            }
            if count == 120 {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "PCM deadline: count={count} status={:?} failure={:?}",
            session.pcm_status(),
            session.failure()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let frequency = crossings as f64;
    assert!((frequency - 440.0).abs() < 5.0, "frequency={frequency}");
    assert!(
        energy > 100.0,
        "PCM must not be muted by browser suppression"
    );
    stop(&mut session);
    let status = session.pcm_status();
    assert!(!status.active);
    assert!(status.stops >= 1);
    std::thread::sleep(Duration::from_millis(100));
    assert!(session.next_pcm().unwrap().is_none());
    assert_eq!(session.pcm_status(), status);
    assert_eq!(budget.cpu_used(), 0);
    assert_eq!(budget.sessions(), 0);
    eprintln!(
        "packets={count} frequency={frequency} callbacks={} stops={} cpu=0",
        status.callbacks, status.stops
    );
}

fn first_packet(session: &mut Session) -> wallpaperengine_media::web::PcmPacket {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        assert!(session.poll().unwrap().is_none());
        if let Some(packet) = session.next_pcm().unwrap() {
            return packet;
        }
        assert!(
            Instant::now() < deadline,
            "PCM unavailable: {:?}",
            session.failure()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
#[test]
#[ignore = "requires fixed CEF host and isolated audio environment"]
fn held_packet_delays_receipt_and_survives_session_drop() {
    for drop_session in [false, true] {
        let budget = SharedBudget::default();
        let mut session = session(budget.clone());
        let packet = first_packet(&mut session);
        let samples = packet.samples().to_vec();
        session.request_stop().unwrap();
        if drop_session {
            drop(session);
            let deadline = Instant::now() + Duration::from_secs(10);
            while budget.sessions() != 0 {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
        } else {
            let until = Instant::now() + Duration::from_millis(500);
            while Instant::now() < until {
                assert!(
                    session.poll().unwrap().is_none(),
                    "held packet delays receipt"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(packet.samples(), samples);
            drop(packet);
            stop(&mut session);
            assert_eq!(budget.cpu_used(), 0);
            continue;
        }
        assert_eq!(packet.samples(), samples);
        assert_eq!(budget.used(), 0);
        assert_eq!(budget.cpu_used(), 3840);
        drop(packet);
        assert_eq!(budget.cpu_used(), 0);
    }
}
#[test]
#[ignore = "requires fixed CEF host and isolated audio environment"]
fn unconsumed_live_ring_overflow_is_reported_and_reaped() {
    let budget = SharedBudget::default();
    let mut session = session(budget.clone());
    drop(first_packet(&mut session));
    std::thread::sleep(Duration::from_millis(350));
    let deadline = Instant::now() + Duration::from_secs(10);
    let report = loop {
        if let Ok(Some(report)) = session.poll() {
            break report;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_ne!(report.reason, StopReason::Graceful);
    assert!(
        session.failure().unwrap().contains("code=1"),
        "{:?}",
        session.failure()
    );
    assert_eq!(budget.cpu_used(), 0);
    assert_eq!(budget.sessions(), 0);
}
#[test]
#[ignore = "requires fixed CEF host and isolated audio environment"]
fn suspended_stream_restarts_generation_and_new_session_gets_new_identity() {
    let budget = SharedBudget::default();
    let mut live = session(budget.clone());
    let first = first_packet(&mut live);
    let identity = first.session();
    let generation = first.generation();
    drop(first);
    live.set_properties(serde_json::json!({"paused": {"value": true}}))
        .unwrap();
    let silence_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        assert!(live.poll().unwrap().is_none());
        while live.next_pcm().unwrap().is_some() {}
        if live.pcm_status().stops > 0 {
            break;
        }
        assert!(
            Instant::now() < silence_deadline,
            "capture did not stop after WebAudio suspension"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    live.set_properties(serde_json::json!({"paused": {"value": false}}))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let packet = first_packet(&mut live);
        assert_eq!(packet.session(), identity);
        if packet.generation() > generation {
            assert_eq!(packet.sequence(), 1);
            break;
        }
        assert!(Instant::now() < deadline);
    }
    stop(&mut live);
    let mut next = session(budget.clone());
    let first = first_packet(&mut next);
    assert_ne!(first.session(), identity);
    assert_eq!(first.generation(), 1);
    drop(first);
    stop(&mut next);
    assert_eq!(budget.cpu_used(), 0);
}
