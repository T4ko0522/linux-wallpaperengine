use super::*;
use crate::web::{Frame, ImagePool, StopReason};
use std::{
    fs::OpenOptions,
    os::{fd::AsRawFd, unix::fs::FileExt},
    sync::mpsc,
    time::Instant,
};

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
    graceful_shutdown: Option<mpsc::Receiver<()>>,
    panic_once: bool,
    panic_on_drop: bool,
    frame_error: Option<&'static str>,
    host_error_on_frame: bool,
    stop_error: Option<&'static str>,
    failure: Arc<AtomicBool>,
    pointer: Option<mpsc::Sender<PointerCall>>,
    properties: Option<mpsc::Sender<serde_json::Value>>,
    environment: Option<mpsc::Sender<serde_json::Value>>,
    pauses: Option<mpsc::Sender<bool>>,
    resizes: Option<mpsc::Sender<(Extent, u64)>>,
    paints: Option<mpsc::Receiver<()>>,
    damage_on_second_paint: bool,
    mapped_gate: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    waiting: Option<mpsc::Sender<()>>,
    pcm_remaining: usize,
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
            graceful_shutdown: None,
            panic_once: false,
            panic_on_drop: false,
            frame_error: None,
            host_error_on_frame: false,
            stop_error: None,
            failure: Arc::new(AtomicBool::new(false)),
            pointer: None,
            properties: None,
            environment: None,
            pauses: None,
            resizes: None,
            paints: None,
            damage_on_second_paint: true,
            mapped_gate: None,
            waiting: None,
            pcm_remaining: 0,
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
        if self.failure.load(Ordering::Acquire)
            || self
                .graceful_shutdown
                .as_ref()
                .is_some_and(|shutdown| shutdown.try_recv().is_ok())
        {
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
        if let Some(reason) = self.stop_error.take() {
            return Err(io::Error::other(reason));
        }
        Ok(())
    }
    fn pause(&mut self, paused: bool) -> io::Result<()> {
        if let Some(sender) = &self.pauses {
            sender.send(paused).unwrap();
        }
        Ok(())
    }
    fn resize(&mut self, extent: Extent, generation: u64) -> io::Result<()> {
        self.extent = extent;
        self.generation = generation;
        if let Some(sender) = &self.resizes {
            sender.send((extent, generation)).unwrap();
        }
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
    fn frame(&mut self, request: FrameRequest) -> io::Result<Option<FrameUpdate>> {
        if let Some(reason) = self.frame_error.take() {
            if self.host_error_on_frame {
                self.failure.store(true, Ordering::Release);
            }
            return Err(io::Error::other(reason));
        }
        if self.stopping
            || self
                .paints
                .as_ref()
                .is_some_and(|gate| gate.try_recv().is_err())
        {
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
        let mut pixels = vec![42; self.extent.byte_len()];
        if self.paints.is_some() && self.damage_on_second_paint && self.number == 2 {
            for value in [1u32, 1, 1, 1] {
                metadata.extend(value.to_le_bytes());
            }
            pixels[20..24].fill(99);
        } else {
            metadata.extend([0; 16]);
        }
        file.write_all_at(&metadata, 68)?;
        file.write_all_at(&pixels, 256)?;
        file.write_all_at(&2u32.to_le_bytes(), 64)?;
        let frame = self
            .pool
            .latest_update(self.generation, self.extent, request)?;
        if matches!(&frame, Some(FrameUpdate::Mapped(_)))
            && let Some((entered, gate)) = self.mapped_gate.take()
        {
            entered.send(()).unwrap();
            gate.recv_timeout(Duration::from_secs(3)).unwrap();
        }
        Ok(frame)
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
    fn failure(&self) -> Option<&str> {
        self.failure
            .load(Ordering::Acquire)
            .then_some("injected Web host failure")
    }
    fn discard_pcm(&mut self) -> io::Result<bool> {
        let available = self.pcm_remaining != 0;
        self.pcm_remaining = self.pcm_remaining.saturating_sub(1);
        Ok(available)
    }
    fn cleanup_unverified(&self) -> bool {
        false
    }
    fn wait_for_activity(&self, wake: &Wake, retry: Option<Duration>) -> io::Result<()> {
        let retry = if let Some(waiting) = &self.waiting {
            waiting.send(()).unwrap();
            retry
        } else {
            // Existing fake producers use in-process test gates instead of an FD.
            Some(Duration::from_millis(2))
        };
        let timeout = retry.map_or(-1, |retry| i32::try_from(retry.as_millis()).unwrap());
        let mut fd = libc::pollfd {
            fd: wake.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut fd, 1, timeout) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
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
        frame = playback.latest_frame(None).unwrap_or(None);
        frame.is_some()
    });
    frame.unwrap()
}
fn full(frame: &PlaybackFrame) -> &Frame {
    let FrameUpdate::Full(frame) = &frame.frame else {
        panic!("no upload base was supplied");
    };
    frame
}

fn notified_image(playback: &mut Playback, uploaded: Option<FrameId>) -> PlaybackFrame {
    let mut frame = None;
    wait(|| match playback.latest_frame(uploaded) {
        Ok(image) => {
            frame = Some(image.expect("the notified image must be available"));
            true
        }
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
        Err(error) => panic!("cannot take the notified image: {error}"),
    });
    frame.unwrap()
}

#[test]
fn render_wakeup_follows_image_publication() {
    let (paint, gate) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.paints = Some(gate);
    let mut playback = start(move || Ok(fake));
    let (wake, events) = mpsc::channel();
    playback.set_render_wakeup(Arc::new(move || {
        let _ = wake.send(());
    }));
    events.recv_timeout(Duration::from_secs(3)).unwrap();

    paint.send(()).unwrap();
    events.recv_timeout(Duration::from_secs(3)).unwrap();
    let frame = notified_image(&mut playback, None);
    assert_eq!(full(&frame).pixels(), &[42; 64]);
    let receipt = playback.stop();
    drop(frame);
    wait(|| receipt.poll() == StopProgress::Completed);
}

#[test]
fn render_wakeup_exposes_natural_shutdown_before_worker_exit() {
    let (_paint, paints) = mpsc::channel();
    let (drop_started, dropping) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let (shutdown, requested) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.paints = Some(paints);
    fake.drop_gate = Some((drop_started, gate));
    fake.graceful_shutdown = Some(requested);
    let playback = start(move || Ok(fake));
    let receipt = playback.stop_receipt();
    let (wake, events) = mpsc::channel();
    playback.set_render_wakeup(Arc::new(move || {
        let _ = wake.send(());
    }));
    events.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(!playback.is_stopping());

    shutdown.send(()).unwrap();
    events.recv_timeout(Duration::from_secs(3)).unwrap();
    dropping.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(playback.is_stopping());
    assert_eq!(receipt.failure(), None);
    assert_eq!(receipt.poll(), StopProgress::Pending);
    release.send(()).unwrap();
    wait(|| receipt.poll() == StopProgress::Completed);
}

#[test]
fn acknowledged_upload_is_used_as_damage_base_without_another_poll() {
    let (paint, gate) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.paints = Some(gate);
    let mut playback = start(move || Ok(fake));
    let (wake, events) = mpsc::channel();
    playback.set_render_wakeup(Arc::new(move || {
        let _ = wake.send(());
    }));
    events.recv_timeout(Duration::from_secs(3)).unwrap();

    paint.send(()).unwrap();
    events.recv_timeout(Duration::from_secs(3)).unwrap();
    let first = notified_image(&mut playback, None);
    let base = first.frame.id();
    wait(|| playback.acknowledge_upload(base).is_ok());
    drop(first);

    paint.send(()).unwrap();
    events.recv_timeout(Duration::from_secs(3)).unwrap();
    let next = notified_image(&mut playback, Some(base));
    let FrameUpdate::Patch(patch) = &next.frame else {
        panic!("continuous paint must use the explicitly acknowledged upload");
    };
    assert!(patch.id().follows(base));
    assert_eq!(patch.pixels(), [99; 4]);
    let receipt = playback.stop();
    drop(next);
    wait(|| receipt.poll() == StopProgress::Completed);
}

#[test]
fn rejected_patch_recovers_the_same_paint_without_waiting_for_a_new_one() {
    let budget = SharedBudget::new(1024 + 64);
    let (paint, gate) = mpsc::channel();
    let mut fake = Fake::new(budget.clone());
    fake.paints = Some(gate);
    let mut playback = start(move || Ok(fake));
    paint.send(()).unwrap();
    let first = take(&mut playback);
    let base = first.frame.id();
    drop(first);
    wait(|| matches!(playback.latest_frame(Some(base)), Ok(None)));

    paint.send(()).unwrap();
    let mut pending = None;
    wait(|| {
        pending = playback.latest_frame(Some(base)).unwrap_or(None);
        pending.is_some()
    });
    let FrameUpdate::Patch(patch) = &pending.as_ref().unwrap().frame else {
        panic!("a continuous paint with damage should produce a patch");
    };
    let id = patch.id();
    assert!(id.follows(base));
    assert_eq!(patch.pixels(), [99; 4]);
    assert_eq!(budget.used(), 1024 + 4);

    wait(|| playback.request_full_frame(&mut pending).is_ok());
    assert!(pending.is_none());
    let recovered = take(&mut playback);
    assert_eq!(recovered.frame.id(), id);
    let mut expected = [42; 64];
    expected[20..24].fill(99);
    assert_eq!(full(&recovered).pixels(), expected);
    drop(recovered);
    let receipt = playback.stop();
    wait(|| receipt.poll() == StopProgress::Completed);
    assert_eq!(budget.used(), 0);
}

#[test]
fn mapped_paint_is_copied_when_the_consumer_changes_before_publication() {
    let (paint, gate) = mpsc::channel();
    let (entered, reading) = mpsc::channel();
    let (resume, publishing) = mpsc::channel();
    let (waiting, _waits) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.paints = Some(gate);
    fake.waiting = Some(waiting);
    fake.damage_on_second_paint = false;
    fake.mapped_gate = Some((entered, publishing));
    let mut playback = start(move || Ok(fake));
    paint.send(()).unwrap();
    playback.receipt.shared.wake.notify();
    let first = take(&mut playback);
    let base = first.frame.id();
    drop(first);
    wait(|| matches!(playback.latest_frame_for_upload(Some(base)), Ok(None)));

    paint.send(()).unwrap();
    playback.receipt.shared.wake.notify();
    reading.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(matches!(playback.latest_frame(Some(base)), Ok(None)));
    resume.send(()).unwrap();
    let mut recovered = None;
    wait(|| {
        recovered = playback.latest_frame(Some(base)).unwrap_or(None);
        recovered.is_some()
    });
    let recovered = recovered.unwrap();
    assert!(recovered.frame.id().follows(base));
    assert_eq!(full(&recovered).pixels(), &[42; 64]);
    drop(recovered);
    let receipt = playback.stop();
    wait(|| receipt.poll() == StopProgress::Completed);
}

#[test]
fn lost_upload_target_recovers_mapped_paint_and_stop_releases_the_next_slot() {
    let budget = SharedBudget::default();
    let (paint, gate) = mpsc::channel();
    let mut fake = Fake::new(budget.clone());
    fake.paints = Some(gate);
    fake.damage_on_second_paint = false;
    let mut playback = start(move || Ok(fake));
    paint.send(()).unwrap();
    let first = take(&mut playback);
    let base = first.frame.id();
    drop(first);
    wait(|| matches!(playback.latest_frame_for_upload(Some(base)), Ok(None)));
    paint.send(()).unwrap();
    let mut pending = None;
    wait(|| {
        pending = playback.latest_frame_for_upload(Some(base)).unwrap_or(None);
        pending.is_some()
    });
    let Some(PlaybackFrame {
        frame: FrameUpdate::Mapped(mapped),
        ..
    }) = pending.as_ref()
    else {
        panic!("expected a paint with a held slot");
    };
    let id = mapped.id();
    wait(|| playback.request_full_frame(&mut pending).is_ok());
    assert!(pending.is_none());
    let recovered = take(&mut playback);
    assert_eq!(recovered.frame.id(), id);
    assert_eq!(full(&recovered).pixels(), &[42; 64]);
    drop(recovered);

    wait(|| matches!(playback.latest_frame_for_upload(Some(id)), Ok(None)));
    paint.send(()).unwrap();
    wait(|| {
        pending = playback.latest_frame_for_upload(Some(id)).unwrap_or(None);
        pending.is_some()
    });
    assert!(matches!(
        pending.as_ref().unwrap().frame,
        FrameUpdate::Mapped(_)
    ));
    let receipt = playback.stop();
    assert_eq!(receipt.poll(), StopProgress::Pending);
    drop(pending);
    wait(|| receipt.poll() == StopProgress::Completed);
    assert_eq!(budget.used(), 0);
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
    assert_eq!(full(&frame).pixels(), &[42; 64]);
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
    assert_eq!(full(&frame).extent(), target);
    drop(frame);
    let receipt = playback.stop();
    wait(|| receipt.poll() == StopProgress::Completed);
}

#[test]
fn thousands_of_resizes_coalesce_while_start_is_blocked() {
    let (entered, ready) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let (resizes, received) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.resizes = Some(resizes);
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
    assert_eq!(full(&frame).extent(), Extent::new(8, 8).unwrap());
    assert_eq!(
        frame.frame.id().generation,
        1001,
        "the frame generation must encode the accepted resize epoch"
    );
    assert_eq!(
        received.try_iter().collect::<Vec<_>>(),
        [(Extent::new(8, 8).unwrap(), 1001)],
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
    let (paint, gate) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.paints = Some(gate);
    let failure = fake.failure.clone();
    let mut playback = start(move || Ok(fake));
    let (wake, events) = mpsc::channel();
    playback.set_render_wakeup(Arc::new(move || {
        let _ = wake.send(());
    }));
    events.recv_timeout(Duration::from_secs(3)).unwrap();
    paint.send(()).unwrap();
    events.recv_timeout(Duration::from_secs(3)).unwrap();
    let frame = notified_image(&mut playback, None);
    // Leave another latest frame inside the worker mailbox.
    paint.send(()).unwrap();
    events.recv_timeout(Duration::from_secs(3)).unwrap();
    let receipt = playback.stop_receipt();
    failure.store(true, Ordering::Release);
    events.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(playback.is_stopping());
    assert_eq!(receipt.failure(), Some(PlaybackFailure::Session));
    assert_eq!(receipt.failure_reason(), Some("injected Web host failure"));
    assert_eq!(receipt.poll(), StopProgress::Pending);
    drop(frame);
    wait(|| receipt.poll() == StopProgress::Completed);
}

#[test]
fn frame_io_failure_remains_available_after_cleanup() {
    let mut fake = Fake::new(SharedBudget::default());
    fake.frame_error = Some("Web paint mapping denied");
    fake.stop_error = Some("Web stop transport closed");
    let playback = start(|| Ok(fake));
    let receipt = playback.stop_receipt();
    wait(|| receipt.worker_finished());
    assert_eq!(receipt.failure(), Some(PlaybackFailure::Session));
    assert_eq!(receipt.failure_reason(), Some("Web paint mapping denied"));
    assert_eq!(receipt.poll(), StopProgress::Completed);
}

#[test]
fn startup_failure_preserves_its_specific_reason() {
    let playback = start(|| Err(io::Error::other("Web host executable denied")));
    let receipt = playback.stop_receipt();
    wait(|| receipt.worker_finished());
    assert_eq!(receipt.failure(), Some(PlaybackFailure::Startup));
    assert_eq!(receipt.failure_reason(), Some("Web host executable denied"));
    // The injected source factory provides no native startup cleanup receipt.
    assert_eq!(receipt.poll(), StopProgress::Unverified);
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
        let wake = Wake::new().unwrap();
        let shared = Arc::new(Shared::new(
            RequestIdentity::new(21).unwrap(),
            Extent::new(4, 4).unwrap(),
            &PlaybackAudio::Silent,
            &wake,
        ));
        shared.stop.store(true, Ordering::Release);
        let playback = {
            let _admission = TEST_ADMISSION.lock().unwrap();
            Playback::launch(
                shared,
                wake,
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
fn idle_owner_waits_for_changes_and_exhausts_coalesced_pcm_before_waiting() {
    let (waiting, entered_wait) = mpsc::channel();
    let (pauses, changed_pause) = mpsc::channel();
    let mut fake = Fake::new(SharedBudget::default());
    fake.waiting = Some(waiting);
    fake.pauses = Some(pauses);
    fake.pcm_remaining = 19;
    let mut playback = start(move || Ok(fake));
    entered_wait.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(changed_pause.try_recv(), Ok(false));
    assert_eq!(playback.poll().unwrap().pcm_packets, 19);
    playback.set_gain(AudioGain::default()).unwrap();
    assert_eq!(
        entered_wait.recv_timeout(Duration::from_millis(15)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    playback.set_paused(true).unwrap();
    assert_eq!(changed_pause.recv_timeout(Duration::from_secs(3)), Ok(true));
    entered_wait.recv_timeout(Duration::from_secs(3)).unwrap();
    let receipt = playback.stop();
    wait(|| receipt.poll() == StopProgress::Completed);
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
    assert_eq!(full(&frame).pixels()[0], 42);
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

#[test]
fn host_failure_survives_a_failed_stop_request_during_frame_read() {
    let mut fake = Fake::new(SharedBudget::default());
    fake.host_error_on_frame = true;
    fake.frame_error = Some("Web stop transport closed");
    let playback = start(|| Ok(fake));
    let receipt = playback.stop_receipt();
    wait(|| receipt.worker_finished());
    assert_eq!(
        receipt.failure_reason(),
        Some("injected Web host failure; Web operation failed: Web stop transport closed")
    );
    assert_eq!(receipt.poll(), StopProgress::Completed);
}
