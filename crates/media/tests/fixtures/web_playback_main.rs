//! Dedicated process-main CEF/SDL integration probe; never run on a user's audio server.
use std::{
    collections::BTreeSet,
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use wallpaperengine_media::{
    audio_runtime::{AudioClient, AudioRuntime},
    web::{
        AudioGain, Extent, Frame, FrameUpdate, ImagePool, Playback, PlaybackAudio,
        PlaybackAudioState, PlaybackFailure, PlaybackFrame, PlaybackReceipt, RequestIdentity,
        SessionConfig, SharedBudget, StopProgress, StopReason,
    },
};

fn pause() {
    thread::sleep(Duration::from_millis(2));
}
fn deadline(seconds: u64) -> Instant {
    Instant::now() + Duration::from_secs(seconds)
}
fn check_time(end: Instant, what: &str) {
    assert!(Instant::now() < end, "timeout waiting for {what}");
}
fn phase(name: &str) {
    std::fs::write(std::env::var_os("LWE_AUDIO_PHASE").unwrap(), name).unwrap();
}
fn config(page: &str) -> SessionConfig {
    let mut cfg = SessionConfig::new(
        std::env::var_os("WALLPAPERENGINE_WEB_HOST").unwrap().into(),
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/web-playback")
            .join(page),
        Extent::new(32, 32).unwrap(),
    );
    cfg.slot_capacity = 64 * 64 * 4;
    cfg
}
fn start(id: u64, page: &str, budget: &SharedBudget, audio: PlaybackAudio) -> Playback {
    Playback::start(
        RequestIdentity::new(id).unwrap(),
        config(page),
        budget.clone(),
        audio,
    )
    .unwrap()
}
fn status(p: &Playback) -> wallpaperengine_media::web::PlaybackStatus {
    let end = deadline(5);
    loop {
        match p.poll() {
            Ok(status) => return status,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                check_time(end, "mailbox");
                pause();
            }
            Err(e) => panic!("poll: {e}"),
        }
    }
}
fn frame(p: &mut Playback, accept: impl Fn(&PlaybackFrame) -> bool) -> PlaybackFrame {
    let end = deadline(20);
    loop {
        if let Some(f) = p.latest_frame(None).unwrap_or(None) {
            if accept(&f) {
                return f;
            }
        }
        assert!(
            p.stop_receipt().failure().is_none(),
            "playback failed: {:?}",
            p.stop_receipt().failure()
        );
        check_time(end, "frame");
        pause();
    }
}
fn full(frame: &PlaybackFrame) -> &Frame {
    let FrameUpdate::Full(frame) = &frame.frame else {
        panic!("no upload base was supplied");
    };
    frame
}
fn finish(r: &PlaybackReceipt) {
    let end = deadline(20);
    loop {
        match r.poll() {
            StopProgress::Completed => break,
            StopProgress::Unverified => panic!("cleanup not proven; failure={:?}", r.failure()),
            StopProgress::Pending => {}
        }
        check_time(end, "cleanup");
        pause();
    }
    assert!(r.worker_finished());
}
fn gain(p: &mut Playback, gain: AudioGain) {
    let end = deadline(5);
    loop {
        match p.set_gain(gain) {
            Ok(()) => break,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                check_time(end, "gain");
                pause();
            }
            Err(e) => panic!("gain: {e}"),
        }
    }
}
fn resize(p: &mut Playback, extent: Extent) -> u64 {
    let end = deadline(5);
    loop {
        match p.resize(extent) {
            Ok(epoch) => return epoch,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                check_time(end, "resize");
                pause();
            }
            Err(e) => panic!("resize: {e}"),
        }
    }
}
fn wait_state(p: &Playback, expected: PlaybackAudioState) {
    let end = deadline(20);
    loop {
        let state = status(p);
        if state.audio == expected {
            return;
        }
        assert!(
            p.stop_receipt().failure().is_none(),
            "audio failed: {:?}; state={state:?}",
            p.stop_receipt().failure()
        );
        check_time(end, "audio state");
        pause();
    }
}
fn maintain(p: &Playback, duration: Duration) {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        assert!(
            p.stop_receipt().failure().is_none(),
            "playback failure {:?}",
            p.stop_receipt().failure()
        );
        assert_ne!(status(p).audio, PlaybackAudioState::Failed);
        thread::sleep(Duration::from_millis(20));
    }
}
fn children() -> BTreeSet<u32> {
    let mut all = BTreeSet::new();
    for task in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
        if let Ok(contents) = std::fs::read_to_string(task.path().join("children")) {
            all.extend(
                contents
                    .split_whitespace()
                    .filter_map(|s| s.parse::<u32>().ok()),
            );
        }
    }
    all
}
fn fd_count() -> usize {
    std::fs::read_dir("/proc/self/fd").unwrap().count()
}

fn exercise(client: AudioClient, mode: &str) {
    let baseline_children = children();
    let budget = SharedBudget::default();
    let other = ImagePool::new(64, budget.clone()).unwrap();
    let unrelated = budget.cpu_used();
    if mode == "failure" {
        let p = start(1, "audio", &budget, PlaybackAudio::Enabled(client));
        let end = deadline(20);
        loop {
            if p.stop_receipt().failure() == Some(PlaybackFailure::Audio) {
                break;
            }
            check_time(end, "audio open failure");
            pause();
        }
        let r = p.stop();
        finish(&r);
        assert_eq!(status(&p).audio, PlaybackAudioState::Failed);
        drop(p);
        assert_eq!(r.failure(), Some(PlaybackFailure::Audio));
        assert_eq!(budget.cpu_used(), unrelated);
        println!("audio failure reported independently of verified cleanup");
        return;
    }
    phase("before_open");
    let mut still = start(
        11,
        "static",
        &budget,
        PlaybackAudio::Enabled(client.clone()),
    );
    let held = frame(&mut still, |f| {
        full(f).pixels().get(0..4) == Some(&[180, 120, 60, 255])
    });
    assert_eq!(held.request.get(), 11);
    let mut other_session = start(16, "static", &budget, PlaybackAudio::Silent);
    let other_frame = frame(&mut other_session, |f| {
        full(f).pixels().get(0..4) == Some(&[180, 120, 60, 255])
    });
    assert_eq!(budget.sessions(), 2);
    let created_children: BTreeSet<_> =
        children().difference(&baseline_children).copied().collect();
    assert!(
        !created_children.is_empty(),
        "expected dedicated CEF supervisor child"
    );
    println!("observed CEF supervisor children {created_children:?}");
    wait_state(&still, PlaybackAudioState::NoStream);
    maintain(&still, Duration::from_secs(3));
    let epoch = resize(&mut still, Extent::new(64, 64).unwrap());
    let resized = frame(&mut still, |f| {
        f.resize_epoch == epoch && full(f).extent() == Extent::new(64, 64).unwrap()
    });
    assert_eq!(
        full(&resized).pixels().get(0..4),
        Some(&[180, 120, 60, 255][..])
    );
    drop(resized);
    let receipt = still.stop();
    drop(still);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(
        receipt.poll(),
        StopProgress::Pending,
        "held snapshot must delay cleanup"
    );
    assert_eq!(
        full(&held).pixels().get(0..4),
        Some(&[180, 120, 60, 255][..])
    );
    drop(held);
    finish(&receipt);
    assert_eq!(receipt.failure(), None);
    assert_eq!(
        budget.sessions(),
        1,
        "first receipt must not wait on second session"
    );
    assert!(budget.cpu_used() > unrelated);
    assert_eq!(
        full(&other_frame).pixels().get(0..4),
        Some(&[180, 120, 60, 255][..])
    );
    assert!(other_session.stop_receipt().failure().is_none());
    let other_receipt = other_session.stop();
    drop(other_session);
    drop(other_frame);
    finish(&other_receipt);
    assert_eq!(other_receipt.failure(), None);
    assert_eq!(budget.cpu_used(), unrelated);
    println!(
        "static image/no-stream/resize/held frame, second session and unrelated budget: verified"
    );

    let mut moving = start(12, "animated", &budget, PlaybackAudio::Silent);
    let first = frame(&mut moving, |f| {
        [Some(&[60, 30, 210, 255][..]), Some(&[60, 210, 30, 255][..])]
            .contains(&full(f).pixels().get(0..4))
    });
    let color = full(&first).pixels()[0..4].to_vec();
    let number = first.frame.id().number;
    drop(first);
    let later = frame(&mut moving, |f| {
        f.frame.id().number > number && full(f).pixels()[0..4] != color
    });
    println!(
        "animated color changed with frame numbers {number} -> {}",
        later.frame.id().number
    );
    drop(later);
    let receipt = moving.stop();
    finish(&receipt);
    assert_eq!(
        status(&moving).shutdown.unwrap().reason,
        StopReason::Graceful
    );
    drop(moving);
    assert_eq!(receipt.failure(), None);
    assert_eq!(budget.cpu_used(), unrelated);

    let mut silent = start(15, "audio", &budget, PlaybackAudio::Silent);
    let first = frame(&mut silent, |_| true);
    drop(first);
    let end = deadline(20);
    while status(&silent).pcm_packets < 5 {
        assert!(silent.stop_receipt().failure().is_none());
        check_time(end, "silent PCM start");
        pause();
    }
    let before = status(&silent).pcm_packets;
    phase("silent");
    maintain(&silent, Duration::from_secs(3));
    let after = status(&silent).pcm_packets;
    assert_eq!(status(&silent).audio, PlaybackAudioState::Silent);
    assert!(
        after >= before + 100,
        "silent PCM draining {before} -> {after}"
    );
    println!("silent playback continued draining PCM {before} -> {after}");
    let receipt = silent.stop();
    drop(silent);
    finish(&receipt);
    assert_eq!(receipt.failure(), None);
    assert_eq!(budget.cpu_used(), unrelated);

    let mut audible = start(13, "audio", &budget, PlaybackAudio::Enabled(client.clone()));
    let first = frame(&mut audible, |_| true);
    drop(first);
    wait_state(&audible, PlaybackAudioState::Ready);
    phase("zero");
    let before = status(&audible).pcm_packets;
    // No frame retrieval for three seconds: no render-tick-driven PCM pumping.
    maintain(&audible, Duration::from_secs(3));
    let after = status(&audible).pcm_packets;
    assert!(
        after >= before + 100,
        "independent drain: {before} -> {after}"
    );
    println!("stalled renderer PCM packets {before} -> {after}");
    for (name, v, muted) in [
        ("half", 0.5, false),
        ("full", 1.0, false),
        ("muted", 1.0, true),
    ] {
        gain(&mut audible, AudioGain::new(1.0, v, muted).unwrap());
        phase(name);
        maintain(&audible, Duration::from_secs(3));
    }
    let receipt = audible.stop();
    drop(audible);
    finish(&receipt);
    assert_eq!(receipt.failure(), None);
    phase("stopped");
    thread::sleep(Duration::from_secs(3));
    assert_eq!(budget.cpu_used(), unrelated);

    let mut restarted = start(14, "restart", &budget, PlaybackAudio::Enabled(client));
    wait_state(&restarted, PlaybackAudioState::Ready);
    let initial = status(&restarted).audio_stream.expect("first audio stream");
    gain(&mut restarted, AudioGain::new(1.0, 1.0, false).unwrap());
    phase("restart_before");
    maintain(&restarted, Duration::from_secs(2));
    let end = deadline(20);
    let replacement = loop {
        let state = status(&restarted);
        if let Some(stream) = state.audio_stream {
            if stream != initial && state.audio == PlaybackAudioState::Ready {
                break stream;
            }
        }
        assert!(
            restarted.stop_receipt().failure().is_none(),
            "restart failed: {:?} state={state:?}",
            restarted.stop_receipt().failure()
        );
        check_time(end, "audio stream restart");
        pause();
    };
    println!("audio stream replacement {initial:?} -> {replacement:?}");
    phase("restart_after");
    maintain(&restarted, Duration::from_secs(2));
    let receipt = restarted.stop();
    drop(restarted);
    finish(&receipt);
    assert_eq!(receipt.failure(), None);
    assert_eq!(budget.cpu_used(), unrelated);
    drop(other);
    assert_eq!(budget.cpu_used(), 0);
    assert_eq!(budget.sessions(), 0);
    let end = deadline(5);
    loop {
        let current = children();
        if current == baseline_children {
            break;
        }
        check_time(end, "child processes reaped");
        pause();
    }
    for pid in created_children {
        assert!(
            !PathBuf::from(format!("/proc/{pid}")).exists(),
            "supervisor {pid} remains"
        );
    }
    println!("shared CPU/image/profile reservations and observed direct child processes: returned");
}

struct PumpGate {
    request_pause: AtomicBool,
    paused: AtomicBool,
}
impl PumpGate {
    fn set(&self, paused: bool) {
        self.request_pause.store(paused, Ordering::Release);
        let end = deadline(5);
        while self.paused.load(Ordering::Acquire) != paused {
            check_time(end, "main audio pump gate");
            pause();
        }
    }
}

fn exercise_stall(client: AudioClient, gate: Arc<PumpGate>) {
    gate.set(true);
    let budget = SharedBudget::default();
    let mut opening = start(21, "audio", &budget, PlaybackAudio::Enabled(client.clone()));
    let first = frame(&mut opening, |_| true);
    drop(first);
    let end = deadline(20);
    while status(&opening).audio_stream.is_none() {
        assert!(opening.stop_receipt().failure().is_none());
        check_time(end, "queued SDL open");
        pause();
    }
    assert_eq!(status(&opening).audio, PlaybackAudioState::Pending);
    let before = status(&opening).pcm_packets;
    thread::sleep(Duration::from_secs(2));
    let after = status(&opening).pcm_packets;
    assert!(
        after > before + 160,
        "PCM drain while open pending: {before} -> {after}"
    );
    assert_eq!(status(&opening).audio, PlaybackAudioState::Pending);
    assert_eq!(opening.stop_receipt().failure(), None);
    let begin = Instant::now();
    let receipt = opening.stop();
    let elapsed = begin.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "stop blocked: {elapsed:?}"
    );
    thread::sleep(Duration::from_millis(100));
    assert_eq!(receipt.poll(), StopProgress::Pending);
    gate.set(false);
    finish(&receipt);
    assert_eq!(receipt.failure(), None);
    assert_eq!(status(&opening).audio, PlaybackAudioState::Stopped);
    drop(opening);
    assert_eq!(budget.cpu_used(), 0);
    println!(
        "blocked SDL open: PCM {before} -> {after}, stop {elapsed:?}, cleanup verified after pump resumed"
    );

    let closing = start(22, "audio", &budget, PlaybackAudio::Enabled(client));
    wait_state(&closing, PlaybackAudioState::Ready);
    gate.set(true);
    let begin = Instant::now();
    let receipt = closing.stop();
    let elapsed = begin.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "stop blocked: {elapsed:?}"
    );
    thread::sleep(Duration::from_millis(100));
    assert_eq!(receipt.poll(), StopProgress::Pending);
    gate.set(false);
    finish(&receipt);
    assert_eq!(receipt.failure(), None);
    assert_eq!(status(&closing).audio, PlaybackAudioState::Stopped);
    drop(closing);
    assert_eq!(budget.cpu_used(), 0);
    assert_eq!(budget.sessions(), 0);
    println!("blocked SDL close: stop {elapsed:?}, cleanup verified after pump resumed");
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "normal".into());
    assert!(std::env::var("PULSE_SERVER").unwrap().contains("lwe-pcm-"));
    let before_fd = fd_count();
    let mut runtime = unsafe { AudioRuntime::new(4) }.unwrap();
    let client = runtime.client();
    let gate = Arc::new(PumpGate {
        request_pause: AtomicBool::new(mode == "stall"),
        paused: AtomicBool::new(false),
    });
    let worker_gate = gate.clone();
    let worker = thread::spawn(move || {
        if mode == "stall" {
            exercise_stall(client, worker_gate);
        } else {
            exercise(client, &mode);
        }
    });
    while !worker.is_finished() {
        if gate.request_pause.load(Ordering::Acquire) {
            gate.paused.store(true, Ordering::Release);
        } else {
            gate.paused.store(false, Ordering::Release);
            runtime.pump();
        }
        pause();
    }
    let result = worker.join();
    runtime.shutdown();
    let end = deadline(10);
    while !runtime.is_shutdown() {
        runtime.pump();
        check_time(end, "audio shutdown");
        pause();
    }
    let diagnostics = runtime.diagnostics();
    assert_eq!(diagnostics.owner_tid, std::process::id() as i32);
    assert_eq!(diagnostics.last_native_tid, diagnostics.owner_tid);
    assert_eq!(diagnostics.wrong_thread_calls, 0);
    assert_eq!(diagnostics.live_devices, 0);
    assert_eq!(diagnostics.outstanding, 0);
    drop(runtime);
    let after_fd = fd_count();
    assert!(
        after_fd <= before_fd,
        "FD leak: before={before_fd} after={after_fd}"
    );
    println!("main SDL diagnostics: {diagnostics:?}; fd {before_fd} -> {after_fd}");
    result.unwrap();
}
