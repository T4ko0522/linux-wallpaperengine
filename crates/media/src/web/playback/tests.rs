use super::*;
use crate::web::{ImagePool, StopReason};
use std::{fs::OpenOptions, os::unix::fs::FileExt, sync::mpsc, time::Instant};

fn wait(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !done() {
        assert!(
            Instant::now() < deadline,
            "worker did not reach expected state"
        );
        thread::sleep(Duration::from_millis(1));
    }
}
type PointerCall = (i32, i32, Option<(u8, bool)>, bool);
struct Fake {
    pool: ImagePool,
    extent: Extent,
    generation: u64,
    number: u64,
    stopping: bool,
    panic_once: bool,
    panic_on_drop: bool,
    failure: Arc<AtomicBool>,
    pointer: Option<mpsc::Sender<PointerCall>>,
    properties: Option<mpsc::Sender<serde_json::Value>>,
    environment: Option<mpsc::Sender<serde_json::Value>>,
    pauses: Option<mpsc::Sender<bool>>,
    drop_gate: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
}
impl Fake {
    fn new(budget: SharedBudget) -> Self {
        Self {
            pool: ImagePool::new(256, budget).unwrap(),
            extent: Extent::new(4, 4).unwrap(),
            generation: 1,
            number: 0,
            stopping: false,
            panic_once: false,
            panic_on_drop: false,
            failure: Arc::new(AtomicBool::new(false)),
            pointer: None,
            properties: None,
            environment: None,
            pauses: None,
            drop_gate: None,
        }
    }
}
impl Drop for Fake {
    fn drop(&mut self) {
        assert!(!self.panic_on_drop, "injected destructor panic");
        if let Some((entered, gate)) = self.drop_gate.take() {
            entered.send(()).unwrap();
            gate.recv().unwrap();
        }
    }
}
impl Source for Fake {
    fn poll(&mut self) -> io::Result<Option<Shutdown>> {
        if self.failure.load(Ordering::Acquire) {
            self.stopping = true;
        }
        if std::mem::take(&mut self.panic_once) {
            panic!("injected owner panic");
        }
        Ok(
            (self.stopping && self.pool.readers_finished()).then_some(Shutdown {
                reason: StopReason::Graceful,
                worker_status: 0,
            }),
        )
    }
    fn stop(&mut self) -> io::Result<()> {
        self.stopping = true;
        Ok(())
    }
    fn pause(&mut self, paused: bool) -> io::Result<()> {
        if let Some(sender) = &self.pauses {
            sender.send(paused).unwrap();
        }
        Ok(())
    }
    fn resize(&mut self, extent: Extent) -> io::Result<()> {
        self.extent = extent;
        self.generation += 1;
        Ok(())
    }
    fn pointer(
        &mut self,
        x: i32,
        y: i32,
        button: Option<(u8, bool)>,
        leave: bool,
    ) -> io::Result<()> {
        if let Some(sender) = &self.pointer {
            sender.send((x, y, button, leave)).unwrap();
        }
        Ok(())
    }
    fn environment(&mut self, environment: serde_json::Value) -> io::Result<()> {
        if let Some(sender) = &self.environment {
            sender.send(environment).unwrap();
        }
        Ok(())
    }
    fn properties(&mut self, properties: serde_json::Value) -> io::Result<()> {
        if let Some(sender) = &self.properties {
            sender.send(properties).unwrap();
        }
        Ok(())
    }
    fn frame(&mut self) -> io::Result<Option<Frame>> {
        if self.stopping {
            return Ok(None);
        }
        self.number += 1;
        let file = OpenOptions::new()
            .write(true)
            .open(format!("/proc/self/fd/{}", self.pool.fd()))?;
        let mut metadata = Vec::new();
        for value in [
            1,
            self.extent.width(),
            self.extent.height(),
            self.extent.width() * 4,
            0,
        ] {
            metadata.extend(u32::to_le_bytes(value));
        }
        for value in [self.generation, self.number, self.extent.byte_len() as u64] {
            metadata.extend(u64::to_le_bytes(value));
        }
        file.write_all_at(&metadata, 68)?;
        file.write_all_at(&vec![42; self.extent.byte_len()], 256)?;
        file.write_all_at(&2u32.to_le_bytes(), 64)?;
        self.pool.latest(self.generation, self.extent)
    }
    fn pcm(&mut self) -> io::Result<Option<PcmPacket>> {
        Ok(None)
    }
    fn pcm_status(&self) -> PcmStatus {
        PcmStatus::default()
    }
    fn loaded(&self) -> bool {
        true
    }
    fn failed(&self) -> bool {
        self.failure.load(Ordering::Acquire)
    }
    fn discard_pcm(&mut self) -> io::Result<bool> {
        Ok(false)
    }
    fn cleanup_unverified(&self) -> bool {
        false
    }
}
static TEST_ADMISSION: Mutex<()> = Mutex::new(());

fn start(spawn: impl FnOnce() -> io::Result<Fake> + Send + 'static) -> Playback {
    let _admission = TEST_ADMISSION.lock().unwrap();
    Playback::start_with(
        RequestIdentity::new(17).unwrap(),
        Extent::new(4, 4).unwrap(),
        256,
        move |_| spawn(),
        PlaybackAudio::Silent,
        SharedBudget::default(),
    )
    .unwrap()
}
fn take(playback: &mut Playback) -> PlaybackFrame {
    let mut frame = None;
    wait(|| {
        frame = playback.latest_frame().unwrap_or(None);
        frame.is_some()
    });
    frame.unwrap()
}
#[test]
fn held_frame_delays_cleanup_independently_of_unrelated_budget() {
    let budget = SharedBudget::default();
    let other = ImagePool::new(64, budget.clone()).unwrap();
    let fake = Fake::new(budget.clone());
    let mut playback = start(|| Ok(fake));
    let frame = take(&mut playback);
    let receipt = playback.stop();
    drop(playback);
    thread::sleep(Duration::from_millis(30));
    assert_eq!(receipt.poll(), StopProgress::Pending);
    assert!(!receipt.worker_finished());
    assert_eq!(frame.frame.pixels(), &[42; 64]);
    drop(frame);
    wait(|| receipt.poll() == StopProgress::Completed);
    let status = receipt.status().unwrap();
    assert_eq!(status.audio, PlaybackAudioState::Stopped);
    assert_eq!(status.shutdown.unwrap().reason, StopReason::Graceful);
    assert_eq!(budget.cpu_used(), 448);
    drop(other);
    assert_eq!(budget.cpu_used(), 0);
}
#[test]
fn blocked_start_and_full_mailbox_cannot_block_stop_or_claim_completion() {
    let (entered, ready) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let fake = Fake::new(SharedBudget::default());
    let playback = start(move || {
        entered.send(()).unwrap();
        gate.recv().unwrap();
        Ok(fake)
    });
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    let guard = playback.receipt.shared.mailbox.lock().unwrap();
    assert_eq!(
        playback.poll().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    let receipt = playback.stop();
    assert_eq!(receipt.poll(), StopProgress::Pending);
    drop(guard);
    drop(playback);
    release.send(()).unwrap();
    wait(|| receipt.poll() == StopProgress::Completed);
}
#[test]
fn owner_panic_is_distinct_from_verified_cleanup_and_actual_closure_exit() {
    let mut fake = Fake::new(SharedBudget::default());
    fake.panic_once = true;
    let playback = start(|| Ok(fake));
    let receipt = playback.stop_receipt();
    wait(|| receipt.worker_finished());
    assert_eq!(receipt.failure(), Some(PlaybackFailure::OwnerPanic));
    assert_eq!(receipt.poll(), StopProgress::Completed);
}
#[test]
fn resize_acceptance_invalidates_readiness_and_old_frame_immediately() {
    let fake = Fake::new(SharedBudget::default());
    let mut playback = start(|| Ok(fake));
    wait(|| playback.poll().is_ok_and(|s| s.image_ready));
    // Any observable ready image must belong to the newly accepted epoch.
    let target = Extent::new(8, 8).unwrap();
    let epoch = loop {
        if let Ok(epoch) = playback.resize(target) {
            break epoch;
        }
    };
    let state = loop {
        if let Ok(state) = playback.poll() {
            break state;
        }
    };
    assert!(
        !state.image_ready || state.resize_epoch == epoch,
        "old image must not be advertised ready for accepted resize"
    );
    let frame = take(&mut playback);
    assert_eq!(frame.resize_epoch, epoch);
    assert_eq!(frame.request.get(), 17);
    assert_eq!(frame.frame.extent(), target);
    drop(frame);
    let receipt = playback.stop();
    wait(|| receipt.poll() == StopProgress::Completed);
}

#[test]
fn thousands_of_resizes_coalesce_while_start_is_blocked() {
    let (entered, ready) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let fake = Fake::new(SharedBudget::default());
    let mut playback = start(move || {
        entered.send(()).unwrap();
        gate.recv().unwrap();
        Ok(fake)
    });
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    for i in 0..1000 {
        let size = if i == 999 { 8 } else { 2 + i % 3 };
        assert_eq!(
            playback.resize(Extent::new(size, size).unwrap()).unwrap(),
            u64::from(i) + 1
        );
        playback
            .set_gain(AudioGain::new(1.0, 0.5, i % 2 == 0).unwrap())
            .unwrap();
    }
    release.send(()).unwrap();
    let frame = take(&mut playback);
    assert_eq!(frame.resize_epoch, 1000);
    assert_eq!(frame.frame.extent(), Extent::new(8, 8).unwrap());
    assert_eq!(
        frame.frame.generation(),
        2,
        "only latest resize must reach native session"
    );
    drop(frame);
    let receipt = playback.stop();
    wait(|| receipt.poll() == StopProgress::Completed);
}

#[test]
fn session_receipt_does_not_complete_before_worker_destructor_returns() {
    let (entered, reached_drop) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.drop_gate = Some((entered, gate));
    let mut playback = start(|| Ok(fake));
    drop(take(&mut playback));
    let receipt = playback.stop();
    reached_drop.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(receipt.poll(), StopProgress::Pending);
    assert!(!receipt.worker_finished());
    release.send(()).unwrap();
    wait(|| receipt.poll() == StopProgress::Completed);
}

#[test]
fn session_failure_is_published_before_external_frame_release() {
    let fake = Fake::new(SharedBudget::default());
    let failure = fake.failure.clone();
    let mut playback = start(|| Ok(fake));
    let frame = take(&mut playback);
    // Leave another latest frame inside the worker mailbox.
    wait(|| playback.receipt.shared.lock().latest.is_some());
    failure.store(true, Ordering::Release);
    let receipt = playback.stop_receipt();
    wait(|| receipt.failure() == Some(PlaybackFailure::Session));
    assert_eq!(receipt.poll(), StopProgress::Pending);
    drop(frame);
    wait(|| receipt.poll() == StopProgress::Completed);
}

#[test]
fn destructor_panic_is_owner_failure_without_verified_completion() {
    let mut fake = Fake::new(SharedBudget::default());
    fake.panic_on_drop = true;
    let mut playback = start(|| Ok(fake));
    drop(take(&mut playback));
    let receipt = playback.stop();
    wait(|| receipt.worker_finished());
    assert_eq!(receipt.failure(), Some(PlaybackFailure::OwnerPanic));
    assert_eq!(receipt.poll(), StopProgress::Unverified);
}

#[test]
fn coalesced_image_peak_stays_bounded_and_tight_budget_fails_explicitly() {
    // 256-byte header + three 256-byte slots + two 4x4 snapshots.
    let budget = SharedBudget::new(1152);
    let fake = Fake::new(budget.clone());
    let playback = start(|| Ok(fake));
    wait(|| playback.poll().is_ok_and(|s| s.image_ready));
    thread::sleep(Duration::from_millis(40));
    assert_eq!(playback.stop_receipt().failure(), None);
    assert!(budget.used() <= 1152);
    let receipt = playback.stop();
    wait(|| receipt.poll() == StopProgress::Completed);
    assert_eq!(budget.used(), 0);

    let budget = SharedBudget::new(1088); // mapping + only one snapshot
    let fake = Fake::new(budget.clone());
    let playback = start(|| Ok(fake));
    let receipt = playback.stop_receipt();
    wait(|| receipt.worker_finished());
    assert_eq!(receipt.failure(), Some(PlaybackFailure::Session));
    assert_eq!(receipt.poll(), StopProgress::Completed);
    assert_eq!(budget.used(), 0);
}

#[test]
fn process_worker_capacity_is_bounded_and_all_stops_bypass_it() {
    // The process-wide limit needs a process-wide test boundary, otherwise
    // parallel tests may legitimately consume capacity during this assertion.
    if std::env::var_os("LWE_PLAYBACK_CAPACITY_CHILD").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "web::playback::tests::process_worker_capacity_is_bounded_and_all_stops_bypass_it",
                "--test-threads=1",
            ])
            .env("LWE_PLAYBACK_CAPACITY_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let mut workers = Vec::new();
    let mut releases = Vec::new();
    for _ in 0..65 {
        let (entered, ready) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let result = Playback::start_with(
            RequestIdentity::new(99).unwrap(),
            Extent::new(4, 4).unwrap(),
            256,
            move |_| {
                entered.send(()).unwrap();
                gate.recv().unwrap();
                Ok(Fake::new(SharedBudget::default()))
            },
            PlaybackAudio::Silent,
            SharedBudget::default(),
        );
        match result {
            Ok(playback) => {
                ready.recv_timeout(Duration::from_secs(3)).unwrap();
                workers.push(playback);
                releases.push(release);
            }
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                break;
            }
        }
    }
    assert_eq!(workers.len(), 64);
    let receipts: Vec<_> = workers.iter().map(Playback::stop).collect();
    for receipt in &receipts {
        assert_eq!(receipt.poll(), StopProgress::Pending);
    }
    drop(workers);
    for release in releases {
        release.send(()).unwrap();
    }
    wait(|| receipts.iter().all(|r| r.poll() == StopProgress::Completed));
}

#[test]
fn startup_panic_without_cleanup_proof_never_completes() {
    let playback = start(|| panic!("injected startup panic"));
    let receipt = playback.stop_receipt();
    wait(|| receipt.worker_finished());
    assert_eq!(receipt.failure(), Some(PlaybackFailure::OwnerPanic));
    assert_eq!(receipt.poll(), StopProgress::Unverified);
}

#[test]
fn cancellation_before_native_start_drops_capture_and_detects_drop_panic() {
    for panic_on_drop in [false, true] {
        let mut fake = Fake::new(SharedBudget::default());
        fake.panic_on_drop = panic_on_drop;
        let called = Arc::new(AtomicBool::new(false));
        let native_called = called.clone();
        let shared = Arc::new(Shared::new(
            RequestIdentity::new(21).unwrap(),
            Extent::new(4, 4).unwrap(),
            &PlaybackAudio::Silent,
        ));
        shared.stop.store(true, Ordering::Release);
        let playback = {
            let _admission = TEST_ADMISSION.lock().unwrap();
            Playback::launch(
                shared,
                256,
                move |_| {
                    native_called.store(true, Ordering::Release);
                    Ok(fake)
                },
                PlaybackAudio::Silent,
                SharedBudget::default(),
            )
            .unwrap()
        };
        let receipt = playback.stop_receipt();
        wait(|| receipt.worker_finished());
        assert!(!called.load(Ordering::Acquire));
        assert_eq!(playback.poll().unwrap().audio, PlaybackAudioState::Stopped);
        if panic_on_drop {
            assert_eq!(receipt.failure(), Some(PlaybackFailure::OwnerPanic));
            assert_eq!(receipt.poll(), StopProgress::Unverified);
        } else {
            assert_eq!(receipt.failure(), None);
            assert_eq!(receipt.poll(), StopProgress::Completed);
        }
    }
}

#[test]
fn property_differences_reach_the_session_without_untouched_values() {
    let (sender, receiver) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.properties = Some(sender);
    let mut playback = start(|| Ok(fake));
    let difference = serde_json::json!({"speed":{"value":4.5}});
    wait(|| match playback.set_properties(difference.clone()) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
        Err(error) => panic!("{error}"),
    });
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(3)).unwrap(),
        difference
    );
    assert_eq!(
        playback
            .set_properties(serde_json::json!({"large":"x".repeat(50 * 1024)}))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    let receipt = playback.stop();
    wait(|| receipt.poll() != StopProgress::Pending);
    assert_eq!(receipt.poll(), StopProgress::Completed);
}

#[test]
fn newer_spectrum_keeps_a_pending_media_notification() {
    let (resume, gate) = mpsc::channel();
    let (sender, receiver) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.environment = Some(sender);
    let mut playback = start(move || {
        gate.recv().unwrap();
        Ok(fake)
    });
    playback
        .set_environment(
            serde_json::json!({"media":{"properties":{"title":"track"}},"audio":[0]}),
            None,
        )
        .unwrap();
    playback
        .set_environment(serde_json::json!({"audio":[1]}), None)
        .unwrap();
    resume.send(()).unwrap();
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(3)).unwrap(),
        serde_json::json!({"media":{"properties":{"title":"track"}},"audio":[1]})
    );
    let receipt = playback.stop();
    wait(|| receipt.poll() != StopProgress::Pending);
    assert_eq!(receipt.poll(), StopProgress::Completed);
}

#[test]
fn pointer_click_positions_and_release_survive_pending_motion() {
    let (resume, gate) = mpsc::channel();
    let (sender, receiver) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.pointer = Some(sender);
    let mut playback = start(move || {
        gate.recv().unwrap();
        Ok(fake)
    });
    playback.pointer(10, 20, 0, true).unwrap();
    playback.pointer(11, 21, 1, true).unwrap();
    playback.pointer(12, 22, 1, true).unwrap();
    playback.pointer(12, 22, 0, false).unwrap();
    playback.pointer(50, 60, 6, true).unwrap();
    playback.pointer(50, 60, 0, false).unwrap();
    resume.send(()).unwrap();
    let mut calls = Vec::new();
    for _ in 0..10 {
        calls.push(receiver.recv_timeout(Duration::from_secs(3)).unwrap());
    }
    assert_eq!(
        calls,
        [
            (10, 20, None, false),
            (11, 21, Some((0, true)), false),
            (12, 22, None, false),
            (12, 22, Some((0, false)), false),
            (12, 22, None, true),
            (50, 60, Some((2, true)), false),
            (50, 60, Some((1, true)), false),
            (50, 60, Some((2, false)), false),
            (50, 60, Some((1, false)), false),
            (50, 60, None, true)
        ]
    );
    let receipt = playback.stop();
    wait(|| receipt.poll() != StopProgress::Pending);
    assert_eq!(receipt.poll(), StopProgress::Completed);
}

#[test]
fn artwork_refresh_reloads_a_reused_file_url_for_the_next_track() {
    use image::{ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;
    let path =
        std::env::temp_dir().join(format!("lwe-playback-artwork-{}.png", std::process::id()));
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(path.clone());
    let write_image = |color| {
        let mut encoded = Cursor::new(Vec::new());
        RgbaImage::from_pixel(2, 2, Rgba(color))
            .write_to(&mut encoded, ImageFormat::Png)
            .unwrap();
        std::fs::write(&path, encoded.into_inner()).unwrap();
    };
    write_image([255, 0, 0, 255]);
    let url = url::Url::from_file_path(&path).unwrap();
    let (sender, receiver) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.environment = Some(sender);
    let mut playback = start(|| Ok(fake));
    let mut refresh = |color| {
        wait(
            || match playback.set_environment(serde_json::json!({}), Some(url.as_str())) {
                Ok(()) => true,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
                Err(error) => panic!("{error}"),
            },
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let event = receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if event["media"]["thumbnail"]["thumbnail"] != "" {
                assert_eq!(event["media"]["thumbnail"]["primaryColor"], color);
                break;
            }
        }
    };
    refresh("#ff0000");
    write_image([0, 0, 255, 255]);
    refresh("#0000ff");
    let receipt = playback.stop();
    wait(|| receipt.poll() != StopProgress::Pending);
    assert_eq!(receipt.poll(), StopProgress::Completed);
}

#[test]
fn stale_artwork_is_discarded_while_frames_continue_during_download() {
    use std::{
        io::{Cursor, Read, Write},
        net::TcpListener,
    };
    let encode = |color| {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba(color))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    let red = encode([255, 0, 0, 255]);
    let blue = encode([0, 0, 255, 255]);
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/cover.png", server.local_addr().unwrap());
    let (accepted, ready) = mpsc::channel();
    let (resume, gate) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = [0; 4096];
        assert!(stream.read(&mut request).unwrap() > 0);
        accepted.send(()).unwrap();
        gate.recv_timeout(Duration::from_secs(3)).unwrap();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            red.len()
        )
        .unwrap();
        stream.write_all(&red).unwrap();
    });
    let (sender, receiver) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.environment = Some(sender);
    let mut playback = start(|| Ok(fake));
    wait(|| {
        playback
            .set_environment(serde_json::json!({}), Some(&url))
            .is_ok()
    });
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    let frame = take(&mut playback);
    assert_eq!(frame.frame.pixels()[0], 42);
    drop(frame);
    use base64::Engine;
    let latest = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(blue)
    );
    wait(|| {
        playback
            .set_environment(serde_json::json!({}), Some(&latest))
            .is_ok()
    });
    resume.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let event = receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        let thumbnail = &event["media"]["thumbnail"];
        if thumbnail["thumbnail"] != "" {
            assert_eq!(thumbnail["primaryColor"], "#0000ff");
            break;
        }
    }
    server.join().unwrap();
    let receipt = playback.stop();
    wait(|| receipt.poll() != StopProgress::Pending);
    assert_eq!(receipt.poll(), StopProgress::Completed);
}

#[test]
fn pause_during_startup_and_resume_reach_the_owned_session() {
    let (resume, gate) = mpsc::channel();
    let (sender, receiver) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.pauses = Some(sender);
    let mut playback = start(move || {
        gate.recv().unwrap();
        Ok(fake)
    });
    playback.set_paused(true).unwrap();
    resume.send(()).unwrap();
    assert!(receiver.recv_timeout(Duration::from_secs(3)).unwrap());
    wait(|| playback.set_paused(false).is_ok());
    assert!(!receiver.recv_timeout(Duration::from_secs(3)).unwrap());
    let receipt = playback.stop();
    wait(|| receipt.poll() != StopProgress::Pending);
    assert_eq!(receipt.poll(), StopProgress::Completed);
}
