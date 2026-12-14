//! Session-owned libmpv video playback. The host owns the current GL context/FBO.
pub mod audio_runtime;
mod compiler;
mod control;
#[cfg(test)]
mod pcm_probe;
mod preparation;
mod stream;
pub mod web;
pub use compiler::{AllocationKind, CompileOutcome, ShaderSource, VideoCompiler};
use control::{Action, Queue};
pub use libmpv2::render::FrameStatus;
use libmpv2::{
    Mpv,
    events::Event,
    render::{AsyncCompilerV1, OpenGLInitParams, RenderContext, RenderParam, RenderParamApiType},
};
pub use preparation::{VideoPreparation, VideoPreparer};
use std::{ffi::c_void, marker::PhantomData, rc::Rc};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
pub use stream::{StreamStats, VideoAsset};

pub type Result<T> = std::result::Result<T, String>;
// Diagnostics must not turn a recoverable media error into an owner panic.
pub(crate) fn log_diagnostic(message: std::fmt::Arguments<'_>) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr().lock(), "{message}");
}

/// Cross-thread notification only. Return promptly without calling libmpv
/// or unwinding.
pub type VideoWake = Arc<dyn Fn() + Send + Sync>;
#[derive(Clone, Copy, Debug)]
pub struct AudioMix {
    volume: f64,
    gain: f64,
    muted: bool,
}
impl AudioMix {
    pub fn new(volume: f64, muted: bool) -> Result<Self> {
        unit(volume)?;
        Ok(Self {
            volume,
            gain: 0.0,
            muted,
        })
    }
    pub fn set_gain(&mut self, gain: f64) -> Result<()> {
        unit(gain)?;
        self.gain = gain;
        Ok(())
    }
    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }
    /// mpv's volume property has a cubic PCM response. Preserve its individual
    /// volume curve while applying the session gain linearly to PCM amplitude.
    pub fn effective_percent(self) -> f64 {
        if self.muted {
            0.0
        } else {
            self.volume * self.gain.cbrt() * 100.0
        }
    }
}
fn unit(value: f64) -> Result<()> {
    if value.is_finite() && (0.0..=1.0).contains(&value) {
        Ok(())
    } else {
        Err("audio value must be finite and in 0..=1".into())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Loading,
    Ready,
    Running,
    Paused,
    Failed,
    Stopping,
    Stopped,
}
#[derive(Clone, Copy, Debug)]
pub enum AudioOutput {
    System,
    Null,
}
#[derive(Clone, Copy, Debug)]
pub enum VideoDecoder {
    Auto,
    NvdecCopy,
    No,
}
impl VideoDecoder {
    fn mpv_option(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::NvdecCopy => "nvdec-copy",
            Self::No => "no",
        }
    }
}
struct Loader {
    data: *const c_void,
    resolve: unsafe fn(*const c_void, &str) -> *mut c_void,
}
#[derive(Clone)]
struct VideoNotifications {
    pending: Arc<AtomicBool>,
    wake: Option<VideoWake>,
}

impl VideoNotifications {
    fn signal(&self) {
        self.pending.store(true, Ordering::Release);
        if let Some(wake) = &self.wake {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wake()));
        }
    }
}
fn resolve(loader: &Loader, name: &str) -> *mut c_void {
    unsafe { (loader.resolve)(loader.data, name) }
}

/// Initialized core with no GL resources. Attach it on the host rendering thread.
pub struct PreparedVideo {
    mpv: Arc<Mpv>,
    shutdown: mpsc::Sender<()>,
    cleanup: StopReceipt,
    mix: AudioMix,
    notifications: VideoNotifications,
    production_asset: bool,
    decoder: VideoDecoder,
    sources: stream::Sources,
}

/// A CPU-only shutdown acknowledgment, independent of the GL context.
/// Keep and poll it when completion must be observed. Dropping it detaches
/// the worker; the worker still owns the native core and the pool permit.
#[derive(Debug)]
#[must_use = "poll the receipt to observe native CPU cleanup"]
pub struct StopReceipt {
    worker: Option<JoinHandle<()>>,
    failed: bool,
}
impl StopReceipt {
    fn new(worker: JoinHandle<()>) -> Self {
        Self {
            worker: Some(worker),
            failed: false,
        }
    }

    /// Join only an already-finished worker. A cleanup panic remains an error
    /// on all subsequent polls.
    pub fn poll(&mut self) -> Result<bool> {
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return Ok(false);
        }
        if let Some(worker) = self.worker.take() {
            self.failed = worker.join().is_err();
        }
        if self.failed {
            Err("mpv shutdown worker panicked".into())
        } else {
            Ok(true)
        }
    }
}

/// GL attachment failed. Any native renderer has already been freed on the
/// caller's context; the receipt tracks remaining CPU cleanup.
#[derive(Debug)]
pub struct VideoAttachError {
    pub error: String,
    pub cleanup: StopReceipt,
}
impl std::fmt::Display for VideoAttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error)
    }
}
impl std::error::Error for VideoAttachError {}

#[derive(Clone, Copy, Debug)]
pub struct VideoPlayback {
    decoder: VideoDecoder,
    software_gl: bool,
}

impl VideoPlayback {
    pub fn for_renderer(decoder: VideoDecoder, renderer: &str) -> Self {
        Self {
            decoder,
            software_gl: matches!(
                renderer.split_whitespace().next(),
                Some("llvmpipe" | "softpipe")
            ),
        }
    }
}

struct VideoCoreTarget<'a> {
    vo: &'a str,
    playback: VideoPlayback,
}

fn prepare_core(
    asset: VideoAsset,
    volume: f64,
    muted: bool,
    audio: AudioOutput,
    vo: &str,
    permit: Option<preparation::Permit>,
) -> Result<PreparedVideo> {
    prepare_core_with_wakeup(
        asset,
        volume,
        muted,
        audio,
        VideoCoreTarget {
            vo,
            playback: VideoPlayback::for_renderer(VideoDecoder::No, ""),
        },
        permit,
        None,
    )
}

fn prepare_core_with_wakeup(
    asset: VideoAsset,
    volume: f64,
    muted: bool,
    audio: AudioOutput,
    target: VideoCoreTarget<'_>,
    permit: Option<preparation::Permit>,
    wake: Option<VideoWake>,
) -> Result<PreparedVideo> {
    let mix = AudioMix::new(volume, muted)?;
    let mut mpv = Mpv::with_initializer(|init| {
        for (key, value) in [
            ("config", "no"),
            ("load-scripts", "no"),
            ("clipboard-backends", ""),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("terminal", "no"),
            ("vo", target.vo),
            ("hwdec", target.playback.decoder.mpv_option()),
            ("idle", "yes"),
            ("keep-open", "yes"),
            ("loop-file", "no"),
            ("demuxer-lwe-loop", "yes"),
            ("pause", "yes"),
            // Integer AO gain is quantized to 1/256 in the pinned mpv. Float
            // output keeps small session gains from becoming staircase fades.
            ("audio-format", "float"),
            // Gain is applied before PCM enters the AO queue. Pulse defaults
            // to 100ms, delaying session fades relative to Scene/Web output.
            ("pulse-buffer", "20"),
            ("volume", "0"),
            ("mute", if muted { "yes" } else { "no" }),
        ] {
            init.set_option(key, value)?;
        }
        if matches!(audio, AudioOutput::Null) {
            init.set_option("ao", "null")?;
        }
        if !asset.is_comparison() {
            init.set_option("keepaspect", "no")?;
            if target.playback.software_gl {
                // Leave CPU time for rasterization. mpv uses hwdec-threads
                // separately when a hardware decoder is active.
                init.set_option("profile", "fast")?;
                init.set_option("vd-lavc-threads", "4")?;
                init.set_option("lwe-area", "yes")?;
            }
        }
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    let version: String = mpv.get_property("mpv-version").map_err(|e| e.to_string())?;
    if version != "mpv v0.41.0" {
        return Err(format!("expected fixed mpv 0.41.0, got {version}"));
    }
    let production = !asset.is_comparison();
    if production {
        mpv.request_log_messages("error")
            .map_err(|error| error.to_string())?;
    }
    let sources = stream::Sources::new(asset);
    unsafe { stream::register(&mut mpv, sources.clone()) }?;
    let notifications = VideoNotifications {
        pending: Arc::new(AtomicBool::new(true)),
        wake,
    };
    let notify = notifications.clone();
    mpv.set_wakeup_callback(move || notify.signal());
    let mpv = Arc::new(mpv);
    let (mpv, shutdown, reaper) = spawn_shutdown(mpv, permit, |task| {
        std::thread::Builder::new()
            .name("mpv-shutdown".into())
            .spawn(task)
    })?;
    Ok(PreparedVideo {
        mpv,
        shutdown,
        cleanup: StopReceipt::new(reaper),
        mix,
        notifications,
        production_asset: production,
        decoder: target.playback.decoder,
        sources,
    })
}

type ShutdownParts<T> = (Arc<T>, mpsc::Sender<()>, JoinHandle<()>);
fn spawn_shutdown<T: Send + Sync + 'static>(
    resource: Arc<T>,
    permit: Option<preparation::Permit>,
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>>,
) -> Result<ShutdownParts<T>> {
    let (shutdown, receive) = mpsc::channel();
    // This outer reservation survives destruction of the rejected spawn closure.
    let reservation = Arc::new(permit);
    let worker_reservation = reservation.clone();
    let owned = resource.clone();
    let task = Box::new(move || {
        let _ = receive.recv();
        drop(owned);
        drop(worker_reservation);
    });
    match spawn(task) {
        Ok(worker) => Ok((resource, shutdown, worker)),
        Err(error) => {
            drop(resource); // native termination completes while reservation is held
            drop(reservation);
            Err(error.to_string())
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
enum VideoSignal {
    None,
    FileLoaded,
    Shutdown,
    PlaybackRestart,
    QueueOverflow,
    HardwareDecoderMemory,
}

fn event_signal(event: &Event) -> VideoSignal {
    match event {
        Event::FileLoaded => VideoSignal::FileLoaded,
        Event::Shutdown => VideoSignal::Shutdown,
        Event::PlaybackRestart => VideoSignal::PlaybackRestart,
        Event::QueueOverflow => VideoSignal::QueueOverflow,
        Event::LogMessage {
            prefix,
            level,
            text,
            ..
        } => {
            log_diagnostic(format_args!(
                "libmpv [{prefix}] {level}: {}",
                text.trim_end()
            ));
            if (*prefix == "ffmpeg" || prefix.starts_with("ffmpeg/"))
                && [
                    "CUDA_ERROR_OUT_OF_MEMORY",
                    "VK_ERROR_OUT_OF_DEVICE_MEMORY",
                    "Error allocating a VDPAU video surface",
                    "resource allocation failed",
                ]
                .iter()
                .any(|message| text.contains(message))
            {
                VideoSignal::HardwareDecoderMemory
            } else {
                VideoSignal::None
            }
        }
        _ => VideoSignal::None,
    }
}

const DECODER_RECOVERY_TIMEOUT: Duration = Duration::from_secs(15);
const SOURCE_RELOAD_TIMEOUT: Duration = Duration::from_secs(15);
const SOURCE_POSITION_TIMEOUT: Duration = Duration::from_millis(500);
const SOURCE_POSITION_OBSERVER: u64 = 1;

enum SourceReload {
    Position {
        period: Duration,
        deadline: Instant,
    },
    Loading {
        start: f64,
        restoring: bool,
        submitted: bool,
        deadline: Instant,
    },
}

impl SourceReload {
    fn deadline(&self) -> Instant {
        match self {
            Self::Position { deadline, .. } | Self::Loading { deadline, .. } => *deadline,
        }
    }
}

#[derive(Clone, Copy)]
enum DecoderRecovery {
    Hardware,
    Switching(Instant),
    AwaitingFrame(Instant),
    Software,
}

/// Not Send/Sync; GL operations and destruction stay on the rendering thread.
/// Native core initialization and final termination run on workers.
/// ```compile_fail
/// fn send<T: Send>() {}
/// send::<wallpaperengine_media::VideoSession<'static>>();
/// ```
pub struct VideoSession<'host> {
    renderer: Option<RenderContext<'static>>,
    compiler: Option<(AsyncCompilerV1, compiler::CompilerCallbacks)>,
    mpv: Option<Arc<Mpv>>,
    state: State,
    shutdown: Option<mpsc::Sender<()>>,
    cleanup: Option<StopReceipt>,
    loaded: bool,
    frame_pending: bool,
    frame_status: FrameStatus,
    present_credit: bool,
    stop_requested: bool,
    mix: AudioMix,
    error: Option<String>,
    observed_volume: Option<f64>,
    video_aspect: Option<f32>,
    video_extent: [Option<i32>; 2],
    video_rotation: i64,
    controls: Queue,
    frame_seen: bool,
    frame_probe_sent: bool,
    decoder_recovery: DecoderRecovery,
    sources: Option<stream::Sources>,
    source_index: usize,
    source_reload: Option<SourceReload>,
    notifications: VideoNotifications,
    _host: PhantomData<&'host ()>,
    _thread: PhantomData<Rc<()>>,
}
impl PreparedVideo {
    /// Cancel an already prepared core and return its CPU shutdown receipt.
    pub fn shutdown(self) -> StopReceipt {
        drop(self.mpv);
        let _ = self.shutdown.send(());
        self.cleanup
    }

    /// Attach a loader borrowed from an existing GL host.
    ///
    /// ```compile_fail
    /// use std::ffi::c_void;
    /// use wallpaperengine_media::{PreparedVideo, VideoSession};
    /// fn escape(prepared: PreparedVideo, host: &()) -> VideoSession<'static> {
    ///     unsafe { prepared.attach(host, |_, _| std::ptr::null_mut::<c_void>()).unwrap() }
    /// }
    /// ```
    ///
    /// # Safety
    /// The caller must make the same OpenGL context current on this thread for
    /// attachment and every operation that can access or release the renderer,
    /// including drop while the renderer is live. `host` and the GL library must
    /// outlive the renderer. `get_proc` must return valid addresses for that
    /// context, or null for unavailable functions.
    pub unsafe fn attach<'host, H>(
        self,
        host: &'host H,
        get_proc: unsafe fn(*const c_void, &str) -> *mut c_void,
    ) -> std::result::Result<VideoSession<'host>, VideoAttachError> {
        unsafe {
            self.attach_with_loader(
                Loader {
                    data: host as *const H as *const c_void,
                    resolve: get_proc,
                },
                resolve,
                None,
            )
        }
    }

    /// Attach with a loader owned by the renderer until native GL destruction.
    ///
    /// ```compile_fail
    /// use wallpaperengine_media::PreparedVideo;
    /// fn attach(prepared: PreparedVideo, borrowed: &()) {
    ///     unsafe { prepared.attach_owned(borrowed, |_, _| std::ptr::null_mut()) };
    /// }
    /// ```
    ///
    /// # Safety
    /// The exact same OpenGL context must be current on this thread during
    /// attachment, update, render, presentation reporting and any operation that
    /// may release the renderer (including controls that fail, stop and drop).
    /// The caller owns the GL context and must keep it valid until native GL
    /// destruction. Data accessed by `resolve` must remain valid until then.
    /// `resolve` must return valid GL addresses for this context, or null for
    /// unavailable functions. Between calls the host may switch surfaces or
    /// contexts.
    pub unsafe fn attach_owned<L: 'static>(
        self,
        loader: L,
        resolve: fn(&L, &str) -> *mut c_void,
    ) -> std::result::Result<VideoSession<'static>, VideoAttachError> {
        unsafe { self.attach_with_loader(loader, resolve, None) }
    }

    /// Attach the product renderer. A compatible patched libmpv is required.
    ///
    /// # Safety
    /// Same OpenGL requirements as `attach_owned`. The compiler may only
    /// return live, synchronized programs from the caller's share group.
    /// The asset must hold its encoded-byte reservation. Cancel and drain
    /// compiler work before releasing an attached renderer, including after a
    /// playback failure. Compiler callbacks must not reenter libmpv.
    pub unsafe fn attach_owned_with_compiler<L: 'static>(
        self,
        loader: L,
        resolve: fn(&L, &str) -> *mut c_void,
        compiler: impl VideoCompiler + 'static,
    ) -> std::result::Result<VideoSession<'static>, VideoAttachError> {
        if !self.production_asset {
            return Err(VideoAttachError {
                error: "async video requires a file-backed or budgeted encoded asset".into(),
                cleanup: self.shutdown(),
            });
        }
        let abi = match AsyncCompilerV1::load() {
            Ok(abi) => abi,
            Err(error) => {
                return Err(VideoAttachError {
                    error,
                    cleanup: self.shutdown(),
                });
            }
        };
        let callbacks = compiler::CompilerCallbacks::new(compiler);
        unsafe { self.attach_with_loader(loader, resolve, Some((abi, callbacks))) }
    }

    unsafe fn attach_with_loader<'host, L: 'static>(
        self,
        loader: L,
        resolve: fn(&L, &str) -> *mut c_void,
        compiler: Option<(AsyncCompilerV1, compiler::CompilerCallbacks)>,
    ) -> std::result::Result<VideoSession<'host>, VideoAttachError> {
        let mut session = VideoSession::from_prepared(self);
        session.compiler = compiler;
        let mpv = session.mpv.as_ref().unwrap().clone();
        // Transfer the extra Arc even on error, so final core destruction stays
        // on the reaper after the session drops its own Arc and signals it.
        let create = || unsafe {
            mpv.create_owned_render_context([
                RenderParam::ApiType(RenderParamApiType::OpenGl),
                RenderParam::InitParams(OpenGLInitParams {
                    ctx: loader,
                    get_proc_address: resolve,
                }),
            ])
            .map_err(|error| error.to_string())
        };
        let created = match &mut session.compiler {
            Some((abi, compiler)) => {
                unsafe { compiler.register(*abi, create) }.and_then(|result| result)
            }
            None => create(),
        };
        let renderer = match created {
            Ok(renderer) => renderer,
            Err(error) => {
                let error = session.compiler_error().unwrap_or(error);
                return Err(session.attach_failure(error));
            }
        };
        session.renderer = Some(renderer);
        if let Some(error) = session.compiler_error() {
            return Err(session.attach_failure(error));
        }
        let notify = session.notifications.clone();
        session
            .renderer
            .as_mut()
            .unwrap()
            .set_update_callback(move || notify.signal());
        match session.load() {
            Ok(()) => Ok(session),
            Err(error) => Err(session.attach_failure(error)),
        }
    }
}
impl<'host> VideoSession<'host> {
    fn from_prepared(prepared: PreparedVideo) -> Self {
        Self {
            renderer: None,
            compiler: None,
            mpv: Some(prepared.mpv),
            state: State::Loading,
            shutdown: Some(prepared.shutdown),
            cleanup: Some(prepared.cleanup),
            loaded: false,
            frame_pending: false,
            frame_status: FrameStatus::NoFrame,
            present_credit: false,
            stop_requested: false,
            mix: prepared.mix,
            error: None,
            observed_volume: None,
            video_aspect: None,
            video_extent: [None; 2],
            video_rotation: 0,
            controls: Queue::default(),
            frame_seen: false,
            frame_probe_sent: false,
            decoder_recovery: match prepared.decoder {
                VideoDecoder::No => DecoderRecovery::Software,
                _ => DecoderRecovery::Hardware,
            },
            sources: Some(prepared.sources),
            source_index: 0,
            source_reload: None,
            notifications: prepared.notifications,
            _host: PhantomData,
            _thread: PhantomData,
        }
    }
    #[cfg(test)]
    fn base(
        asset: VideoAsset,
        volume: f64,
        muted: bool,
        audio: AudioOutput,
        vo: &str,
    ) -> Result<Self> {
        Ok(Self::from_prepared(prepare_core(
            asset, volume, muted, audio, vo, None,
        )?))
    }
    fn load(&mut self) -> Result<()> {
        self.active()?
            .observe_property("video-out-params/aspect", libmpv2::Format::Double, 0)
            .map_err(|error| error.to_string())?;
        for property in [
            "video-out-params/w",
            "video-out-params/h",
            "video-out-params/rotate",
        ] {
            self.active()?
                .observe_property(property, libmpv2::Format::Int64, 0)
                .map_err(|error| error.to_string())?;
        }
        self.enqueue([Action::Load])
    }
    fn enqueue<const N: usize>(&mut self, actions: [Action; N]) -> Result<()> {
        self.active()?;
        self.controls.enqueue(actions)?;
        self.dispatch()
    }
    fn dispatch(&mut self) -> Result<()> {
        let Some((id, action)) = self.controls.next() else {
            return Ok(());
        };
        if let Action::LoadSource { source, start } = action {
            let start = format!("start={start:.6}");
            let result = self.active()?.command_async(
                id,
                "loadfile",
                &[stream::Sources::url(source), "replace", "-1", &start],
            );
            if let Err(error) = result {
                self.controls.complete(id);
                return self.reload_failed(error.to_string());
            }
            // Preserve the host's previous image and presentation credit.
            self.loaded = false;
            self.frame_pending = false;
            self.frame_status = FrameStatus::NoFrame;
            self.frame_seen = false;
            self.frame_probe_sent = false;
            if let Some(SourceReload::Loading { submitted, .. }) = &mut self.source_reload {
                *submitted = true;
            }
            return Ok(());
        }
        let mpv = self.active()?;
        let result = match action {
            Action::Load => mpv.command_async(id, "loadfile", &[stream::Sources::url(0)]),
            Action::LoadSource { .. } => unreachable!(),
            Action::SoftwareDecode => mpv.set_property_async(id, "hwdec", "no"),
            Action::Mute(value) => mpv.set_property_async(id, "mute", value),
            Action::Volume(value) => mpv.set_property_async(id, "volume", value),
            Action::Pause(value) => mpv.set_property_async(id, "pause", value),
            Action::GetVolume => mpv.get_property_async(id, "volume", libmpv2::Format::Double),
            Action::GetFrame => {
                mpv.get_property_async(id, "video-frame-info/interlaced", libmpv2::Format::Flag)
            }
        }
        .map_err(|e| e.to_string());
        self.checked(result)
    }
    fn checked<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result {
            self.log_pending_errors();
            self.error.get_or_insert_with(|| error.clone());
            self.controls.cancel();
            self.present_credit = false;
            self.frame_status = FrameStatus::Failed;
            self.state = State::Failed;
        }
        result
    }

    fn log_pending_errors(&self) {
        let Some(mpv) = &self.mpv else {
            return;
        };
        // A terminal failure cancels control replies. Drain queued diagnostics
        // now, because the session will no longer receive ordinary updates.
        for _ in 0..1024 {
            match mpv.wait_event(0.0) {
                Some(Ok(event)) => {
                    event_signal(&event);
                }
                Some(Err(_)) => {}
                None => break,
            }
        }
    }
    fn active(&self) -> Result<&Mpv> {
        if matches!(self.state, State::Failed | State::Stopping | State::Stopped) {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| "session is stopped".into()));
        }
        self.mpv
            .as_deref()
            .ok_or_else(|| "session is stopped or failed".into())
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    /// Whether a GL context is still required to release this session.
    pub fn has_renderer(&self) -> bool {
        self.renderer.is_some()
    }
    pub fn frame_status(&self) -> FrameStatus {
        self.frame_status
    }
    /// Display aspect includes the sample aspect ratio and the video's rotation.
    pub fn video_aspect(&self) -> Option<f32> {
        self.video_aspect.map(|aspect| {
            if self.video_swaps_axes() {
                aspect.recip()
            } else {
                aspect
            }
        })
    }

    /// Pixel extent after video filters and rotation, before aspect correction.
    pub fn video_pixel_extent(&self) -> Option<(i32, i32)> {
        let [width, height] = self.video_extent;
        let (width, height) = (width?, height?);
        Some(if self.video_swaps_axes() {
            (height, width)
        } else {
            (width, height)
        })
    }

    fn video_swaps_axes(&self) -> bool {
        self.video_rotation.rem_euclid(180) == 90
    }
    fn frame_requested(&self) -> bool {
        self.loaded
            && !matches!(self.decoder_recovery, DecoderRecovery::Switching(_))
            && (self.frame_pending || self.frame_status == FrameStatus::Pending)
    }

    /// Deadline for a decoder recovery or source replacement.
    pub fn recovery_deadline(&self) -> Option<Instant> {
        self.decoder_deadline()
            .into_iter()
            .chain(self.source_reload.as_ref().map(SourceReload::deadline))
            .min()
    }

    fn decoder_deadline(&self) -> Option<Instant> {
        match self.decoder_recovery {
            DecoderRecovery::Switching(deadline) | DecoderRecovery::AwaitingFrame(deadline) => {
                Some(deadline)
            }
            _ => None,
        }
    }

    /// Whether native notifications, a pending frame, or an error need service.
    /// This only inspects Rust state and does not require a current GL context.
    pub fn needs_update(&self) -> bool {
        self.notifications.pending.load(Ordering::Acquire)
            || self.frame_requested()
            || self
                .recovery_deadline()
                .is_some_and(|deadline| Instant::now() >= deadline)
            || matches!(self.state, State::Failed | State::Stopping | State::Stopped)
    }

    /// Queue a new source while retaining the current image and playback controls.
    /// When the loop period is known, keep the current position inside the loop.
    pub fn replace_asset(
        &mut self,
        asset: VideoAsset,
        source_duration: Option<Duration>,
    ) -> Result<()> {
        self.active()?;
        if !self.loaded
            || !matches!(self.state, State::Ready | State::Running | State::Paused)
            || self.asset_replacement_pending()
            || self.decoder_deadline().is_some()
        {
            return Err("video source cannot be replaced in the current state".into());
        }
        self.set_pending_source(Some(asset));
        if let Some(period) = source_duration.filter(|period| !period.is_zero())
            && self
                .active()?
                .observe_property(
                    "time-pos",
                    libmpv2::Format::Double,
                    SOURCE_POSITION_OBSERVER,
                )
                .is_ok()
        {
            self.source_reload = Some(SourceReload::Position {
                period,
                deadline: Instant::now() + SOURCE_POSITION_TIMEOUT,
            });
            return Ok(());
        }
        self.load_source(0.0, false)
    }

    pub fn asset_replacement_pending(&self) -> bool {
        self.source_reload.is_some()
    }

    fn set_pending_source(&self, source: Option<VideoAsset>) {
        self.sources
            .as_ref()
            .expect("active video sources")
            .set(self.source_index ^ 1, source);
    }

    fn load_source(&mut self, start: f64, restoring: bool) -> Result<()> {
        let source = self.source_index ^ usize::from(!restoring);
        if let Err(error) = self
            .controls
            .enqueue([Action::LoadSource { source, start }])
        {
            self.source_reload = None;
            self.set_pending_source(None);
            return if restoring {
                self.checked(Err(error))
            } else {
                Err(error)
            };
        }
        self.source_reload = Some(SourceReload::Loading {
            start,
            restoring,
            submitted: false,
            deadline: Instant::now() + SOURCE_RELOAD_TIMEOUT,
        });
        self.dispatch()
    }

    fn source_position(&mut self, position: Option<f64>) -> Result<()> {
        if let Some(SourceReload::Position { period, .. }) = self.source_reload {
            let _ = self.active()?.unobserve_property(SOURCE_POSITION_OBSERVER);
            let start = position
                .filter(|time| time.is_finite() && *time >= 0.0)
                .map_or(0.0, |time| time.rem_euclid(period.as_secs_f64()));
            if let Err(error) = self.load_source(start, false) {
                log_diagnostic(format_args!(
                    "Video source replacement could not be queued: {error}"
                ));
            }
        }
        Ok(())
    }

    fn reload_failed(&mut self, error: String) -> Result<()> {
        if let Some(SourceReload::Loading {
            start,
            restoring: false,
            ..
        }) = self.source_reload
        {
            log_diagnostic(format_args!("Video source replacement failed: {error}"));
            self.load_source(start, true)
        } else {
            self.checked(Err(error))
        }
    }

    /// Drain queued events without waiting. FileLoaded alone never signals Ready.
    pub fn update(&mut self) -> Result<bool> {
        self.active()?;
        match self.source_reload {
            Some(SourceReload::Position { deadline, .. }) if Instant::now() >= deadline => {
                self.source_position(None)?;
            }
            Some(SourceReload::Loading {
                deadline,
                submitted,
                restoring,
                ..
            }) if Instant::now() >= deadline => {
                if submitted || restoring {
                    self.controls.discard_failed_source_command();
                    self.controls.discard_queued_sources();
                    self.reload_failed("no frame arrived after reloading the source".into())?;
                } else {
                    self.controls.discard_queued_sources();
                    self.set_pending_source(None);
                    self.source_reload = None;
                    log_diagnostic(format_args!(
                        "Video source replacement was not submitted in time"
                    ));
                }
            }
            _ => {}
        }
        if self
            .decoder_deadline()
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return self.checked(Err(
                "Video did not recover after switching to software decoding".into(),
            ));
        }
        // Clear before calling mpv so a callback during either drain remains
        // pending for the next tick.
        if !self.notifications.pending.swap(false, Ordering::AcqRel) {
            return Ok(self.frame_requested());
        }
        const MAX_EVENTS: usize = 256;
        for index in 0..MAX_EVENTS {
            let mut volume = None;
            let mut reply = None;
            let mut current_frame = false;
            let mut video_aspect = None;
            let mut video_extent = None;
            let mut video_rotation = None;
            let mut source_position = None;
            let event = self.active()?.wait_event(0.0).map(|event| {
                event.map(|e| match e {
                    Event::GetPropertyReply {
                        result: libmpv2::events::PropertyData::Flag(_),
                        reply_userdata,
                        ..
                    } => {
                        current_frame = true;
                        reply = Some(reply_userdata);
                        VideoSignal::None
                    }
                    Event::GetPropertyReply {
                        result: libmpv2::events::PropertyData::Double(value),
                        reply_userdata,
                        ..
                    } => {
                        volume = Some(value);
                        reply = Some(reply_userdata);
                        VideoSignal::None
                    }
                    Event::SetPropertyReply(id) | Event::CommandReply(id) => {
                        reply = Some(id);
                        VideoSignal::None
                    }
                    Event::PropertyChange {
                        name,
                        change: libmpv2::events::PropertyData::Double(value),
                        ..
                    } if name == "video-out-params/aspect" => {
                        video_aspect = Some(value as f32);
                        VideoSignal::None
                    }
                    Event::PropertyChange {
                        name,
                        change: libmpv2::events::PropertyData::Int64(value),
                        ..
                    } if matches!(name.as_str(), "video-out-params/w" | "video-out-params/h") => {
                        let axis = usize::from(name == "video-out-params/h");
                        video_extent = Some((axis, value));
                        VideoSignal::None
                    }
                    Event::PropertyChange {
                        name,
                        change: libmpv2::events::PropertyData::Int64(value),
                        ..
                    } if name == "video-out-params/rotate" => {
                        video_rotation = Some(value);
                        VideoSignal::None
                    }
                    Event::PropertyChange {
                        name,
                        change,
                        reply_userdata: SOURCE_POSITION_OBSERVER,
                    } if name == "time-pos" => {
                        source_position = Some(match change {
                            libmpv2::events::PropertyData::Double(value) => Some(value),
                            _ => None,
                        });
                        VideoSignal::None
                    }
                    _ => event_signal(&e),
                })
            });
            if let Some(aspect) = video_aspect.filter(|value| (0.0001..=10_000.).contains(value)) {
                self.video_aspect = Some(aspect);
            }
            if let Some((axis, value)) = video_extent {
                self.video_extent[axis] = i32::try_from(value).ok().filter(|value| *value > 0);
            }
            if let Some(rotation) = video_rotation {
                self.video_rotation = rotation;
            }
            if let Some(position) = source_position {
                self.source_position(position)?;
            }
            if let Some(action) = reply.and_then(|id| self.controls.complete(id)) {
                match action {
                    Action::SoftwareDecode => {
                        if let DecoderRecovery::Switching(deadline) = self.decoder_recovery {
                            self.decoder_recovery = DecoderRecovery::AwaitingFrame(deadline);
                        }
                    }
                    Action::GetVolume => self.observed_volume = volume,
                    Action::GetFrame if current_frame => {
                        self.frame_seen = true;
                        self.frame_pending = true;
                    }
                    Action::Pause(false) => self.state = State::Running,
                    Action::Pause(true) if self.state == State::Running => {
                        self.state = State::Paused
                    }
                    _ => {}
                }
                self.dispatch()?;
            }
            match event {
                None => break,
                Some(Ok(signal)) => self.handle_signal(signal)?,
                Some(Err(error)) => {
                    let rejected_load = error == libmpv2::Error::Raw(libmpv2::mpv_error::Command)
                        && self.controls.discard_failed_source_command();
                    let failed_file = matches!(
                        error,
                        libmpv2::Error::Raw(
                            libmpv2::mpv_error::LoadingFailed
                                | libmpv2::mpv_error::NothingToPlay
                                | libmpv2::mpv_error::UnknownFormat
                                | libmpv2::mpv_error::Unsupported
                                | libmpv2::mpv_error::VoInitFailed
                                | libmpv2::mpv_error::AoInitFailed
                        )
                    );
                    if rejected_load || failed_file {
                        self.reload_failed(error.to_string())?;
                    } else {
                        return self.checked(Err(error.to_string()));
                    }
                }
            }
            if index == MAX_EVENTS - 1 {
                self.notifications.signal();
            }
        }
        if let Some(renderer) = &self.renderer
            && !matches!(self.decoder_recovery, DecoderRecovery::Switching(_))
        {
            let update = renderer.update().map_err(|e| e.to_string());
            self.frame_pending |=
                self.checked(update)? & libmpv2::render::mpv_render_update::Frame != 0;
        }
        if self.compiler.is_none() && self.loaded && self.frame_pending && !self.frame_seen {
            let info = self
                .renderer
                .as_ref()
                .map(|r| r.frame_target_time().map_err(|e| e.to_string()))
                .transpose();
            self.frame_seen = self.checked(info)?.flatten().is_some();
        }
        Ok(self.frame_requested())
    }
    fn handle_signal(&mut self, signal: VideoSignal) -> Result<()> {
        match signal {
            VideoSignal::FileLoaded => self.loaded = true,
            VideoSignal::Shutdown => return self.checked(Err("mpv shutdown".into())),
            VideoSignal::PlaybackRestart
                if self.compiler.is_none() && self.renderer.is_some() && !self.frame_probe_sent =>
            {
                self.frame_probe_sent = true;
                self.enqueue([Action::GetFrame])?;
            }
            VideoSignal::QueueOverflow => {
                return self.checked(Err(
                    "mpv event queue overflow: session state was lost".into()
                ));
            }
            VideoSignal::HardwareDecoderMemory
                if matches!(self.decoder_recovery, DecoderRecovery::Hardware) =>
            {
                // Reinitialization seeks to the current video position when available.
                // Keep the last completed image while libmpv switches decoders.
                self.decoder_recovery =
                    DecoderRecovery::Switching(Instant::now() + DECODER_RECOVERY_TIMEOUT);
                log_diagnostic(format_args!(
                    "libmpv: GPU decoder allocation failed; switching to software decoding"
                ));
                self.enqueue([Action::SoftwareDecode])?;
            }
            _ => {}
        }
        Ok(())
    }
    /// Comparison convenience. Use `render_frame` to distinguish a pending
    /// candidate from a frame that was never available.
    ///
    /// # Safety
    /// FBO must belong to the retained current context and have the supplied extent.
    /// The host must restore its GL state after this call.
    pub unsafe fn render(&mut self, fbo: i32, width: i32, height: i32, flip: bool) -> Result<bool> {
        unsafe { self.render_frame(fbo, width, height, flip) }
            .map(|status| status == FrameStatus::Complete)
    }

    /// Attempt to render into a private candidate FBO. Only Complete allows
    /// the candidate to be used for present. A pending candidate may be
    /// retried on a compiler wake or a later frame notification.
    ///
    /// # Safety
    /// FBO must belong to the current renderer context and match its extent.
    /// The caller must restore the host's GL state.
    pub unsafe fn render_frame(
        &mut self,
        fbo: i32,
        width: i32,
        height: i32,
        flip: bool,
    ) -> Result<FrameStatus> {
        self.active()?;
        if width <= 0 || height <= 0 {
            return Err("invalid render extent".into());
        }
        if matches!(self.decoder_recovery, DecoderRecovery::Switching(_)) {
            return Ok(FrameStatus::NoFrame);
        }
        if !self.loaded {
            return self.apply_frame_status(FrameStatus::NoFrame);
        }
        let renderer = self.renderer.as_ref().ok_or("no renderer")?;
        let expects_new_frame = matches!(
            self.source_reload,
            Some(SourceReload::Loading {
                submitted: true,
                ..
            })
        ) || (self.state == State::Running
            && matches!(self.decoder_recovery, DecoderRecovery::AwaitingFrame(_)));
        let timing = if expects_new_frame {
            renderer.frame_target_time_with_freshness()
        } else {
            renderer
                .frame_target_time()
                .map(|target| target.map(|target| (target, true)))
        };
        let timing = self.checked(timing.map_err(|error| error.to_string()))?;
        let target = timing.map(|(target, _)| target);
        if self.compiler.is_none() {
            self.frame_seen |= target.is_some();
            // Stock comparison only. Without native status, a retained frame
            // requires proof of an earlier PRESENT or an actual current image.
            if !self.frame_seen {
                return self.apply_frame_status(FrameStatus::NoFrame);
            }
        }
        if target.is_some_and(|target| target > self.active().unwrap().get_time_ns()) {
            // A future frame leaves the prior candidate status intact. The
            // caller uses next_frame_delay() to schedule the next attempt.
            return Ok(FrameStatus::NoFrame);
        }
        let result = self
            .renderer
            .as_ref()
            .unwrap()
            .render::<()>(fbo, width, height, flip)
            .map_err(|e| e.to_string());
        // Read the thread-local result immediately, before any other renderer
        // call. On a native error prefer the compiler callback diagnostic.
        let status = self.compiler.as_ref().map(|(abi, _)| abi.frame_status());
        if let Err(error) = result {
            return self.checked(Err(self.compiler_error().unwrap_or(error)));
        }
        if let Some(error) = self.compiler_error() {
            return self.checked(Err(error));
        }
        let status = self.checked(status.unwrap_or(Ok(FrameStatus::Complete)))?;
        if expects_new_frame
            && status == FrameStatus::Complete
            && !timing.is_some_and(|(_, fresh)| fresh)
        {
            // Let mpv consume its redraw while keeping the last published image.
            return self.apply_frame_status(FrameStatus::NoFrame);
        }
        self.apply_frame_status(status)
    }

    fn compiler_error(&self) -> Option<String> {
        self.compiler
            .as_ref()
            .and_then(|(_, compiler)| compiler.error().map(str::to_owned))
    }

    fn apply_frame_status(&mut self, status: FrameStatus) -> Result<FrameStatus> {
        self.frame_status = status;
        self.present_credit = status == FrameStatus::Complete;
        self.frame_pending = false;
        if status == FrameStatus::Complete
            && matches!(self.decoder_recovery, DecoderRecovery::AwaitingFrame(_))
        {
            self.decoder_recovery = DecoderRecovery::Software;
        }
        if status == FrameStatus::Complete
            && let Some(SourceReload::Loading {
                restoring,
                submitted: true,
                ..
            }) = self.source_reload
        {
            if !restoring {
                self.source_index ^= 1;
            }
            self.set_pending_source(None);
            self.source_reload = None;
        }
        match status {
            FrameStatus::Complete if self.state == State::Loading => self.state = State::Ready,
            FrameStatus::Failed => {
                let error = self
                    .compiler_error()
                    .unwrap_or_else(|| "libmpv could not render the frame".into());
                return self.checked(Err(error));
            }
            _ => {}
        }
        Ok(status)
    }

    /// Delay until mpv's next target. An event loop may schedule a timer
    /// rather than spinning while an advertised frame's PTS is in the future.
    pub fn next_frame_delay(&self) -> Result<Option<Duration>> {
        let mpv = self.active()?;
        if !self.loaded || matches!(self.decoder_recovery, DecoderRecovery::Switching(_)) {
            return Ok(None);
        }
        self.renderer
            .as_ref()
            .map(|renderer| {
                renderer
                    .frame_target_time()
                    .map_err(|error| error.to_string())
            })
            .transpose()
            .map(|target| {
                target.flatten().map(|target| {
                    Duration::from_nanos(target.saturating_sub(mpv.get_time_ns()).max(0) as u64)
                })
            })
    }
    pub fn play(&mut self) -> Result<()> {
        if !matches!(self.state, State::Ready | State::Paused | State::Running) {
            return Err("video is not ready".into());
        }
        self.enqueue([Action::Pause(false)])
    }
    pub fn pause(&mut self) -> Result<()> {
        self.enqueue([Action::Pause(true)])
    }
    pub fn set_audio(&mut self, volume: f64, gain: f64, muted: bool) -> Result<()> {
        let mut mix = AudioMix::new(volume, muted)?;
        mix.set_gain(gain)?;
        if self.state == State::Loading && gain != 0.0 {
            return Err("preparing video must retain zero session gain".into());
        }
        let volume = Action::Volume(mix.effective_percent());
        match (self.mix.muted, muted) {
            (false, true) => self.enqueue([Action::Mute(true), volume])?,
            (true, false) => self.enqueue([volume, Action::Mute(false)])?,
            _ => self.enqueue([volume])?,
        }
        self.mix = mix;
        Ok(())
    }

    pub fn controls_idle(&self) -> bool {
        self.controls.is_idle()
    }
    /// Query after all earlier controls have acknowledged completion.
    pub fn request_volume(&mut self) -> Result<()> {
        self.enqueue([Action::GetVolume])?;
        self.observed_volume = None;
        Ok(())
    }
    pub fn observed_volume(&self) -> Option<f64> {
        self.observed_volume
    }
    /// Report only after the host actually presents a rendered frame.
    pub fn report_presented(&mut self) {
        if self.take_present_credit() {
            let renderer = self.renderer.as_ref().expect("completed native render");
            renderer.report_swap();
        }
    }

    fn take_present_credit(&mut self) -> bool {
        std::mem::take(&mut self.present_credit)
    }

    /// Close playback and control admission before the host cancels and drains
    /// compiler jobs. No renderer or callback owner is freed here.
    pub fn begin_stop(&mut self) -> Result<()> {
        if self.stop_requested || self.mpv.is_none() {
            return Ok(());
        }
        self.stop_requested = true;
        self.controls.cancel();
        self.present_credit = false;
        if self.state != State::Failed {
            self.state = State::Stopping;
        }
        // The host must still release this core if the stop cannot be queued.
        // Reserve a request ID outside Queue's monotonically increasing IDs.
        self.mpv
            .as_ref()
            .unwrap()
            .command_async(0, "stop", &[])
            .map_err(|error| error.to_string())
    }
    /// Stop a comparison session, or close playback admission for an async
    /// session. For async sessions call begin_stop to observe queue errors,
    /// then drain compiler work and use into_stop_receipt to finish shutdown.
    pub fn stop(&mut self) {
        if self.compiler.is_some() {
            let _ = self.begin_stop();
            return;
        }
        if self.cleanup.as_ref().is_some_and(|cleanup| cleanup.failed)
            || self.state == State::Stopped
        {
            return;
        }
        self.release();
        self.state = State::Stopping;
        self.poll_stop();
    }
    /// True only after decoder callbacks and the mpv core have been reclaimed.
    pub fn poll_stop(&mut self) -> bool {
        if self.mpv.is_some() {
            return false;
        }
        match self.cleanup.as_mut().unwrap().poll() {
            Ok(false) => false,
            Ok(true) => {
                if self.state == State::Stopping {
                    self.state = State::Stopped;
                }
                true
            }
            Err(error) => {
                self.error = Some(error);
                self.state = State::Failed;
                false
            }
        }
    }
    /// Free any remaining renderer on the attaching current GL context and
    /// return the independent CPU shutdown receipt. For async sessions, call
    /// begin_stop and drain the compiler's outstanding jobs before this.
    pub fn into_stop_receipt(mut self) -> StopReceipt {
        self.release();
        self.cleanup.take().unwrap()
    }
    fn attach_failure(self, error: String) -> VideoAttachError {
        self.log_pending_errors();
        VideoAttachError {
            error,
            cleanup: self.into_stop_receipt(),
        }
    }
    fn release(&mut self) {
        self.controls.cancel();
        drop(self.renderer.take());
        drop(self.compiler.take());
        drop(self.mpv.take());
        self.sources.take();
        self.source_reload = None;
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
    }
}
impl Drop for VideoSession<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{Arc, atomic::Ordering},
        time::{Duration, Instant},
    };

    #[test]
    fn video_diagnostics_do_not_panic_when_stderr_is_full() {
        const CHILD: &str = "LWE_TEST_FULL_STDERR";
        if std::env::var_os(CHILD).is_some() {
            assert_eq!(
                event_signal(&Event::LogMessage {
                    prefix: "renderer".into(),
                    level: "error".into(),
                    text: "injected video error".into(),
                    log_level: 20,
                }),
                VideoSignal::None
            );
            return;
        }
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::video_diagnostics_do_not_panic_when_stderr_is_full",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stderr(full)
            .status()
            .unwrap();
        assert!(
            status.success(),
            "video logging terminated the child: {status}"
        );
    }

    #[test]
    fn video_error_subscription_works_with_terminal_disabled() {
        let mpv = Mpv::with_initializer(|init| {
            init.set_option("config", "no")?;
            init.set_option("terminal", "no")?;
            init.set_option("vo", "null")?;
            init.set_option("ao", "null")
        })
        .unwrap();
        let observer = mpv.create_client(Some("without_logs")).unwrap();
        mpv.request_log_messages("error").unwrap();
        mpv.command("loadfile", &["/nonexistent/lwe-video-diagnostics.mp4"])
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(Ok(Event::LogMessage { text, .. })) = mpv.wait_event(0.0)
                && text.contains("lwe-video-diagnostics.mp4")
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "video error log was not delivered"
            );
            std::thread::yield_now();
        }
        while let Some(event) = observer.wait_event(0.0) {
            assert!(!matches!(event, Ok(Event::LogMessage { .. })));
        }
    }

    #[test]
    fn software_video_profile_follows_renderer_not_decoder() {
        for (renderer, decoder, fast) in [
            ("llvmpipe (LLVM 20.1.0, 256 bits)", VideoDecoder::No, true),
            ("softpipe", VideoDecoder::Auto, true),
            ("AMD Radeon", VideoDecoder::No, false),
            ("", VideoDecoder::NvdecCopy, false),
        ] {
            let bytes = wav();
            let budget = wallpaperengine_resources::Budget::new(bytes.len()).unwrap();
            let asset = VideoAsset::read_accounted(&bytes[..], bytes.len(), &budget).unwrap();
            let prepared = prepare_core_with_wakeup(
                asset,
                1.,
                true,
                AudioOutput::Null,
                VideoCoreTarget {
                    vo: "null",
                    playback: VideoPlayback::for_renderer(decoder, renderer),
                },
                None,
                None,
            )
            .unwrap();
            let option = |key: &str| prepared.mpv.get_property::<String>(key).unwrap();
            assert_eq!(option("options/hwdec"), decoder.mpv_option());
            assert_eq!(
                option("options/linear-downscaling"),
                if fast { "no" } else { "yes" }
            );
            assert_eq!(option("options/lwe-area"), if fast { "yes" } else { "no" });
            assert_eq!(
                option("options/vd-lavc-threads"),
                if fast { "4" } else { "0" }
            );
        }
    }

    #[test]
    fn hardware_decoder_memory_error_switches_the_live_core_to_software() {
        let mut session = VideoSession::from_prepared(
            prepare_core_with_wakeup(
                VideoAsset::new(wav()),
                1.0,
                true,
                AudioOutput::Null,
                VideoCoreTarget {
                    vo: "null",
                    playback: VideoPlayback::for_renderer(VideoDecoder::Auto, ""),
                },
                None,
                None,
            )
            .unwrap(),
        );
        let event = Event::LogMessage {
            prefix: "ffmpeg".into(),
            level: "error".into(),
            text: "Vulkan: Failed to allocate memory: VK_ERROR_OUT_OF_DEVICE_MEMORY".into(),
            log_level: 20,
        };
        session.handle_signal(event_signal(&event)).unwrap();
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            session.update().unwrap();
            let decoder: String = session.active().unwrap().get_property("hwdec").unwrap();
            if decoder == "no" && session.controls_idle() {
                break;
            }
            assert!(Instant::now() < deadline, "decoder remained {decoder}");
            std::thread::sleep(Duration::from_millis(2));
        }
        let recovery_deadline = session.recovery_deadline().unwrap();
        session.handle_signal(event_signal(&event)).unwrap();
        assert!(session.controls_idle());
        assert_eq!(session.recovery_deadline(), Some(recovery_deadline));
        session.apply_frame_status(FrameStatus::Complete).unwrap();
        assert_eq!(session.recovery_deadline(), None);
        session.handle_signal(event_signal(&event)).unwrap();
        assert!(session.controls_idle());
        assert_eq!(session.recovery_deadline(), None);
        wait_receipt(session.into_stop_receipt());
    }

    #[test]
    fn decoder_switch_without_a_new_frame_exposes_a_terminal_failure() {
        let mut session =
            VideoSession::base(VideoAsset::new(wav()), 1.0, true, AudioOutput::Null, "null")
                .unwrap();
        session
            .notifications
            .pending
            .store(false, Ordering::Release);
        for recovery in [
            DecoderRecovery::Switching(Instant::now()),
            DecoderRecovery::AwaitingFrame(Instant::now()),
        ] {
            session.state = State::Running;
            session.decoder_recovery = recovery;
            assert!(session.needs_update());
            assert_eq!(
                session.update().unwrap_err(),
                "Video did not recover after switching to software decoding"
            );
            assert_eq!(session.state(), State::Failed);
        }
        wait_receipt(session.into_stop_receipt());
    }

    fn wait_receipt(mut receipt: StopReceipt) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !receipt.poll().unwrap() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
    #[test]
    fn render_pending_preserves_loading_and_cannot_credit_a_present() {
        let mut session =
            VideoSession::base(VideoAsset::new(wav()), 1.0, true, AudioOutput::Null, "null")
                .unwrap();
        // Advance the renderer's reported state without a fresh native wake.
        session.loaded = true;
        session.notifications.pending = Arc::new(AtomicBool::new(false));
        assert_eq!(
            session.apply_frame_status(FrameStatus::Pending).unwrap(),
            FrameStatus::Pending
        );
        assert_eq!(session.state(), State::Loading);
        assert!(session.needs_update());
        assert!(session.update().unwrap());
        assert!(!session.take_present_credit());
        assert_eq!(
            session.apply_frame_status(FrameStatus::Complete).unwrap(),
            FrameStatus::Complete
        );
        assert_eq!(session.state(), State::Ready);
        assert!(!session.needs_update());
        assert!(session.take_present_credit());
        assert!(!session.take_present_credit());
        session.state = State::Running;
        session.apply_frame_status(FrameStatus::Pending).unwrap();
        assert_eq!(session.state(), State::Running);
        assert!(!session.take_present_credit());
    }
    #[test]
    fn unaccounted_video_cannot_attach_to_the_product_renderer() {
        struct UnreachableCompiler;
        impl VideoCompiler for UnreachableCompiler {
            fn compile(&mut self, _: ShaderSource<'_>) -> CompileOutcome {
                panic!("unaccounted asset cannot compile shaders")
            }
            fn release(&mut self, _: std::num::NonZeroU64) {
                panic!("unaccounted asset cannot have a shader lease")
            }
            fn reserve(&mut self, _: AllocationKind, _: u64) -> Result<std::num::NonZeroU64> {
                panic!("unaccounted asset cannot reserve GPU memory")
            }
            fn release_allocation(&mut self, _: std::num::NonZeroU64) {
                panic!("unaccounted asset cannot have a GPU reservation")
            }
        }
        let prepared = prepare_core(
            VideoAsset::new(wav()),
            1.0,
            true,
            AudioOutput::Null,
            "null",
            None,
        )
        .unwrap();
        // This guard runs before ABI lookup or touching a renderer context.
        let Err(error) = (unsafe {
            prepared.attach_owned_with_compiler(
                (),
                |_, _| panic!("unaccounted asset cannot resolve GL"),
                UnreachableCompiler,
            )
        }) else {
            panic!("product attach accepted unaccounted bytes");
        };
        assert!(
            error
                .error
                .contains("file-backed or budgeted encoded asset")
        );
        wait_receipt(error.cleanup);
    }
    #[test]
    fn real_core_wakes_for_file_loaded_and_begin_stop_closes_playback() {
        use wallpaperengine_resources::Budget;

        let (notify, notifications) = mpsc::sync_channel(1);
        let wake: VideoWake = Arc::new(move || {
            let _ = notify.try_send(());
        });
        let encoded = wav();
        let budget = Budget::new(encoded.len()).unwrap();
        let asset = VideoAsset::read_accounted(&encoded[..], encoded.len(), &budget).unwrap();
        let stats = asset.stats();
        let prepared = prepare_core_with_wakeup(
            asset,
            1.0,
            true,
            AudioOutput::Null,
            VideoCoreTarget {
                vo: "null",
                playback: VideoPlayback::for_renderer(VideoDecoder::NvdecCopy, ""),
            },
            None,
            Some(wake),
        )
        .unwrap();
        let decoder: String = prepared.mpv.get_property("options/hwdec").unwrap();
        assert_eq!(decoder, "nvdec-copy");
        let mut session = VideoSession::from_prepared(prepared);
        session.load().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.loaded {
            notifications
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            session.update().unwrap();
        }
        assert_eq!(session.state(), State::Loading);
        session.apply_frame_status(FrameStatus::Complete).unwrap();
        session.play().unwrap();
        while session.state() != State::Running {
            notifications
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            session.update().unwrap();
        }
        session.set_audio(0.5, 1.0, false).unwrap();
        session.request_volume().unwrap();
        while session.observed_volume().is_none() {
            notifications
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            session.update().unwrap();
        }
        assert_eq!(session.observed_volume(), Some(50.0));
        session.begin_stop().unwrap();
        session.begin_stop().unwrap();
        assert_eq!(session.state(), State::Stopping);
        assert!(!session.take_present_credit());
        assert!(session.update().is_err());
        assert!(session.play().is_err());
        assert!(session.set_audio(1.0, 1.0, false).is_err());
        assert!(!session.poll_stop());
        assert_eq!(budget.used(), encoded.len());
        wait_receipt(session.into_stop_receipt());
        assert_eq!(budget.used(), 0);
        assert!(stats.opens.load(Ordering::SeqCst) > 0);
        assert_eq!(
            stats.opens.load(Ordering::SeqCst),
            stats.closes.load(Ordering::SeqCst),
        );
    }
    #[test]
    fn replacing_loaded_asset_keeps_pause_and_audio_settings() {
        let mut session = VideoSession::base(
            VideoAsset::new(wav()),
            0.5,
            false,
            AudioOutput::Null,
            "null",
        )
        .unwrap();
        session.load().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.loaded {
            assert!(Instant::now() < deadline);
            session.update().unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        // A null output provides no GL image. Advance only the initial
        // presentation checkpoint so this test can exercise the native core.
        session.apply_frame_status(FrameStatus::Complete).unwrap();
        session.play().unwrap();
        session.set_audio(0.75, 1.0, false).unwrap();
        while !session.controls_idle() {
            assert!(Instant::now() < deadline);
            session.update().unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        let position = |session: &VideoSession<'_>| {
            session
                .active()
                .unwrap()
                .get_property::<f64>("time-pos")
                .ok()
        };
        while !position(&session).is_some_and(|time| time >= 2.25) {
            assert!(
                Instant::now() < deadline,
                "source time-pos: {:?}",
                position(&session)
            );
            session.update().unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        session.pause().unwrap();
        while session.state() != State::Paused {
            assert!(Instant::now() < deadline);
            session.update().unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        let expected_position = position(&session).unwrap().rem_euclid(1.0);
        let replacement = VideoAsset::new(wav());
        let stats = replacement.stats();
        session
            .replace_asset(replacement, Some(Duration::from_secs(1)))
            .unwrap();
        while !session.loaded
            || !session.controls_idle()
            || stats.opens.load(Ordering::Acquire) == 0
        {
            assert!(Instant::now() < deadline);
            session.update().unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        let start: String = session
            .active()
            .unwrap()
            .get_property("options/start")
            .unwrap();
        let start: f64 = start.parse().expect("absolute position in seconds");
        assert!(
            (start - expected_position).abs() < 0.05,
            "start={start}, expected={expected_position}"
        );
        assert_eq!(session.state(), State::Paused);
        assert!(
            session
                .active()
                .unwrap()
                .get_property::<bool>("pause")
                .unwrap()
        );
        assert_eq!(
            session
                .active()
                .unwrap()
                .get_property::<f64>("volume")
                .unwrap(),
            75.0
        );
        wait_receipt(session.into_stop_receipt());
        assert_eq!(
            stats.opens.load(Ordering::Acquire),
            stats.closes.load(Ordering::Acquire)
        );
    }

    #[test]
    fn invalid_replacement_reloads_the_playing_source_and_allows_retry() {
        let original = VideoAsset::new(wav());
        let original_stats = original.stats();
        let mut session =
            VideoSession::base(original, 1.0, true, AudioOutput::Null, "null").unwrap();
        session.load().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.loaded {
            assert!(Instant::now() < deadline);
            session.update().unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        session.apply_frame_status(FrameStatus::Complete).unwrap();

        let opens = original_stats.opens.load(Ordering::Acquire);
        let invalid = VideoAsset::new(Arc::from(&b"invalid generated media"[..]));
        session.replace_asset(invalid, None).unwrap();
        while !session.loaded || original_stats.opens.load(Ordering::Acquire) <= opens {
            assert!(Instant::now() < deadline);
            session.update().unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        session.apply_frame_status(FrameStatus::Complete).unwrap();
        assert!(!session.asset_replacement_pending());
        assert_eq!(session.state(), State::Ready);

        // This replacement and the following one both have valid content.
        // One load uses each URI, and the decoder releases both cursors.
        for _ in 0..2 {
            let replacement = VideoAsset::new(wav());
            let stats = replacement.stats();
            session.replace_asset(replacement, None).unwrap();
            while !session.loaded || stats.opens.load(Ordering::Acquire) == 0 {
                assert!(Instant::now() < deadline);
                session.update().unwrap();
                std::thread::sleep(Duration::from_millis(2));
            }
            session.apply_frame_status(FrameStatus::Complete).unwrap();
            assert!(!session.asset_replacement_pending());
        }
        wait_receipt(session.into_stop_receipt());
    }

    #[test]
    fn stop_receipt_does_not_wait_for_an_unfinished_worker() {
        let (release, wait) = mpsc::channel();
        let worker = std::thread::spawn(move || wait.recv_timeout(Duration::from_secs(3)).unwrap());
        let mut receipt = StopReceipt::new(worker);
        assert!(!receipt.poll().unwrap());
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !receipt.poll().unwrap() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(receipt.poll().unwrap());
    }
    pub(crate) fn wav() -> Arc<[u8]> {
        let mut bytes = Vec::from(&b"RIFF"[..]);
        let samples = 8000u32;
        bytes.extend((36 + samples * 2).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(8000u32.to_le_bytes());
        bytes.extend(16000u32.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend((samples * 2).to_le_bytes());
        for i in 0..samples {
            bytes.extend((if i % 16 < 8 { 12000i16 } else { -12000i16 }).to_le_bytes());
        }
        bytes.into()
    }
    #[test]
    fn delayed_core_preparation_allows_old_frame_work_to_continue() {
        let (release, wait) = mpsc::channel();
        let pool = VideoPreparer::new(std::num::NonZeroUsize::new(1).unwrap());
        let mut preparing = pool
            .start_job(move |permit| {
                wait.recv().unwrap();
                prepare_core(
                    VideoAsset::new(wav()),
                    1.0,
                    false,
                    AudioOutput::Null,
                    "null",
                    Some(permit),
                )
            })
            .unwrap();
        let mut old_frames = 0;
        for _ in 0..16 {
            assert!(preparing.poll().unwrap().is_none());
            old_frames += 1;
        }
        assert_eq!(old_frames, 16);
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(prepared) = preparing.poll().unwrap() {
                drop(prepared);
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    #[test]
    #[ignore = "requires the actual Xwayland EGL desktop"]
    fn delayed_core_preparation_keeps_existing_gl_frames_presenting() {
        use wallpaperengine_platform::{Extent, X11Output};
        let output = X11Output::open_smoke_window(Extent::new(96, 64).unwrap()).unwrap();
        let (release, wait) = mpsc::channel();
        let pool = VideoPreparer::new(std::num::NonZeroUsize::new(1).unwrap());
        let mut preparing = pool
            .start_job(move |permit| {
                wait.recv().unwrap();
                prepare_core(
                    VideoAsset::new(wav()),
                    1.0,
                    false,
                    AudioOutput::Null,
                    "null",
                    Some(permit),
                )
            })
            .unwrap();
        for frame in 0..16 {
            assert!(preparing.poll().unwrap().is_none());
            let red = frame % 2 == 0;
            output
                .clear(if red {
                    [1.0, 0.0, 0.0, 1.0]
                } else {
                    [0.0, 1.0, 0.0, 1.0]
                })
                .unwrap();
            assert_eq!(
                output.read_center().unwrap(),
                if red {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 0, 255]
                }
            );
            output.present().unwrap();
        }
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(prepared) = preparing.poll().unwrap() {
                drop(prepared);
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    #[test]
    #[ignore = "requires Xwayland and LWE_MEDIA_FIXTURE generated red AVI"]
    fn retained_frame_without_observed_present_reaches_ready() {
        use wallpaperengine_platform::{Extent, GlResolver, X11Output};
        unsafe fn address(data: *const c_void, name: &str) -> *mut c_void {
            let resolver = unsafe { &*data.cast::<GlResolver<'_>>() };
            resolver.resolve(&std::ffi::CString::new(name).unwrap())
        }
        let bytes = std::fs::read(std::env::var("LWE_MEDIA_FIXTURE").unwrap()).unwrap();
        let pool = VideoPreparer::new(std::num::NonZeroUsize::new(1).unwrap());
        let mut job = pool
            .start(VideoAsset::new(bytes.into()), 1.0, false, AudioOutput::Null)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let prepared = loop {
            if let Some(p) = job.poll().unwrap() {
                break p;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        };
        let mut output = X11Output::open_smoke_window(Extent::new(96, 64).unwrap()).unwrap();
        let borrowed = output.borrow_gl().unwrap();
        let resolver = borrowed.resolver();
        let mut video = unsafe { prepared.attach(&resolver, address).unwrap() };
        // Deterministically move the actual engine's next frame to current,
        // without letting VideoSession observe PRESENT (equivalent retained state).
        let deadline = Instant::now() + Duration::from_secs(5);
        while video
            .renderer
            .as_ref()
            .unwrap()
            .frame_target_time()
            .unwrap()
            .is_none()
        {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let extent = borrowed.drawable_extent().unwrap();
        video
            .renderer
            .as_ref()
            .unwrap()
            .render::<()>(0, extent.width().into(), extent.height().into(), true)
            .unwrap();
        video.renderer.as_ref().unwrap().report_swap();
        std::thread::sleep(Duration::from_millis(350));
        assert!(
            video
                .renderer
                .as_ref()
                .unwrap()
                .frame_target_time()
                .unwrap()
                .is_none()
        );
        assert!(!video.frame_seen);
        let deadline = Instant::now() + Duration::from_secs(3);
        while video.state() != State::Ready {
            video.update().unwrap();
            unsafe {
                video
                    .render(0, extent.width().into(), extent.height().into(), true)
                    .unwrap();
            }
            assert!(
                Instant::now() < deadline,
                "retained frame never became ready"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        use glow::HasContext;
        let mut pixel = [0; 4];
        unsafe {
            borrowed.gl().read_pixels(
                i32::from(extent.width()) / 2,
                i32::from(extent.height()) / 2,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixel)),
            );
        }
        assert!(pixel[0] > 240 && pixel[1] < 10 && pixel[2] < 10);
        video.stop();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !video.poll_stop() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(pool.occupied(), 0);
    }
    #[test]
    fn shutdown_panic_never_becomes_success_on_later_polls() {
        let mut session = VideoSession::base(
            VideoAsset::new(wav()),
            1.0,
            false,
            AudioOutput::Null,
            "null",
        )
        .unwrap();
        session.stop();
        while !session.poll_stop() {
            std::thread::yield_now();
        }
        let worker = std::thread::spawn(|| panic!("injected cleanup failure"));
        while !worker.is_finished() {
            std::thread::yield_now();
        }
        session.cleanup = Some(StopReceipt::new(worker));
        session.state = State::Stopping;
        assert!(!session.poll_stop());
        for _ in 0..3 {
            session.stop();
            assert!(!session.poll_stop());
            assert_eq!(session.state(), State::Failed);
        }
    }
    #[test]
    fn event_loss_fails_and_leaves_release_under_host_control() {
        let mut session = VideoSession::base(
            VideoAsset::new(wav()),
            1.0,
            false,
            AudioOutput::Null,
            "null",
        )
        .unwrap();
        session.load().unwrap();
        assert!(
            session
                .handle_signal(event_signal(&Event::QueueOverflow))
                .is_err()
        );
        assert_eq!(session.state(), State::Failed);
        assert!(session.error().unwrap().contains("overflow"));
        assert!(!session.poll_stop());
        assert!(session.mpv.is_some());
        session.begin_stop().unwrap();
        assert!(session.update().is_err());
        assert_eq!(session.state(), State::Failed);
        wait_receipt(session.into_stop_receipt());
    }
    fn volume(session: &mut VideoSession<'_>) -> f64 {
        session.request_volume().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            session.update().unwrap();
            if let Some(v) = session.observed_volume() {
                return v;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    #[test]
    fn actual_mpv_limits_pulse_output_queue_for_session_gain_changes() {
        let session = VideoSession::base(
            VideoAsset::new(wav()),
            1.0,
            false,
            AudioOutput::Null,
            "null",
        )
        .unwrap();
        assert_eq!(
            session
                .mpv
                .as_ref()
                .unwrap()
                .get_property::<i64>("options/pulse-buffer")
                .unwrap(),
            20
        );
        assert!(
            session
                .mpv
                .as_ref()
                .unwrap()
                .get_property::<bool>("options/demuxer-lwe-loop")
                .unwrap()
        );
        wait_receipt(session.into_stop_receipt());
    }
    #[test]
    fn actual_mpv_stream_is_silent_prepared_and_closed_before_stop_returns() {
        let bytes = wav();
        let weak = Arc::downgrade(&bytes);
        let asset = VideoAsset::new(bytes);
        let stats = asset.stats();
        let mut session = VideoSession::base(asset, 0.8, false, AudioOutput::Null, "null").unwrap();
        assert_eq!(volume(&mut session), 0.0);
        session.load().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.loaded {
            session.update().unwrap();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(session.state(), State::Loading);
        assert_eq!(volume(&mut session), 0.0);
        assert!(session.set_audio(0.8, 0.5, false).is_err());
        assert_eq!(volume(&mut session), 0.0);
        // This headless unit tests the audio seam; the GL example establishes Ready.
        session.state = State::Ready;
        session.set_audio(0.8, 0.5, false).unwrap();
        assert!((volume(&mut session) - 63.49604207872798).abs() < 1e-4);
        session.set_audio(0.8, 1.0, true).unwrap();
        assert_eq!(volume(&mut session), 0.0);
        for gain in [0.125, 0.5, 1.] {
            session.set_audio(0.8, gain, true).unwrap();
            assert_eq!(volume(&mut session), 0.0);
            assert!(
                session
                    .mpv
                    .as_ref()
                    .unwrap()
                    .get_property::<bool>("mute")
                    .unwrap()
            );
        }
        session.set_audio(0.8, 0.125, false).unwrap();
        assert!((volume(&mut session) - 40.).abs() < 1e-4);
        assert!(
            !session
                .mpv
                .as_ref()
                .unwrap()
                .get_property::<bool>("mute")
                .unwrap()
        );
        session.set_audio(0.8, 1., false).unwrap();
        assert!((volume(&mut session) - 80.).abs() < 1e-4);
        assert_eq!(
            session
                .mpv
                .as_ref()
                .unwrap()
                .get_property::<String>("options/audio-format")
                .unwrap(),
            "float"
        );
        session
            .mpv
            .as_ref()
            .unwrap()
            .command("seek", &["0.5", "absolute"])
            .unwrap();
        session.stop();
        session.stop();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !session.poll_stop() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(session.state(), State::Stopped);
        assert!(weak.upgrade().is_none());
        assert!(stats.reads.load(Ordering::SeqCst) > 0);
        assert!(stats.sizes.load(Ordering::SeqCst) > 0);
        assert!(stats.seeks.load(Ordering::SeqCst) > 0);
        assert_eq!(
            stats.opens.load(Ordering::SeqCst),
            stats.closes.load(Ordering::SeqCst)
        );
    }
    #[test]
    fn bad_media_fails_only_its_session_and_releases_buffers() {
        let bytes: Arc<[u8]> = b"invalid media".to_vec().into();
        let weak = Arc::downgrade(&bytes);
        let mut session = VideoSession::base(
            VideoAsset::new(bytes),
            1.0,
            false,
            AudioOutput::Null,
            "null",
        )
        .unwrap();
        session.load().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while session.update().is_ok() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(session.state(), State::Failed);
        assert!(session.error().is_some());
        assert!(session.play().is_err());
        assert!(!session.poll_stop());
        session.begin_stop().unwrap();
        wait_receipt(session.into_stop_receipt());
        assert!(weak.upgrade().is_none());
    }
}
