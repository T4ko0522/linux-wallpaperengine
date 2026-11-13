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
struct Fake {
    pool: ImagePool,
    extent: Extent,
    generation: u64,
    number: u64,
    stopping: bool,
    panic_once: bool,
    panic_on_drop: bool,
    failure: Arc<AtomicBool>,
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
    fn resize(&mut self, extent: Extent) -> io::Result<()> {
        self.extent = extent;
        self.generation += 1;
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
