//! Render-independent ownership of a CEF session. No GL work occurs here.
use super::audio_output::{AudioDrainProgress, AudioDrainReceipt};
use super::dma::{DmaChild, DmaReceiver};
use super::image::FrameRequest;
use super::wake::{Wake, WakeSender};
use super::{
    AudioCallbackStats, AudioGain, AudioGainSample, AudioInput, AudioOutput, AudioProgress,
    AudioReceipt, AudioStream, Extent, FrameId, FrameUpdate, PcmPacket, PcmStatus, Session,
    SessionConfig, SessionStartProgress, SessionStartReceipt, SharedBudget, Shutdown,
};
use crate::audio_runtime::AudioClient;
use std::{
    io,
    num::NonZeroU64,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

// Keep completed handles until the next admission, bounded to 64 entries.
// Capacity is reusable only after the actual closure has finished, not from
// a guard dropped inside that closure. Neither admission nor receipt joins.
static WORKERS: Mutex<Vec<Arc<JoinHandle<()>>>> = Mutex::new(Vec::new());
const MAX_WORKERS: usize = 64;
fn workers() -> io::Result<std::sync::MutexGuard<'static, Vec<Arc<JoinHandle<()>>>>> {
    let mut workers = match WORKERS.try_lock() {
        Ok(workers) => workers,
        Err(TryLockError::Poisoned(error)) => error.into_inner(),
        Err(TryLockError::WouldBlock) => {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Web admission busy",
            ));
        }
    };
    workers.retain(|worker| !worker.is_finished());
    if workers.len() == MAX_WORKERS {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Web worker capacity exhausted",
        ));
    }
    Ok(workers)
}
/// Opaque application request generation, independent of image/audio generations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestIdentity(NonZeroU64);
impl RequestIdentity {
    pub fn new(value: u64) -> io::Result<Self> {
        NonZeroU64::new(value)
            .map(Self)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "zero request identity"))
    }
    pub fn get(self) -> u64 {
        self.0.get()
    }
}
pub enum PlaybackAudio {
    Silent,
    Enabled(AudioClient),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PlaybackFailure {
    Startup = 1,
    Session = 2,
    Audio = 3,
    OwnerPanic = 4,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopProgress {
    Pending,
    Completed,
    Unverified,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackAudioState {
    Silent,
    Pending,
    NoStream,
    /// At least one callback has completed with PCM from the current stream.
    /// Those samples may be silent or muted.
    Ready,
    Failed,
    Stopped,
}
#[derive(Clone, Copy, Debug)]
pub struct PlaybackStatus {
    pub request: RequestIdentity,
    pub image_ready: bool,
    pub resize_epoch: u64,
    pub audio: PlaybackAudioState,
    pub shutdown: Option<Shutdown>,
    /// Last transport counters/flags. After abnormal shutdown, an active flag
    /// may be stale; shutdown and the receipt describe the actual lifecycle.
    pub pcm: PcmStatus,
    pub pcm_packets: u64,
    pub audio_stream: Option<AudioStream>,
    /// Latest observed source generation, including packets dropped before any sink exists.
    pub audio_pcm: Option<PlaybackPcmStats>,
    /// Last quiescent sink, retained across stop or one stream replacement.
    pub retired_audio: Option<PlaybackSinkStats>,
}

/// Worker counters for one observed PCM stream. Callback counters are sampled
/// independently and may describe neighboring callbacks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaybackPcmStats {
    pub stream: AudioStream,
    pub first_sequence: u64,
    pub last_sequence: u64,
    pub received_packets: u64,
    /// Raw sample peak of `last_sequence` before sink gain.
    pub last_source_peak: f32,
    /// Received packets whose samples were all zero before sink gain.
    pub zero_source_packets: u64,
    pub enqueued_packets: u64,
    pub dropped_open_busy: u64,
    pub dropped_while_closing: u64,
    pub dropped_ring_full: u64,
    pub dropped_error: u64,
    pub sink: Option<PlaybackSinkStats>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaybackSinkStats {
    pub stream: AudioStream,
    pub published_gain: AudioGainSample,
    pub callback: AudioCallbackStats,
}
pub struct PlaybackFrame {
    pub request: RequestIdentity,
    pub resize_epoch: u64,
    pub frame: FrameUpdate,
}
impl PlaybackFrame {
    fn needs_full(&self, request: FrameRequest) -> bool {
        match &self.frame {
            FrameUpdate::Full(_) => false,
            FrameUpdate::Patch(patch) => !request
                .uploaded
                .is_some_and(|base| patch.id().follows(base)),
            FrameUpdate::Mapped(frame) => {
                !request.direct_upload
                    || request
                        .uploaded
                        .is_none_or(|base| base.generation != frame.id().generation)
            }
        }
    }
}
struct Mailbox {
    desired: (u64, Extent),
    gain: AudioGain,
    paused: bool,
    properties: serde_json::Map<String, serde_json::Value>,
    environment: Option<serde_json::Value>,
    artwork: (u64, String),
    pointer: std::collections::VecDeque<(i32, i32, u8, bool)>,
    latest: Option<PlaybackFrame>,
    frame_request: FrameRequest,
    status: PlaybackStatus,
}
struct Shared {
    wake: WakeSender,
    render_wakeup: OnceLock<Arc<dyn Fn() + Send + Sync>>,
    stop: AtomicBool,
    cleanup: AtomicBool,
    failure: OnceLock<(PlaybackFailure, String)>,
    mailbox: Mutex<Mailbox>,
}
impl Shared {
    fn new(request: RequestIdentity, extent: Extent, audio: &PlaybackAudio, wake: &Wake) -> Self {
        Self {
            wake: wake.sender(),
            render_wakeup: OnceLock::new(),
            stop: AtomicBool::new(false),
            cleanup: AtomicBool::new(false),
            failure: OnceLock::new(),
            mailbox: Mutex::new(Mailbox {
                desired: (0, extent),
                gain: AudioGain::default(),
                paused: false,
                properties: serde_json::Map::new(),
                environment: None,
                artwork: (0, String::new()),
                pointer: std::collections::VecDeque::new(),
                latest: None,
                frame_request: FrameRequest::default(),
                status: PlaybackStatus {
                    request,
                    image_ready: false,
                    resize_epoch: 0,
                    audio: match audio {
                        PlaybackAudio::Silent => PlaybackAudioState::Silent,
                        _ => PlaybackAudioState::Pending,
                    },
                    shutdown: None,
                    pcm: PcmStatus::default(),
                    pcm_packets: 0,
                    audio_stream: None,
                    audio_pcm: None,
                    retired_audio: None,
                },
            }),
        }
    }
    fn fail(&self, failure: PlaybackFailure) {
        let reason = match failure {
            PlaybackFailure::Startup => "Web session startup failed",
            PlaybackFailure::Session => "Web session failed",
            PlaybackFailure::Audio => "Web audio sink failed",
            PlaybackFailure::OwnerPanic => "Web playback owner panicked",
        };
        self.fail_with_reason(failure, reason);
    }
    fn fail_with_reason(&self, failure: PlaybackFailure, reason: impl Into<String>) {
        let first_failure = self.failure.set((failure, reason.into())).is_ok();
        if !self.begin_stop() && first_failure {
            self.notify_render();
        }
    }
    fn begin_stop(&self) -> bool {
        let was_running = !self.stop.swap(true, Ordering::AcqRel);
        if was_running {
            self.notify_render();
        }
        was_running
    }
    fn notify_render(&self) {
        if let Some(wake) = self.render_wakeup.get()
            && let Err(payload) = catch_unwind(AssertUnwindSafe(|| wake()))
        {
            // Dropping an arbitrary panic payload may also panic.
            std::mem::forget(payload);
        }
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Mailbox> {
        self.mailbox.lock().unwrap_or_else(|e| e.into_inner())
    }
}
struct StopOnExit<'a>(&'a Shared);

impl Drop for StopOnExit<'_> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.fail(PlaybackFailure::OwnerPanic);
        } else {
            self.0.begin_stop();
        }
    }
}

/// Retains the actual worker handle without joining on the caller. Cleanup
/// success is independent of playback failure. Unverified means a worker/reaper
/// exited without cleanup proof; it is never a fabricated successful stop.
#[derive(Clone)]
pub struct PlaybackReceipt {
    shared: Arc<Shared>,
    worker: Arc<JoinHandle<()>>,
}
impl PlaybackReceipt {
    /// Latest status, including the final sink counters after verified cleanup.
    /// Returns WouldBlock while the worker is publishing a status update.
    pub fn status(&self) -> io::Result<PlaybackStatus> {
        Ok(self.try_mailbox()?.status)
    }
    pub fn worker_finished(&self) -> bool {
        self.worker.is_finished()
    }
    pub fn failure(&self) -> Option<PlaybackFailure> {
        self.shared.failure.get().map(|(failure, _)| *failure)
    }
    /// The first failure reason, retained through shutdown and cleanup.
    pub fn failure_reason(&self) -> Option<&str> {
        self.shared.failure.get().map(|(_, reason)| reason.as_str())
    }
    pub fn poll(&self) -> StopProgress {
        if !self.worker_finished() {
            StopProgress::Pending
        } else if self.shared.cleanup.load(Ordering::Acquire) {
            StopProgress::Completed
        } else {
            StopProgress::Unverified
        }
    }
    fn try_mailbox(&self) -> io::Result<std::sync::MutexGuard<'_, Mailbox>> {
        match self.shared.mailbox.try_lock() {
            Ok(guard) => Ok(guard),
            Err(TryLockError::Poisoned(error)) => Ok(error.into_inner()),
            Err(TryLockError::WouldBlock) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "playback mailbox busy",
            )),
        }
    }
}
/// One worker per request, at most 64 process-wide. Commands use coalesced
/// slots (resize, gain, bounded property differences), latest image is one slot, and Stop has an atomic lane.
/// Caller methods never wait on the native host, SDL, a queue, or a worker join.
/// Replacing the published image preserves it until the new copy succeeds, so
/// this worker temporarily needs two snapshots. Image payload budget is the
/// mapping (256 + 3 * 64-byte-aligned slot_capacity) plus snapshot pixel bytes.
/// External frames share the existing maximum of three snapshots per Session;
/// with two external frames and one mailbox frame, copying waits for release.
/// Insufficient shared budget is a Session failure, not permission to exceed it.
pub struct Playback {
    receipt: PlaybackReceipt,
    capacity: usize,
}
impl Playback {
    pub fn start(
        request: RequestIdentity,
        config: SessionConfig,
        budget: SharedBudget,
        audio: PlaybackAudio,
    ) -> io::Result<Self> {
        Self::start_with_paint(request, config, budget, audio, None)
    }

    /// Start a GPU-backed CEF session. Collect paints on the render owner
    /// while Playback continues to run control, resizing and PCM independently.
    pub fn start_dmabuf(
        request: RequestIdentity,
        config: SessionConfig,
        budget: SharedBudget,
        audio: PlaybackAudio,
        display: std::path::PathBuf,
    ) -> io::Result<(Self, DmaReceiver)> {
        let (receiver, child) = DmaReceiver::pair()?;
        let playback =
            Self::start_with_paint(request, config, budget, audio, Some((child, display)))?;
        Ok((playback, receiver))
    }

    fn start_with_paint(
        request: RequestIdentity,
        config: SessionConfig,
        budget: SharedBudget,
        audio: PlaybackAudio,
        paint: Option<(DmaChild, std::path::PathBuf)>,
    ) -> io::Result<Self> {
        let sink_budget = budget.clone();
        let capacity = config.slot_capacity;
        let wake = Wake::new()?;
        let shared = Arc::new(Shared::new(request, config.extent, &audio, &wake));
        let native_wake = wake.clone();
        Self::launch(
            shared,
            wake,
            capacity,
            move |receipt| Session::spawn_with_paint(config, budget, receipt, paint, native_wake),
            audio,
            sink_budget,
        )
    }
    #[cfg(test)]
    fn start_with<S: Source>(
        request: RequestIdentity,
        extent: Extent,
        capacity: usize,
        spawn: impl FnOnce(&mut SessionStartReceipt) -> io::Result<S> + Send + 'static,
        audio: PlaybackAudio,
        budget: SharedBudget,
    ) -> io::Result<Self> {
        let wake = Wake::new()?;
        let shared = Arc::new(Shared::new(request, extent, &audio, &wake));
        Self::launch(shared, wake, capacity, spawn, audio, budget)
    }
    fn launch<S: Source>(
        shared: Arc<Shared>,
        wake: Wake,
        capacity: usize,
        spawn: impl FnOnce(&mut SessionStartReceipt) -> io::Result<S> + Send + 'static,
        audio: PlaybackAudio,
        budget: SharedBudget,
    ) -> io::Result<Self> {
        let mut workers = workers()?;
        let owner = shared.clone();
        let worker = thread::Builder::new()
            .name("web-playback".into())
            .spawn(move || {
                let _stop_on_exit = StopOnExit(&owner);
                if owner.stop.load(Ordering::Acquire) {
                    owner.lock().status.audio = PlaybackAudioState::Stopped;
                    if catch_unwind(AssertUnwindSafe(|| drop(spawn))).is_ok() {
                        owner.cleanup.store(true, Ordering::Release);
                    } else {
                        owner.fail(PlaybackFailure::OwnerPanic);
                    }
                    return;
                }
                let mut startup = SessionStartReceipt::default();
                let mut source = match catch_unwind(AssertUnwindSafe(|| spawn(&mut startup))) {
                    Ok(Ok(source)) => source,
                    Ok(Err(error)) => {
                        owner.fail_with_reason(PlaybackFailure::Startup, error.to_string());
                        finish_startup(&owner, &startup);
                        return;
                    }
                    Err(_) => {
                        owner.fail(PlaybackFailure::OwnerPanic);
                        finish_startup(&owner, &startup);
                        return;
                    }
                };
                let mut artwork = super::artwork::Artwork::new(budget.clone());
                let mut sink = Sink::new(audio, budget);
                if catch_unwind(AssertUnwindSafe(|| {
                    run(&owner, &wake, &mut source, &mut sink, &mut artwork)
                }))
                .is_err()
                {
                    owner.fail(PlaybackFailure::OwnerPanic);
                }
                // Keep the Source outside the unwind boundary so panic cannot drop
                // its completion proof. A cleanup panic is explicitly unverified.
                artwork.cancel();
                let clean =
                    catch_unwind(AssertUnwindSafe(|| cleanup(&owner, &mut source, &mut sink)));
                let dropped = catch_unwind(AssertUnwindSafe(|| {
                    let artwork_clean = artwork.finish();
                    drop(source);
                    drop(sink);
                    artwork_clean
                }));
                if matches!(clean, Ok(true)) && matches!(dropped, Ok(true)) {
                    owner.cleanup.store(true, Ordering::Release);
                } else if clean.is_err() || dropped.is_err() || matches!(dropped, Ok(false)) {
                    owner.fail(PlaybackFailure::OwnerPanic);
                }
            })?;
        let worker = Arc::new(worker);
        workers.push(worker.clone());
        Ok(Self {
            receipt: PlaybackReceipt { shared, worker },
            capacity,
        })
    }
    pub fn stop_receipt(&self) -> PlaybackReceipt {
        self.receipt.clone()
    }
    /// Register the render owner's nonblocking wake callback once. Notify it
    /// immediately so it also sees work published before registration.
    pub fn set_render_wakeup(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        assert!(
            self.receipt.shared.render_wakeup.set(wake).is_ok(),
            "Web render wake callback is already registered"
        );
        self.receipt.shared.notify_render();
    }
    pub fn stop(&self) -> PlaybackReceipt {
        if self.receipt.shared.begin_stop() {
            self.receipt.shared.wake.notify();
        }
        self.stop_receipt()
    }
    /// Whether playback is stopping, independently of when cleanup finishes.
    pub fn is_stopping(&self) -> bool {
        self.receipt.shared.stop.load(Ordering::Acquire)
    }
    pub fn poll(&self) -> io::Result<PlaybackStatus> {
        self.receipt.status()
    }
    pub fn resize(&mut self, extent: Extent) -> io::Result<u64> {
        if extent.byte_len() > self.capacity {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "extent exceeds capacity",
            ));
        }
        let mut mailbox = self.try_mailbox()?;
        self.accepting()?;
        let epoch = mailbox
            .desired
            .0
            .checked_add(1)
            .filter(|&epoch| epoch < u64::MAX)
            .ok_or_else(|| io::Error::other("resize epoch exhausted"))?;
        mailbox.desired = (epoch, extent);
        mailbox.frame_request.uploaded = None;
        mailbox.status.image_ready = false;
        drop(mailbox);
        self.receipt.shared.wake.notify();
        Ok(epoch)
    }
    pub fn set_gain(&mut self, gain: AudioGain) -> io::Result<()> {
        let mut mailbox = self.try_mailbox()?;
        self.accepting()?;
        if mailbox.gain != gain {
            mailbox.gain = gain;
            drop(mailbox);
            self.receipt.shared.wake.notify();
        }
        Ok(())
    }
    pub fn set_paused(&mut self, paused: bool) -> io::Result<()> {
        let mut mailbox = self.try_mailbox()?;
        self.accepting()?;
        if mailbox.paused != paused {
            mailbox.paused = paused;
            drop(mailbox);
            self.receipt.shared.wake.notify();
        }
        Ok(())
    }
    /// Queue surface-pixel movement and a complete left/right/middle button mask.
    pub fn pointer(&mut self, x: i32, y: i32, buttons: u8, inside: bool) -> io::Result<()> {
        if buttons & !7 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pointer buttons",
            ));
        }
        let buttons = if inside { buttons } else { 0 };
        let mut mailbox = self.try_mailbox()?;
        self.accepting()?;
        if mailbox.pointer.len() >= 2
            && mailbox
                .pointer
                .iter()
                .rev()
                .take(2)
                .all(|last| last.2 == buttons && last.3 == inside)
        {
            mailbox.pointer.pop_back();
        }
        if mailbox.pointer.len() == 256 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "pointer input queue full",
            ));
        }
        mailbox.pointer.push_back((x, y, buttons, inside));
        drop(mailbox);
        self.receipt.shared.wake.notify();
        Ok(())
    }
    /// Keep the latest spectrum and media snapshot when the host is busy.
    pub fn set_environment(
        &mut self,
        environment: serde_json::Value,
        artwork_url: Option<&str>,
    ) -> io::Result<()> {
        let serde_json::Value::Object(mut update) = environment else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "environment must be an object",
            ));
        };
        let media_update = match update.remove("media") {
            Some(serde_json::Value::Object(media)) => Some(media),
            Some(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "media environment must be an object",
                ));
            }
            None => None,
        };
        let mut mailbox = self.try_mailbox()?;
        self.accepting()?;
        let mut merged = mailbox
            .environment
            .clone()
            .unwrap_or_else(|| serde_json::json!({}));
        merged
            .as_object_mut()
            .expect("validated environment object")
            .extend(update);
        if let Some(media) = media_update {
            if merged.get("media").is_none() {
                merged["media"] = serde_json::json!({});
            }
            merged["media"]
                .as_object_mut()
                .expect("validated media environment")
                .extend(media);
        }
        let artwork = if let Some(url) = artwork_url {
            let url = if url.len() <= super::artwork::MAX_URL_BYTES {
                url
            } else {
                ""
            };
            let generation = mailbox
                .artwork
                .0
                .checked_add(1)
                .ok_or_else(|| io::Error::other("artwork generation exhausted"))?;
            if merged.get("media").is_none() {
                merged["media"] = serde_json::json!({});
            }
            merged["media"]["thumbnail"] = super::artwork::empty_notification();
            Some((generation, url.to_owned()))
        } else {
            None
        };
        if serde_json::to_vec(&merged)?.len() > 48 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Web environment exceeds control message budget",
            ));
        }
        if let Some(artwork) = artwork {
            mailbox.artwork = artwork;
        }
        mailbox.environment = Some(merged);
        drop(mailbox);
        self.receipt.shared.wake.notify();
        Ok(())
    }
    /// Merge pending property differences while keeping the control mailbox bounded.
    pub fn set_properties(&mut self, properties: serde_json::Value) -> io::Result<()> {
        let serde_json::Value::Object(properties) = properties else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "properties must be an object",
            ));
        };
        let mut mailbox = self.try_mailbox()?;
        self.accepting()?;
        let mut merged = mailbox.properties.clone();
        merged.extend(properties);
        if serde_json::to_vec(&merged)?.len() > 48 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Web properties exceed control message budget",
            ));
        }
        mailbox.properties = merged;
        drop(mailbox);
        self.receipt.shared.wake.notify();
        Ok(())
    }
    /// Pass the last successfully uploaded frame for this resize epoch to
    /// receive patches. Without an uploaded frame the worker reads a full image.
    pub fn latest_frame(&mut self, uploaded: Option<FrameId>) -> io::Result<Option<PlaybackFrame>> {
        self.latest_for(FrameRequest {
            uploaded,
            direct_upload: false,
        })
    }

    /// Take a paint for immediate GPU upload. Whole paints can hold a shared
    /// slot instead of a pixel copy after an upload in the current generation.
    pub fn latest_frame_for_upload(
        &mut self,
        uploaded: Option<FrameId>,
    ) -> io::Result<Option<PlaybackFrame>> {
        self.latest_for(FrameRequest {
            uploaded,
            direct_upload: true,
        })
    }

    fn latest_for(&mut self, request: FrameRequest) -> io::Result<Option<PlaybackFrame>> {
        let mut mailbox = self.try_mailbox()?;
        if self.receipt.shared.stop.load(Ordering::Acquire)
            || mailbox
                .latest
                .as_ref()
                .is_some_and(|f| f.resize_epoch != mailbox.desired.0)
        {
            return Ok(None);
        }
        let changed = mailbox.frame_request != request;
        let permission_changed = mailbox.frame_request.direct_upload != request.direct_upload;
        mailbox.frame_request = request;
        let needs_full = mailbox
            .latest
            .as_ref()
            .is_some_and(|frame| frame.needs_full(request));
        let frame = if needs_full {
            None
        } else {
            mailbox.latest.take()
        };
        drop(mailbox);
        if permission_changed || (changed && needs_full) {
            self.receipt.shared.wake.notify();
        }
        Ok(frame)
    }
    /// Publish a successful GPU upload without taking a queued frame. An
    /// upload from an older resize epoch cannot seed a patch for the new size.
    pub fn acknowledge_upload(&self, id: FrameId) -> io::Result<()> {
        let mut mailbox = self.try_mailbox()?;
        self.accepting()?;
        if id.generation != mailbox.desired.0 + 1 || mailbox.frame_request.uploaded == Some(id) {
            return Ok(());
        }
        mailbox.frame_request.uploaded = Some(id);
        if mailbox
            .latest
            .as_ref()
            .is_some_and(|frame| frame.needs_full(mailbox.frame_request))
        {
            drop(mailbox);
            self.receipt.shared.wake.notify();
        }
        Ok(())
    }
    /// Give an unapplied shared paint back to the worker for a complete read.
    /// Its slot stays held, so recovery does not need a new paint.
    pub fn request_full_frame(&mut self, pending: &mut Option<PlaybackFrame>) -> io::Result<()> {
        let mut mailbox = self.try_mailbox()?;
        self.accepting()?;
        if let Some(frame) = pending.take()
            && frame.request == mailbox.status.request
            && frame.resize_epoch == mailbox.desired.0
        {
            mailbox.frame_request.uploaded = None;
            if mailbox.latest.is_none() {
                mailbox.latest = Some(frame);
            }
            drop(mailbox);
            self.receipt.shared.wake.notify();
        }
        Ok(())
    }
    fn accepting(&self) -> io::Result<()> {
        if self.receipt.shared.stop.load(Ordering::Acquire) {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "playback stopping",
            ))
        } else {
            Ok(())
        }
    }
    fn try_mailbox(&self) -> io::Result<std::sync::MutexGuard<'_, Mailbox>> {
        self.receipt.try_mailbox()
    }
}
impl Drop for Playback {
    fn drop(&mut self) {
        self.stop();
    }
}

fn finish_startup(shared: &Shared, receipt: &SessionStartReceipt) {
    shared.lock().status.audio = PlaybackAudioState::Stopped;
    loop {
        match receipt.poll() {
            SessionStartProgress::Reclaimed => {
                shared.cleanup.store(true, Ordering::Release);
                return;
            }
            SessionStartProgress::Unverified => return,
            SessionStartProgress::Pending => thread::sleep(Duration::from_millis(2)),
        }
    }
}

trait Source: Send + 'static {
    fn poll(&mut self) -> io::Result<Option<Shutdown>>;
    fn stop(&mut self) -> io::Result<()>;
    fn pause(&mut self, paused: bool) -> io::Result<()>;
    fn resize(&mut self, extent: Extent, generation: u64) -> io::Result<()>;
    fn properties(&mut self, properties: serde_json::Value) -> io::Result<()>;
    fn environment(&mut self, environment: serde_json::Value) -> io::Result<()>;
    fn pointer(
        &mut self,
        x: i32,
        y: i32,
        button: Option<(u8, bool)>,
        leave: bool,
    ) -> io::Result<()>;
    fn frame(&mut self, request: FrameRequest) -> io::Result<Option<FrameUpdate>>;
    fn pcm(&mut self) -> io::Result<Option<PcmPacket>>;
    fn pcm_status(&self) -> PcmStatus;
    fn loaded(&self) -> bool;
    fn failure(&self) -> Option<&str>;
    fn discard_pcm(&mut self) -> io::Result<bool>;
    fn cleanup_unverified(&self) -> bool;
    fn wait_for_activity(&self, wake: &Wake, retry: Option<Duration>) -> io::Result<()>;
}
impl Source for Session {
    fn poll(&mut self) -> io::Result<Option<Shutdown>> {
        self.poll()
    }
    fn stop(&mut self) -> io::Result<()> {
        self.request_stop()
    }
    fn pause(&mut self, paused: bool) -> io::Result<()> {
        self.set_paused(paused)
    }
    fn resize(&mut self, extent: Extent, generation: u64) -> io::Result<()> {
        self.resize_generation(extent, generation)
    }
    fn pointer(
        &mut self,
        x: i32,
        y: i32,
        button: Option<(u8, bool)>,
        leave: bool,
    ) -> io::Result<()> {
        if leave {
            self.pointer_leave(x, y)
        } else {
            self.pointer(x, y, button)
        }
    }
    fn environment(&mut self, environment: serde_json::Value) -> io::Result<()> {
        self.set_environment(environment)
    }
    fn properties(&mut self, properties: serde_json::Value) -> io::Result<()> {
        self.set_properties(properties)
    }
    fn frame(&mut self, request: FrameRequest) -> io::Result<Option<FrameUpdate>> {
        self.latest_update(request)
    }
    fn pcm(&mut self) -> io::Result<Option<PcmPacket>> {
        self.next_pcm()
    }
    fn pcm_status(&self) -> PcmStatus {
        self.pcm_status()
    }
    fn loaded(&self) -> bool {
        self.loaded()
    }
    fn failure(&self) -> Option<&str> {
        self.failure()
    }
    fn discard_pcm(&mut self) -> io::Result<bool> {
        self.discard_pcm()
    }
    fn cleanup_unverified(&self) -> bool {
        self.cleanup_unverified()
    }
    fn wait_for_activity(&self, _: &Wake, retry: Option<Duration>) -> io::Result<()> {
        self.wait_for_activity(retry)
    }
}
enum Work {
    Wait,
    MorePcm,
    Stop,
}

fn run(
    shared: &Shared,
    wake: &Wake,
    source: &mut impl Source,
    sink: &mut Sink,
    artwork: &mut super::artwork::Artwork,
) {
    let mut applied = 0;
    let mut pointer_buttons = 0u8;
    let mut artwork_generation = 0;
    let mut applied_pause = None;
    while !shared.stop.load(Ordering::Acquire) {
        let result = (|| -> io::Result<Work> {
            // Drain the shared counter before observing any producer's state.
            // A concurrent publication either appears below or leaves the FD readable.
            wake.clear()?;
            let shutdown = source.poll()?;
            if let Some(reason) = source.failure() {
                shared.fail_with_reason(PlaybackFailure::Session, reason);
            }
            if let Some(shutdown) = shutdown {
                shared.lock().status.shutdown = Some(shutdown);
                if shutdown.reason != super::StopReason::Graceful {
                    shared.fail_with_reason(
                        PlaybackFailure::Session,
                        format!(
                            "Web host stopped: {:?}, worker status {}",
                            shutdown.reason, shutdown.worker_status
                        ),
                    );
                }
                return Ok(Work::Stop);
            }
            if shared.stop.load(Ordering::Acquire) {
                return Ok(Work::Stop);
            }
            let paused = shared.lock().paused;
            if applied_pause != Some(paused) {
                match source.pause(paused) {
                    Ok(()) => applied_pause = Some(paused),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error),
                }
            }
            let gain = shared.lock().gain;
            if let Err(error) = sink.update(gain) {
                shared.fail_with_reason(PlaybackFailure::Audio, error.to_string());
            }
            let mut pcm_drained = false;
            for _ in 0..16 {
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                if matches!(sink.mode, PlaybackAudio::Silent) {
                    if !source.discard_pcm()? {
                        pcm_drained = true;
                        break;
                    }
                    shared.lock().status.pcm_packets += 1;
                    continue;
                }
                let Some(packet) = source.pcm()? else {
                    pcm_drained = true;
                    break;
                };
                shared.lock().status.pcm_packets += 1;
                if let Err(error) = sink.packet(packet) {
                    shared.fail_with_reason(PlaybackFailure::Audio, error.to_string());
                    break;
                }
            }
            let pcm = source.pcm_status();
            if !pcm.active && pcm.stops > 0 && pcm_drained {
                sink.finish();
            }
            let mut m = shared.lock();
            m.status.pcm = pcm;
            m.status.audio = sink.state(source.loaded(), pcm.active);
            m.status.audio_stream = sink.stream;
            sink.publish(&mut m.status);
            drop(m);
            if shared.stop.load(Ordering::Acquire) {
                return Ok(Work::Stop);
            }
            let next = if pcm_drained {
                Work::Wait
            } else {
                Work::MorePcm
            };
            {
                let mut mailbox = shared.lock();
                if !mailbox.properties.is_empty() {
                    match source.properties(serde_json::Value::Object(mailbox.properties.clone())) {
                        Ok(()) => mailbox.properties.clear(),
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            {
                let mut mailbox = shared.lock();
                if let Some(environment) = &mailbox.environment {
                    match source.environment(environment.clone()) {
                        Ok(()) => {
                            mailbox.environment.take();
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            {
                let mut mailbox = shared.lock();
                while let Some(&(x, y, buttons, inside)) = mailbox.pointer.front() {
                    let changed = buttons ^ pointer_buttons;
                    if changed == 0 {
                        match source.pointer(x, y, None, !inside) {
                            Ok(()) => {}
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                            Err(error) => return Err(error),
                        }
                    } else {
                        let mut blocked = false;
                        // CEF uses left, middle, right. Scene masks use left, right, middle.
                        for (mask, button) in [(1, 0), (2, 2), (4, 1)] {
                            if changed & mask != 0 {
                                match source.pointer(
                                    x,
                                    y,
                                    Some((button, buttons & mask != 0)),
                                    false,
                                ) {
                                    Ok(()) => {
                                        pointer_buttons =
                                            (pointer_buttons & !mask) | (buttons & mask)
                                    }
                                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                        blocked = true;
                                        break;
                                    }
                                    Err(error) => return Err(error),
                                }
                            }
                        }
                        if blocked {
                            break;
                        }
                        if !inside {
                            match source.pointer(x, y, None, true) {
                                Ok(()) => {}
                                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                                Err(error) => return Err(error),
                            }
                        }
                    }
                    mailbox.pointer.pop_front();
                }
            }
            let (generation, url) = {
                let mailbox = shared.lock();
                let generation = mailbox.artwork.0;
                (
                    generation,
                    (generation != artwork_generation).then(|| mailbox.artwork.1.clone()),
                )
            };
            artwork_generation = generation;
            artwork.update(generation, url);
            if let Some(environment) = artwork.notification() {
                let mailbox = shared.lock();
                if mailbox.artwork.0 == artwork_generation {
                    match source.environment(environment) {
                        Ok(()) => artwork.submitted(),
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            let (desired, request, recover) = {
                let mut mailbox = shared.lock();
                let mut request = mailbox.frame_request;
                request.uploaded = request.uploaded.filter(|_| mailbox.desired.0 == applied);
                let recover = mailbox.latest.as_ref().is_some_and(|frame| {
                    frame.resize_epoch == mailbox.desired.0 && frame.needs_full(request)
                });
                (
                    mailbox.desired,
                    request,
                    if recover { mailbox.latest.take() } else { None },
                )
            };
            if desired.0 != applied {
                // Pressure on the control queue can coalesce several requests.
                // The producer still tags its next paint with the chosen epoch.
                match source.resize(desired.1, desired.0 + 1) {
                    Ok(()) => {
                        applied = desired.0;
                        let mut m = shared.lock();
                        m.latest.take();
                        m.status.image_ready = false;
                        m.status.resize_epoch = applied;
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(next),
                    Err(e) => return Err(e),
                }
            }
            let frame = if let Some(frame) = recover {
                Some(FrameUpdate::Full(frame.frame.into_full()?))
            } else {
                source.frame(request)?
            };
            if let Some(frame) = frame {
                let mut m = shared.lock();
                if m.desired.0 == applied && !shared.stop.load(Ordering::Acquire) {
                    let frame = PlaybackFrame {
                        request: m.status.request,
                        resize_epoch: applied,
                        frame,
                    };
                    let needs_full = frame.needs_full(m.frame_request);
                    m.latest = Some(frame);
                    m.status.image_ready = true;
                    drop(m);
                    if needs_full {
                        wake.notify();
                    } else {
                        shared.notify_render();
                    }
                }
            }
            Ok(next)
        })();
        match result {
            Ok(Work::Wait) if !shared.stop.load(Ordering::Acquire) => {
                let retry = sink
                    .retry_after()
                    .into_iter()
                    .chain(artwork.retry_after())
                    .min();
                if let Err(error) = source.wait_for_activity(wake, retry) {
                    shared.fail_with_reason(PlaybackFailure::Session, source_error(source, &error));
                }
            }
            Ok(Work::Wait | Work::MorePcm) => {}
            Ok(Work::Stop) => {
                shared.begin_stop();
            }
            Err(error) => {
                shared.fail_with_reason(PlaybackFailure::Session, source_error(source, &error))
            }
        }
    }
}
fn source_error(source: &impl Source, error: &io::Error) -> String {
    let detail = error.to_string();
    match source.failure() {
        Some(reason) if reason != detail => format!("{reason}; Web operation failed: {detail}"),
        _ => detail,
    }
}
fn cleanup(shared: &Shared, source: &mut impl Source, sink: &mut Sink) -> bool {
    {
        let mut m = shared.lock();
        m.latest.take();
        m.status.image_ready = false;
        m.status.audio = if sink.failed {
            PlaybackAudioState::Failed
        } else {
            PlaybackAudioState::Stopped
        };
        m.status.audio_stream = None;
    }
    if let Err(error) = source.stop() {
        shared.fail_with_reason(PlaybackFailure::Session, source_error(source, &error));
    }
    sink.retire();
    let mut session_done = false;
    let mut unverified = false;
    loop {
        if source.cleanup_unverified() {
            shared.fail_with_reason(
                PlaybackFailure::Session,
                "Web host cleanup could not be verified",
            );
            unverified = true;
        }
        if !session_done && !unverified {
            let result = source.poll();
            if let Some(reason) = source.failure() {
                shared.fail_with_reason(PlaybackFailure::Session, reason);
            }
            match result {
                Ok(Some(shutdown)) => {
                    if shutdown.reason != super::StopReason::Graceful {
                        shared.fail_with_reason(
                            PlaybackFailure::Session,
                            format!(
                                "Web host stopped: {:?}, worker status {}",
                                shutdown.reason, shutdown.worker_status
                            ),
                        );
                    }
                    let mut m = shared.lock();
                    m.status.shutdown = Some(shutdown);
                    m.status.pcm = source.pcm_status();
                    session_done = true;
                }
                Ok(None) => {}
                Err(error) => {
                    shared.fail_with_reason(PlaybackFailure::Session, source_error(source, &error))
                }
            }
        }
        let audio_done = sink.reclaimed();
        sink.publish(&mut shared.lock().status);
        if sink.failed {
            shared.fail(PlaybackFailure::Audio);
            shared.lock().status.audio = PlaybackAudioState::Failed;
        }
        if (session_done || unverified) && audio_done {
            return !unverified;
        }
        thread::sleep(Duration::from_millis(2));
    }
}

struct Sink {
    mode: PlaybackAudio,
    budget: SharedBudget,
    active: Option<(AudioOutput, AudioInput)>,
    finishing: Option<AudioDrainReceipt>,
    closing: Option<(AudioReceipt, PlaybackSinkStats)>,
    stream: Option<AudioStream>,
    gain: AudioGain,
    failed: bool,
    pcm: Option<PlaybackPcmStats>,
    retired: Option<PlaybackSinkStats>,
}
impl Sink {
    fn new(mode: PlaybackAudio, budget: SharedBudget) -> Self {
        Self {
            mode,
            budget,
            active: None,
            finishing: None,
            closing: None,
            stream: None,
            gain: AudioGain::default(),
            failed: false,
            pcm: None,
            retired: None,
        }
    }
    fn retry_after(&self) -> Option<Duration> {
        // SDL open, drain and callback progress are observed through receipts.
        // They do not send events to this worker.
        (self.active.is_some() || self.closing.is_some()).then_some(Duration::from_millis(2))
    }
    fn reclaimed(&mut self) -> bool {
        if let Some((receipt, stats)) = &self.closing {
            if receipt.reclaimed() {
                let progress = receipt.poll();
                if matches!(
                    progress,
                    AudioProgress::Complete
                        | AudioProgress::OpenFailed
                        | AudioProgress::OwnerFailed
                ) {
                    self.failed |= progress != AudioProgress::Complete;
                    self.retired = Some(PlaybackSinkStats {
                        callback: receipt.single_stats(),
                        ..*stats
                    });
                    self.closing.take();
                }
            }
        }
        self.active.is_none() && self.closing.is_none()
    }
    fn finish(&mut self) {
        if self.finishing.is_none() {
            if let Some((_, input)) = &self.active {
                self.finishing = Some(input.finish());
            }
        }
    }
    fn retire(&mut self) {
        self.finishing = None;
        if let Some((output, input)) = self.active.take() {
            let stream = self.stream.take().expect("active audio stream identity");
            self.closing = Some((output.stop(), Self::stats(stream, &output)));
            drop(input);
        }
    }
    fn update(&mut self, gain: AudioGain) -> io::Result<()> {
        self.gain = gain;
        self.reclaimed();
        if self
            .finishing
            .as_ref()
            .is_some_and(|receipt| receipt.poll() == AudioDrainProgress::Cancelled)
        {
            self.failed = true;
            self.retire();
        }
        if self.failed {
            return Err(io::Error::other("retired audio sink failed"));
        }
        if let Some((output, _)) = &mut self.active {
            output.set_gain(gain);
            if matches!(
                output.progress(),
                AudioProgress::OpenFailed | AudioProgress::OwnerFailed | AudioProgress::Complete
            ) {
                self.failed = true;
                self.retire();
                return Err(io::Error::other("audio sink failed"));
            }
        }
        Ok(())
    }
    fn packet(&mut self, packet: PcmPacket) -> io::Result<()> {
        if matches!(self.mode, PlaybackAudio::Silent) {
            return Ok(());
        }
        let stream = AudioStream::new(packet.session(), packet.generation())?;
        let sequence = packet.sequence();
        if self.stream.is_some_and(|old| old != stream) {
            self.retire();
        }
        let pcm =
            self.pcm
                .insert(self.pcm.filter(|stats| stats.stream == stream).unwrap_or(
                    PlaybackPcmStats {
                        stream,
                        first_sequence: sequence,
                        last_sequence: sequence,
                        received_packets: 0,
                        last_source_peak: 0.0,
                        zero_source_packets: 0,
                        enqueued_packets: 0,
                        dropped_open_busy: 0,
                        dropped_while_closing: 0,
                        dropped_ring_full: 0,
                        dropped_error: 0,
                        sink: None,
                    },
                ));
        pcm.last_sequence = sequence;
        pcm.received_packets += 1;
        pcm.last_source_peak = packet
            .samples()
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        pcm.zero_source_packets += u64::from(pcm.last_source_peak == 0.0);
        if self.closing.is_some() {
            pcm.dropped_while_closing += 1;
            return Ok(());
        }
        if self.active.is_none() {
            let PlaybackAudio::Enabled(client) = &self.mode else {
                unreachable!()
            };
            return match AudioOutput::open_single_primed(
                client,
                &self.budget,
                stream,
                16,
                self.gain,
                packet,
            ) {
                Ok((output, input)) => {
                    self.active = Some((output, input));
                    self.stream = Some(stream);
                    pcm.enqueued_packets += 1;
                    Ok(())
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    pcm.dropped_open_busy += 1;
                    Ok(())
                }
                Err(e) => {
                    self.failed = true;
                    pcm.dropped_error += 1;
                    Err(e)
                }
            };
        }
        match self.active.as_mut().unwrap().1.enqueue(packet) {
            // Drop newest on sink pressure. Always keep draining host PCM, even
            // while main is stalled or the old stream is closing.
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                pcm.dropped_ring_full += 1;
                Ok(())
            }
            Err(error) => {
                self.failed = true;
                pcm.dropped_error += 1;
                Err(error)
            }
            Ok(()) => {
                pcm.enqueued_packets += 1;
                Ok(())
            }
        }
    }
    fn stats(stream: AudioStream, output: &AudioOutput) -> PlaybackSinkStats {
        PlaybackSinkStats {
            stream,
            published_gain: output.published_gain(),
            callback: output.single_stats(),
        }
    }
    fn publish(&self, status: &mut PlaybackStatus) {
        status.audio_pcm = self.pcm.map(|mut pcm| {
            pcm.sink = self
                .stream
                .filter(|stream| *stream == pcm.stream)
                .zip(self.active.as_ref())
                .map(|(stream, (output, _))| Self::stats(stream, output))
                .or_else(|| {
                    self.closing
                        .as_ref()
                        .filter(|(_, stats)| stats.stream == pcm.stream)
                        .map(|(receipt, stats)| PlaybackSinkStats {
                            callback: receipt.single_stats(),
                            ..*stats
                        })
                })
                .or_else(|| self.retired.filter(|stats| stats.stream == pcm.stream));
            pcm
        });
        status.retired_audio = self.retired;
    }
    fn state(&self, loaded: bool, capture_active: bool) -> PlaybackAudioState {
        if self.failed {
            PlaybackAudioState::Failed
        } else if matches!(self.mode, PlaybackAudio::Silent) {
            PlaybackAudioState::Silent
        } else if self
            .active
            .as_ref()
            .is_some_and(|(o, _)| o.progress() == AudioProgress::Running && o.has_consumed_pcm())
        {
            PlaybackAudioState::Ready
        } else if loaded && !capture_active && self.active.is_none() && self.closing.is_none() {
            PlaybackAudioState::NoStream
        } else {
            PlaybackAudioState::Pending
        }
    }
}

#[cfg(test)]
mod tests;
