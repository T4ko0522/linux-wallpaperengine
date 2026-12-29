//! Wayland assignment rendering, presentation and cleanup on a shared host.
pub(crate) mod av_trace;
mod low_vram;
use super::project::{LoadedKind, ProjectCleanup, ProjectPreparer, ProjectReceipt, ProjectTicket};
use super::scene_clock::WallClockSnapshot;
use super::scene_evaluation::PreparedEvaluation;
use super::web_session::WebSession;
use super::{
    VideoCleanup,
    video::{
        StopWatchdog, VideoPrograms,
        proxy_job::{DecodeTarget, ProxyPool, VideoProxy},
    },
    video_session,
};
use super::{
    compositor,
    scene::{
        self, CompositionLayer, SceneCancellation, SceneFrame, SceneHost, ScenePointer,
        SceneShaders, SceneValidation,
    },
};
use crate::daemon::{Backend, BackendCommand, BackendEvent};
use scene_ffi::{AudioBands, AudioMonitor, media};
use std::{
    cell::{OnceCell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use wallpaperengine_media::{
    AudioOutput, VideoDecoder, VideoPlayback, VideoPreparation, VideoPreparer, VideoWake,
    audio_runtime::AudioClient,
    web::{Extent, PlaybackReceipt, RequestIdentity, SessionConfig, SharedBudget, StopProgress},
};
use wallpaperengine_platform::Result;
use wallpaperengine_platform::{
    gpu_cache::{CacheLimits, ProgramLease, ProgramRequest},
    wayland::{BufferSize, ContextLost, OutputKey},
};
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::session::{Mix, SessionId as NativeId};
use wallpaperengine_runtime::settings::SpanScale;
use wallpaperengine_scene::{
    Budget, CleanupReceipt, Continuation, Generation, Preparation, PreparedScene, Request, Ticket,
};

const VIDEO_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Pre-resolved Scene inputs for this limited backend. Construct before the
/// control loop; supports never reads files. Native preparation revalidates kind.
pub struct SceneCatalog {
    projects: BTreeMap<String, String>,
    fps: u32,
    dynamic: bool,
    product_rates: bool,
}

/// Diagnostic samples are opt-in: readback stalls the GPU and is not a production
/// performance path. The queue retains at most 256 samples.
#[derive(Debug, Clone)]
pub struct FrameSample {
    pub at: Instant,
    pub pixel: Option<[u8; 4]>,
    pub mixes: Vec<(NativeId, Mix)>,
    pub presented: bool,
}
#[derive(Debug, Clone, Copy)]
pub enum OutputChange {
    Lost,
    Reconnected,
}
#[derive(Default)]
struct Observation {
    frames: VecDeque<FrameSample>,
    changes: VecDeque<OutputChange>,
    errors: VecDeque<String>,
    live: usize,
    max_live: usize,
    read_pixels: bool,
    close: bool,
    reopen: bool,
    resize: Option<(u32, u32)>,
}
/// Same-thread diagnostic observer/control for probes. No GL/native owner escapes.
/// Output diagnostics retain the latest 16 changes; authoritative loss/reconnect
/// events are delivered in Backend::poll order. Do not forward these twice.
#[derive(Clone)]
pub struct SceneMonitor(Rc<RefCell<Observation>>);
impl SceneMonitor {
    pub fn take_frames(&self) -> Vec<FrameSample> {
        self.0.borrow_mut().frames.drain(..).collect()
    }
    pub fn take_output_changes(&self) -> Vec<OutputChange> {
        self.0.borrow_mut().changes.drain(..).collect()
    }
    pub fn take_errors(&self) -> Vec<String> {
        self.0.borrow_mut().errors.drain(..).collect()
    }
    pub fn live_sessions(&self) -> usize {
        self.0.borrow().live
    }
    pub fn max_live_sessions(&self) -> usize {
        self.0.borrow().max_live
    }
    pub fn enable_pixel_readback(&self, enabled: bool) {
        self.0.borrow_mut().read_pixels = enabled;
    }
    /// Closes only this backend's surface; not evidence of physical hotplug.
    pub fn close_surface(&self) {
        self.0.borrow_mut().close = true;
    }
    pub fn reopen_surface(&self) {
        self.0.borrow_mut().reopen = true;
    }
    pub fn resize_smoke(&self, size: (u32, u32)) {
        self.0.borrow_mut().resize = Some(size);
    }
}
enum Phase<'a> {
    Suspended,
    Project(ProjectTicket),
    ProjectCleanup(ProjectReceipt),
    VideoPreparing(VideoPreparation),
    VideoUnattached(wallpaperengine_media::StopReceipt),
    Video {
        programs: VideoPrograms,
        cleanup: VideoCleanup,
        frame_revision: Option<u64>,
        needs_present: bool,
        wait: Option<video_session::VideoWait>,
    },
    VideoCleanup {
        programs: VideoPrograms,
        cleanup: VideoCleanup,
    },
    Web(Box<WebSession>),
    WebCleanup {
        receipt: PlaybackReceipt,
        gpu_released: bool,
    },
    RustScene {
        image: Box<super::rust_scene::PreparedRustScene>,
        leases: Vec<ProgramLease>,
        request: Option<ProgramRequest>,
    },
    ImageCleanup(ProgramRequest),
    Cpu(Ticket),
    Prepared(PreparedScene),
    Convert(Continuation<'a, scene::SceneArtifacts>),
    Shaders(SceneShaders<'a>),
    Validate(SceneValidation<'a>),
    Live {
        awaiting_audio: Option<super::scene_audio::Bridge>,
    },
    Cleanup(Option<CleanupReceipt>),
    GpuCleanup(SceneCancellation),
}
struct Slot<'a> {
    generation: Generation,
    wallpaper: Box<Wallpaper>,
    phase: Phase<'a>,
    video_stop: Option<StopWatchdog>,
    video_proxy: Option<VideoProxy>,
    evaluation: Option<PreparedEvaluation>,
    scene_properties: Vec<wallpaperengine_scene::input::PropertyDefinition>,
    properties_supported: bool,
    static_rust_scene: bool,
    audio_monitor: Option<Rc<RefCell<SharedAudioMonitor>>>,
    stopping: bool,
    suspending: bool,
    low_vram: low_vram::Pressure,
    failed: bool,
    resize_deferred: bool,
    mix: Mix,
    output_gain: f32,
    av_last_web_gain: Option<(u32, u8, bool)>,
    window_scene_gain: Option<f32>,
    present: Option<BTreeSet<OutputKey>>,
    started: Instant,
    last: Instant,
    time: f32,
    paused: bool,
    auto_muted: bool,
    cpu_receipt: Option<CleanupReceipt>,
    displayed: bool,
    pointer_samples: VecDeque<ScenePointer>,
}
impl Slot<'_> {
    fn can_defer_properties(&self) -> bool {
        !self.failed && (self.suspending || matches!(self.phase, Phase::Suspended))
    }

    fn watch_video_stop(&mut self, id: NativeId) {
        self.video_stop.get_or_insert_with(|| {
            StopWatchdog::start(VIDEO_STOP_TIMEOUT, move || {
                // A stuck native call can still be using the context and its
                // callbacks. Process exit reclaims both threads and their GL state.
                let _ = writeln!(
                    std::io::stderr(),
                    "Video session {} did not release native resources in {} seconds",
                    id.get(),
                    VIDEO_STOP_TIMEOUT.as_secs()
                );
                std::process::abort();
            })
            .unwrap_or_else(|error| {
                let _ = writeln!(
                    std::io::stderr(),
                    "cannot watch Video session {} shutdown: {error}",
                    id.get()
                );
                std::process::abort();
            })
        });
    }

    fn begin_stop(&mut self, id: NativeId) {
        if matches!(
            self.phase,
            Phase::VideoPreparing(_)
                | Phase::VideoUnattached(_)
                | Phase::Video { .. }
                | Phase::VideoCleanup { .. }
        ) {
            self.watch_video_stop(id);
        }
        self.stopping = true;
        self.video_proxy = None;
        self.present = None;
    }

    fn audio_suppressed(&self) -> bool {
        self.paused || self.auto_muted || !self.wallpaper.playback.audio_enabled
    }

    fn playback_gain(&self) -> f32 {
        if self.audio_suppressed() {
            0.
        } else {
            self.mix.gain * self.output_gain
        }
    }

    fn playback_mix(&self) -> Mix {
        Mix {
            gain: self.playback_gain(),
            ..self.mix
        }
    }
}
/// State of the exact image handed to the Xwayland consumer. Current slot
/// values can advance while that consumer is blocked in swap.
pub(crate) struct WindowFrameState(Vec<WindowContentFrame>);

impl WindowFrameState {
    pub(crate) fn diagnostic(&self) -> serde_json::Value {
        serde_json::Value::Array(
            self.0
                .iter()
                .map(|frame| {
                    serde_json::json!({
                        "session": frame.session.get(), "opacity": frame.mix.opacity,
                        "gain": frame.mix.gain, "final_requested": frame.final_requested,
                    })
                })
                .collect(),
        )
    }
}

struct WindowContentFrame {
    session: NativeId,
    mix: Mix,
    final_requested: bool,
}

impl WindowContentFrame {
    fn confirms_endpoint(&self, requested: bool, current: Mix) -> bool {
        self.final_requested && requested && self.mix == current
    }
}

/// One Wayland assignment. Construct inside the owning render thread after
/// Preparation; all stored continuations borrow that service, avoiding self-reference.
/// Native attach, SDL, swap and teardown may stall: this adapter does not claim
/// the Backend trait's nonblocking performance contract is fully satisfied yet.
pub struct SceneBackend<'a> {
    audio_client: Option<AudioClient>,
    projects: ProjectPreparer,
    videos: VideoPreparer,
    web_budget: SharedBudget,
    failed_frame: bool,
    service: &'a Preparation,
    host: SharedSceneHost,
    group: SurfaceGroup,
    reassigning: bool,
    handoff: Option<Arc<SurfaceHandoff>>,
    key: Option<OutputKey>,
    outputs: Vec<OutputId>,
    surfaces: BTreeMap<OutputId, OutputKey>,
    transferred: BTreeSet<OutputId>,
    geometry: BTreeMap<OutputId, OutputGeometry>,
    layout: Option<OutputLayout>,
    smoke: Option<(u32, u32)>,
    offscreen: bool,
    layer: Layer,
    fullscreen_paused: bool,
    fullscreen_unavailable_reported: bool,
    low_vram_paused: bool,
    catalog: SceneCatalog,
    cpu: Budget,
    gpu: Budget,
    compositing: bool,
    slots: BTreeMap<NativeId, Slot<'a>>,
    events: VecDeque<BackendEvent>,
    monitor: SceneMonitor,
    want_reopen: bool,
    reconnect_configuring: bool,
    transport_failed: bool,
    lost_group_released: bool,
    retry_open: bool,
    reopen_missing: bool,
    idle_missing_outputs: Option<Vec<OutputId>>,
    last_frames: BTreeMap<OutputKey, SubmittedFrame>,
    last_unblended_presentations: BTreeMap<OutputKey, UnblendedPresentation>,
    pointer: CanvasPointer,
    pointer_origin: Option<(OutputId, (f64, f64))>,
    av_trace: Option<av_trace::AvTrace>,
    wall_clock: Box<dyn Fn() -> Result<WallClockSnapshot> + 'a>,
}

/// The render owner and a concurrently admitted Stop compete for the handoff.
/// Only the winner may complete it or withdraw the candidate, respectively.
#[derive(Default)]
pub(crate) struct SurfaceHandoff(AtomicBool);

impl SurfaceHandoff {
    pub(crate) fn claim(&self) -> bool {
        !self.0.swap(true, Ordering::AcqRel)
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct OutputGeometry {
    position: (i32, i32),
    size: BufferSize,
}

struct SubmittedFrame {
    started: Instant,
    /// A full, unblended frame at this output's current layout.
    still: Option<NativeId>,
    confirmed: bool,
}

impl SubmittedFrame {
    fn new(started: Instant, still: Option<NativeId>, previous: Option<&Self>) -> Self {
        // The frame gate accepts a new swap only after the previous callback.
        // If both frames show this assignment, an acknowledged image is
        // available even while the newest one is in flight.
        let confirmed = previous.is_some_and(|frame| frame.still == still);
        Self {
            started,
            still,
            confirmed,
        }
    }

    fn can_hold(&self, id: NativeId, callback_received: bool) -> bool {
        self.still == Some(id) && (self.confirmed || callback_received)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnblendedImage {
    StaticScene,
    Video(u64),
    Web(u64),
}

#[derive(Default)]
pub(crate) struct ActivityWait<'a> {
    pub deadline: Option<Instant>,
    pub frame_source: Option<std::os::fd::BorrowedFd<'a>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct UnblendedPresentation {
    image: UnblendedImage,
    session: NativeId,
    layer: Layer,
}

#[derive(Clone, Copy)]
struct CanvasPointer {
    position: (f32, f32),
    buttons: u32,
}
impl Default for CanvasPointer {
    fn default() -> Self {
        Self {
            position: (0.0, 1.0),
            buttons: 0,
        }
    }
}
impl CanvasPointer {
    fn scene(self, enabled: bool, inside: bool) -> Option<(f32, f32, u32)> {
        (enabled && inside).then_some((self.position.0, self.position.1, self.buttons & 3))
    }
}

fn queue_scene_pointer(pending: &mut VecDeque<ScenePointer>, sample: ScenePointer) {
    if pending.back() == Some(&sample) {
        return;
    }
    let buttons = sample.map(|(_, _, buttons)| buttons);
    // Preserve the position of button and surface transitions during a motion burst.
    if pending.len() >= 2
        && pending
            .iter()
            .rev()
            .take(2)
            .all(|previous| previous.map(|(_, _, buttons)| buttons) == buttons)
    {
        pending.pop_back();
    }
    if pending.len() == 256 {
        pending.pop_front();
    }
    pending.push_back(sample);
}

struct OutputLayout {
    canvas: BufferSize,
    crops: BTreeMap<OutputId, [f32; 4]>,
    span_scale: SpanScale,
}

impl OutputLayout {
    fn pointer(
        &self,
        output: &OutputId,
        geometry: OutputGeometry,
        position: (f64, f64),
    ) -> Option<(f32, f32)> {
        let crop = self.crops.get(output)?;
        let x = crop[0] + position.0 as f32 / geometry.size.logical.0 as f32 * crop[2];
        let y =
            1.0 - crop[1] - crop[3] + position.1 as f32 / geometry.size.logical.1 as f32 * crop[3];
        Some((x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)))
    }
    fn new(geometry: &BTreeMap<OutputId, OutputGeometry>, span_scale: SpanScale) -> Result<Self> {
        let rectangles = geometry.iter().map(|(output, geometry)| {
            let (x, y) = geometry.position;
            let (w, h) = geometry.size.logical;
            (
                output,
                i64::from(x),
                i64::from(y),
                i64::from(x) + i64::from(w),
                i64::from(y) + i64::from(h),
            )
        });
        let left = rectangles
            .clone()
            .map(|(_, x, _, _, _)| x)
            .min()
            .ok_or("empty output layout")?;
        let top = rectangles.clone().map(|(_, _, y, _, _)| y).min().unwrap();
        let right = rectangles.clone().map(|(_, _, _, x, _)| x).max().unwrap();
        let bottom = rectangles.clone().map(|(_, _, _, _, y)| y).max().unwrap();
        let scales = geometry.values().map(|g| g.size.scale);
        let scale = match span_scale {
            SpanScale::Highest => scales.max(),
            SpanScale::Lowest => scales.min(),
        }
        .expect("non-empty span geometry");
        let canvas = BufferSize::new(
            (u32::try_from(right - left)?, u32::try_from(bottom - top)?),
            scale,
        )?;
        let (width, height) = (canvas.logical.0 as f32, canvas.logical.1 as f32);
        let crops = rectangles
            .map(|(output, x0, y0, x1, y1)| {
                (
                    output.clone(),
                    [
                        (x0 - left) as f32 / width,
                        (bottom - y1) as f32 / height,
                        (x1 - x0) as f32 / width,
                        (y1 - y0) as f32 / height,
                    ],
                )
            })
            .collect();
        Ok(Self {
            canvas,
            crops,
            span_scale,
        })
    }
}

fn surface_layer(layer: Layer) -> wallpaperengine_platform::wayland::Layer {
    use wallpaperengine_platform::wayland::Layer as SurfaceLayer;
    match layer {
        Layer::Background => SurfaceLayer::Background,
        Layer::Bottom => SurfaceLayer::Bottom,
        Layer::Top => SurfaceLayer::Top,
        Layer::Overlay => SurfaceLayer::Overlay,
    }
}

fn open_surface(
    host: &mut SceneHost,
    output: &OutputId,
    smoke: Option<(u32, u32)>,
) -> Result<OutputKey> {
    match smoke {
        Some(size) => host.open_smoke(output.as_str(), size),
        None => host.open_output(output.as_str()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SurfaceGroup(u64);

struct SurfaceCandidate {
    group: SurfaceGroup,
    progress: f32,
    content: Option<CompositionLayer>,
}

struct PhysicalSurface {
    key: OutputKey,
    owner: SurfaceGroup,
    candidate: Option<SurfaceCandidate>,
    /// The retained owner's last renderable layer, in the owner's canvas.
    content: Option<CompositionLayer>,
    content_primary: bool,
    layer: Layer,
    last_presenter: SurfaceGroup,
}

impl PhysicalSurface {
    fn candidate_for(&self, group: SurfaceGroup) -> Option<&SurfaceCandidate> {
        self.candidate
            .as_ref()
            .filter(|candidate| candidate.group == group)
    }

    fn presenter(&self) -> SurfaceGroup {
        self.candidate
            .as_ref()
            .filter(|candidate| candidate.progress > 0.)
            .map_or(self.owner, |candidate| candidate.group)
    }

    fn outgoing(&self, group: SurfaceGroup) -> Option<CompositionLayer> {
        let progress = self.candidate_for(group)?.progress;
        self.content
            .map(|content| CompositionLayer {
                opacity: content.opacity * (1. - progress),
                ..content
            })
            .filter(|layer| layer.opacity > 0.)
    }
}

/// One render-thread owner for every assignment on this desktop.
#[derive(Clone)]
pub struct SharedSceneHost(Rc<RefCell<SharedSceneState>>);

struct SharedSceneState {
    host: SceneHost,
    vram: low_vram::Sampler,
    surfaces: BTreeMap<OutputId, PhysicalSurface>,
    next_surface_group: u64,
    wake: VideoWake,
    video_proxies: ProxyPool,
    compositor_generation: Option<u64>,
    compositor: Option<ProgramRequest>,
    compositor_ready: bool,
    web_budget: Option<SharedBudget>,
    web_image_limit: usize,
    web_image_slots: std::num::NonZeroUsize,
    web_shutdown_timeout: Duration,
    span_scale: SpanScale,
    audio_monitor: Weak<RefCell<SharedAudioMonitor>>,
    media: media::SharedMonitor,
    external_audio: OnceCell<Option<media::AudioActivity>>,
    presentation_trace: Option<super::presentation_trace::PresentationTrace>,
}

impl SharedSceneState {
    fn open_group(
        &mut self,
        group: SurfaceGroup,
        outputs: &[OutputId],
        smoke: Option<(u32, u32)>,
        reassigning: bool,
    ) -> Result<BTreeMap<OutputId, OutputKey>> {
        let mut surfaces = BTreeMap::new();
        for output in outputs {
            match self.open_group_surface(group, output, smoke, reassigning) {
                Ok(key) => {
                    surfaces.insert(output.clone(), key);
                }
                Err(error) => {
                    for (output, key) in surfaces {
                        self.release_group_surface(group, &output, key);
                    }
                    self.host.release_retired()?;
                    return Err(error);
                }
            }
        }
        Ok(surfaces)
    }

    fn open_group_surface(
        &mut self,
        group: SurfaceGroup,
        output: &OutputId,
        smoke: Option<(u32, u32)>,
        reassigning: bool,
    ) -> Result<OutputKey> {
        self.surfaces
            .retain(|_, surface| self.host.snapshot(surface.key).is_some());
        if let Some(surface) = self.surfaces.get_mut(output) {
            if !reassigning || smoke.is_some() || surface.candidate.is_some() {
                return Err("output already open".into());
            }
            surface.candidate = Some(SurfaceCandidate {
                group,
                progress: 0.,
                content: None,
            });
            return Ok(surface.key);
        }
        let key = open_surface(&mut self.host, output, smoke)?;
        self.surfaces.insert(
            output.clone(),
            PhysicalSurface {
                key,
                owner: group,
                candidate: None,
                content: None,
                content_primary: false,
                layer: Layer::Background,
                last_presenter: group,
            },
        );
        Ok(key)
    }

    fn release_group_surface(&mut self, group: SurfaceGroup, output: &OutputId, key: OutputKey) {
        let Some(surface) = self
            .surfaces
            .get_mut(output)
            .filter(|surface| surface.key == key)
        else {
            return;
        };
        if surface.owner == group {
            // An owner loss invalidates its uncommitted candidate's surface
            // as well. The candidate observes the loss and releases its work.
            self.surfaces.remove(output);
            self.host.close(key);
        } else if surface.candidate_for(group).is_some() {
            surface.candidate = None;
        }
    }

    fn set_candidate_progress(
        &mut self,
        group: SurfaceGroup,
        outputs: &BTreeMap<OutputId, OutputKey>,
        progress: f32,
    ) {
        for (output, key) in outputs {
            if let Some(surface) = self
                .surfaces
                .get_mut(output)
                .filter(|surface| surface.key == *key)
                && let Some(candidate) = surface
                    .candidate
                    .as_mut()
                    .filter(|candidate| candidate.group == group)
            {
                candidate.progress = progress;
            }
        }
    }

    fn commit_candidate(
        &mut self,
        group: SurfaceGroup,
        outputs: &BTreeMap<OutputId, OutputKey>,
        primary: OutputKey,
    ) {
        for (output, key) in outputs {
            if let Some(surface) = self
                .surfaces
                .get_mut(output)
                .filter(|surface| surface.key == *key)
                && surface.candidate_for(group).is_some()
            {
                surface.owner = group;
                surface.content = surface
                    .candidate
                    .take()
                    .and_then(|candidate| candidate.content);
                surface.content_primary = surface.key == primary;
            }
        }
    }
}

struct SharedAudioMonitor {
    source: AudioMonitor,
    last: Option<Instant>,
    bands: AudioBands,
}

impl SharedAudioMonitor {
    const SAMPLE_INTERVAL: Duration = Duration::from_millis(15);

    fn next_sample(&self) -> Option<Instant> {
        self.last.map(|last| last + Self::SAMPLE_INTERVAL)
    }

    fn sample(&mut self, now: Instant) -> AudioBands {
        // Independent outputs can render in the same tick. Advance the shared
        // spectrum once per interval, including during a crossfade.
        if self.next_sample().is_none_or(|deadline| deadline <= now) {
            self.last = Some(now);
            self.bands = self.source.poll().unwrap_or_default();
        }
        self.bands
    }
}

impl SharedSceneHost {
    pub fn connect(fps: u32, gpu: Budget, limits: CacheLimits) -> Result<Self> {
        let mut host = SceneHost::connect(fps)?;
        host.set_av_trace(av_trace::optional("scene"));
        host.set_program_gpu_budget(gpu)?;
        host.configure_program_cache(limits)?;
        let presentation_trace = super::presentation_trace::PresentationTrace::from_environment()?;
        let render = std::thread::current();
        let wake: VideoWake = std::sync::Arc::new(move || render.unpark());
        host.set_program_wakeup(wake.clone());
        Ok(Self(Rc::new(RefCell::new(SharedSceneState {
            host,
            vram: low_vram::Sampler::default(),
            surfaces: BTreeMap::new(),
            next_surface_group: 1,
            wake,
            video_proxies: ProxyPool::default(),
            compositor_generation: None,
            compositor: None,
            compositor_ready: false,
            span_scale: SpanScale::default(),
            web_budget: None,
            web_image_limit: 256 * 1024 * 1024,
            web_image_slots: std::num::NonZeroUsize::new(3).unwrap(),
            web_shutdown_timeout: Duration::from_secs(5),
            audio_monitor: Weak::new(),
            media: media::SharedMonitor::default(),
            external_audio: OnceCell::new(),
            presentation_trace,
        }))))
    }

    fn audio_monitor(&self) -> Result<Rc<RefCell<SharedAudioMonitor>>> {
        let mut shared = self.0.borrow_mut();
        if let Some(monitor) = shared.audio_monitor.upgrade() {
            return Ok(monitor);
        }
        let monitor = Rc::new(RefCell::new(SharedAudioMonitor {
            source: AudioMonitor::new()?,
            last: None,
            bands: AudioBands::default(),
        }));
        shared.audio_monitor = Rc::downgrade(&monitor);
        Ok(monitor)
    }

    fn media_snapshot(&self) -> Rc<media::Snapshot> {
        self.0.borrow_mut().media.sample()
    }

    pub(crate) fn configure_cache(&self, limits: CacheLimits) -> Result<()> {
        self.0.borrow_mut().host.configure_program_cache(limits)
    }

    pub(crate) fn configure_span_scale(&self, scale: SpanScale) {
        self.0.borrow_mut().span_scale = scale;
    }

    pub(crate) fn dispatch_revision(&self) -> u64 {
        self.0.borrow().host.dispatch_revision()
    }

    pub(crate) fn set_wakeup(&self, wake: VideoWake) {
        let mut shared = self.0.borrow_mut();
        shared.host.set_program_wakeup(wake.clone());
        shared.wake = wake;
    }

    pub(crate) fn wait_for_activity(
        &self,
        notification: std::os::fd::BorrowedFd<'_>,
        previous_dispatch: Option<u64>,
        deadline: Option<Instant>,
        frame_sources: &[std::os::fd::BorrowedFd<'_>],
    ) -> Result<Option<bool>> {
        self.0.borrow_mut().host.wait_for_activity(
            notification,
            previous_dispatch,
            deadline,
            frame_sources,
        )
    }

    pub(crate) fn configure_web(
        &self,
        image_limit: usize,
        image_slots: std::num::NonZeroUsize,
        shutdown_timeout: Duration,
    ) -> std::io::Result<()> {
        let timeout_ms = u32::try_from(shutdown_timeout.as_millis()).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "CEF shutdown timeout exceeds u32 milliseconds",
            )
        })?;
        let mut shared = self.0.borrow_mut();
        shared.web_image_limit = image_limit;
        shared.web_image_slots = image_slots;
        shared.web_shutdown_timeout = shutdown_timeout;
        if let Some(budget) = &shared.web_budget {
            budget.set_image_limit(image_limit);
            budget.set_image_slots(image_slots);
            budget.set_shutdown_timeout_ms(timeout_ms);
        }
        Ok(())
    }

    fn ensure_compositor(&self, key: OutputKey, cpu: &Budget, gpu: &Budget) -> Result<bool> {
        let mut shared = self.0.borrow_mut();
        let SharedSceneState {
            host,
            compositor_generation,
            compositor,
            compositor_ready,
            ..
        } = &mut *shared;
        if *compositor_generation != host.generation() {
            *compositor_generation = None;
            *compositor = None;
            *compositor_ready = false;
        }
        if !*compositor_ready && compositor.is_none() {
            if compositor_generation.is_none() {
                host.install_empty(key)?;
                *compositor_generation = host.generation();
            }
            *compositor = Some(host.request_program(compositor::artifact(cpu)?)?);
        }
        host.poll_program_cache()?;
        if let Some(result) = compositor.as_ref().and_then(ProgramRequest::poll) {
            compositor.take();
            host.install_compositor(
                key,
                result.map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?,
                gpu,
            )?;
            *compositor_ready = true;
        }
        Ok(*compositor_ready)
    }
}

impl<'a> SceneBackend<'a> {
    /// Opens only the named output; Some(size) uses an owned small test surface.
    pub fn connect(
        service: &'a Preparation,
        catalog: SceneCatalog,
        output: OutputId,
        cpu: Budget,
        gpu: Budget,
        smoke: Option<(u32, u32)>,
    ) -> Result<(Self, SceneMonitor)> {
        let host = SharedSceneHost::connect(catalog.fps, gpu.clone(), CacheLimits::default())?;
        Self::new(service, catalog, cpu, gpu, host).connect_outputs(vec![output], smoke, false)
    }

    pub fn connect_span(
        service: &'a Preparation,
        catalog: SceneCatalog,
        outputs: Vec<OutputId>,
        cpu: Budget,
        gpu: Budget,
    ) -> Result<(Self, SceneMonitor)> {
        if outputs.len() < 2 {
            return Err("a span requires at least two distinct outputs".into());
        }
        let host = SharedSceneHost::connect(catalog.fps, gpu.clone(), CacheLimits::default())?;
        Self::connect_shared(service, catalog, outputs, cpu, gpu, host)
    }

    pub fn connect_shared(
        service: &'a Preparation,
        catalog: SceneCatalog,
        outputs: Vec<OutputId>,
        cpu: Budget,
        gpu: Budget,
        host: SharedSceneHost,
    ) -> Result<(Self, SceneMonitor)> {
        Self::new(service, catalog, cpu, gpu, host).connect_outputs(outputs, None, false)
    }

    pub(crate) fn connect_reassigning(
        service: &'a Preparation,
        catalog: SceneCatalog,
        outputs: Vec<OutputId>,
        cpu: Budget,
        gpu: Budget,
        host: SharedSceneHost,
        handoff: Arc<SurfaceHandoff>,
    ) -> Result<(Self, SceneMonitor)> {
        let mut backend = Self::new(service, catalog, cpu, gpu, host);
        backend.handoff = Some(handoff);
        backend.connect_outputs(outputs, None, true)
    }

    fn connect_outputs(
        mut self,
        mut outputs: Vec<OutputId>,
        smoke: Option<(u32, u32)>,
        reassigning: bool,
    ) -> Result<(Self, SceneMonitor)> {
        outputs.sort();
        if outputs.is_empty() || outputs.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("duplicate Wayland assignment output".into());
        }
        self.surfaces =
            self.host
                .0
                .borrow_mut()
                .open_group(self.group, &outputs, smoke, reassigning)?;
        self.key = self.surfaces.values().next().copied();
        self.outputs = outputs;
        self.smoke = smoke;
        self.reassigning = reassigning;
        let monitor = self.monitor.clone();
        Ok((self, monitor))
    }

    pub(crate) fn connect_offscreen(
        service: &'a Preparation,
        cpu: Budget,
        gpu: Budget,
        host: SharedSceneHost,
        size: Dimensions,
    ) -> Result<Self> {
        let canvas = BufferSize::new((size.width.get(), size.height.get()), 1)?;
        let key = host.0.borrow_mut().host.open_offscreen()?;
        let mut backend = Self::new(service, SceneCatalog::product(), cpu, gpu, host);
        backend.key = Some(key);
        backend.offscreen = true;
        backend.layout = Some(OutputLayout {
            canvas,
            crops: BTreeMap::new(),
            span_scale: SpanScale::default(),
        });
        Ok(backend)
    }

    fn new(
        service: &'a Preparation,
        catalog: SceneCatalog,
        cpu: Budget,
        gpu: Budget,
        host: SharedSceneHost,
    ) -> Self {
        let monitor = SceneMonitor(Rc::new(RefCell::new(Observation::default())));
        let mut shared = host.0.borrow_mut();
        let group = SurfaceGroup(shared.next_surface_group);
        shared.next_surface_group += 1;
        let web_image_limit = shared.web_image_limit;
        let web_image_slots = shared.web_image_slots;
        let web_budget = shared
            .web_budget
            .get_or_insert_with(|| {
                SharedBudget::with_cpu_budget(
                    cpu.clone(),
                    web_image_limit,
                    std::num::NonZeroUsize::new(16).unwrap(),
                )
            })
            .clone();
        drop(shared);
        web_budget.set_image_slots(web_image_slots);
        web_budget.set_shutdown_timeout_ms(
            u32::try_from(host.0.borrow().web_shutdown_timeout.as_millis())
                .expect("validated CEF shutdown timeout"),
        );
        Self {
            audio_client: None,
            projects: ProjectPreparer::new(cpu.clone()),
            videos: VideoPreparer::new(std::num::NonZeroUsize::new(2).unwrap()),
            web_budget,
            failed_frame: false,
            service,
            host,
            group,
            reassigning: false,
            handoff: None,
            key: None,
            outputs: Vec::new(),
            surfaces: BTreeMap::new(),
            transferred: BTreeSet::new(),
            geometry: BTreeMap::new(),
            layout: None,
            smoke: None,
            offscreen: false,
            layer: Layer::Background,
            fullscreen_paused: false,
            fullscreen_unavailable_reported: false,
            low_vram_paused: false,
            catalog,
            cpu,
            gpu,
            compositing: false,
            slots: BTreeMap::new(),
            events: VecDeque::new(),
            monitor,
            want_reopen: false,
            reconnect_configuring: false,
            transport_failed: false,
            lost_group_released: true,
            retry_open: false,
            reopen_missing: false,
            idle_missing_outputs: None,
            last_frames: BTreeMap::new(),
            last_unblended_presentations: BTreeMap::new(),
            pointer: CanvasPointer::default(),
            pointer_origin: None,
            av_trace: av_trace::optional("render"),
            wall_clock: Box::new(WallClockSnapshot::system),
        }
    }

    pub(crate) fn capture_frame(
        &mut self,
        id: NativeId,
        time: Duration,
        delta: Duration,
        read: bool,
    ) -> Result<Option<scene::CapturePixels>> {
        let key = self.key.ok_or("capture target retired")?;
        let Some(frame) = self.render_offscreen(id, time, delta)? else {
            return Err("capture frame is not ready".into());
        };
        let canvas = self.canvas()?;
        let host = &mut self.host.0.borrow_mut().host;
        if read {
            host.read_capture(key, id, canvas, &self.cpu, &self.gpu)
                .map(Some)
        } else {
            host.report_video_presented(key, &[frame], &[id])?;
            Ok(None)
        }
    }

    pub(crate) fn preview_frame(
        &mut self,
        id: NativeId,
        time: Duration,
        delta: Duration,
        read: bool,
    ) -> Result<Option<scene::CapturePixels>> {
        let key = self.key.ok_or("preview target retired")?;
        let Some(frame) = self.render_offscreen(id, time, delta)? else {
            return Ok(None);
        };
        let canvas = self.canvas()?;
        let host = &mut self.host.0.borrow_mut().host;
        let pixels = if read {
            Some(host.read_capture(key, id, canvas, &self.cpu, &self.gpu)?)
        } else {
            None
        };
        host.report_video_presented(key, &[frame], &[id])?;
        Ok(pixels)
    }

    pub(crate) fn resize_window(&mut self, extent: wallpaperengine_platform::Extent) -> Result<()> {
        let layout = self.layout.as_mut().ok_or("window target retired")?;
        layout.canvas =
            BufferSize::new((u32::from(extent.width()), u32::from(extent.height())), 1)?;
        Ok(())
    }

    pub(crate) fn window_frames(
        &mut self,
        writer: NativeId,
        frames: &[(NativeId, Duration, Duration)],
    ) -> Result<
        Option<(
            wallpaperengine_platform::xwayland_window::Frame,
            WindowFrameState,
        )>,
    > {
        if frames.is_empty() || frames.len() > 2 || frames.len() == 2 && frames[0].0 == frames[1].0
        {
            return Err("window requires one or two distinct content sessions".into());
        }
        let key = self.key.ok_or("window target retired")?;
        let now = Instant::now();
        let wall = (self.wall_clock)()?;
        let mut rendered = Vec::with_capacity(frames.len());
        for &(id, time, delta) in frames {
            let slot = self.slots.get(&id).ok_or("window session retired")?;
            if slot.stopping
                || !(matches!(
                    slot.phase,
                    Phase::Live { .. }
                        | Phase::Video {
                            frame_revision: Some(_),
                            ..
                        }
                ) || matches!(&slot.phase, Phase::Web(web) if web.ready()))
            {
                return Ok(None);
            }
            rendered.push(SceneFrame {
                session: id,
                generation: slot.generation.current(),
                time: time.as_secs_f32(),
                delta: if slot.paused { 0. } else { delta.as_secs_f32() },
                mix: slot.playback_mix(),
                preserve_resize: slot.displayed,
                web_render_scale: slot.wallpaper.playback.web_render_scale,
                paused: slot.paused && !self.offscreen,
                audio_suppressed: slot.audio_suppressed(),
                wall,
                mouse: self.pointer.scene(
                    slot.wallpaper.playback.mouse_enabled,
                    self.pointer_origin.is_some(),
                ),
                pointer_samples: VecDeque::new(),
                media: matches!(slot.phase, Phase::Live { .. }).then(|| self.host.media_snapshot()),
                bands: slot
                    .audio_monitor
                    .as_ref()
                    .map_or_else(AudioBands::default, |monitor| {
                        monitor.borrow_mut().sample(now)
                    }),
            });
        }
        let canvas = self.canvas()?;
        let report = self
            .host
            .0
            .borrow_mut()
            .host
            .render_sessions(key, &rendered, canvas, &self.gpu)?;
        self.report_deferred_resizes(&report);
        if !report.failed.is_empty() {
            for (id, reason) in report.failed {
                if let Some(mut slot) = self.slots.remove(&id) {
                    self.failed(id, &mut slot, reason);
                    self.slots.insert(id, slot);
                }
            }
            return Ok(None);
        }
        if rendered
            .iter()
            .any(|frame| !report.current_size.contains(&frame.session))
        {
            return Ok(None);
        }
        let state = WindowFrameState(
            rendered
                .iter()
                .map(|frame| WindowContentFrame {
                    session: frame.session,
                    mix: frame.mix,
                    final_requested: self.slots[&frame.session].present.is_some(),
                })
                .collect(),
        );
        self.host
            .0
            .borrow_mut()
            .host
            .publish_window_frame(key, writer, &rendered, canvas, &self.gpu)
            .map(|frame| Some((frame, state)))
    }

    pub(crate) fn window_frames_presented(
        &mut self,
        writer: NativeId,
        state: &WindowFrameState,
        fence: wallpaperengine_platform::xwayland_window::ReleaseFence,
    ) -> Result<()> {
        let key = self.key.ok_or("window target retired")?;
        let canvas = self.canvas()?;
        let shared = self.host.clone();
        let mut shared = shared.0.borrow_mut();
        shared.host.acknowledge_window_frame(key, writer, fence)?;
        let ids: Vec<_> = state.0.iter().map(|frame| frame.session).collect();
        let current_size = shared
            .host
            .report_window_videos_presented(key, &ids, canvas)?;
        // Completion covers the whole submitted mix, including an outgoing
        // stream whose zero gain may still be queued in its native backend.
        let mut gains_accepted = true;
        for id in &ids {
            let slot = self.slots.get(id).ok_or("window session retired")?;
            if slot.stopping {
                continue;
            }
            match &slot.phase {
                Phase::Web(web) => {
                    gains_accepted &= web.gain_accepted_for(
                        slot.wallpaper.playback.volume.get(),
                        slot.playback_gain(),
                    );
                }
                Phase::Video { .. } if slot.wallpaper.playback.audio_enabled => {
                    gains_accepted &= shared.host.video_gain_accepted(
                        key,
                        *id,
                        slot.wallpaper.playback.volume.get(),
                        slot.playback_gain(),
                        false,
                    )?;
                }
                _ => {}
            }
        }
        for frame in &state.0 {
            let id = &frame.session;
            let slot = self.slots.get_mut(id).ok_or("window session retired")?;
            slot.displayed = true;
            if !gains_accepted
                || slot.stopping
                || !frame.confirms_endpoint(slot.present.is_some(), slot.playback_mix())
                || !current_size.contains(id)
            {
                continue;
            }
            let accepted = match &slot.phase {
                Phase::Web(web) => web.current_frame(),
                Phase::Video { .. } | Phase::Live { .. } => true,
                _ => false,
            };
            if accepted {
                slot.present = None;
                self.events
                    .push_back(BackendEvent::Presented { session: *id });
            }
        }
        Ok(())
    }

    /// Advance preparation/cleanup only for content not referenced by the
    /// submitted image. Held Video targets and native presentation credits
    /// remain unchanged until their exact consumer fence is returned.
    pub(crate) fn window_progress(&mut self, held: &WindowFrameState) {
        if self.transport_failed {
            return;
        }
        let wall = match (self.wall_clock)() {
            Ok(wall) => wall,
            Err(error) => {
                self.diagnostic(error);
                self.owner_lost();
                return;
            }
        };
        let ids: Vec<_> = self
            .slots
            .keys()
            .copied()
            .filter(|id| !held.0.iter().any(|frame| frame.session == *id))
            .collect();
        for id in ids {
            let mut slot = self.slots.remove(&id).unwrap();
            if self.progress(id, &mut slot, wall) {
                self.events
                    .push_back(BackendEvent::Released { session: id });
            } else {
                self.slots.insert(id, slot);
            }
            if self.transport_failed {
                break;
            }
        }
    }

    /// Audio/control-only progress. This must not render/resize a target,
    /// prepare a new Video image, or retire any slot held by an in-flight image.
    pub(crate) fn window_audio_tick(&mut self, silence: bool) {
        let Some(key) = self.key else {
            return;
        };
        let ids: Vec<_> = self.slots.keys().copied().collect();
        for id in ids {
            let mut slot = self.slots.remove(&id).unwrap();
            let gain = if silence || slot.stopping || slot.paused {
                0.
            } else {
                slot.playback_gain()
            };
            let result = match &mut slot.phase {
                Phase::Live { .. } if slot.window_scene_gain != Some(gain) => self
                    .host
                    .0
                    .borrow_mut()
                    .host
                    .set_scene_audio_gain(key, id, gain)
                    .inspect(|_| slot.window_scene_gain = Some(gain)),
                Phase::Web(web) => web.update_gain(slot.wallpaper.playback.volume.get(), gain),
                Phase::Video { programs, .. } => {
                    let mut shared = self.host.0.borrow_mut();
                    shared.host.pump_video(programs).and_then(|()| {
                        shared.host.update_video_controls(
                            key,
                            id,
                            video_session::Playback {
                                paused: slot.paused,
                                visible: slot.mix.opacity > 0.,
                                gain: if slot.wallpaper.playback.audio_enabled {
                                    gain
                                } else {
                                    0.
                                },
                                volume: slot.wallpaper.playback.volume.get(),
                                muted: !slot.wallpaper.playback.audio_enabled,
                            },
                        )
                    })
                }
                _ => Ok(()),
            };
            if let Err(error) = result {
                if error.is::<ContextLost>() {
                    self.owner_lost();
                }
                self.failed(id, &mut slot, error);
            }
            self.slots.insert(id, slot);
        }
    }

    pub(crate) fn release_window_buffer(&mut self, writer: NativeId) -> Result<()> {
        self.host.0.borrow_mut().host.release_window_buffer(writer)
    }

    fn render_offscreen(
        &mut self,
        id: NativeId,
        time: Duration,
        delta: Duration,
    ) -> Result<Option<SceneFrame>> {
        let key = self.key.ok_or("offscreen target retired")?;
        let slot = self.slots.get(&id).ok_or("offscreen session retired")?;
        let now = Instant::now();
        let frame = SceneFrame {
            session: id,
            generation: slot.generation.current(),
            time: time.as_secs_f32(),
            delta: delta.as_secs_f32(),
            mix: Mix {
                opacity: 1.,
                gain: slot.playback_gain(),
            },
            preserve_resize: slot.displayed,
            web_render_scale: slot.wallpaper.playback.web_render_scale,
            paused: slot.paused && !self.offscreen,
            audio_suppressed: slot.audio_suppressed(),
            wall: (self.wall_clock)()?,
            mouse: self.pointer.scene(
                slot.wallpaper.playback.mouse_enabled,
                self.pointer_origin.is_some(),
            ),
            pointer_samples: VecDeque::new(),
            media: matches!(slot.phase, Phase::Live { .. }).then(|| self.host.media_snapshot()),
            bands: slot
                .audio_monitor
                .as_ref()
                .map_or_else(AudioBands::default, |monitor| {
                    monitor.borrow_mut().sample(now)
                }),
        };
        let canvas = self.canvas()?;
        let report = self.host.0.borrow_mut().host.render_sessions(
            key,
            std::slice::from_ref(&frame),
            canvas,
            &self.gpu,
        )?;
        if let Some((_, reason)) = report
            .failed
            .into_iter()
            .find(|(session, _)| *session == id)
        {
            return Err(reason.into());
        }
        Ok(report.current_size.contains(&id).then_some(frame))
    }

    #[cfg(test)]
    pub(crate) fn take_diagnostics(&self) -> Vec<String> {
        self.monitor.take_errors()
    }
    fn matches_outputs(&self, outputs: &[OutputId]) -> bool {
        outputs.len() == self.outputs.len()
            && self.outputs.iter().all(|output| outputs.contains(output))
    }

    fn supports_wallpaper(&self, wallpaper: &Wallpaper) -> bool {
        self.catalog.supports(wallpaper)
            && (!wallpaper.playback.audio_enabled || self.audio_client.is_some())
    }
    pub fn set_audio_client(&mut self, client: wallpaperengine_media::audio_runtime::AudioClient) {
        self.audio_client = Some(client);
    }
    /// Configure the owning host before its first GPU generation is created.
    pub fn configure_cache(
        &mut self,
        limits: wallpaperengine_platform::gpu_cache::CacheLimits,
    ) -> Result<()> {
        self.host
            .0
            .borrow_mut()
            .host
            .configure_program_cache(limits)
    }
    /// Observe this backend's own live surface without touching another output.
    pub fn has_surface(&self) -> bool {
        self.key
            .is_some_and(|key| self.host.0.borrow_mut().host.snapshot(key).is_some())
    }
    /// Inject a validated wall snapshot for deterministic clock/Scene fixtures.
    /// Called once per tick; both sessions and attach share that snapshot.
    pub fn set_wall_clock(&mut self, clock: impl Fn() -> Result<WallClockSnapshot> + 'a) {
        self.wall_clock = Box::new(clock);
    }
    fn diagnostic(&self, error: impl std::fmt::Display) {
        let mut observation = self.monitor.0.borrow_mut();
        if observation.errors.len() == 64 {
            observation.errors.pop_front();
        }
        observation.errors.push_back(error.to_string());
    }
    fn failed(&mut self, id: NativeId, slot: &mut Slot<'a>, error: impl std::fmt::Display) {
        if !slot.failed {
            self.report_failure(id, error.to_string());
        }
        self.failed_frame = true;
        slot.failed = true;
        slot.begin_stop(id);
    }
    fn report_failure(&mut self, session: NativeId, reason: String) {
        self.diagnostic(&reason);
        self.events
            .push_back(BackendEvent::Failed { session, reason });
    }
    fn log_slot_failure(&self, session: NativeId, slot: &Slot<'_>, reason: &str) {
        crate::daemon::log_wallpaper_failure(
            &slot.wallpaper.source,
            slot.wallpaper.workshop_id.as_ref(),
            format_args!("outputs={:?} session={}", self.outputs, session.get()),
            reason,
        );
    }
    fn log_output_failure(&self, reason: &str) {
        for (session, slot) in self.slots.iter().filter(|(_, slot)| !slot.stopping) {
            self.log_slot_failure(*session, slot, reason);
        }
    }
    fn report_deferred_resizes(&mut self, report: &super::scene::FrameReport) {
        for id in &report.current_size {
            if let Some(slot) = self.slots.get_mut(id) {
                slot.resize_deferred = false;
            }
        }
        for (id, reason) in &report.deferred_resize {
            let Some(slot) = self.slots.get_mut(id) else {
                continue;
            };
            if std::mem::replace(&mut slot.resize_deferred, true) {
                continue;
            }
            use std::io::Write;
            let message = format!(
                "wallpaper resize deferred outputs={:?} session={} source={:?} reason={reason:?}",
                self.outputs,
                id.get(),
                slot.wallpaper.source,
            );
            let _ = writeln!(std::io::stderr().lock(), "{message}");
            self.diagnostic(message);
        }
    }
    fn reject_prepare(&mut self, id: NativeId, reason: impl std::fmt::Display) {
        self.report_failure(id, format!("wallpaper preparation failed: {reason}"));
        if !self.offscreen && self.catalog.dynamic && self.slots.is_empty() {
            if let Err(error) = self.retire_surface() {
                self.diagnostic(error);
                self.owner_lost();
                return;
            }
        }
        self.events
            .push_back(BackendEvent::Released { session: id });
    }
    fn prepare(&mut self, id: NativeId, generation: RequestGeneration, wallpaper: Box<Wallpaper>) {
        if self.slots.contains_key(&id) {
            return;
        }
        if !self.offscreen {
            let layer_result = self
                .host
                .0
                .borrow()
                .host
                .validate_layer(surface_layer(wallpaper.playback.layer));
            if let Err(error) = layer_result {
                self.reject_prepare(id, error);
                return;
            }
        }
        if self.key.is_none()
            && self.slots.is_empty()
            && !self.transport_failed
            && (self.catalog.dynamic || self.retry_open)
        {
            let opened = {
                let mut shared = self.host.0.borrow_mut();
                match shared.host.poll_events() {
                    Err(error) => Err(error),
                    Ok(_) => {
                        let names = shared.host.output_names();
                        let outputs: Vec<_> = self
                            .outputs
                            .iter()
                            .filter(|output| !self.transferred.contains(*output))
                            .cloned()
                            .collect();
                        if !outputs.is_empty()
                            && outputs
                                .iter()
                                .all(|output| names.iter().any(|name| name == output.as_str()))
                        {
                            shared
                                .open_group(self.group, &outputs, self.smoke, self.reassigning)
                                .map(Some)
                        } else {
                            Ok(None)
                        }
                    }
                }
            };
            match opened {
                Ok(Some(surfaces)) => {
                    self.surfaces = surfaces;
                    self.key = self.surfaces.values().next().copied();
                    self.retry_open = false;
                }
                Ok(None) => {
                    self.reject_prepare(id, "requested outputs are unavailable");
                    return;
                }
                Err(error) => {
                    crate::daemon::log_wallpaper_failure(
                        &wallpaper.source,
                        wallpaper.workshop_id.as_ref(),
                        format_args!("outputs={:?} session={}", self.outputs, id.get()),
                        &format!("could not open render surfaces: {error}"),
                    );
                    self.diagnostic(error);
                    self.owner_lost();
                    return;
                }
            }
        }
        let rejection = if self.slots.len() >= 2 {
            Some("both render session slots are in use")
        } else if !self.catalog.supports(&wallpaper) {
            Some("wallpaper or its assets are unsupported by the renderer")
        } else if wallpaper.playback.audio_enabled && self.audio_client.is_none() {
            Some("audio is enabled but the audio service is unavailable")
        } else if self.key.is_none() {
            Some("no render surface is available")
        } else {
            None
        };
        if let Some(reason) = rejection {
            self.reject_prepare(id, reason);
            return;
        }
        let generation = Generation::new(generation.0.max(1));
        let submitted = self.submit_project(&wallpaper, generation.current());
        match submitted {
            Ok(ticket) => {
                let now = Instant::now();
                self.slots.insert(
                    id,
                    Slot {
                        generation,
                        wallpaper,
                        phase: Phase::Project(ticket),
                        video_stop: None,
                        video_proxy: None,
                        evaluation: None,
                        scene_properties: Vec::new(),
                        properties_supported: false,
                        static_rust_scene: false,
                        audio_monitor: None,
                        stopping: false,
                        suspending: false,
                        low_vram: low_vram::Pressure::default(),
                        failed: false,
                        resize_deferred: false,
                        mix: Mix {
                            opacity: 0.,
                            gain: 0.,
                        },
                        output_gain: 1.,
                        av_last_web_gain: None,
                        window_scene_gain: None,
                        present: None,
                        started: now,
                        last: now,
                        time: 0.,
                        paused: false,
                        auto_muted: false,
                        cpu_receipt: None,
                        displayed: false,
                        pointer_samples: VecDeque::new(),
                    },
                );
            }
            Err(error) => {
                self.reject_prepare(id, error);
            }
        }
    }
    fn submit_project(
        &mut self,
        wallpaper: &Wallpaper,
        generation: u64,
    ) -> std::io::Result<ProjectTicket> {
        let WallpaperSource::Path { path } = &wallpaper.source else {
            unreachable!()
        };
        let assets = self.catalog.assets(wallpaper).expect("supported assets");
        self.projects.submit(
            PathBuf::from(path.as_str()),
            PathBuf::from(assets),
            generation,
            super::project::PropertyOverrides {
                raw: wallpaper.raw_properties.clone(),
                typed: wallpaper.properties.clone(),
            },
            wallpaper.playback.particles_enabled
                && wallpaper.playback.mouse_trails_enabled
                && wallpaper.playback.parallax_enabled
                && wallpaper.presentation.scaling == Scaling::Stretch
                && wallpaper.presentation.clamp == Clamp::Clamp
                && wallpaper.playback.render_debug.is_empty()
                && !wallpaper.playback.dump_structure,
            !self.offscreen && wallpaper.playback.video_decode_size == VideoDecodeSize::Output,
        )
    }

    fn progress_video_proxy(&self, id: NativeId, slot: &mut Slot<'a>, shared: &SharedSceneHost) {
        let (Some(proxy), Some(key), Ok(canvas)) =
            (slot.video_proxy.as_mut(), self.key, self.canvas())
        else {
            return;
        };
        let mut shared = shared.0.borrow_mut();
        if !shared.host.can_replace_video_asset(key, id) {
            return;
        }
        let target = DecodeTarget::new(canvas.pixels, slot.wallpaper.playback.fps.get());
        let result = (|| -> Result<()> {
            if let Some((source, using_proxy)) =
                proxy.poll(&shared.video_proxies, target, shared.wake.clone())?
            {
                let duration = source.duration;
                shared.host.replace_video_asset(key, id, source)?;
                proxy.switched(duration, using_proxy);
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.diagnostic(format!("Video proxy for {:?}: {error}", self.outputs));
            let _ = writeln!(
                std::io::stderr(),
                "Video proxy for {:?}: {error}",
                self.outputs
            );
        }
    }

    fn progress(&mut self, id: NativeId, slot: &mut Slot<'a>, wall: WallClockSnapshot) -> bool {
        let shared = self.host.clone();
        let phase = std::mem::replace(&mut slot.phase, Phase::Cleanup(None));
        slot.phase = match phase {
            Phase::Suspended => {
                if slot.stopping {
                    return true;
                }
                if self.fullscreen_paused
                    || slot.low_vram.paused()
                    || self
                        .slots
                        .values()
                        .any(|other| !other.stopping && !other.failed)
                {
                    // Keep the last buffer attached while a replacement loads.
                    // A failed replacement can still resume this assignment.
                    Phase::Suspended
                } else {
                    match self.submit_project(&slot.wallpaper, slot.generation.current()) {
                        Ok(ticket) => {
                            let now = Instant::now();
                            slot.started = now;
                            slot.last = now;
                            slot.present = Some(BTreeSet::new());
                            Phase::Project(ticket)
                        }
                        Err(error) => {
                            self.failed(id, slot, error);
                            Phase::Cleanup(None)
                        }
                    }
                }
            }
            Phase::Project(mut ticket) => {
                if slot.stopping {
                    Phase::ProjectCleanup(ticket.cancel())
                } else {
                    let result = ticket.poll();
                    let path_identity = match &slot.wallpaper.source {
                        WallpaperSource::Path { path } => crate::discovery::installed_workshop_id(
                            std::path::Path::new(path.as_str()),
                        )
                        .is_some(),
                        _ => false,
                    };
                    if slot.wallpaper.workshop_id.is_none()
                        && !path_identity
                        && let Some(workshop_id) = ticket.workshop_id()
                    {
                        slot.wallpaper.workshop_id = Some(workshop_id.clone());
                        self.events.push_back(BackendEvent::Identified {
                            session: id,
                            workshop_id,
                        });
                    }
                    match result {
                        None => Phase::Project(ticket),
                        Some(Err(error)) => {
                            self.failed(id, slot, error);
                            Phase::ProjectCleanup(ticket.cancel())
                        }
                        Some(Ok(project)) => {
                            slot.scene_properties = project.scene_properties;
                            slot.properties_supported =
                                !matches!(&project.kind, LoadedKind::Video(_));
                            match project.kind {
                                LoadedKind::RustScene(image) => Phase::RustScene {
                                    leases: Vec::with_capacity(image.artifacts.len()),
                                    image,
                                    request: None,
                                },
                                LoadedKind::Scene {
                                    mut evaluation,
                                    properties,
                                    supports_audio_processing,
                                } => {
                                    if supports_audio_processing
                                        && slot.wallpaper.playback.audio_processing
                                    {
                                        match shared.audio_monitor() {
                                            Ok(monitor) => slot.audio_monitor = Some(monitor),
                                            Err(error) => {
                                                self.failed(id, slot, error);
                                                return false;
                                            }
                                        }
                                    }
                                    let properties: Vec<_> = properties
                                        .iter()
                                        .map(|property| {
                                            (property.name.as_str(), property.value.as_str())
                                        })
                                        .collect();
                                    let mut meshes = evaluation.take_mesh_plan();
                                    let playback = &slot.wallpaper.playback;
                                    if !self.offscreen
                                        && playback.video_decode_size == VideoDecodeSize::Output
                                        && let Ok(canvas) = self.canvas()
                                    {
                                        meshes = meshes.with_video_transform(
                                            wallpaperengine_scene::VideoTransform {
                                                pixels: canvas.pixels,
                                                fps: playback.fps.get(),
                                                prepare: super::video::proxy::embedded,
                                            },
                                        );
                                    }
                                    let result = self.service.submit_with_meshes(
                                        Request {
                                            project: project
                                                .root
                                                .to_str()
                                                .expect("validated project path"),
                                            assets: self
                                                .catalog
                                                .assets(&slot.wallpaper)
                                                .expect("supported assets"),
                                            properties: &properties,
                                            generation: &slot.generation,
                                        },
                                        match meshes.with_render_debug(render_debug(
                                            &slot.wallpaper.playback.render_debug,
                                        )) {
                                            Ok(meshes) => meshes,
                                            Err(error) => {
                                                self.failed(id, slot, error);
                                                return false;
                                            }
                                        },
                                    );
                                    match result {
                                        Ok(ticket) => {
                                            slot.evaluation = Some(*evaluation);
                                            Phase::Cpu(ticket)
                                        }
                                        Err(error) => {
                                            self.failed(id, slot, error);
                                            Phase::Cleanup(None)
                                        }
                                    }
                                }
                                LoadedKind::Video(asset) => {
                                    let playback = &slot.wallpaper.playback;
                                    if !self.offscreen
                                        && playback.video_decode_size == VideoDecodeSize::Output
                                    {
                                        slot.video_proxy = Some(VideoProxy::new(asset.clone()));
                                    }
                                    let audio = if playback.audio_enabled {
                                        AudioOutput::System
                                    } else {
                                        AudioOutput::Null
                                    };
                                    let decoder = match playback.hwdec {
                                        HardwareDecoder::Auto => VideoDecoder::Auto,
                                        HardwareDecoder::NvdecCopy => VideoDecoder::NvdecCopy,
                                        HardwareDecoder::No => VideoDecoder::No,
                                    };
                                    let prepare = || -> Result<_> {
                                        let key = self.key.ok_or("Video output absent")?;
                                        let mut state = shared.0.borrow_mut();
                                        let options =
                                            state.host.access_resources(key, |proof, _| {
                                                use glow::HasContext;
                                                let renderer = unsafe {
                                                    proof.get_parameter_string(glow::RENDERER)
                                                };
                                                Ok(VideoPlayback::for_renderer(decoder, &renderer))
                                            })?;
                                        Ok(self.videos.start_with_wakeup(
                                            asset,
                                            f64::from(playback.volume.get()) / 128.,
                                            !playback.audio_enabled,
                                            audio,
                                            options,
                                            state.wake.clone(),
                                        )?)
                                    };
                                    match prepare() {
                                        Ok(ticket) => Phase::VideoPreparing(ticket),
                                        Err(error) => {
                                            self.failed(id, slot, error);
                                            Phase::Cleanup(None)
                                        }
                                    }
                                }
                                LoadedKind::Web {
                                    entry,
                                    host,
                                    properties,
                                    supports_audio_processing,
                                } => {
                                    let result = (|| -> Result<WebSession> {
                                        if supports_audio_processing
                                            && slot.wallpaper.playback.audio_processing
                                        {
                                            slot.audio_monitor = Some(shared.audio_monitor()?);
                                        }
                                        let extent = self
                                            .web_extent(slot.wallpaper.playback.web_render_scale)?;
                                        let mut config =
                                            SessionConfig::new(host, project.root, extent);
                                        config.shutdown_timeout =
                                            shared.0.borrow().web_shutdown_timeout;
                                        if self.outputs.len() == 1 {
                                            let shared = self.host.0.borrow();
                                            let output = shared
                                                .host
                                                .snapshot(self.key.ok_or("Web output absent")?)
                                                .ok_or("Web output absent")?;
                                            // Reserve the physical extent of a small diagnostic surface.
                                            for mode in
                                                output.info.modes.iter().filter(|m| m.current)
                                            {
                                                if let Ok(mode) = Extent::new(
                                                    slot.wallpaper
                                                        .playback
                                                        .web_render_scale
                                                        .scale_dimension(mode.dimensions.0 as u32),
                                                    slot.wallpaper
                                                        .playback
                                                        .web_render_scale
                                                        .scale_dimension(mode.dimensions.1 as u32),
                                                ) {
                                                    config.slot_capacity =
                                                        config.slot_capacity.max(mode.byte_len());
                                                }
                                            }
                                        }
                                        config.properties = properties.initial();
                                        config.property_assets = properties.property_assets();
                                        config.entry = entry;
                                        config.fps = slot.wallpaper.playback.fps.get() as i32;
                                        let audio = if slot.wallpaper.playback.audio_enabled {
                                            Some(
                                                self.audio_client
                                                    .clone()
                                                    .ok_or("Web audio client missing")?,
                                            )
                                        } else {
                                            None
                                        };
                                        let accelerated_display = if std::env::var("LWE_WEB_DMABUF")
                                            .as_deref()
                                            == Ok("1")
                                        {
                                            shared.0.borrow().host.web_dma_display()
                                        } else {
                                            None
                                        };
                                        WebSession::start(
                                            config,
                                            RequestIdentity::new(slot.generation.current())?,
                                            self.web_budget.clone(),
                                            audio,
                                            properties,
                                            accelerated_display,
                                            shared.0.borrow().wake.clone(),
                                        )
                                    })();
                                    match result {
                                        Ok(web) => {
                                            slot.scene_properties =
                                                web.property_definitions().to_vec();
                                            Phase::Web(Box::new(web))
                                        }
                                        Err(error) => {
                                            self.failed(id, slot, error);
                                            Phase::Cleanup(None)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Phase::ProjectCleanup(receipt) => match receipt.poll() {
                ProjectCleanup::Complete => return true,
                ProjectCleanup::Unverified => {
                    self.owner_lost();
                    Phase::ProjectCleanup(receipt)
                }
                ProjectCleanup::Pending => Phase::ProjectCleanup(receipt),
            },
            Phase::VideoPreparing(mut ticket) if slot.stopping => {
                slot.watch_video_stop(id);
                match ticket.cancel().and_then(|()| ticket.poll_cancel()) {
                    Ok(true) => return true,
                    Ok(false) => (),
                    Err(error) => {
                        self.diagnostic(error);
                        self.owner_lost();
                    }
                }
                Phase::VideoPreparing(ticket)
            }
            Phase::VideoPreparing(mut ticket) => match ticket.poll() {
                Ok(None) => Phase::VideoPreparing(ticket),
                Err(error) => {
                    self.failed(id, slot, error);
                    if ticket.cancel().is_ok() {
                        Phase::VideoPreparing(ticket)
                    } else {
                        Phase::Cleanup(None)
                    }
                }
                Ok(Some(prepared)) => {
                    let cleanup = VideoCleanup::default();
                    match VideoPrograms::new(self.cpu.clone(), self.gpu.clone()) {
                        Ok(programs) => {
                            let key = self.key.expect("active Video preparation has an output");
                            match shared.0.borrow_mut().host.attach_video(
                                key,
                                id,
                                prepared,
                                cleanup.clone(),
                                programs.clone(),
                                slot.wallpaper.presentation.clone(),
                            ) {
                                Ok(()) => Phase::Video {
                                    programs,
                                    cleanup,
                                    frame_revision: None,
                                    needs_present: true,
                                    wait: None,
                                },
                                Err(error) => {
                                    slot.watch_video_stop(id);
                                    self.video_failed(id, slot, error);
                                    Phase::VideoCleanup { programs, cleanup }
                                }
                            }
                        }
                        Err(error) => {
                            self.failed(id, slot, error);
                            slot.watch_video_stop(id);
                            Phase::VideoUnattached(prepared.shutdown())
                        }
                    }
                }
            },
            Phase::Video {
                programs, cleanup, ..
            } if slot.stopping => {
                slot.watch_video_stop(id);
                self.stop_video(id);
                Phase::VideoCleanup { programs, cleanup }
            }
            Phase::Video {
                programs,
                cleanup,
                frame_revision,
                ..
            } => {
                let result = (|| -> Result<video_session::VideoUpdate> {
                    if frame_revision.is_none() && slot.started.elapsed() >= Duration::from_secs(30)
                    {
                        return Err(
                            "Video did not produce its first frame within 30 seconds".into()
                        );
                    }
                    shared.0.borrow_mut().host.pump_video(&programs)?;
                    self.progress_video_proxy(id, slot, &shared);
                    if let Some(error) = programs.error() {
                        return Err(error.into());
                    }
                    let playback = &slot.wallpaper.playback;
                    shared.0.borrow_mut().host.update_video(
                        self.key.ok_or("Video output absent")?,
                        id,
                        video_session::Playback {
                            paused: slot.paused,
                            visible: slot.mix.opacity > 0.,
                            gain: slot.playback_gain(),
                            volume: playback.volume.get(),
                            muted: !playback.audio_enabled,
                        },
                        self.canvas()?,
                        &self.gpu,
                    )
                })();
                match result {
                    Ok(update) => {
                        if update.frame_revision.is_some() && frame_revision.is_none() {
                            self.events.push_back(BackendEvent::Ready { session: id });
                        }
                        Phase::Video {
                            programs,
                            cleanup,
                            frame_revision: update.frame_revision.or(frame_revision),
                            needs_present: update.needs_present,
                            wait: update.wait,
                        }
                    }
                    Err(error) => {
                        slot.watch_video_stop(id);
                        self.video_failed(id, slot, error);
                        if !self.transport_failed {
                            self.stop_video(id);
                        }
                        Phase::VideoCleanup { programs, cleanup }
                    }
                }
            }
            Phase::VideoCleanup { programs, cleanup } => {
                slot.watch_video_stop(id);
                let result = (|| -> Result<bool> {
                    if shared.0.borrow().host.generation().is_some() {
                        shared.0.borrow_mut().host.pump_video(&programs)?;
                        shared.0.borrow_mut().host.poll_video_cleanup(id)?;
                    }
                    cleanup.poll()
                })();
                match result {
                    Ok(true) => return true,
                    Ok(false) => (),
                    Err(error) => {
                        self.diagnostic(error);
                        self.owner_lost();
                    }
                }
                Phase::VideoCleanup { programs, cleanup }
            }
            Phase::VideoUnattached(mut receipt) => {
                slot.watch_video_stop(id);
                match receipt.poll() {
                    Ok(true) => return true,
                    Ok(false) => (),
                    Err(error) => {
                        self.diagnostic(error);
                        self.owner_lost();
                    }
                }
                Phase::VideoUnattached(receipt)
            }
            Phase::Web(web) if slot.stopping => Phase::WebCleanup {
                receipt: web.stop(),
                gpu_released: false,
            },
            Phase::Web(mut web) => {
                let was_ready = web.ready();
                let result = (|| -> Result<()> {
                    let key = self.key.ok_or("Web output absent")?;
                    let extent = self.web_extent(slot.wallpaper.playback.web_render_scale)?;
                    let volume = slot.wallpaper.playback.volume.get();
                    let gain_result = web.update_gain(volume, slot.playback_gain());
                    if let Some(trace) = &mut self.av_trace {
                        let observation =
                            (slot.playback_gain().to_bits(), volume, web.gain_accepted());
                        if slot.av_last_web_gain != Some(observation) || gain_result.is_err() {
                            slot.av_last_web_gain = Some(observation);
                            trace.record("web_mailbox", || {
                                serde_json::json!({
                                    "session": format_args!("{id:?}").to_string(),
                                    "generation": slot.generation.current(),
                                    "gain": slot.playback_gain(), "volume": volume,
                                    "accepted": web.gain_accepted(),
                                    "error": gain_result.as_ref().err().map(ToString::to_string),
                                })
                            });
                        }
                    }
                    gain_result?;
                    web.set_paused(slot.paused)?;
                    if slot.wallpaper.playback.mouse_enabled && self.pointer_origin.is_some() {
                        web.pointer(
                            self.pointer.position,
                            self.pointer.buttons,
                            self.pointer_origin.is_some(),
                        );
                    }
                    let now = Instant::now();
                    let bands = slot
                        .audio_monitor
                        .as_ref()
                        .map(|monitor| monitor.borrow_mut().sample(now));
                    if web
                        .environment_deadline()
                        .is_none_or(|deadline| deadline <= now)
                    {
                        web.update_environment(now, bands, shared.media_snapshot())?;
                    }
                    web.update(
                        &mut shared.0.borrow_mut().host,
                        key,
                        id,
                        extent,
                        &self.gpu,
                        slot.displayed,
                    )
                })();
                if let Err(error) = result {
                    if error.is::<wallpaperengine_platform::wayland::ContextLost>() {
                        self.owner_lost();
                    }
                    self.failed(id, slot, error);
                    Phase::WebCleanup {
                        receipt: web.stop(),
                        gpu_released: false,
                    }
                } else {
                    if !was_ready && web.ready() {
                        self.events.push_back(BackendEvent::Ready { session: id });
                    }
                    Phase::Web(web)
                }
            }
            Phase::WebCleanup {
                receipt,
                mut gpu_released,
            } => {
                if let Err(error) = release_web_gpu(&mut gpu_released, || {
                    shared.0.borrow_mut().host.stop_session(id)
                }) {
                    self.diagnostic(error);
                    self.owner_lost();
                }
                match receipt.poll() {
                    StopProgress::Completed if gpu_released => {
                        if let Some(trace) = &mut self.av_trace {
                            trace.record("web_quiesced", || av_trace::web_receipt(id, &receipt));
                        }
                        return true;
                    }
                    StopProgress::Unverified => self.owner_lost(),
                    _ => {}
                }
                Phase::WebCleanup {
                    receipt,
                    gpu_released,
                }
            }

            Phase::Cpu(ticket) => {
                if slot.stopping {
                    ticket.cancel();
                }
                match ticket.poll() {
                    None => Phase::Cpu(ticket),
                    Some(Ok(prepared)) => {
                        slot.cpu_receipt = Some(ticket.discard());
                        Phase::Prepared(prepared)
                    }
                    Some(Err(error)) => {
                        if !slot.stopping {
                            self.failed(id, slot, error);
                        }
                        // The dedicated initial-request receipt API is connected here.
                        Phase::Cleanup(Some(ticket.discard()))
                    }
                }
            }
            Phase::RustScene {
                image,
                leases,
                request,
            } => {
                if slot.stopping || self.key.is_none() {
                    Self::cancel_image_program(request)
                } else {
                    self.prepare_rust_scene(id, slot, image, leases, request)
                }
            }
            Phase::ImageCleanup(request) => {
                if request.is_acknowledged() {
                    Phase::Cleanup(None)
                } else {
                    Phase::ImageCleanup(request)
                }
            }
            Phase::Prepared(prepared) => {
                if slot.stopping {
                    Phase::Cleanup(Some(prepared.discard()))
                } else {
                    match scene::prepare_scene(self.service, &prepared, self.cpu.clone()) {
                        Ok(continuation) => Phase::Convert(continuation),
                        Err(wallpaperengine_scene::Error::Busy) => Phase::Prepared(prepared),
                        Err(error) => {
                            self.failed(id, slot, error);
                            Phase::Cleanup(Some(prepared.discard()))
                        }
                    }
                }
            }
            Phase::Convert(continuation) => {
                if slot.stopping {
                    continuation.cancel();
                }
                match continuation.poll() {
                    None => Phase::Convert(continuation),
                    Some(Ok(ready)) if slot.stopping => Phase::Cleanup(Some(ready.discard())),
                    Some(Ok(ready)) => {
                        match SceneShaders::submit(ready, &mut shared.0.borrow_mut().host) {
                            Ok(shaders) => Phase::Shaders(shaders),
                            Err(error) => {
                                self.failed(id, slot, error.error);
                                Phase::GpuCleanup(error.cleanup)
                            }
                        }
                    }
                    Some(Err(error)) => {
                        if !slot.stopping {
                            self.failed(id, slot, error);
                        }
                        Phase::Cleanup(None)
                    }
                }
            }
            Phase::Shaders(mut shaders) => {
                if slot.stopping {
                    Phase::GpuCleanup(shaders.cancel())
                } else {
                    match shaders.poll(&mut shared.0.borrow_mut().host) {
                        Ok(false) => Phase::Shaders(shaders),
                        Ok(true) => match shaders.validate() {
                            Ok(validation) => Phase::Validate(validation),
                            Err(error) => {
                                self.failed(id, slot, error.error);
                                Phase::GpuCleanup(error.cleanup)
                            }
                        },
                        Err(error) => {
                            self.failed(id, slot, error);
                            Phase::GpuCleanup(shaders.cancel())
                        }
                    }
                }
            }
            Phase::Validate(mut validation) => {
                if slot.stopping {
                    validation.cancel();
                }
                match validation.poll() {
                    None => Phase::Validate(validation),
                    Some(Ok(attachment)) if slot.stopping || self.key.is_none() => {
                        Phase::Cleanup(Some(attachment.cancel()))
                    }
                    Some(Ok(attachment)) => {
                        let options = scene_ffi::Options {
                            generation: slot.generation.current(),
                            audio_enabled: slot.wallpaper.playback.audio_enabled,
                            volume: slot.wallpaper.playback.volume.get() as u32,
                            disable_particles: !slot.wallpaper.playback.particles_enabled,
                            disable_mouse_trails: !slot.wallpaper.playback.mouse_trails_enabled,
                            disable_parallax: !slot.wallpaper.playback.parallax_enabled,
                            limit_scene_buffers: slot.wallpaper.playback.limit_scene_buffers,
                            hardware_decoder: match slot.wallpaper.playback.hwdec {
                                HardwareDecoder::Auto => scene_ffi::HardwareDecoder::Auto,
                                HardwareDecoder::NvdecCopy => scene_ffi::HardwareDecoder::NvdecCopy,
                                HardwareDecoder::No => scene_ffi::HardwareDecoder::No,
                            },
                            scaling: match slot.wallpaper.presentation.scaling {
                                Scaling::Stretch => scene_ffi::Scaling::Stretch,
                                Scaling::Default => scene_ffi::Scaling::Default,
                                Scaling::Fit => scene_ffi::Scaling::Fit,
                                Scaling::Fill => scene_ffi::Scaling::Fill,
                            },
                            clamp: match slot.wallpaper.presentation.clamp {
                                Clamp::Clamp => scene_ffi::Clamp::Edge,
                                Clamp::Border => scene_ffi::Clamp::Border,
                                Clamp::Repeat => scene_ffi::Clamp::Repeat,
                            },
                            initial_daytime: wall.daytime(),
                            unix_time_ms: wall.unix_time_ms(),
                            debug: render_debug(&slot.wallpaper.playback.render_debug),
                            ..Default::default()
                        };
                        let audio = self
                            .audio_client
                            .as_ref()
                            .filter(|_| options.audio_enabled)
                            .map(|client| super::scene_audio::Bridge::new(client.clone()));
                        match shared.0.borrow_mut().host.attach_session(
                            self.key.unwrap(),
                            id,
                            attachment,
                            &options,
                            &self.gpu,
                            scene::SceneSessionResources {
                                outgoing: self.slots.iter().find_map(|(other, current)| {
                                    (current.displayed
                                        && !current.stopping
                                        && matches!(current.phase, Phase::Live { .. }))
                                    .then_some(*other)
                                }),
                                audio: audio.as_ref(),
                                evaluation: slot.evaluation.take().expect("prepared Scene"),
                                canvas: self
                                    .layout
                                    .as_ref()
                                    .expect("configured Scene canvas")
                                    .canvas,
                            },
                        ) {
                            Ok(()) => {
                                let now = Instant::now();
                                slot.started = now;
                                slot.last = now;
                                self.scene_readiness(id, audio)
                            }
                            Err(error) => {
                                self.failed(id, slot, error.error);
                                Phase::Cleanup(error.cleanup)
                            }
                        }
                    }
                    Some(Err(error)) => {
                        if !slot.stopping {
                            self.failed(id, slot, error);
                        }
                        Phase::Cleanup(None)
                    }
                }
            }
            Phase::Live { awaiting_audio } if slot.stopping => {
                if self.key.is_none() && !self.lost_group_released {
                    slot.phase = Phase::Live { awaiting_audio };
                    return false;
                }
                if let Err(error) = shared.0.borrow_mut().host.stop_session(id) {
                    self.diagnostic(error);
                    self.owner_lost();
                    slot.phase = Phase::Live { awaiting_audio };
                    return false;
                }
                Phase::Cleanup(None)
            }
            Phase::Live {
                awaiting_audio: Some(audio),
            } => self.scene_readiness(id, Some(audio)),
            Phase::Live {
                awaiting_audio: None,
            } => Phase::Live {
                awaiting_audio: None,
            },
            Phase::Cleanup(receipt) => {
                if receipt.as_ref().is_none_or(CleanupReceipt::is_done)
                    && slot
                        .cpu_receipt
                        .as_ref()
                        .is_none_or(CleanupReceipt::is_done)
                {
                    return true;
                }
                Phase::Cleanup(receipt)
            }
            Phase::GpuCleanup(cleanup) => {
                if cleanup.is_done() {
                    Phase::Cleanup(None)
                } else {
                    Phase::GpuCleanup(cleanup)
                }
            }
        };
        false
    }
    fn cancel_image_program(request: Option<ProgramRequest>) -> Phase<'a> {
        match request {
            Some(request) => {
                request.cancel();
                Phase::ImageCleanup(request)
            }
            None => Phase::Cleanup(None),
        }
    }

    fn prepare_rust_scene(
        &mut self,
        id: NativeId,
        slot: &mut Slot<'a>,
        image: Box<super::rust_scene::PreparedRustScene>,
        mut leases: Vec<ProgramLease>,
        mut request: Option<ProgramRequest>,
    ) -> Phase<'a> {
        let shared = self.host.clone();
        let mut state = shared.0.borrow_mut();
        let host = &mut state.host;
        let ready = (|| -> Result<Option<_>> {
            host.poll_program_cache()?;
            if request.is_none() {
                let artifact = image
                    .artifacts
                    .get(leases.len())
                    .ok_or("missing static Image shader artifact")?;
                match host.request_program(artifact.clone()) {
                    Ok(new) => request = Some(new),
                    Err(error)
                        if error.is::<wallpaperengine_platform::gpu_cache::ProgramQueueFull>() =>
                    {
                        return Ok(None);
                    }
                    Err(error) => return Err(error),
                }
            }
            let ready = request.as_ref().and_then(ProgramRequest::poll);
            if ready.is_some() {
                request.take();
            }
            Ok(ready.transpose()?)
        })();
        let result = ready.and_then(|lease| {
            if let Some(lease) = lease {
                leases.push(lease);
            }
            if leases.len() < image.artifacts.len() {
                return Ok(Phase::RustScene {
                    image,
                    leases,
                    request: request.take(),
                });
            }
            let static_scene = !image.time_dependent;
            host.attach_rust_scene(
                self.key.unwrap(),
                id,
                *image,
                leases,
                self.canvas()?,
                &self.gpu,
            )?;
            slot.static_rust_scene = static_scene;
            let now = Instant::now();
            slot.started = now;
            slot.last = now;
            Ok(self.scene_readiness(id, None))
        });
        drop(state);
        match result {
            Ok(phase) => phase,
            Err(error) => {
                if error.is::<ContextLost>() {
                    self.owner_lost();
                }
                self.failed(id, slot, error);
                Self::cancel_image_program(request)
            }
        }
    }

    fn scene_readiness(
        &mut self,
        id: NativeId,
        audio: Option<super::scene_audio::Bridge>,
    ) -> Phase<'a> {
        if audio.as_ref().is_none_or(super::scene_audio::Bridge::ready) {
            self.events.push_back(BackendEvent::Ready { session: id });
            Phase::Live {
                awaiting_audio: None,
            }
        } else {
            Phase::Live {
                awaiting_audio: audio,
            }
        }
    }
    fn video_failed(
        &mut self,
        id: NativeId,
        slot: &mut Slot<'a>,
        error: Box<dyn std::error::Error + Send + Sync>,
    ) {
        if error.is::<wallpaperengine_platform::wayland::ContextLost>() {
            self.log_slot_failure(id, slot, &error.to_string());
            self.owner_lost();
        }
        self.failed(id, slot, error);
    }
    fn stop_video(&mut self, id: NativeId) {
        let result = self.host.0.borrow_mut().host.stop_session(id);
        if let Err(error) = result {
            self.diagnostic(error);
            self.owner_lost();
        }
    }
    fn output_diagnostic(&self, change: OutputChange) {
        let mut observation = self.monitor.0.borrow_mut();
        if observation.changes.len() == 16 {
            observation.changes.pop_front();
        }
        observation.changes.push_back(change);
    }
    fn owner_lost(&mut self) {
        if !self.transport_failed {
            self.events.push_back(BackendEvent::OwnerLost);
        }
        self.transport_failed = true;
        self.want_reopen = false;
    }
    fn canvas(&self) -> Result<BufferSize> {
        self.layout
            .as_ref()
            .map(|layout| layout.canvas)
            .ok_or_else(|| "wallpaper canvas unconfigured".into())
    }

    fn web_extent(&self, scale: WebRenderScale) -> Result<Extent> {
        let size = self.canvas()?;
        Ok(Extent::new(
            scale.scale_dimension(size.pixels.0 as u32),
            scale.scale_dimension(size.pixels.1 as u32),
        )?)
    }

    fn configure_layout(&mut self) -> Result<bool> {
        if self.offscreen {
            return Ok(self.key.is_some());
        }
        let shared = self.host.0.borrow();
        let mut changed = false;
        for (name, key) in &self.surfaces {
            let Some(output) = shared.host.snapshot(*key) else {
                continue;
            };
            let Some(size) = output.size else {
                continue;
            };
            let position = if self.outputs.len() == 1 {
                (0, 0)
            } else {
                output
                    .info
                    .logical_position
                    .ok_or("span requires Wayland logical output positions")?
            };
            let geometry = OutputGeometry { position, size };
            if self.geometry.get(name) != Some(&geometry) {
                self.geometry.insert(name.clone(), geometry);
                changed = true;
            }
        }
        let span_scale = shared.span_scale;
        if self.geometry.len() == self.outputs.len()
            && (changed
                || self
                    .layout
                    .as_ref()
                    .is_some_and(|layout| layout.span_scale != span_scale))
        {
            self.layout = Some(OutputLayout::new(&self.geometry, span_scale)?);
            self.last_frames.clear();
            self.last_unblended_presentations.clear();
        }
        self.key = self
            .surfaces
            .values()
            .copied()
            .find(|key| {
                shared
                    .host
                    .snapshot(*key)
                    .is_some_and(|output| output.size.is_some())
            })
            .or_else(|| self.surfaces.values().next().copied());
        Ok(self.layout.is_some()
            && self.key.is_some_and(|key| {
                shared
                    .host
                    .snapshot(key)
                    .is_some_and(|output| output.size.is_some())
            }))
    }

    fn retire_surface(&mut self) -> Result<()> {
        self.last_frames.clear();
        self.last_unblended_presentations.clear();
        self.pointer = CanvasPointer::default();
        self.pointer_origin = None;
        let previous_key = self.key.take();
        self.reconnect_configuring = false;
        self.reopen_missing = false;
        self.layout = None;
        self.geometry
            .retain(|output, _| self.transferred.contains(output));
        self.compositing = false;
        let mut shared = self.host.0.borrow_mut();
        let surfaces = std::mem::take(&mut self.surfaces);
        self.lost_group_released = false;
        if self.offscreen
            && let Some(key) = previous_key
        {
            shared.host.close(key);
        }
        for (output, key) in surfaces {
            shared.release_group_surface(self.group, &output, key);
        }
        shared.host.release_retired()?;
        if shared.host.generation().is_none() {
            if let Some(request) = shared.compositor.take() {
                request.cancel();
            }
            shared.compositor_generation = None;
            shared.compositor_ready = false;
        }
        self.lost_group_released = true;
        Ok(())
    }

    fn lose_output(&mut self) {
        if !self.surfaces.is_empty() || self.offscreen && self.key.is_some() {
            self.events.push_back(BackendEvent::OutputsLost);
            for (&id, slot) in &mut self.slots {
                slot.begin_stop(id);
            }
            if let Err(error) = self.retire_surface() {
                self.diagnostic(error);
                self.owner_lost();
            }
            self.output_diagnostic(OutputChange::Lost);
        }
    }

    fn all_suspended(&self) -> bool {
        !self.slots.is_empty()
            && self
                .slots
                .values()
                .all(|slot| !slot.stopping && matches!(slot.phase, Phase::Suspended))
    }

    fn watching_idle_outputs(&self) -> bool {
        self.catalog.dynamic
            && !self.offscreen
            && self.slots.is_empty()
            && self.surfaces.is_empty()
            && !self.want_reopen
            && !self.reconnect_configuring
    }

    fn update_outputs(&mut self, reopen: bool) -> Result<()> {
        let host = self.host.clone();
        let mut shared = host.0.borrow_mut();
        let _ = shared.host.poll_events()?;
        if self.offscreen {
            return Ok(());
        }
        // The output remains part of the old canvas while an existing span
        // continues, but the old group no longer claims its surface.
        self.surfaces.retain(|output, key| {
            let handed_off = shared.surfaces.get(output).is_some_and(|surface| {
                surface.key == *key
                    && surface.owner != self.group
                    && surface.candidate_for(self.group).is_none()
            });
            if handed_off {
                self.transferred.insert(output.clone());
            }
            !handed_off
        });
        let mut span_outputs_changed = false;
        if !self.surfaces.is_empty() {
            let active = self
                .surfaces
                .values()
                .filter(|&&key| shared.host.snapshot(key).is_some())
                .count();
            if active == 0 || self.reassigning && active < self.surfaces.len() {
                drop(shared);
                self.want_reopen = !self.reassigning;
                self.lose_output();
                return Ok(());
            }
            if active < self.surfaces.len() {
                self.surfaces
                    .retain(|_, key| shared.host.snapshot(*key).is_some());
                span_outputs_changed = true;
                self.last_frames
                    .retain(|key, _| self.surfaces.values().any(|value| value == key));
                self.last_unblended_presentations
                    .retain(|key, _| self.surfaces.values().any(|value| value == key));
                for slot in self.slots.values_mut() {
                    if let Some(presented) = &mut slot.present {
                        presented.retain(|key| self.surfaces.values().any(|value| value == key));
                    }
                }
                shared.host.release_retired()?;
                self.reopen_missing = true;
            }
        }
        self.want_reopen |= reopen;
        if self.want_reopen && self.surfaces.is_empty() && self.slots.is_empty() {
            let names = shared.host.output_names();
            let available: Vec<_> = self
                .outputs
                .iter()
                .filter(|output| !self.transferred.contains(*output))
                .filter(|output| names.iter().any(|name| name == output.as_str()))
                .cloned()
                .collect();
            // First configuration needs the full span geometry. After retirement,
            // defer recovery until every member can define the new canvas.
            if !available.is_empty()
                && available.len() + self.transferred.len() == self.outputs.len()
            {
                self.surfaces =
                    shared.open_group(self.group, &available, self.smoke, self.reassigning)?;
                self.reconnect_configuring = true;
                self.want_reopen = false;
            }
        }
        if self.reopen_missing && !self.surfaces.is_empty() {
            let names = shared.host.output_names();
            for output in &self.outputs {
                if !self.surfaces.contains_key(output)
                    && !self.transferred.contains(output)
                    && names.iter().any(|name| name == output.as_str())
                {
                    self.surfaces.insert(
                        output.clone(),
                        shared.open_group_surface(
                            self.group,
                            output,
                            self.smoke,
                            self.reassigning,
                        )?,
                    );
                    span_outputs_changed = true;
                }
            }
            self.reopen_missing =
                self.surfaces.len() + self.transferred.len() != self.outputs.len();
        }
        if self.watching_idle_outputs() {
            // A stopped group releases its surfaces, but the Wayland registry
            // still tracks its outputs. Do not reopen a surface just to report it.
            let names = shared.host.output_names();
            let missing: Vec<_> = self
                .outputs
                .iter()
                .filter(|output| !names.iter().any(|name| name == output.as_str()))
                .cloned()
                .collect();
            if self.idle_missing_outputs.as_ref() != Some(&missing) {
                self.idle_missing_outputs = Some(missing.clone());
                self.events
                    .push_back(BackendEvent::OutputsChanged { missing });
            }
        } else if span_outputs_changed
            || (self.idle_missing_outputs.is_some() && !self.surfaces.is_empty())
        {
            self.idle_missing_outputs = None;
            let missing = self
                .outputs
                .iter()
                .filter(|output| !self.surfaces.contains_key(*output))
                .cloned()
                .collect();
            self.events
                .push_back(BackendEvent::OutputsChanged { missing });
        }
        self.key = self
            .surfaces
            .values()
            .copied()
            .find(|key| {
                shared
                    .host
                    .snapshot(*key)
                    .is_some_and(|output| output.size.is_some())
            })
            .or_else(|| self.surfaces.values().next().copied());
        Ok(())
    }
    fn initialization_failed(&mut self, error: impl std::fmt::Display) {
        let reason = format!("output initialization failed: {error}");
        if self.slots.is_empty() {
            self.diagnostic(&reason);
        }
        // This is an admitted request failure, not an external disconnect. CPU
        // work is still drained below; no Released is emitted before group cleanup.
        let ids = self.slots.keys().copied().collect::<Vec<_>>();
        for id in ids {
            let mut slot = self.slots.remove(&id).unwrap();
            self.failed(id, &mut slot, &reason);
            self.slots.insert(id, slot);
        }
        self.want_reopen = false;
        match self.retire_surface() {
            Ok(()) => self.retry_open = true,
            Err(error) => {
                self.diagnostic(error);
                self.owner_lost();
            }
        }
    }
    fn forward_pointer(&mut self) {
        for slot in self
            .slots
            .values_mut()
            .filter(|slot| slot.wallpaper.playback.mouse_enabled && !slot.stopping)
        {
            if let Phase::Web(web) = &mut slot.phase {
                web.pointer(
                    self.pointer.position,
                    self.pointer.buttons,
                    self.pointer_origin.is_some(),
                );
            } else if matches!(slot.phase, Phase::Live { .. }) && !slot.paused {
                queue_scene_pointer(
                    &mut slot.pointer_samples,
                    self.pointer.scene(true, self.pointer_origin.is_some()),
                );
            }
        }
    }
    fn update_pointer(&mut self) {
        if let Some((output, position)) = &self.pointer_origin {
            match self
                .geometry
                .get(output)
                .filter(|_| self.surfaces.contains_key(output))
                .and_then(|geometry| self.layout.as_ref()?.pointer(output, *geometry, *position))
            {
                Some(position) => self.pointer.position = position,
                None => {
                    self.pointer.buttons = 0;
                    self.pointer_origin = None;
                    self.forward_pointer();
                }
            }
        }
        let mut input = Vec::new();
        {
            let mut shared = self.host.0.borrow_mut();
            for (output, key) in &self.surfaces {
                if shared
                    .surfaces
                    .get(output)
                    .is_none_or(|surface| surface.owner != self.group || surface.key != *key)
                {
                    continue;
                }
                for event in shared.host.take_pointer_input(*key) {
                    input.push((output.clone(), event));
                }
            }
        }
        input.sort_by_key(|(_, event)| event.sequence);
        let mut input = input.into_iter().peekable();
        while let Some((output, event)) = input.next() {
            if !event.inside {
                // Adjacent output surfaces share one canvas in a span.
                if input
                    .peek()
                    .is_some_and(|(next_output, next)| next.inside && next_output != &output)
                {
                    continue;
                }
                if self
                    .pointer_origin
                    .as_ref()
                    .is_none_or(|(active, _)| active != &output)
                {
                    continue;
                }
                self.pointer_origin = None;
            } else {
                self.pointer_origin = Some((output.clone(), event.position));
            }
            let Some(geometry) = self.geometry.get(&output) else {
                continue;
            };
            let Some(position) = self
                .layout
                .as_ref()
                .and_then(|layout| layout.pointer(&output, *geometry, event.position))
            else {
                continue;
            };
            self.pointer = CanvasPointer {
                position,
                buttons: event.buttons,
            };
            self.forward_pointer();
        }
    }
    fn update_fullscreen_pause(&mut self) {
        let playback = self
            .slots
            .values()
            .rev()
            .find(|slot| (!slot.stopping || slot.suspending) && !slot.failed)
            .map(|slot| &slot.wallpaper.playback);
        let (requested, unavailable, report_unavailable) = {
            let shared = self.host.0.borrow();
            let enabled = playback.is_some_and(|playback| playback.pause_on_fullscreen);
            let requested = playback
                .filter(|playback| playback.pause_on_fullscreen)
                .is_some_and(|playback| {
                    if playback.fullscreen_pause_per_output {
                        let outputs = self
                            .outputs
                            .iter()
                            .map(|output| output.as_str().to_owned())
                            .collect::<Vec<_>>();
                        shared.host.fullscreen_pause_on_outputs(
                            playback.fullscreen_pause_only_active,
                            &playback.fullscreen_pause_ignore_app_ids,
                            &outputs,
                        )
                    } else {
                        shared.host.fullscreen_pause_requested(
                            playback.fullscreen_pause_only_active,
                            &playback.fullscreen_pause_ignore_app_ids,
                        )
                    }
                });
            let unavailable = if enabled {
                shared.host.fullscreen_unavailable_reason()
            } else {
                None
            };
            let reason = unavailable
                .filter(|_| !self.fullscreen_unavailable_reported)
                .map(str::to_owned);
            (requested, unavailable.is_some(), reason)
        };
        if let Some(reason) = report_unavailable {
            use std::io::Write;
            let message = format!(
                "fullscreen pause unavailable on {:?}: {reason}",
                self.outputs
            );
            let _ = writeln!(std::io::stderr().lock(), "{message}");
            self.diagnostic(message);
        }
        self.fullscreen_unavailable_reported = unavailable;
        self.fullscreen_paused = requested;
    }

    fn update_low_vram(&mut self) -> bool {
        // Let an incoming assignment fade in. Keep the outgoing slot's
        // pressure state intact in case its replacement fails to load.
        if self.slots.len() != 1 {
            return false;
        }
        let Some((&id, slot)) = self.slots.iter_mut().next().filter(|(_, slot)| {
            slot.wallpaper.playback.low_vram.enabled
                && slot.displayed
                && !slot.failed
                && (!slot.stopping || slot.suspending)
        }) else {
            return false;
        };
        // Measure the cost of a restart only once it has produced a frame.
        if slot.present.is_some() {
            return slot.low_vram.paused();
        }
        let mut shared = self.host.0.borrow_mut();
        let SharedSceneState {
            host,
            vram,
            surfaces,
            ..
        } = &mut *shared;
        let sample = vram.sample(Instant::now(), || host.free_vram_mib());

        // Leave the existing Wayland buffers attached. They already include
        // scaling and the individual output's crop. Every member of a span
        // needs a confirmed frame, even if their callbacks are out of phase.
        let can_suspend = slot.suspending
            || matches!(slot.phase, Phase::Suspended)
            || (!self.surfaces.is_empty()
                && self.surfaces.iter().all(|(name, key)| {
                    self.last_frames.get(key).is_some_and(|frame| {
                        frame.can_hold(id, host.frame_deadline(*key).is_some())
                    }) && surfaces.get(name).is_some_and(|surface| {
                        surface.key == *key
                            && surface.owner == self.group
                            && surface.last_presenter == self.group
                            && surface.candidate.is_none()
                    })
                }));
        slot.low_vram
            .observe(slot.wallpaper.playback.low_vram, sample, can_suspend);
        slot.low_vram.paused()
    }

    fn update_pause(&mut self) {
        if self.offscreen {
            return;
        }
        let previous = (self.fullscreen_paused, self.low_vram_paused);
        self.update_fullscreen_pause();
        self.low_vram_paused = self.update_low_vram();
        if previous != (self.fullscreen_paused, self.low_vram_paused) {
            self.events.push_back(BackendEvent::PauseChanged {
                fullscreen: self.fullscreen_paused,
                low_vram: self.low_vram_paused,
            });
        }
    }
    fn update_automute(&mut self) -> Result<()> {
        let Some(key) = self.key else { return Ok(()) };
        if !self.slots.values().any(|slot| {
            !slot.stopping
                && !slot.static_rust_scene
                && slot.wallpaper.playback.audio_enabled
                && slot.wallpaper.playback.automute
        }) {
            return Ok(());
        }
        let mut shared = self.host.0.borrow_mut();
        let external = shared
            .external_audio
            .get_or_init(|| {
                let activity = media::AudioActivity::new(shared.wake.clone());
                if activity.is_none() {
                    eprintln!("Automute unavailable: could not start the audio activity monitor");
                }
                activity
            })
            .as_ref()
            .is_some_and(media::AudioActivity::playing);
        for (id, slot) in &mut self.slots {
            if slot.static_rust_scene {
                continue;
            }
            let playback = &slot.wallpaper.playback;
            let muted = playback.automute
                && playback.audio_enabled
                && (external
                    || (!self.offscreen
                        && shared.host.fullscreen_pause_requested(
                            playback.fullscreen_pause_only_active,
                            &playback.fullscreen_pause_ignore_app_ids,
                        )));
            if slot.auto_muted != muted {
                slot.auto_muted = muted;
                if matches!(slot.phase, Phase::Live { .. }) && !slot.stopping {
                    // A compositor can withhold frame callbacks under a fullscreen window.
                    shared
                        .host
                        .set_scene_audio_gain(key, *id, slot.playback_gain())?;
                }
            }
        }
        Ok(())
    }

    fn update_output_gain(&mut self) -> Result<()> {
        if self.offscreen {
            return Ok(());
        }
        let mut shared = self.host.0.borrow_mut();
        let gain = self
            .surfaces
            .iter()
            .filter_map(|(output, key)| {
                let surface = shared
                    .surfaces
                    .get(output)
                    .filter(|surface| surface.key == *key)?;
                if surface.candidate_for(self.group).is_some() {
                    Some(1.)
                } else if surface.owner == self.group {
                    Some(
                        surface
                            .candidate
                            .as_ref()
                            .map_or(1., |candidate| 1. - candidate.progress),
                    )
                } else {
                    None
                }
            })
            .fold(0., f32::max);
        let transferred = self.fully_transferred();
        // The final fade has already been presented. A remaining physical
        // surface is still a valid access point for the shared audio controls.
        let access = self.key.or_else(|| {
            if transferred {
                shared
                    .surfaces
                    .values()
                    .find_map(|surface| shared.host.snapshot(surface.key).map(|_| surface.key))
            } else {
                None
            }
        });
        for (id, slot) in &mut self.slots {
            if !slot.stopping && slot.output_gain != gain {
                slot.output_gain = gain;
                match (&mut slot.phase, access) {
                    (Phase::Live { .. }, Some(key)) => {
                        shared
                            .host
                            .set_scene_audio_gain(key, *id, slot.playback_gain())?;
                    }
                    (Phase::Video { .. }, Some(key)) if transferred => {
                        shared.host.update_video_controls(
                            key,
                            *id,
                            video_session::Playback {
                                paused: slot.paused,
                                visible: false,
                                gain: 0.,
                                volume: slot.wallpaper.playback.volume.get(),
                                muted: true,
                            },
                        )?;
                    }
                    (Phase::Web(web), _) if transferred => {
                        web.update_gain(slot.wallpaper.playback.volume.get(), 0.)?;
                    }
                    _ => (),
                }
            }
        }
        Ok(())
    }

    fn fully_transferred(&self) -> bool {
        !self.transferred.is_empty() && self.transferred.len() == self.outputs.len()
    }

    fn reset_candidate_mix(&self) {
        if self.reassigning {
            self.host
                .0
                .borrow_mut()
                .set_candidate_progress(self.group, &self.surfaces, 0.);
        }
    }

    fn unblended_presentation(&self) -> Option<UnblendedPresentation> {
        if self.offscreen || self.slots.len() != 1 {
            return None;
        }
        let (&session, slot) = self.slots.first_key_value()?;
        if slot.stopping || slot.mix.opacity != 1.0 {
            return None;
        }
        let image = match &slot.phase {
            Phase::Video {
                frame_revision: Some(revision),
                ..
            } => UnblendedImage::Video(*revision),
            Phase::Live {
                awaiting_audio: None,
            } if self.outputs.len() == 1 && slot.static_rust_scene => UnblendedImage::StaticScene,
            Phase::Web(web) if web.ready() => UnblendedImage::Web(web.image_revision()),
            _ => return None,
        };
        Some(UnblendedPresentation {
            image,
            session,
            layer: self.layer,
        })
    }

    pub(crate) fn activity_wait(&self) -> Option<ActivityWait<'_>> {
        let mut wait = self.render_wait()?;
        if self.slots.len() == 1
            && let Some(next) = self.slots.values().next()?.low_vram.deadline()
        {
            wait.deadline = Some(wait.deadline.map_or(next, |due| due.min(next)));
        }
        Some(wait)
    }

    fn render_wait(&self) -> Option<ActivityWait<'_>> {
        let monitor = self.monitor.0.borrow();
        if self.reassigning
            || self.transport_failed
            || !self.events.is_empty()
            || monitor.read_pixels
            || monitor.close
            || monitor.reopen
            || monitor.resize.is_some()
        {
            return None;
        }
        if self.watching_idle_outputs()
            || ((self.fullscreen_paused || self.low_vram_paused) && self.all_suspended())
        {
            return Some(ActivityWait::default());
        }
        if !self.compositing {
            return None;
        }
        let surface = self.key?;
        let Some(current) = self.unblended_presentation() else {
            return self.scene_activity_wait();
        };
        let last = self.last_unblended_presentations.get(&surface)?;
        if current.session != last.session || current.layer != last.layer {
            return None;
        }
        let slot = self.slots.get(&current.session)?;
        match (last.image, current.image, &slot.phase) {
            (UnblendedImage::StaticScene, UnblendedImage::StaticScene, _)
                if slot.displayed && slot.present.is_none() =>
            {
                Some(ActivityWait::default())
            }
            (UnblendedImage::Video(_), UnblendedImage::Video(_), _) => {
                self.video_activity_wait(slot, current)
            }
            (UnblendedImage::Web(_), UnblendedImage::Web(_), Phase::Web(web))
                if slot.displayed && slot.present.is_none() =>
            {
                let playback = &slot.wallpaper.playback;
                let (environment, frame_source) = web.wait_hint(
                    self.web_extent(playback.web_render_scale).ok()?,
                    slot.paused,
                    playback.volume.get(),
                    slot.playback_gain(),
                )?;
                let audio = slot
                    .audio_monitor
                    .as_ref()
                    .and_then(|monitor| monitor.borrow().next_sample());
                let deadline = self
                    .submission_deadline(self.effective_fps(playback), |surface| {
                        self.needs_unblended_submission(surface, current, false)
                    })
                    .into_iter()
                    .chain(audio)
                    .fold(environment, Instant::min);
                Some(ActivityWait {
                    deadline: Some(deadline),
                    frame_source,
                })
            }
            _ => None,
        }
    }

    fn scene_activity_wait(&self) -> Option<ActivityWait<'_>> {
        if self.offscreen || self.slots.len() != 1 {
            return None;
        }
        let (_, slot) = self.slots.first_key_value()?;
        if !matches!(
            slot.phase,
            Phase::Live {
                awaiting_audio: None
            }
        ) || slot.stopping
            || slot.failed
            || !slot.displayed
            || slot.present.is_some()
            || slot.mix.opacity != 1.0
        {
            return None;
        }
        // A live Scene evaluates its scripts, samples audio and updates any
        // embedded video as part of drawing for a ready output.
        Some(ActivityWait {
            deadline: self
                .submission_deadline(self.effective_fps(&slot.wallpaper.playback), |_| true),
            frame_source: None,
        })
    }

    fn video_activity_wait(
        &self,
        slot: &Slot<'_>,
        image: UnblendedPresentation,
    ) -> Option<ActivityWait<'_>> {
        let Phase::Video {
            wait,
            programs,
            needs_present,
            ..
        } = &slot.phase
        else {
            return None;
        };
        if !slot.displayed || slot.present.is_some() || programs.pending() {
            return None;
        }
        let next_frame = match (*wait)? {
            video_session::VideoWait::Frame(deadline) => Some(deadline),
            video_session::VideoWait::Notification | video_session::VideoWait::Presentation => None,
        };
        let deadline = next_frame
            .into_iter()
            .chain(
                self.submission_deadline(self.effective_fps(&slot.wallpaper.playback), |surface| {
                    self.needs_unblended_submission(surface, image, *needs_present)
                }),
            )
            .min();
        Some(ActivityWait {
            deadline,
            frame_source: None,
        })
    }

    fn submission_deadline(
        &self,
        fps: u32,
        needs_submission: impl Fn(OutputKey) -> bool,
    ) -> Option<Instant> {
        let state = self.host.0.borrow();
        let interval = self.additional_frame_interval(fps);
        let now = Instant::now();
        let mut deadline: Option<Instant> = None;
        // A slower output can still owe a swap after the primary submits.
        for &surface in self.surfaces.values() {
            if !needs_submission(surface) {
                continue;
            }
            let Some(mut due) = state.host.frame_deadline(surface) else {
                continue;
            };
            if let Some(interval) = interval
                && let Some(last) = self.last_frames.get(&surface)
            {
                due = due.max(last.started + interval);
            }
            if due <= now {
                // The output can become ready during the tick. Retry without
                // repeatedly polling a past deadline or delaying the mpv timer.
                due = now + Duration::from_millis(1);
            }
            deadline = Some(deadline.map_or(due, |earliest| earliest.min(due)));
        }
        deadline
    }

    fn needs_unblended_submission(
        &self,
        surface: OutputKey,
        image: UnblendedPresentation,
        needs_primary_swap: bool,
    ) -> bool {
        // mpv's presentation credit follows the primary surface, even
        // when that surface showed the image before becoming primary.
        (needs_primary_swap && self.key == Some(surface))
            || self.last_unblended_presentations.get(&surface) != Some(&image)
            || self.host.0.borrow().surfaces.values().any(|entry| {
                entry.key == surface
                    && entry.owner == self.group
                    && entry.last_presenter != self.group
            })
    }

    fn effective_fps(&self, playback: &wallpaperengine_protocol::PlaybackOptions) -> u32 {
        idle_frame_rate(
            playback.fps.get(),
            playback.idle_fps_limit,
            !self.offscreen && self.host.0.borrow().host.desktop_idle(),
        )
    }

    fn additional_frame_interval(&self, fps: u32) -> Option<Duration> {
        (fps != self.catalog.fps).then(|| Duration::from_secs_f64(1. / f64::from(fps)))
    }

    fn tick_inner(&mut self) -> Result<()> {
        self.failed_frame = false;
        let wall = (self.wall_clock)()?;
        let (close, reopen, resize) = {
            let mut o = self.monitor.0.borrow_mut();
            (
                std::mem::take(&mut o.close),
                std::mem::take(&mut o.reopen),
                o.resize.take(),
            )
        };
        if close {
            self.want_reopen = false;
            self.lose_output();
        }
        if self.transport_failed {
            return Ok(());
        }
        if let Err(error) = self.update_outputs(reopen) {
            self.diagnostic(error);
            self.lose_output();
            self.owner_lost();
            return Ok(());
        }
        if let (Some(key), Some(size)) = (self.key, resize) {
            self.host.0.borrow_mut().host.resize_smoke(key, size)?;
        }
        if self.configure_layout()? {
            let key = self.key.expect("configured canvas has an output");
            if self.reconnect_configuring && self.slots.is_empty() {
                self.reconnect_configuring = false;
                self.events.push_back(BackendEvent::OutputsReconnected);
                self.output_diagnostic(OutputChange::Reconnected);
            }
            self.compositing = self.host.ensure_compositor(key, &self.cpu, &self.gpu)?;
        }
        self.update_pointer();
        self.update_pause();
        // Suspend only an established assignment so a candidate or fade is never
        // mistaken for a displayed wallpaper that can be recreated in place.
        if (self.fullscreen_paused || self.low_vram_paused) && self.slots.len() == 1 {
            for (id, slot) in &mut self.slots {
                if slot.displayed
                    && !slot.stopping
                    && !slot.failed
                    && !matches!(slot.phase, Phase::Suspended)
                    && (self.low_vram_paused
                        || slot.wallpaper.playback.fullscreen_release_resources)
                {
                    slot.begin_stop(*id);
                    slot.suspending = true;
                }
            }
        }
        self.update_output_gain()?;
        self.update_automute()?;
        let mut released = Vec::new();
        {
            let ids: Vec<_> = self.slots.keys().copied().collect();
            for id in ids {
                let mut slot = self.slots.remove(&id).unwrap();
                if !slot.stopping
                    && (self.fully_transferred() || !self.compositing && self.key.is_some())
                {
                    self.slots.insert(id, slot);
                    continue;
                }
                let complete = self.progress(id, &mut slot, wall);
                if complete && slot.suspending {
                    slot.suspending = false;
                    slot.stopping = false;
                    slot.video_stop = None;
                    slot.cpu_receipt = None;
                    slot.evaluation = None;
                    slot.audio_monitor = None;
                    slot.window_scene_gain = None;
                    slot.phase = Phase::Suspended;
                    crate::daemon::threaded_backend::reclaim_unused_memory();
                    self.last_unblended_presentations.clear();
                    self.slots.insert(id, slot);
                } else if complete {
                    released.push(id);
                } else {
                    self.slots.insert(id, slot);
                }
                if self.transport_failed {
                    return Ok(());
                }
            }
        }
        if self.failed_frame {
            self.reset_candidate_mix();
        }
        if self.slots.is_empty()
            && !self.offscreen
            && self.catalog.dynamic
            && !self.reconnect_configuring
        {
            if let Err(error) = self.retire_surface() {
                self.diagnostic(error);
                self.owner_lost();
                return Ok(());
            }
        }
        for session in released {
            self.events.push_back(BackendEvent::Released { session });
        }
        let read_pixels = self.monitor.0.borrow().read_pixels;
        let mut ready = if self.compositing && !self.all_suspended() {
            self.host.0.borrow().host.ready_outputs()
        } else {
            Vec::new()
        };
        let unblended = self.unblended_presentation();
        if !read_pixels
            && let Some(image) = unblended
            && let Some(slot) = self.slots.get(&image.session)
            && slot.displayed
            && slot.present.is_none()
        {
            let needs_primary_swap = matches!(
                slot.phase,
                Phase::Video {
                    needs_present: true,
                    ..
                }
            );
            ready.retain(|surface| {
                self.needs_unblended_submission(*surface, image, needs_primary_swap)
            });
        }
        let now = Instant::now();
        if !ready.is_empty() {
            let fps = self
                .slots
                .values()
                .filter(|slot| !slot.stopping && slot.mix.opacity > 0.)
                .map(|slot| self.effective_fps(&slot.wallpaper.playback))
                .max()
                .unwrap_or(self.catalog.fps);
            if let Some(interval) = self.additional_frame_interval(fps) {
                // A Wayland frame callback can leave a surface ready across
                // many ticks before the wallpaper's own deadline arrives.
                ready.retain(|surface| {
                    self.last_frames
                        .get(surface)
                        .is_none_or(|last| now.duration_since(last.started) >= interval)
                });
            }
        }
        if let Some(key) = self.key.filter(|_| self.compositing)
            && (read_pixels || self.surfaces.values().any(|key| ready.contains(key)))
        {
            let frames: Vec<_> = self
                .slots
                .iter_mut()
                .filter(|(_, s)| {
                    (matches!(s.phase, Phase::Live { .. })
                        || matches!(
                            s.phase,
                            Phase::Video {
                                frame_revision: Some(_),
                                ..
                            }
                        )
                        || matches!(&s.phase, Phase::Web(web) if web.ready()))
                        && !s.stopping
                })
                .map(|(id, slot)| {
                    let delta = if slot.paused {
                        0.
                    } else {
                        now.duration_since(slot.last).as_secs_f32()
                    };
                    slot.time += delta;
                    slot.last = now;
                    SceneFrame {
                        session: *id,
                        generation: slot.generation.current(),
                        time: slot.time,
                        delta,
                        mix: slot.playback_mix(),
                        preserve_resize: slot.displayed,
                        web_render_scale: slot.wallpaper.playback.web_render_scale,
                        paused: slot.paused,
                        audio_suppressed: slot.audio_suppressed(),
                        wall,
                        mouse: self.pointer.scene(
                            slot.wallpaper.playback.mouse_enabled,
                            self.pointer_origin.is_some(),
                        ),
                        pointer_samples: std::mem::take(&mut slot.pointer_samples),
                        media: matches!(slot.phase, Phase::Live { .. })
                            .then(|| self.host.media_snapshot()),
                        bands: slot
                            .audio_monitor
                            .as_ref()
                            .map_or_else(AudioBands::default, |monitor| {
                                monitor.borrow_mut().sample(now)
                            }),
                    }
                })
                .collect();
            let canvas = self.canvas()?;
            let report = self
                .host
                .0
                .borrow_mut()
                .host
                .render_sessions(key, &frames, canvas, &self.gpu)?;
            self.report_deferred_resizes(&report);
            let frame_failed = !report.failed.is_empty();
            for (id, reason) in &report.failed {
                if let Some(mut slot) = self.slots.remove(id) {
                    self.failed(*id, &mut slot, reason);
                    self.slots.insert(*id, slot);
                }
            }
            if frame_failed {
                self.reset_candidate_mix();
            }
            // A suspended outgoing slot has no texture left to blend with.
            // Keep its compositor buffer visible until the replacement is opaque.
            let replacing_still = self
                .slots
                .values()
                .any(|slot| slot.suspending || matches!(slot.phase, Phase::Suspended));
            let visible = if replacing_still {
                frames.iter().any(|frame| frame.mix.opacity == 1.)
            } else {
                !self.catalog.dynamic || frames.iter().any(|frame| frame.mix.opacity > 0.)
            };
            let mut submitted = BTreeSet::new();
            let mut pixel = None;
            let mut configured = BTreeSet::new();
            let shared = self.host.clone();
            let mut shared = shared.0.borrow_mut();
            let SharedSceneState {
                host,
                surfaces,
                presentation_trace,
                ..
            } = &mut *shared;
            let crops = &self.layout.as_ref().expect("configured canvas").crops;
            let valid_frames: Vec<_> = frames
                .iter()
                .filter(|frame| {
                    !report
                        .failed
                        .iter()
                        .any(|(session, _)| *session == frame.session)
                })
                .cloned()
                .collect();
            let presented_image = unblended.filter(|image| {
                matches!(image.image, UnblendedImage::Web(_))
                    || report.current_size.contains(&image.session)
            });
            for (name, &surface) in &self.surfaces {
                if host
                    .snapshot(surface)
                    .and_then(|output| output.size)
                    .is_none()
                {
                    continue;
                }
                let Some(physical) = surfaces.get_mut(name).filter(|entry| entry.key == surface)
                else {
                    continue;
                };
                configured.insert(surface);
                let can_present = visible
                    && !frame_failed
                    && !self.failed_frame
                    && physical.presenter() == self.group
                    && ready.contains(&surface);
                let current = valid_frames
                    .iter()
                    .rev()
                    .find(|frame| frame.mix.opacity > 0.)
                    .map(|frame| frame.composition_layer(canvas, crops[name]));
                if physical.owner == self.group && current.is_some() {
                    physical.content = current;
                    physical.content_primary = surface == key;
                }
                let outgoing = physical.outgoing(self.group);
                // Keep diagnostics sampling the render while the frame gate waits.
                if can_present || read_pixels && surface == key {
                    if can_present {
                        let next_layer = if physical
                            .candidate_for(self.group)
                            .is_some_and(|candidate| candidate.progress < 1.)
                        {
                            physical.layer
                        } else {
                            self.layer
                        };
                        host.set_layer(surface, surface_layer(next_layer))?;
                        physical.layer = next_layer;
                    }
                    let layers = outgoing.into_iter().chain(
                        valid_frames
                            .iter()
                            .filter(|frame| frame.mix.opacity > 0.)
                            .map(|frame| frame.composition_layer(canvas, crops[name])),
                    );
                    let readback =
                        host.composite_layers(surface, layers, read_pixels && surface == key)?;
                    if surface == key {
                        pixel = readback;
                    }
                }
                if !can_present {
                    continue;
                }
                let presented = if let Some(trace) = presentation_trace.as_ref() {
                    let before = super::presentation_trace::clock_ns(libc::CLOCK_MONOTONIC);
                    let submission = host.present_frame(surface, now, true)?;
                    let after = super::presentation_trace::clock_ns(libc::CLOCK_MONOTONIC);
                    if let Some(submission) = submission {
                        trace.submitted(submission, before, after);
                        if let Some(trace) = &mut self.av_trace {
                            trace.record("submitted_mix", || {
                                serde_json::json!({
                                    "output": submission.output.generation(),
                                    "sequence": submission.sequence,
                                    "sessions": av_trace::frame_mixes(&frames),
                                })
                            });
                        }
                    }
                    submission.is_some()
                } else {
                    let presented = host.present_frame(surface, now, false)?.is_some();
                    if presented && let Some(trace) = &mut self.av_trace {
                        trace.record("swap_mix", || av_trace::frame_mixes(&frames));
                    }
                    presented
                };
                if presented {
                    physical.last_presenter = self.group;
                    if physical.content_primary
                        && let Some(outgoing) = outgoing
                    {
                        host.report_reassignment_video_presented(surface, outgoing)?;
                    }
                    if let Some(candidate) = physical
                        .candidate
                        .as_mut()
                        .filter(|candidate| candidate.group == self.group)
                    {
                        candidate.content = current;
                    }
                    let still = current
                        .filter(|layer| {
                            layer.opacity == 1.
                                && outgoing.is_none()
                                && report.current_size.contains(&layer.session)
                        })
                        .map(|layer| layer.session);
                    let frame = SubmittedFrame::new(now, still, self.last_frames.get(&surface));
                    self.last_frames.insert(surface, frame);
                    if let Some(image) = presented_image {
                        self.last_unblended_presentations.insert(surface, image);
                    } else {
                        self.last_unblended_presentations.remove(&surface);
                    }
                    submitted.insert(surface);
                }
            }
            if submitted.contains(&key)
                && self
                    .slots
                    .values()
                    .any(|slot| matches!(slot.phase, Phase::Video { .. }))
            {
                host.report_video_presented(key, &frames, &report.current_size)?;
                // The update before this submission may have consumed an mpv
                // notification for the next frame while the slot held a credit.
                for slot in self.slots.values_mut() {
                    if let Phase::Video { wait, .. } = &mut slot.phase {
                        *wait = None;
                    }
                }
            }
            let presented = !submitted.is_empty();
            let mut gains_accepted = self.slots.values().all(|slot| {
                slot.stopping || !matches!(&slot.phase, Phase::Web(web) if !web.gain_accepted())
            });
            if presented && gains_accepted && self.slots.values().any(|slot| slot.present.is_some())
            {
                for (id, slot) in &self.slots {
                    let playback = &slot.wallpaper.playback;
                    if !slot.stopping
                        && playback.audio_enabled
                        && matches!(slot.phase, Phase::Video { .. })
                    {
                        gains_accepted &= host.video_gain_accepted(
                            key,
                            *id,
                            playback.volume.get(),
                            slot.playback_gain(),
                            false,
                        )?;
                    }
                }
            }
            if presented && gains_accepted {
                for (id, slot) in &mut self.slots {
                    if !slot.stopping
                        && report.current_size.contains(id)
                        && !matches!(&slot.phase, Phase::Web(web) if !web.current_frame())
                        && let Some(submissions) = &mut slot.present
                    {
                        submissions.extend(submitted.iter().copied());
                        let presented_everywhere = if self.reassigning {
                            self.surfaces.values().all(|key| submissions.contains(key))
                        } else {
                            configured.is_subset(submissions)
                        };
                        if presented_everywhere {
                            if self.reassigning
                                && !self.handoff.as_ref().expect("reassignment handoff").claim()
                            {
                                continue;
                            }
                            slot.present = None;
                            slot.displayed = true;
                            if self.reassigning {
                                shared.commit_candidate(self.group, &self.surfaces, key);
                                self.reassigning = false;
                            }
                            self.events
                                .push_back(BackendEvent::Presented { session: *id });
                        }
                    }
                }
            }
            let mut observation = self.monitor.0.borrow_mut();
            if observation.frames.len() == 256 {
                observation.frames.pop_front();
            }
            observation.frames.push_back(FrameSample {
                at: now,
                pixel,
                mixes: frames.iter().map(|f| (f.session, f.mix)).collect(),
                presented,
            });
        }
        let mut observation = self.monitor.0.borrow_mut();
        observation.live = self.slots.len();
        observation.max_live = observation.max_live.max(observation.live);
        Ok(())
    }

    fn set_property_batch(
        &mut self,
        session: NativeId,
        request: RequestKey,
        mut raw_properties: Vec<RawProperty>,
        properties: Vec<Property>,
    ) {
        if properties.is_empty() {
            return self.set_properties(session, request, &raw_properties);
        }
        let result = self
            .slots
            .get(&session)
            .ok_or_else(scene_absent)
            .and_then(|slot| {
                let definitions = match &slot.phase {
                    _ if slot.can_defer_properties() => {
                        if !slot.properties_supported {
                            return Err(properties_unsupported());
                        }
                        &slot.scene_properties
                    }
                    Phase::Web(web) => web.property_definitions(),
                    Phase::Live { .. } => &slot.scene_properties,
                    Phase::Video { .. } => return Err(properties_unsupported()),
                    _ => return Err(scene_absent()),
                };
                super::project::typed_overrides(properties, definitions).map_err(|error| {
                    ProtocolError {
                        code: ErrorCode::InvalidArgument,
                        message: error.to_string(),
                    }
                })
            });
        match result {
            Ok(typed) => {
                raw_properties.extend(typed);
                self.set_properties(session, request, &raw_properties);
            }
            Err(error) => self.events.push_back(BackendEvent::PropertyUpdated {
                request,
                result: Err(error),
            }),
        }
    }

    fn set_properties(
        &mut self,
        session: NativeId,
        request: RequestKey,
        properties: &[RawProperty],
    ) {
        if let Some(slot) = self.slots.get_mut(&session)
            && slot.can_defer_properties()
        {
            let result = if slot.properties_supported {
                update_saved_properties(
                    &mut slot.wallpaper,
                    Some(&slot.scene_properties),
                    properties,
                )
                .map_err(|error| ProtocolError {
                    code: ErrorCode::InvalidArgument,
                    message: error.to_string(),
                })
            } else {
                Err(properties_unsupported())
            };
            self.events
                .push_back(BackendEvent::PropertyUpdated { request, result });
            return;
        }
        let result = match self.slots.get_mut(&session) {
            Some(slot) if !slot.stopping && !slot.failed => match (self.key, &mut slot.phase) {
                (Some(key), Phase::Live { .. }) => {
                    let result = self
                        .host
                        .0
                        .borrow_mut()
                        .host
                        .set_session_properties(key, session, properties);
                    if result
                        .as_ref()
                        .is_err_and(|error| error.is::<ContextLost>())
                    {
                        self.owner_lost();
                        return;
                    }
                    if result.as_ref().is_ok_and(|changed| *changed)
                        && slot.static_rust_scene
                        && !slot.paused
                    {
                        self.last_unblended_presentations.clear();
                    }
                    result.map(|_| ()).map_err(|error| {
                        let code = match error.downcast_ref::<scene_ffi::Error>().map(|e| e.kind) {
                            Some(scene_ffi::ErrorKind::InvalidText)
                            | Some(scene_ffi::ErrorKind::Native(
                                scene_ffi::raw::INVALID_ARGUMENT,
                            )) => ErrorCode::InvalidArgument,
                            Some(scene_ffi::ErrorKind::RepreparationRequired) => {
                                ErrorCode::UnsupportedOperation
                            }
                            _ if error.downcast_ref::<std::io::Error>().is_some_and(|error| {
                                error.kind() == std::io::ErrorKind::InvalidInput
                            }) =>
                            {
                                ErrorCode::InvalidArgument
                            }
                            _ => ErrorCode::Internal,
                        };
                        ProtocolError {
                            code,
                            message: error.to_string(),
                        }
                    })
                }
                (_, Phase::Web(web)) => {
                    web.set_properties(properties)
                        .map_err(|error| ProtocolError {
                            code: if error.kind() == std::io::ErrorKind::InvalidInput {
                                ErrorCode::InvalidArgument
                            } else {
                                ErrorCode::Internal
                            },
                            message: error.to_string(),
                        })
                }
                (_, Phase::Video { .. }) => Err(properties_unsupported()),
                _ => Err(scene_absent()),
            },
            _ => Err(scene_absent()),
        };
        if result.is_ok()
            && let Some(slot) = self.slots.get_mut(&session)
        {
            update_saved_properties(&mut slot.wallpaper, None, properties)
                .expect("live property updates were already validated");
        }
        self.events
            .push_back(BackendEvent::PropertyUpdated { request, result });
    }
}

fn idle_frame_rate(configured: u32, enabled: bool, idle: bool) -> u32 {
    if enabled && idle {
        configured.min(15)
    } else {
        configured
    }
}

fn release_web_gpu(gpu_released: &mut bool, release: impl FnOnce() -> Result<()>) -> Result<()> {
    if !*gpu_released {
        release()?;
        *gpu_released = true;
    }
    Ok(())
}

fn update_saved_properties(
    wallpaper: &mut Wallpaper,
    definitions: Option<&[wallpaperengine_scene::input::PropertyDefinition]>,
    properties: &[RawProperty],
) -> std::io::Result<()> {
    if let Some(definitions) = definitions {
        for property in properties {
            if let Some(definition) = definitions
                .iter()
                .find(|definition| definition.name == property.name.as_str())
            {
                definition
                    .kind
                    .with_raw_override(&property.value)
                    .map_err(|error| {
                        std::io::Error::new(std::io::ErrorKind::InvalidInput, error)
                    })?;
            }
        }
    }
    for property in properties {
        wallpaper
            .properties
            .retain(|saved| saved.name != property.name);
        wallpaper
            .raw_properties
            .retain(|saved| saved.name != property.name);
        wallpaper.raw_properties.push(property.clone());
    }
    Ok(())
}

fn properties_unsupported() -> ProtocolError {
    ProtocolError {
        code: ErrorCode::UnsupportedOperation,
        message: "live property changes require a Scene or Web wallpaper".into(),
    }
}

fn scene_absent() -> ProtocolError {
    ProtocolError {
        code: ErrorCode::NotFound,
        message: "the selected Scene session is no longer available".into(),
    }
}

impl Backend for SceneBackend<'_> {
    fn restart_required(&self) -> bool {
        self.transport_failed
    }
    fn supports(&self, operation: &Operation) -> bool {
        match operation {
            Operation::Select { target, wallpaper } => {
                (matches!(target, SelectionTarget::Span { .. }) == (self.outputs.len() > 1))
                    && self.matches_outputs(target.outputs())
                    && self.supports_wallpaper(wallpaper)
            }
            Operation::Stop {
                targets: Targets::Outputs { outputs },
            }
            | Operation::Resume {
                targets: Targets::Outputs { outputs },
            }
            | Operation::Retry {
                targets: Targets::Outputs { outputs },
            }
            | Operation::SetProperty {
                targets: Targets::Outputs { outputs },
                ..
            }
            | Operation::SetProperties {
                targets: Targets::Outputs { outputs },
                ..
            } => self.matches_outputs(outputs),
            Operation::RetrySave { .. } | Operation::Cancel { .. } => true,
            _ => false,
        }
    }
    fn command(&mut self, command: BackendCommand) {
        match command {
            BackendCommand::Prepare {
                session,
                generation,
                wallpaper,
            } => self.prepare(session, generation, wallpaper),
            BackendCommand::Stop { session } => {
                if let Some(slot) = self.slots.get_mut(&session) {
                    slot.suspending = false;
                    slot.begin_stop(session);
                    self.reset_candidate_mix();
                }
            }
            BackendCommand::Mix { session, mix } => {
                if let Some(slot) = self.slots.get_mut(&session) {
                    slot.mix = mix;
                    if let Some(trace) = &mut self.av_trace {
                        trace.record("render_mix", || {
                            serde_json::json!({
                                "session": format_args!("{session:?}").to_string(),
                                "generation": slot.generation.current(),
                                "opacity": mix.opacity, "gain": mix.gain,
                            })
                        });
                    }
                    if self.reassigning {
                        self.host.0.borrow_mut().set_candidate_progress(
                            self.group,
                            &self.surfaces,
                            mix.opacity,
                        );
                    }
                }
            }
            BackendCommand::Pause { session, paused } => {
                if let Some(slot) = self.slots.get_mut(&session)
                    && slot.paused != paused
                {
                    slot.paused = paused;
                    slot.last = Instant::now();
                    // A property change or resize may have left a paused Scene
                    // showing its previous image until the first resumed draw.
                    if !paused && slot.static_rust_scene {
                        self.last_unblended_presentations.clear();
                    }
                    if let Some(key) = self.key
                        && matches!(slot.phase, Phase::Live { .. })
                    {
                        let result = self
                            .host
                            .0
                            .borrow_mut()
                            .host
                            .set_scene_audio_paused(key, session, paused);
                        if let Err(error) = result {
                            self.diagnostic(error);
                            self.owner_lost();
                        }
                    }
                }
            }
            BackendCommand::Present { session } => {
                if let Some(slot) = self.slots.get_mut(&session) {
                    if !slot.stopping && !slot.failed {
                        self.layer = slot.wallpaper.playback.layer;
                    }
                    slot.present = Some(BTreeSet::new());
                }
            }
            BackendCommand::SetProperty {
                session,
                request,
                property,
            } => {
                self.set_properties(session, request, std::slice::from_ref(&property));
            }
            BackendCommand::SetProperties {
                session,
                request,
                raw_properties,
                properties,
            } => {
                self.set_property_batch(session, request, raw_properties, properties);
            }
        }
    }
    fn tick(&mut self) {
        if let Err(error) = self.tick_inner() {
            if error.is::<wallpaperengine_platform::wayland::ContextLost>() {
                self.log_output_failure(&error.to_string());
                self.diagnostic(error);
                self.lose_output();
                self.owner_lost();
            } else if !self.compositing {
                self.initialization_failed(error);
            } else {
                self.log_output_failure(&error.to_string());
                self.diagnostic(error);
                self.lose_output();
            }
        }
        let mut shared = self.host.0.borrow_mut();
        let SharedSceneState {
            host,
            presentation_trace,
            ..
        } = &mut *shared;
        if let Some(trace) = presentation_trace {
            trace.feedback(host.take_presentation_feedback());
        }
    }
    fn poll(&mut self) -> Option<BackendEvent> {
        self.events.pop_front()
    }
}
impl SceneCatalog {
    /// Highest frame rate accepted by product playback.
    pub const MAX_PRODUCT_FPS: u32 = 60;

    /// Desktop selects an FPS per wallpaper. A mixed transition may use the
    /// faster rate while both wallpapers are visible on the same output.
    pub fn product() -> Self {
        Self {
            projects: BTreeMap::new(),
            fps: Self::MAX_PRODUCT_FPS,
            dynamic: true,
            product_rates: true,
        }
    }

    /// Pure capability boundary; Preparation validates project kind and assets.
    pub fn dynamic(fps: u32) -> Result<Self> {
        if !(1..=1000).contains(&fps) {
            return Err("invalid Scene FPS".into());
        }
        Ok(Self {
            projects: BTreeMap::new(),
            fps,
            dynamic: true,
            product_rates: false,
        })
    }
    fn assets<'a>(&'a self, wallpaper: &'a Wallpaper) -> Option<&'a str> {
        let WallpaperSource::Path { path } = &wallpaper.source else {
            return None;
        };
        if self.dynamic {
            if !std::path::Path::new(path.as_str()).is_absolute() {
                return None;
            }
            wallpaper
                .assets_override
                .as_ref()
                .map(FilePath::as_str)
                .filter(|path| std::path::Path::new(path).is_absolute())
        } else {
            self.projects.get(path.as_str()).map(String::as_str)
        }
    }
    pub fn load(projects: Vec<(PathBuf, PathBuf)>, fps: u32) -> Result<Self> {
        if !(1..=1000).contains(&fps) || projects.len() > 64 {
            return Err("invalid Scene catalog limits".into());
        }
        let mut resolved = BTreeMap::new();
        for (project, assets) in projects {
            if !project.is_absolute() || !assets.is_absolute() || !assets.is_dir() {
                return Err("catalog requires absolute project/assets directories".into());
            }
            let mut bytes = Vec::new();
            std::fs::File::open(project.join("project.json"))?
                .take(1024 * 1024 + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() > 1024 * 1024 {
                return Err("catalog project exceeds 1 MiB".into());
            }
            let metadata: serde_json::Value = serde_json::from_slice(&bytes)?;
            if !matches!(metadata["type"].as_str(), Some("scene" | "web" | "video")) {
                return Err("catalog requires a Scene, Video, or Web project".into());
            }
            resolved.insert(
                project.to_str().ok_or("non UTF-8 project")?.to_owned(),
                assets.to_str().ok_or("non UTF-8 assets")?.to_owned(),
            );
        }
        Ok(Self {
            projects: resolved,
            fps,
            dynamic: false,
            product_rates: false,
        })
    }
    pub fn supports(&self, wallpaper: &Wallpaper) -> bool {
        let Some(assets) = self.assets(wallpaper) else {
            return false;
        };
        let p = &wallpaper.playback;
        wallpaper.validate().is_ok()
            && wallpaper
                .assets_override
                .as_ref()
                .is_none_or(|a| a.as_str() == assets)
            && (if self.product_rates {
                (1..=Self::MAX_PRODUCT_FPS).contains(&p.fps.get())
            } else {
                p.fps.get() == self.fps
            })
    }
}

pub(crate) fn render_debug(options: &[RenderDebug]) -> scene_ffi::RenderDebug {
    let mut debug = scene_ffi::RenderDebug::default();
    for option in options {
        match *option {
            RenderDebug::BaseOnly {} => debug.base_only = true,
            RenderDebug::NoSolidFinal {} => debug.no_solid_final = true,
            RenderDebug::PassLog {} => debug.pass_log = true,
            RenderDebug::Object { id } => debug.object_filter = Some(id),
            RenderDebug::SkipObject { id } => debug.skip_objects.push(id),
            RenderDebug::SkipEffect { id } => debug.skip_effects.push(id),
        }
    }
    debug
}

impl Drop for SceneBackend<'_> {
    fn drop(&mut self) {
        // The render loop has ended. Keep the owning closure alive while Web
        // workers release native children/audio, just as Preparation teardown
        // retains its CPU workers. Main continues pumping AudioRuntime.
        let mut receipts = Vec::new();
        let mut video_preparations = Vec::new();
        let mut video_receipts = Vec::new();
        let mut unattached = Vec::new();
        let mut video_watches = Vec::new();
        let mut scene_receipts = Vec::new();
        let mut image_receipts = Vec::new();
        let mut unverified = false;
        let shared = self.host.clone();
        for (id, mut slot) in std::mem::take(&mut self.slots) {
            slot.begin_stop(id);
            video_watches.extend(slot.video_stop.take());
            unverified |= shared.0.borrow_mut().host.stop_session(id).is_err();
            match slot.phase {
                Phase::Shaders(shaders) => scene_receipts.push(shaders.cancel()),
                Phase::GpuCleanup(receipt) => scene_receipts.push(receipt),
                Phase::RustScene {
                    request: Some(request),
                    ..
                }
                | Phase::ImageCleanup(request) => {
                    request.cancel();
                    image_receipts.push(request);
                }
                Phase::Web(web) => receipts.push((id, web.stop())),
                Phase::WebCleanup { receipt, .. } => receipts.push((id, receipt)),
                Phase::VideoPreparing(ticket) => video_preparations.push(ticket),
                Phase::VideoUnattached(receipt) => unattached.push(receipt),
                Phase::Video {
                    cleanup, programs, ..
                }
                | Phase::VideoCleanup { cleanup, programs } => {
                    video_receipts.push((id, cleanup, programs));
                }
                _ => {}
            }
        }
        let retired = self.retire_surface().is_ok() && self.lost_group_released;
        unverified |= !retired;
        for mut ticket in video_preparations {
            unverified |= ticket.cancel().is_err() || !wait_cleanup(|| ticket.poll_cancel());
        }
        for mut receipt in unattached {
            unverified |= !wait_cleanup(|| receipt.poll());
        }
        for (id, cleanup, programs) in video_receipts {
            unverified |= !wait_cleanup(|| -> Result<bool> {
                if !cleanup.gpu_released() {
                    let mut shared = shared.0.borrow_mut();
                    if shared.host.generation().is_none() {
                        return Err("Video GPU owner lost before reclamation".into());
                    }
                    shared.host.pump_video(&programs)?;
                    shared.host.poll_video_cleanup(id)?;
                }
                cleanup.poll()
            });
        }
        drop(video_watches);
        for request in image_receipts {
            unverified |= !wait_cleanup(|| {
                shared.0.borrow_mut().host.poll_program_cache()?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(request.is_acknowledged())
            });
        }
        for receipt in scene_receipts {
            unverified |= !wait_cleanup(|| -> Result<bool> {
                let mut shared = shared.0.borrow_mut();
                if shared.host.generation().is_some() {
                    shared.host.poll_program_cache()?;
                }
                Ok(receipt.is_done())
            });
        }
        for (id, receipt) in receipts {
            loop {
                match receipt.poll() {
                    StopProgress::Pending => {
                        std::thread::sleep(std::time::Duration::from_millis(2))
                    }
                    StopProgress::Completed => {
                        if let Some(trace) = &mut self.av_trace {
                            trace.record("web_quiesced_on_drop", || {
                                av_trace::web_receipt(id, &receipt)
                            });
                        }
                        break;
                    }
                    StopProgress::Unverified => {
                        unverified = true;
                        break;
                    }
                }
            }
        }
        unverified |= !self.projects.shutdown();
        assert!(
            !unverified,
            "playback worker ended without verified resource reclamation"
        );
    }
}

fn wait_cleanup<E>(mut poll: impl FnMut() -> std::result::Result<bool, E>) -> bool {
    loop {
        match poll() {
            Ok(true) => return true,
            Ok(false) => std::thread::sleep(Duration::from_millis(2)),
            Err(_) => return false,
        }
    }
}

#[cfg(test)]
#[path = "../../tests/support/mod.rs"]
#[allow(dead_code)]
mod fixture_support;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_stills_do_not_require_simultaneous_frame_callbacks() {
        let owner = wallpaperengine_runtime::session::SessionLease::allocate().unwrap();
        let other = wallpaperengine_runtime::session::SessionLease::allocate().unwrap();
        let now = Instant::now();
        let first = SubmittedFrame::new(now, Some(owner.id()), None);
        assert!(!first.can_hold(owner.id(), false));
        assert!(first.can_hold(owner.id(), true));

        // The first output submitted another frame while the second output
        // was waiting for its first callback. Both can now retain the image.
        let second = SubmittedFrame::new(now, Some(owner.id()), Some(&first));
        assert!(second.can_hold(owner.id(), false));
        assert!(!second.can_hold(other.id(), true));
        let incoming = SubmittedFrame::new(now, Some(other.id()), Some(&second));
        assert!(!incoming.can_hold(other.id(), false));
        let blended = SubmittedFrame::new(now, None, Some(&second));
        assert!(!blended.can_hold(owner.id(), true));
    }

    #[test]
    fn idle_limit_preserves_low_rates_and_restores_the_configured_rate() {
        assert_eq!(idle_frame_rate(60, true, false), 60);
        assert_eq!(idle_frame_rate(60, true, true), 15);
        assert_eq!(idle_frame_rate(60, true, false), 60);
        assert_eq!(idle_frame_rate(10, true, true), 10);
        assert_eq!(idle_frame_rate(15, true, true), 15);
        assert_eq!(idle_frame_rate(60, false, true), 60);
    }

    #[test]
    fn web_cleanup_completes_after_session_release_without_retiring_the_output() {
        let mut gpu_released = false;
        let mut releases = 0;
        release_web_gpu(&mut gpu_released, || {
            releases += 1;
            Ok(())
        })
        .unwrap();
        assert!(gpu_released);
        release_web_gpu(&mut gpu_released, || {
            releases += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(releases, 1);
        let mut failed_release = false;
        assert!(release_web_gpu(&mut failed_release, || Err("GPU cleanup failed".into())).is_err());
        assert!(!failed_release);
    }

    #[test]
    fn deferred_properties_validate_the_whole_batch_before_saving() {
        use wallpaperengine_scene::input::{PropertyDefinition, PropertyKind};
        let definitions = vec![PropertyDefinition {
            name: "speed".into(),
            text: "Speed".into(),
            kind: PropertyKind::Slider {
                value: 1.,
                min: 0.,
                max: 10.,
                step: 1.,
            },
        }];
        let mut wallpaper = Wallpaper::new(WallpaperSource::Path {
            path: FilePath::new("/wallpaper").unwrap(),
        });
        wallpaper.properties.push(Property {
            name: wallpaperengine_protocol::PropertyName::new("speed").unwrap(),
            value: wallpaperengine_protocol::PropertyValue::Number {
                value: wallpaperengine_protocol::FiniteNumber::new(1.).unwrap(),
            },
        });
        let raw = |value: &str| RawProperty {
            name: wallpaperengine_protocol::PropertyName::new("speed").unwrap(),
            value: value.into(),
        };
        update_saved_properties(&mut wallpaper, Some(&definitions), &[raw("2")]).unwrap();
        assert_eq!(wallpaper.raw_properties, vec![raw("2")]);
        assert!(wallpaper.properties.is_empty());
        assert!(
            update_saved_properties(
                &mut wallpaper,
                Some(&definitions),
                &[raw("3"), raw("invalid")]
            )
            .is_err()
        );
        assert_eq!(wallpaper.raw_properties, vec![raw("2")]);
        let typed = super::super::project::typed_overrides(
            vec![Property {
                name: wallpaperengine_protocol::PropertyName::new("speed").unwrap(),
                value: wallpaperengine_protocol::PropertyValue::Number {
                    value: wallpaperengine_protocol::FiniteNumber::new(4.).unwrap(),
                },
            }],
            &definitions,
        )
        .unwrap();
        update_saved_properties(&mut wallpaper, Some(&definitions), &typed).unwrap();
        assert_eq!(wallpaper.raw_properties, vec![raw("4")]);
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn static_image_capture_matches_authored_size_pixels() {
        let project = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let rgba = capture_rust_scene(&project, &project);
        if let Some(path) = std::env::var_os("LWE_AUTHORED_SIZE_CPP_RGBA") {
            let reference = std::fs::read(path).unwrap();
            assert_eq!(rgba, reference);
        }
        for ([x, y], expected) in [
            ([46, 48], [51, 102, 204, 255]),
            ([49, 48], [224, 80, 32, 255]),
            ([80, 31], [224, 80, 32, 255]),
            ([80, 64], [224, 80, 32, 255]),
            ([80, 28], [51, 102, 204, 255]),
            ([80, 67], [51, 102, 204, 255]),
            ([110, 48], [224, 80, 32, 255]),
            ([113, 48], [51, 102, 204, 255]),
        ] {
            let offset = (y * 160 + x) * 4;
            assert_eq!(rgba[offset..offset + 4], expected, "pixel ({x}, {y})");
        }
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn static_image_capture_draws_material_passes_and_effect_targets() {
        use serde_json::{Value, json};
        use std::{fs, path::Path};
        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/puppet-effects")
            .canonicalize()
            .unwrap();
        let test = fixture_support::TempDir::new();
        test.dir("models");
        test.dir("materials");
        test.dir("effects");
        let project = &test.0;
        let load = |file: &str| -> Value {
            serde_json::from_slice(&fs::read(assets.join(file)).unwrap()).unwrap()
        };
        let write = |file: &str, value: &Value| {
            fs::write(project.join(file), value.to_string()).unwrap();
        };
        let mut model = load("models/card.json");
        model.as_object_mut().unwrap().remove("puppet");
        write("models/card.json", &model);
        write("project.json", &load("project.json"));
        let mut scene = load("scene.json");
        scene["objects"].as_array_mut().unwrap().truncate(1);
        let object = scene["objects"][0].as_object_mut().unwrap();
        object.remove("animationlayers");
        object.insert("effects".into(), json!([]));
        let base_material = load("materials/card.json");
        let mut material = base_material.clone();
        material["passes"]
            .as_array_mut()
            .unwrap()
            .push(load("materials/mirror.json")["passes"][0].clone());
        write("scene.json", &scene);
        write("materials/card.json", &material);

        let sample = |rgba: &[u8], x: usize| -> [u8; 4] {
            let offset = (48 * 160 + x) * 4;
            rgba[offset..offset + 4].try_into().unwrap()
        };
        let orange = [224, 80, 32, 255];
        let teal = [32, 184, 144, 255];
        let capture = |project: &Path| capture_rust_scene(project, &assets);
        let multipass = capture(project);
        assert_eq!(sample(&multipass, 90), orange);
        assert_eq!(sample(&multipass, 70), teal);

        write("materials/card.json", &base_material);
        scene["objects"][0]["effects"] = json!([{"id": 1, "file": "effects/chain.json"}]);
        write("scene.json", &scene);
        let mut effect = json!({
            "fbos": [{"name": "_rt_mirror"}, {"name": "_rt_half", "scale": 2}],
            "passes": [
                {"material": "materials/mirror.json", "target": "_rt_mirror"},
                {"command": "copy", "source": "_rt_mirror", "target": "_rt_half"},
                {"material": "materials/mirror.json"}
            ]
        });
        write("effects/chain.json", &effect);
        let copied = capture(project);
        assert_eq!(sample(&copied, 70), orange);
        assert_eq!(sample(&copied, 90), teal);
        // Downsampling the named copy affects the outer seam.
        assert_eq!(sample(&copied, 66), [212, 86, 39, 255]);

        // The image is 32×32, so fitting to 16 should match a scale of two.
        effect["fbos"][1] = json!({"name": "_rt_half", "fit": 16});
        write("effects/chain.json", &effect);
        assert!(
            capture(project) == copied,
            "fit must set the named FBO extent"
        );

        effect["passes"][2]["bind"] = json!([{"index": 0, "name": "previous"}]);
        write("effects/chain.json", &effect);
        assert_eq!(capture(project), multipass);
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn effect_fbo_uses_authored_dimensions_on_both_renderers() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let project = fixture_support::TempDir::new();
        project.dir("effects");
        project.dir("materials");
        project.dir("shaders");
        fs::copy(assets.join("project.json"), project.0.join("project.json")).unwrap();
        fs::copy(
            assets.join("shaders/rectangle.vert"),
            project.0.join("shaders/extent.vert"),
        )
        .unwrap();
        fs::write(
            project.0.join("shaders/extent.frag"),
            "uniform vec4 g_Texture0Resolution;\n\
             uniform sampler2D g_Texture0;\n\
             varying vec2 v_TexCoord;\n\
             void main() {\n\
                 float blue = texSample2D(g_Texture0, v_TexCoord).b;\n\
                 gl_FragColor = vec4(g_Texture0Resolution.xy / 255.0, blue, 1.0);\n\
             }\n",
        )
        .unwrap();
        fs::write(
            project.0.join("materials/extent.json"),
            r#"{"passes":[{"shader":"extent"}]}"#,
        )
        .unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        scene["objects"][0]["effects"] = json!([{"id": 1, "file": "effects/extent.json"}]);

        for rust in [true, false] {
            if !rust {
                scene["objects"][0]["brightness"] = json!({
                    "value": 1, "script": "export function update(value) { return value; }"
                });
            }
            for (size, definition, expected) in [
                ("64 36", json!({"fit": 16}), [16, 9]),
                ("36 64", json!({"fit": 16}), [9, 16]),
                ("64 36", json!({"fit": 128}), [64, 36]),
                ("64 36", json!({"fit": 32, "scale": 4}), [16, 9]),
                ("64 2", json!({"fit": 16}), [16, 1]),
                ("64 36", json!({"width": 13, "height": 7}), [13, 7]),
                (
                    "36 64",
                    json!({"width": 13, "height": 7, "fit": 4, "scale": 2}),
                    [13, 7],
                ),
            ] {
                scene["objects"][0]["size"] = json!(size);
                fs::write(project.0.join("scene.json"), scene.to_string()).unwrap();
                let mut fbo = definition.clone();
                fbo["name"] = json!("_rt_probe");
                let effect = json!({
                    "fbos": [
                        fbo,
                        {"name": "_rt_other"},
                    ],
                    "passes": [
                        {"material": "materials/rectangle.json", "target": "_rt_probe"},
                        {"material": "materials/extent.json"}
                    ]
                });
                fs::write(project.0.join("effects/extent.json"), effect.to_string()).unwrap();
                let rgba = with_scene_backend(&project.0, &assets, rust, read_rust_scene);
                let center = (48 * 160 + 80) * 4;
                assert_eq!(
                    &rgba[center..center + 2],
                    expected.as_slice(),
                    "{size}, {definition}, rust={rust}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn native_transition_keeps_the_frozen_image_compositable_after_window_resizes() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let project = fixture_support::TempDir::new();
        fs::copy(assets.join("project.json"), project.0.join("project.json")).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        scene["objects"][0]["brightness"] = json!({
            "value": 1, "script": "export function update(value) { return value; }"
        });
        fs::write(project.0.join("scene.json"), scene.to_string()).unwrap();

        with_scene_backend(&project.0, &assets, false, |backend, old| {
            let frozen = backend
                .capture_frame(old, Duration::ZERO, Duration::ZERO, true)
                .unwrap()
                .unwrap();
            let old_frame = backend
                .render_offscreen(old, Duration::ZERO, Duration::ZERO)
                .unwrap()
                .unwrap();
            let lease = wallpaperengine_runtime::session::SessionLease::allocate().unwrap();
            let new = lease.id();
            let wallpaper = backend.slots[&old].wallpaper.clone();
            backend.command(BackendCommand::Prepare {
                session: new,
                generation: RequestGeneration(2),
                wallpaper,
            });
            let deadline = Instant::now() + Duration::from_secs(10);
            'ready: loop {
                backend.tick();
                while let Some(event) = backend.poll() {
                    match event {
                        BackendEvent::Ready { session } if session == new => break 'ready,
                        BackendEvent::Failed { .. } => panic!("{:?}", backend.take_diagnostics()),
                        _ => {}
                    }
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            let new_frame = backend
                .render_offscreen(new, Duration::ZERO, Duration::ZERO)
                .unwrap()
                .unwrap();
            let key = backend.key.unwrap();
            // Cover a resize while blending and another at the final mix.
            for (width, height, progress) in [(240, 144, 0.25), (96, 160, 1.0)] {
                backend
                    .resize_window(wallpaperengine_platform::Extent::new(width, height).unwrap())
                    .unwrap();
                let canvas = backend.canvas().unwrap();
                let mut frames = [old_frame.clone(), new_frame.clone()];
                frames[0].mix.opacity = 1.0 - progress;
                frames[1].mix.opacity = progress;
                let host = &mut backend.host.0.borrow_mut().host;
                let report = host
                    .render_sessions(key, &frames, canvas, &backend.gpu)
                    .unwrap();
                assert!(report.failed.is_empty());
                // Both window publication and its presentation acknowledgement
                // must accept the frozen source at the resized canvas.
                assert_eq!(report.current_size, [old, new]);
                assert_eq!(
                    host.report_window_videos_presented(key, &[old, new], canvas)
                        .unwrap(),
                    [old, new],
                );
                let retained = host
                    .read_capture(key, old, canvas, &backend.cpu, &backend.gpu)
                    .unwrap();
                assert_eq!(
                    (retained.width, retained.height),
                    (frozen.width, frozen.height)
                );
                assert_eq!(retained.rgba, frozen.rgba);
            }
            // Rollback renders the old Scene again at the latest canvas size.
            let restored = backend
                .capture_frame(old, Duration::ZERO, Duration::ZERO, true)
                .unwrap()
                .unwrap();
            assert_eq!((restored.width, restored.height), (96, 160));
        });
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn native_effect_receives_the_step_duration_in_seconds() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let project = fixture_support::TempDir::new();
        project.dir("shaders");
        fs::copy(assets.join("project.json"), project.0.join("project.json")).unwrap();
        fs::copy(
            assets.join("shaders/rectangle.vert"),
            project.0.join("shaders/rectangle.vert"),
        )
        .unwrap();
        fs::write(
            project.0.join("shaders/rectangle.frag"),
            "uniform float g_Frametime;\n\
             void main() { gl_FragColor = vec4(g_Frametime * 1000.0 / 255.0, 0.0, 0.0, 1.0); }\n",
        )
        .unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        scene["objects"][0]["brightness"] = json!({
            "value": 1, "script": "export function update(value) { return value; }"
        });
        fs::write(project.0.join("scene.json"), scene.to_string()).unwrap();

        with_scene_backend(&project.0, &assets, false, |backend, id| {
            for (time, step) in [(200, 16), (250, 32)] {
                let frame = backend
                    .capture_frame(
                        id,
                        Duration::from_millis(time),
                        Duration::from_millis(step),
                        true,
                    )
                    .unwrap()
                    .unwrap();
                let rgba = normalize_scene_image(frame);
                assert_eq!(rgba[(48 * 160 + 80) * 4], step as u8);
            }
        });
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn image_effect_visibility_changes_in_the_same_session() {
        use serde_json::json;
        use std::fs;

        let reference = std::env::var_os("LWE_EFFECT_COMPARISON_RGBA").map(PathBuf::from);
        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/puppet-effects")
            .canonicalize()
            .unwrap();
        let test = fixture_support::TempDir::new();
        test.dir("models");
        test.dir("effects");
        let project = &test.0;
        let mut scene: serde_json::Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        scene["objects"].as_array_mut().unwrap().truncate(1);
        let image = scene["objects"][0].as_object_mut().unwrap();
        image.remove("animationlayers");
        image.insert("effects".into(), json!([
            {"id": 1, "file": "effects/intermediate.json", "visible": {"value": false, "user": "mirror"}},
            {"id": 2, "file": "effects/mirror.json", "visible": {"value": true, "user": "final"}},
        ]));
        for (name, value) in [
            ("scene.json", scene),
            (
                "models/card.json",
                json!({"material": "materials/card.json", "width": 32, "height": 32}),
            ),
            (
                "effects/intermediate.json",
                json!({
                    "fbos": [{"name": "_rt_intermediate"}],
                    "passes": [{"material": "materials/mirror.json", "target": "_rt_intermediate"}]
                }),
            ),
            (
                "project.json",
                json!({
                    "type": "scene", "title": "Static image dynamic effects", "file": "scene.json",
                    "general": {"properties": {
                        "mirror": {"type": "bool", "value": false},
                        "final": {"type": "bool", "value": true}
                    }}
                }),
            ),
        ] {
            fs::write(project.join(name), value.to_string()).unwrap();
        }
        with_rust_scene(project, &assets, |backend, id| {
            for (index, state, edit) in [
                (0, "01", None),
                (1, "11", Some(("mirror", "true", true))),
                (2, "11", Some(("final", "maybe", false))),
                (3, "10", Some(("final", "0", true))),
                (4, "00", Some(("mirror", "false", true))),
            ] {
                if let Some((name, value, valid)) = edit {
                    let request = RequestKey {
                        scope: ClientScope {
                            boot_id: BootId::new("effect-test").unwrap(),
                            client_id: ClientId::new("fixture").unwrap(),
                        },
                        request_id: RequestId::new(format!("effect-{index}")).unwrap(),
                    };
                    backend.command(BackendCommand::SetProperty {
                        session: id,
                        request: request.clone(),
                        property: RawProperty {
                            name: PropertyName::new(name).unwrap(),
                            value: value.into(),
                        },
                    });
                    let Some(BackendEvent::PropertyUpdated {
                        request: reply,
                        result,
                    }) = backend.poll()
                    else {
                        panic!("property result missing");
                    };
                    assert_eq!(reply, request);
                    if valid {
                        result.unwrap();
                    } else {
                        assert_eq!(result.unwrap_err().code, ErrorCode::InvalidArgument);
                    }
                }
                let rgba = read_rust_scene(backend, id);
                if let Some(reference) = &reference {
                    let expected = fs::read(reference.join(format!("{state}.rgba"))).unwrap();
                    assert!(rgba == expected, "RGBA8 state {state} differs");
                }
                let sample = (48 * 160 + 70) * 4;
                let expected = match state {
                    "01" => [32, 184, 144, 255],
                    "10" => [51, 102, 204, 255],
                    _ => [224, 80, 32, 255],
                };
                assert_eq!(rgba[sample..sample + 4], expected, "state {state}");
            }
        });
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn image_scene_resolves_parent_transform_and_visibility() {
        use serde_json::{Value, json};
        use std::fs;

        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures")
            .canonicalize()
            .unwrap();
        let base = fixtures.join("authored-size");
        let stripes = fixtures.join("puppet-effects");
        let fixture = fixture_support::TempDir::new();
        let project = &fixture.0;
        for folder in ["materials", "models", "shaders"] {
            fixture.dir(folder);
        }
        for file in [
            "materials/card.json",
            "materials/stripes.tex",
            "shaders/passthrough.vert",
            "shaders/passthrough.frag",
        ] {
            fs::copy(stripes.join(file), project.join(file)).unwrap();
        }
        fs::copy(base.join("project.json"), project.join("project.json")).unwrap();
        fs::write(
            project.join("models/child.json"),
            r#"{"material":"materials/card.json","width":32,"height":32}"#,
        )
        .unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(base.join("scene.json")).unwrap()).unwrap();
        scene["objects"] = json!([
            {"id":1,"name":"parent","image":"models/rectangle.json","origin":"80 48 0",
             "size":"32 18","scale":"1.5 0.75 1","angles":"0 0 0.35","visible":true},
            {"id":2,"name":"child","parent":1,"image":"models/child.json","origin":"20 0 0",
             "size":"24 24","scale":"0.8 1.2 1","angles":"0 0 -0.2"}
        ]);
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();
        let visible = capture_rust_scene(project, &base);
        if let Some(reference) = std::env::var_os("LWE_IMAGE_HIERARCHY_CPP_RGBA") {
            assert!(
                visible == fs::read(reference).unwrap(),
                "visible RGBA8 differs"
            );
        }
        assert_eq!(&visible[(48 * 160 + 80) * 4..][..4], [224, 80, 32, 255]);
        assert_eq!(&visible[(45 * 160 + 112) * 4..][..4], [32, 184, 144, 255]);

        // The graph keeps both references to a shared TEX when assembling layers.
        scene["objects"][1]["image"] = json!("models/rectangle.json");
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();
        let shared = capture_rust_scene(project, &base);
        assert_eq!(&shared[(45 * 160 + 112) * 4..][..4], [224, 80, 32, 255]);

        scene["objects"][0]["visible"] = json!(false);
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();
        let hidden = capture_rust_scene(project, &base);
        assert!(
            hidden
                .chunks_exact(4)
                .all(|pixel| pixel == [51, 102, 204, 255])
        );
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn image_timeline_samples_transform_and_visibility_in_one_session() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let fixture = fixture_support::TempDir::new();
        let project = &fixture.0;
        fs::copy(assets.join("project.json"), project.join("project.json")).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        scene["objects"][0]["origin"] = json!({
            "value": "40 48 0",
            "animation": {
                "c0": [{"frame":0,"value":40}, {"frame":15,"value":120}],
                "options": {"fps":30, "length":15, "mode":"single"}
            }
        });
        scene["objects"][0]["visible"] = json!({
            "value": true,
            "animation": {
                "c0": [{"frame":0,"value":1}, {"frame":30,"value":0}],
                "options": {"fps":30, "length":30, "mode":"single"}
            }
        });
        let reference = std::env::var_os("LWE_IMAGE_TIMELINE_CPP_RGBA").map(PathBuf::from);
        let driver = std::env::var("LWE_IMAGE_COMPARISON_DRIVER").ok();
        let check = |backend: &mut SceneBackend<'_>, id| {
            for (time, state, center) in [
                (0, "start", Some(40)),
                (250, "middle", Some(80)),
                (500, "end", Some(120)),
                (1500, "hidden", None),
                (0, "start", Some(40)),
            ] {
                let rgba = read_rust_scene_at(backend, id, Duration::from_millis(time));
                if let (Some(reference), Some(driver)) = (&reference, &driver) {
                    let expected =
                        fs::read(reference.join(format!("{state}-{driver}-cpp.rgba"))).unwrap();
                    assert!(rgba == expected, "RGBA8 at {time} ms differs");
                }
                for x in [8, 40, 80, 120, 152] {
                    let offset = (48 * 160 + x) * 4;
                    let expected = if center
                        .is_some_and(|center| (center - 31..center + 32).contains(&x))
                    {
                        [224, 80, 32, 255]
                    } else if !center.is_some_and(|center| x == center - 32 || x == center + 32) {
                        [51, 102, 204, 255]
                    } else {
                        continue;
                    };
                    assert_eq!(rgba[offset..offset + 4], expected, "{time} ms at x={x}");
                }
            }
        };

        fs::write(project.join("scene.json"), scene.to_string()).unwrap();
        with_rust_scene(project, &assets, check);

        let image = &mut scene["objects"][0];
        let parent = json!({
            "id": 2, "name": "Animated parent",
            "origin": image["origin"].take(), "visible": image["visible"].take()
        });
        image["origin"] = json!("0 0 0");
        image["visible"] = json!(true);
        image["parent"] = json!(2);
        scene["objects"].as_array_mut().unwrap().push(parent);
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();
        with_rust_scene(project, &assets, check);

        scene["objects"].as_array_mut().unwrap().pop();
        let image = scene["objects"][0].as_object_mut().unwrap();
        image.remove("parent");
        image.insert("origin".into(), json!("80 48 0"));
        image.insert(
            "scale".into(),
            json!({
                "value":"1 1 1",
                "animation":{
                    "c0":[{"frame":0,"value":1},{"frame":15,"value":1.5}],
                    "c1":[{"frame":0,"value":1},{"frame":15,"value":0.75}],
                    "options":{"fps":30,"length":15,"mode":"single"}
                }
            }),
        );
        image.insert(
            "angles".into(),
            json!({
                "value":"0 0 0",
                "animation":{
                    "c2":[{"frame":0,"value":0},{"frame":15,"value":0.35}],
                    "options":{"fps":30,"length":15,"mode":"single"}
                }
            }),
        );
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();
        with_rust_scene(project, &assets, |backend, id| {
            let start = read_rust_scene(backend, id);
            let end = read_rust_scene_at(backend, id, Duration::from_millis(500));
            assert!(start != end, "the scale and rotation must change the image");
            if let (Some(reference), Some(driver)) = (&reference, &driver) {
                for (state, rgba) in [("transform-0", &start), ("transform-500", &end)] {
                    let expected =
                        fs::read(reference.join(format!("{state}-{driver}-cpp.rgba"))).unwrap();
                    assert!(
                        *rgba == expected,
                        "RGBA8 for scale and rotation at {state} differs"
                    );
                }
            }
            assert!(
                start == read_rust_scene(backend, id),
                "rewind restores the original geometry"
            );
        });
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn image_effect_timeline_reroutes_passes_in_one_session() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/puppet-effects")
            .canonicalize()
            .unwrap();
        let fixture = fixture_support::TempDir::new();
        fixture.dir("models");
        let project = &fixture.0;
        fs::copy(assets.join("project.json"), project.join("project.json")).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        scene["objects"].as_array_mut().unwrap().truncate(1);
        let image = scene["objects"][0].as_object_mut().unwrap();
        image.remove("animationlayers");
        image.insert(
            "effects".into(),
            json!([{
                "id": 1,
                "file": "effects/mirror.json",
                "visible": {
                    "value": true,
                    "animation": {
                        "c0": [{"frame": 0, "value": 1}, {"frame": 30, "value": 0}],
                        "options": {"fps": 30, "length": 30, "mode": "single"}
                    }
                }
            }]),
        );
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();
        fs::write(
            project.join("models/card.json"),
            json!({"material": "materials/card.json", "width": 32, "height": 32}).to_string(),
        )
        .unwrap();

        let reference = std::env::var_os("LWE_EFFECT_TIMELINE_CPP_RGBA").map(PathBuf::from);
        with_rust_scene(project, &assets, |backend, id| {
            for (time, enabled) in [
                (0, true),
                (250, true),
                (750, false),
                (1500, false),
                (0, true),
            ] {
                let rgba = read_rust_scene_at(backend, id, Duration::from_millis(time));
                if let Some(reference) = &reference {
                    let filename = if enabled { "effect.rgba" } else { "base.rgba" };
                    let expected = fs::read(reference.join(filename)).unwrap();
                    assert!(rgba == expected, "RGBA8 at {time} ms differs");
                }
                let offset = (48 * 160 + 70) * 4;
                let color = if enabled {
                    [32, 184, 144, 255]
                } else {
                    [224, 80, 32, 255]
                };
                assert_eq!(rgba[offset..offset + 4], color, "{time} ms");
            }
        });
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn image_parent_visibility_property_updates_in_the_same_frame() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let fixture = fixture_support::TempDir::new();
        let project = &fixture.0;
        let mut metadata: Value =
            serde_json::from_slice(&fs::read(assets.join("project.json")).unwrap()).unwrap();
        metadata["general"] = json!({"properties": {"show": {"type": "bool", "value": false}}});
        fs::write(project.join("project.json"), metadata.to_string()).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        scene["objects"][0]["origin"] = json!("0 0 0");
        scene["objects"][0]["parent"] = json!(2);
        scene["objects"].as_array_mut().unwrap().push(json!({
            "id": 2, "name": "Parent", "origin": "80 48 0",
            "visible": {"value": true, "user": "show"}
        }));
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();

        let reference = std::env::var_os("LWE_IMAGE_PROPERTY_CPP_RGBA").map(PathBuf::from);
        let driver = std::env::var("LWE_IMAGE_COMPARISON_DRIVER").ok();
        with_rust_scene(project, &assets, |backend, id| {
            for (index, edit, visible) in [
                (0, None, false),
                (1, Some("1"), true),
                (2, Some("0"), false),
            ] {
                if let Some(value) = edit {
                    let request = RequestKey {
                        scope: ClientScope {
                            boot_id: BootId::new("visibility-test").unwrap(),
                            client_id: ClientId::new("fixture").unwrap(),
                        },
                        request_id: RequestId::new(format!("visibility-{index}")).unwrap(),
                    };
                    backend.command(BackendCommand::SetProperty {
                        session: id,
                        request: request.clone(),
                        property: RawProperty {
                            name: PropertyName::new("show").unwrap(),
                            value: value.into(),
                        },
                    });
                    let Some(BackendEvent::PropertyUpdated {
                        request: reply,
                        result,
                    }) = backend.poll()
                    else {
                        panic!("property result missing");
                    };
                    assert_eq!(reply, request);
                    result.unwrap();
                }
                let rgba = read_rust_scene(backend, id);
                if let (Some(reference), Some(driver)) = (&reference, &driver) {
                    let expected =
                        fs::read(reference.join(format!("base-{visible}-{driver}.rgba"))).unwrap();
                    assert!(
                        rgba == expected,
                        "RGBA8 after visibility update {index} differs"
                    );
                }
                let offset = (48 * 160 + 80) * 4;
                let color = if visible {
                    [224, 80, 32, 255]
                } else {
                    [51, 102, 204, 255]
                };
                assert_eq!(rgba[offset..offset + 4], color, "visibility update {index}");
            }
        });
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn image_effect_reads_the_current_scene_framebuffer() {
        use serde_json::{Value, json};
        use std::fs;

        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures")
            .canonicalize()
            .unwrap();
        let base = fixtures.join("authored-size");
        let stripes = fixtures.join("puppet-effects");
        let fixture = fixture_support::TempDir::new();
        let project = &fixture.0;
        for folder in ["effects", "materials", "models", "shaders"] {
            fixture.dir(folder);
        }
        for file in [
            "materials/card.json",
            "materials/stripes.tex",
            "shaders/passthrough.vert",
            "shaders/passthrough.frag",
        ] {
            fs::copy(stripes.join(file), project.join(file)).unwrap();
        }
        fs::copy(base.join("project.json"), project.join("project.json")).unwrap();
        fs::write(
            project.join("models/stripes.json"),
            r#"{"material":"materials/card.json","width":32,"height":32}"#,
        )
        .unwrap();
        fs::write(
            project.join("materials/output.json"),
            r#"{"passes":[{"shader":"passthrough"}]}"#,
        )
        .unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(base.join("scene.json")).unwrap()).unwrap();
        scene["objects"] = json!([
            {"id":1,"name":"Earlier orange Image","image":"models/rectangle.json",
             "origin":"40 48 0","size":"32 32"},
            {"id":2,"name":"Scene framebuffer consumer","image":"models/stripes.json",
             "origin":"120 48 0","size":"64 64","effects":[{"id":1,"file":"effects/sample.json"}]}
        ]);
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();

        let scene_fbo = "_rt_FullFrameBuffer";
        fs::write(
            project.join("materials/scene-input.json"),
            json!({"passes":[{"shader":"passthrough","textures":[scene_fbo]}]}).to_string(),
        )
        .unwrap();
        let vertex = fs::read(stripes.join("shaders/passthrough.vert")).unwrap();
        let fragment = fs::read_to_string(stripes.join("shaders/passthrough.frag")).unwrap();
        for (name, size) in [
            ("scene-input", "160,96,160,96"),
            ("local-input", "64,64,64,64"),
        ] {
            fs::write(project.join(format!("shaders/{name}.vert")), &vertex).unwrap();
            let checked = format!(
                "uniform vec4 g_Texture0Resolution;\n{}",
                fragment.replace(
                    "void main() {",
                    &format!("void main() {{\nif (g_Texture0Resolution != vec4({size})) {{ gl_FragColor = vec4(1,0,1,1); return; }}")
                )
            );
            fs::write(project.join(format!("shaders/{name}.frag")), checked).unwrap();
            fs::write(
                project.join(format!("materials/{name}-resolution.json")),
                json!({"passes":[{"shader":name}]}).to_string(),
            )
            .unwrap();
        }
        for (route, pass) in [
            (
                "copy",
                json!({"command":"copy","source":scene_fbo,"target":"_rt_sample"}),
            ),
            (
                "alias",
                json!({"command":"copy","source":"_rt_MipMappedFrameBuffer","target":"_rt_sample"}),
            ),
            (
                "bind",
                json!({"material":"materials/output.json","target":"_rt_sample",
                            "bind":[{"index":0,"name":scene_fbo}]}),
            ),
            (
                "material",
                json!({"material":"materials/scene-input.json","target":"_rt_sample"}),
            ),
            (
                "resolution",
                json!({
                    "material":"materials/scene-input-resolution.json","target":"_rt_sample",
                    "bind":[{"index":0,"name":scene_fbo}]
                }),
            ),
        ] {
            let output = if route == "resolution" {
                "materials/local-input-resolution.json"
            } else {
                "materials/output.json"
            };
            let effect = json!({
                "fbos":[{"name":"_rt_sample"}],
                "passes":[pass, {"material":output}]
            });
            fs::write(project.join("effects/sample.json"), effect.to_string()).unwrap();
            let rgba = capture_rust_scene(project, &base);
            if let (Some(reference), Ok(driver)) = (
                std::env::var_os("LWE_IMAGE_SCENE_FBO_CPP_RGBA").map(PathBuf::from),
                std::env::var("LWE_IMAGE_COMPARISON_DRIVER"),
            ) {
                let expected = fs::read(reference.join(format!("{driver}-cpp.rgba"))).unwrap();
                assert!(rgba == expected, "RGBA8 from {route} differs");
            }
            for (x, expected) in [
                (40, [224, 80, 32, 255]),
                (104, [224, 80, 32, 255]),
                (128, [51, 102, 204, 255]),
            ] {
                let offset = (48 * 160 + x) * 4;
                assert_eq!(rgba[offset..offset + 4], expected, "{route} at x={x}");
            }
        }

        for target in ["_rt_FullFrameBuffer", "_rt_MipMappedFrameBuffer"] {
            let effect = json!({
                "fbos":[{"name":"_rt_local"}],
                "passes":[
                    {"material":"materials/output.json","target":"_rt_local"},
                    {"command":"copy","source":"_rt_local","target":target}
                ]
            });
            fs::write(project.join("effects/sample.json"), effect.to_string()).unwrap();
            let rgba = capture_rust_scene(project, &base);
            if let (Some(reference), Ok(driver)) = (
                std::env::var_os("LWE_IMAGE_SCENE_OUTPUT_CPP_RGBA").map(PathBuf::from),
                std::env::var("LWE_IMAGE_COMPARISON_DRIVER"),
            ) {
                let expected = fs::read(reference.join(format!("{driver}-cpp.rgba"))).unwrap();
                assert!(rgba == expected, "RGBA8 written to {target} differs");
            }
            for (x, expected) in [(40, [224, 80, 32, 255]), (120, [32, 184, 144, 255])] {
                let offset = (48 * 160 + x) * 4;
                assert_eq!(rgba[offset..offset + 4], expected, "{target} at x={x}");
            }
        }
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn text_capture_matches_the_embedded_font_pixels() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/parented-text")
            .canonicalize()
            .unwrap();
        let fixture = fixture_support::TempDir::new();
        let project = &fixture.0;
        fs::copy(assets.join("project.json"), project.join("project.json")).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        scene["objects"] = json!([{
            "id": 1, "name": "F glyph", "text": "F",
            "font": "materials/fonts/fixture.ttf", "pointsize": 3.84375, "origin": "80 48 0"
        }]);
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();

        let rgba = capture_rust_scene(project, &assets);
        if let (Some(reference), Ok(driver)) = (
            std::env::var_os("LWE_TEXT_CPP_RGBA").map(PathBuf::from),
            std::env::var("LWE_IMAGE_COMPARISON_DRIVER"),
        ) {
            let expected = fs::read(reference.join(format!("{driver}-cpp.rgba"))).unwrap();
            assert!(rgba == expected, "Text RGBA8 differs from C++");
        }
        assert_eq!(&rgba[(45 * 160 + 73) * 4..][..4], [255; 4]);
        assert_eq!(&rgba[(57 * 160 + 100) * 4..][..4], [51, 102, 204, 255]);
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn text_preserves_parent_geometry_and_blends_over_images() {
        use serde_json::{Value, json};
        use std::fs;

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures")
            .canonicalize()
            .unwrap();
        let parented = root.join("parented-text");
        let base = root.join("authored-size");
        let parented_rgba = capture_rust_scene(&parented, &parented);

        let fixture = fixture_support::TempDir::new();
        fixture.dir("materials");
        fixture.dir("materials/fonts");
        let project = &fixture.0;
        fs::copy(base.join("project.json"), project.join("project.json")).unwrap();
        let font = "materials/fonts/fixture.ttf";
        fs::copy(parented.join(font), project.join(font)).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(base.join("scene.json")).unwrap()).unwrap();
        scene["objects"].as_array_mut().unwrap().push(json!({
            "id": 2, "name": "F over Image", "text": "F", "font": font,
            "pointsize": 3.84375, "origin": "80 48 0", "alpha": 0.5, "color": "0.2 1 0.4 1"
        }));
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();
        let mixed_rgba = capture_rust_scene(project, &base);
        if let (Some(reference), Ok(driver)) = (
            std::env::var_os("LWE_TEXT_EXTENDED_CPP_RGBA").map(PathBuf::from),
            std::env::var("LWE_IMAGE_COMPARISON_DRIVER"),
        ) {
            for (name, filename, rgba) in [
                (
                    "parented",
                    format!("{driver}-parented-cpp.rgba"),
                    &parented_rgba,
                ),
                ("mixed", format!("{driver}-mixed-cpp.rgba"), &mixed_rgba),
            ] {
                let expected = fs::read(reference.join(filename)).unwrap();
                assert!(*rgba == expected, "{name} Text RGBA8 differs from C++");
            }
        }
        let pixel = |rgba: &[u8], x: usize, y: usize| -> [u8; 4] {
            rgba[(y * 160 + x) * 4..][..4].try_into().unwrap()
        };
        assert_eq!(pixel(&parented_rgba, 98, 27), [255; 4]);
        let [r, g, b, a] = pixel(&mixed_rgba, 73, 45);
        assert_eq!([r, b, a], [138, 67, 255]);
        assert!((167..=168).contains(&g));
        assert_eq!(pixel(&mixed_rgba, 100, 57), [224, 80, 32, 255]);

        scene["objects"][1]["alpha"] = json!({
            "value": 0.25,
            "animation": {
                "c0": [{"frame":0,"value":0.25},{"frame":30,"value":0.75}],
                "options":{"fps":30,"length":30,"mode":"single"}
            }
        });
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();
        let reference = std::env::var_os("LWE_TEXT_ALPHA_CPP_RGBA").map(PathBuf::from);
        let driver = std::env::var("LWE_IMAGE_COMPARISON_DRIVER").ok();
        with_rust_scene(project, &base, |backend, id| {
            let start = read_rust_scene(backend, id);
            let middle = read_rust_scene_at(backend, id, Duration::from_millis(500));
            let end = read_rust_scene_at(backend, id, Duration::from_millis(1500));
            assert!(
                middle == mixed_rgba,
                "animated Text alpha at 500 ms must be 0.5"
            );
            assert!(pixel(&start, 73, 45)[1] < pixel(&middle, 73, 45)[1]);
            assert!(pixel(&middle, 73, 45)[1] < pixel(&end, 73, 45)[1]);
            if let (Some(reference), Some(driver)) = (&reference, &driver) {
                for (alpha, rgba) in [
                    ("quarter", &start),
                    ("half", &middle),
                    ("three-quarter", &end),
                ] {
                    let expected =
                        fs::read(reference.join(format!("{driver}-{alpha}-cpp.rgba"))).unwrap();
                    assert!(*rgba == expected, "Text alpha {alpha} differs from C++");
                }
            }
            assert!(
                start == read_rust_scene(backend, id),
                "rewind restores Text alpha"
            );
        });
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn puppet_uses_the_skinned_mesh_only_after_image_effects() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/puppet-effects")
            .canonicalize()
            .unwrap();
        let fixture = fixture_support::TempDir::new();
        let project = &fixture.0;
        fs::copy(assets.join("project.json"), project.join("project.json")).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();

        let reference = std::env::var_os("LWE_PUPPET_CPP_RGBA").map(PathBuf::from);
        let driver = std::env::var("LWE_IMAGE_COMPARISON_DRIVER").ok();
        for name in ["fixture", "no-effect"] {
            fs::write(project.join("scene.json"), scene.to_string()).unwrap();
            with_rust_scene(project, &assets, |backend, id| {
                for time in [0, 250, 500] {
                    let rgba = read_rust_scene_at(backend, id, Duration::from_millis(time));
                    if let (Some(reference), Some(driver)) = (&reference, &driver) {
                        let expected = fs::read(
                            reference.join(format!("{name}-{driver}-{time}-product.rgba")),
                        )
                        .unwrap();
                        assert!(rgba == expected, "{name} Puppet RGBA8 differs at {time} ms");
                    }
                    let offset = (48 * 160 + 104) * 4;
                    let color = if name == "fixture" {
                        [32, 184, 144, 255]
                    } else {
                        [224, 80, 32, 255]
                    };
                    assert_eq!(rgba[offset..offset + 4], color, "{name} at {time} ms");
                }
            });
            for object in scene["objects"].as_array_mut().unwrap() {
                object["effects"][0]["visible"] = Value::Bool(false);
            }
        }

        fixture.dir("models");
        let mut mdl = fs::read(assets.join("models/card.mdl")).unwrap();
        let mode = b"slide\0loop\0";
        let clip = mdl
            .windows(mode.len())
            .position(|bytes| bytes == mode)
            .unwrap();
        mdl[clip + 6..clip + 10].copy_from_slice(b"once");
        let options = clip + mode.len();
        mdl[options..options + 4].copy_from_slice(&2.0_f32.to_le_bytes());
        let first_x = options + 24;
        let last_x = first_x + 36;
        for (offset, x) in [(first_x, 0.0_f32), (last_x, 32.0_f32)] {
            assert_eq!(&mdl[offset..offset + 4], &40.0_f32.to_le_bytes());
            mdl[offset..offset + 4].copy_from_slice(&x.to_le_bytes());
        }
        fs::write(project.join("models/card.mdl"), mdl).unwrap();
        scene["objects"].as_array_mut().unwrap().truncate(1);
        scene["objects"][0]["effects"][0]["visible"] = Value::Bool(true);
        scene["objects"][0]["animationlayers"] =
            json!([{"id":1, "animation":7, "blend":1, "visible":true}]);
        for authored_layers in [true, false] {
            if !authored_layers {
                scene["objects"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("animationlayers");
            }
            fs::write(project.join("scene.json"), scene.to_string()).unwrap();
            with_rust_scene(project, &assets, |backend, id| {
                let start = read_rust_scene(backend, id);
                let end = read_rust_scene_at(backend, id, Duration::from_millis(1500));
                assert!(start != end, "the evaluated Puppet vertices must move");
                if let (Some(reference), Some(driver)) = (&reference, &driver) {
                    for (time, rgba) in [(0, &start), (1500, &end)] {
                        let expected = fs::read(
                            reference.join(format!("animated-{driver}-{time}-product.rgba")),
                        )
                        .unwrap();
                        assert!(
                            *rgba == expected,
                            "moving Puppet RGBA8 differs at {time} ms"
                        );
                    }
                }
                assert!(
                    start == read_rust_scene(backend, id),
                    "rewind restores the initial pose"
                );
            });
        }
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn image_shader_reads_authored_style_and_animated_alpha() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let fixture = fixture_support::TempDir::new();
        fixture.dir("materials");
        fixture.dir("shaders");
        let project = &fixture.0;
        fs::copy(assets.join("project.json"), project.join("project.json")).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        let image = &mut scene["objects"][0];
        image["color"] = json!("0.5 1 0.75");
        image["brightness"] = json!(0.8);
        image["alpha"] = json!({
            "value":0.25,
            "animation":{
                "c0":[{"frame":0,"value":0.25},{"frame":30,"value":0.75}],
                "options":{"fps":30,"length":30,"mode":"single"}
            }
        });
        fs::write(project.join("scene.json"), scene.to_string()).unwrap();
        fs::write(
            project.join("materials/rectangle.json"),
            r#"{"passes":[{"blending":"translucent","shader":"rectangle","textures":["rectangle"]}]}"#,
        ).unwrap();
        fs::write(
            project.join("shaders/rectangle.frag"),
            "uniform sampler2D g_Texture0;
uniform float g_Alpha;
uniform float g_UserAlpha;
uniform float g_Brightness;
uniform vec3 g_Color;
uniform vec4 g_Color4;
varying vec2 v_TexCoord;
void main() {
    vec4 source = texSample2D(g_Texture0, v_TexCoord);
    gl_FragColor = vec4(source.rgb * (g_Color + g_Color4.rgb) * 0.5 * g_Brightness,
        source.a * (g_Alpha + g_UserAlpha) * 0.5);
}",
        )
        .unwrap();

        let reference = std::env::var_os("LWE_IMAGE_STYLE_CPP_RGBA").map(PathBuf::from);
        let driver = std::env::var("LWE_IMAGE_COMPARISON_DRIVER").ok();
        with_rust_scene(project, &assets, |backend, id| {
            let start = read_rust_scene(backend, id);
            let middle = read_rust_scene_at(backend, id, Duration::from_millis(500));
            let end = read_rust_scene_at(backend, id, Duration::from_millis(1500));
            let offset = (48 * 160 + 80) * 4;
            assert!(start[offset] < middle[offset] && middle[offset] < end[offset]);
            if let (Some(reference), Some(driver)) = (&reference, &driver) {
                for (alpha, rgba) in [
                    ("quarter", &start),
                    ("half", &middle),
                    ("three-quarter", &end),
                ] {
                    let expected =
                        fs::read(reference.join(format!("{driver}-{alpha}-cpp.rgba"))).unwrap();
                    assert!(*rgba == expected, "Image style {alpha} differs from C++");
                }
            }
            assert!(
                start == read_rust_scene(backend, id),
                "rewind restores Image alpha"
            );
        });
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn image_alignment_uses_authored_or_texture_dimensions() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let fixture = fixture_support::TempDir::new();
        let project = &fixture.0;
        fs::copy(assets.join("project.json"), project.join("project.json")).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        let reference = std::env::var_os("LWE_IMAGE_GEOMETRY_CPP_RGBA").map(PathBuf::from);
        let driver = std::env::var("LWE_IMAGE_COMPARISON_DRIVER").ok();
        for (anchor, origin, angles, omit_size, [x, y]) in [
            ("topleft", "40 24 0", Some("0 0 0.2"), false, [75, 80]),
            ("bottomright", "120 70 0", None, true, [115, 24]),
        ] {
            let image = scene["objects"][0].as_object_mut().unwrap();
            image.insert("alignment".into(), json!(anchor));
            image.insert("origin".into(), json!(origin));
            image.insert("scale".into(), json!("1.25 0.75 1"));
            if let Some(angles) = angles {
                image.insert("angles".into(), json!(angles));
            } else {
                image.remove("angles");
            }
            if omit_size {
                image.remove("size");
            }
            fs::write(project.join("scene.json"), scene.to_string()).unwrap();
            let rgba = capture_rust_scene(project, &assets);
            if let (Some(reference), Some(driver)) = (&reference, &driver) {
                let expected =
                    fs::read(reference.join(format!("{driver}-{anchor}-cpp.rgba"))).unwrap();
                assert!(rgba == expected, "{anchor} Image RGBA8 differs from C++");
            }
            let offset = (y * 160 + x) * 4;
            assert_eq!(&rgba[offset..offset + 4], [224, 80, 32, 255]);
            assert_eq!(&rgba[(10 * 160 + 10) * 4..][..4], [51, 102, 204, 255]);
        }
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn rust_image_effect_writes_the_scene_framebuffer() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let project = fixture_support::TempDir::new();
        project.dir("effects");
        project.dir("materials");
        fs::copy(assets.join("project.json"), project.0.join("project.json")).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        scene["objects"][0]["effects"] = json!([{"id": 1, "file": "effects/output.json"}]);
        fs::write(
            project.0.join("materials/output.json"),
            r#"{"passes":[{"shader":"rectangle"}]}"#,
        )
        .unwrap();

        for target in ["_rt_FullFrameBuffer", "_rt_MipMappedFrameBuffer"] {
            fs::write(
                project.0.join("effects/output.json"),
                json!({
                    "passes": [{"material": "materials/output.json", "target": target}]
                })
                .to_string(),
            )
            .unwrap();
            fs::write(project.0.join("scene.json"), scene.to_string()).unwrap();
            let rust = capture_rust_scene(&project.0, &assets);
            assert_eq!(rust[..4], [224, 80, 32, 255], "{target}");

            let mut native_scene = scene.clone();
            native_scene["objects"][0]["brightness"] = json!({
                "value": 1, "script": "export function update(value) { return value; }"
            });
            fs::write(project.0.join("scene.json"), native_scene.to_string()).unwrap();
            let native = with_scene_backend(&project.0, &assets, false, read_rust_scene);
            assert!(
                rust == native,
                "Rust and C++ RGBA8 frames differ for {target}"
            );
        }
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn rust_images_apply_instance_texture_insertions_per_object() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let project = fixture_support::TempDir::new();
        project.dir("materials");
        fs::copy(assets.join("project.json"), project.0.join("project.json")).unwrap();
        fs::copy(
            assets
                .parent()
                .unwrap()
                .join("puppet-effects/materials/stripes.tex"),
            project.0.join("materials/stripes.tex"),
        )
        .unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        scene["objects"][0]["origin"] = json!("40 48 0");
        scene["objects"][0]["size"] = json!("32 32");
        scene["objects"][0]["instance"] = json!({"textures":["stripes"]});
        scene["objects"].as_array_mut().unwrap().push(json!({
            "id": 2, "image": "models/rectangle.json", "origin": "110 48 0", "size": "32 32",
            "instance": {"usertextures": ["stripes"]}
        }));
        fs::write(project.0.join("scene.json"), scene.to_string()).unwrap();
        let rust = capture_rust_scene(&project.0, &assets);
        for (x, expected) in [(49, [224, 80, 32, 255]), (119, [32, 184, 144, 255])] {
            let offset = (48 * 160 + x) * 4;
            assert_eq!(rust[offset..offset + 4], expected);
        }

        scene["objects"][0]["brightness"] = json!({
            "value": 1, "script": "export function update(value) { return value; }"
        });
        fs::write(project.0.join("scene.json"), scene.to_string()).unwrap();
        let native = with_scene_backend(&project.0, &assets, false, read_rust_scene);
        assert!(
            rust == native,
            "Rust and C++ RGBA8 frames differ for instance textures"
        );
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn rust_image_combo_metadata_matches_current_scene_behavior() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let project = fixture_support::TempDir::new();
        project.dir("materials");
        project.dir("shaders");
        fs::copy(assets.join("project.json"), project.0.join("project.json")).unwrap();
        let vertex = fs::read_to_string(assets.join("shaders/rectangle.vert")).unwrap();
        fs::write(
            project.0.join("shaders/rectangle.vert"),
            format!(
                r#"// [COMBO] {{"combo":"GATE","default":2}}
{vertex}"#
            ),
        )
        .unwrap();
        fs::write(
            project.0.join("shaders/rectangle.frag"),
            r#"// [COMBO] {"combo":"SWIZZLE","default":1,"requires":["DISABLED"]}
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() {
    vec4 pixel = texSample2D(g_Texture0, v_TexCoord);
#if SWIZZLE && GATE == 2
    pixel = pixel.bgra;
#endif
    gl_FragColor = pixel;
}
"#,
        )
        .unwrap();
        let scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        let mut material: Value =
            serde_json::from_slice(&fs::read(assets.join("materials/rectangle.json")).unwrap())
                .unwrap();
        for (combos, expected) in [
            (json!({}), [32, 80, 224, 255]),
            (json!({"SWIZZLE":0}), [224, 80, 32, 255]),
        ] {
            material["passes"][0]["combos"] = combos;
            fs::write(
                project.0.join("materials/rectangle.json"),
                material.to_string(),
            )
            .unwrap();
            fs::write(project.0.join("scene.json"), scene.to_string()).unwrap();
            let rust = capture_rust_scene(&project.0, &assets);
            let offset = (48 * 160 + 80) * 4;
            assert_eq!(rust[offset..offset + 4], expected);

            let mut native = scene.clone();
            native["objects"][0]["brightness"] = json!({
                "value": 1, "script": "export function update(value) { return value; }"
            });
            fs::write(project.0.join("scene.json"), native.to_string()).unwrap();
            let native = with_scene_backend(&project.0, &assets, false, read_rust_scene);
            assert!(
                rust == native,
                "Rust and C++ RGBA8 frames differ for shader combos"
            );
        }
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn rust_text_draws_embedded_font_with_parent_transform() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/parented-text")
            .canonicalize()
            .unwrap();
        let project = fixture_support::TempDir::new();
        fs::copy(assets.join("project.json"), project.0.join("project.json")).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        fs::write(project.0.join("scene.json"), scene.to_string()).unwrap();
        let rgba = capture_rust_scene(&project.0, &assets);
        assert!(
            rgba.chunks_exact(4)
                .any(|pixel| pixel == [255, 255, 255, 255])
        );
        scene["objects"][1]["alpha"] = json!({
            "value": 1, "script": "export function update(value) { return value; }"
        });
        fs::write(project.0.join("scene.json"), scene.to_string()).unwrap();
        let native = with_scene_backend(&project.0, &assets, false, read_rust_scene);
        assert!(rgba == native, "Rust and C++ text frames differ");

        let image_assets = assets.parent().unwrap().join("authored-size");
        for (directory, files) in [
            ("models", &["rectangle.json"][..]),
            ("materials", &["rectangle.json", "rectangle.tex"][..]),
            ("shaders", &["rectangle.vert", "rectangle.frag"][..]),
        ] {
            project.dir(directory);
            for file in files {
                let relative = PathBuf::from(directory).join(file);
                fs::copy(image_assets.join(&relative), project.0.join(relative)).unwrap();
            }
        }
        scene["objects"][0]["image"] = json!("models/rectangle.json");
        for size in ["32 32", "48 48"] {
            scene["objects"][0]["size"] = json!(size);
            scene["objects"][1]["alpha"] = json!(0.5);
            scene["objects"][1]["color"] = json!("#33cc66");
            fs::write(project.0.join("scene.json"), scene.to_string()).unwrap();
            let rgba = capture_rust_scene(&project.0, &assets);
            assert!(
                rgba.chunks_exact(4)
                    .any(|pixel| pixel[1] > 116 && pixel[0] > 100 && pixel[0] < 170)
            );
            scene["objects"][1]["alpha"] = json!({
                "value": 0.5, "script": "export function update(value) { return value; }"
            });
            fs::write(project.0.join("scene.json"), scene.to_string()).unwrap();
            let native = with_scene_backend(&project.0, &assets, false, read_rust_scene);
            let differences: Vec<_> = rgba
                .chunks_exact(4)
                .zip(native.chunks_exact(4))
                .enumerate()
                .filter(|(_, (rust, cpp))| rust != cpp)
                .collect();
            assert!(
                differences.is_empty(),
                "{size}: {} different pixels, first: {:?}",
                differences.len(),
                differences.first()
            );
        }
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn rust_particle_spawns_on_the_first_positive_step_and_expires() {
        use std::fs;

        let fixture =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/abi/fixtures/particle");
        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        let project = fixture_support::TempDir::new();
        project.dir("materials");
        project.dir("shaders");
        for file in [
            "project.json",
            "scene.json",
            "materials/particle.json",
            "shaders/particle.vert",
            "shaders/particle.frag",
        ] {
            fs::copy(fixture.join(file), project.0.join(file)).unwrap();
        }
        let scene_path = project.0.join("scene.json");
        let mut scene: serde_json::Value =
            serde_json::from_slice(&fs::read(&scene_path).unwrap()).unwrap();
        scene["objects"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": 2, "image": "models/rectangle.json", "origin": "32 48 0", "size": "16 16"
            }));
        fs::write(&scene_path, scene.to_string()).unwrap();
        let capture_sequence = |backend: &mut SceneBackend<'_>, id| {
            let offset = (48 * 160 + 80) * 4;
            let mut frames = Vec::new();
            for (ms, expected) in [
                (0, [51, 102, 204, 255]),
                (16, [255, 255, 255, 255]),
                // A long gap contributes at most 100 ms toward lifetime.
                (1000, [255, 255, 255, 255]),
            ] {
                let rgba = read_rust_scene_at(backend, id, Duration::from_millis(ms));
                assert_eq!(rgba[offset..offset + 4], expected, "at {ms} ms");
                let image_offset = (48 * 160 + 32) * 4;
                assert_eq!(rgba[image_offset..image_offset + 4], [224, 80, 32, 255]);
                frames.push(rgba);
            }
            for ms in (1100..=2000).step_by(100) {
                read_rust_scene_at(backend, id, Duration::from_millis(ms));
            }
            let rgba = read_rust_scene_at(backend, id, Duration::from_millis(2100));
            assert_eq!(rgba[offset..offset + 4], [51, 102, 204, 255]);
            frames.push(rgba);
            frames
        };
        let rust = with_rust_scene(&project.0, &assets, capture_sequence);
        scene["objects"][0]["origin"] = serde_json::json!({
            "value": "80 48 0", "script": "export function update(value) { return value; }"
        });
        fs::write(scene_path, scene.to_string()).unwrap();
        let native = with_scene_backend(&project.0, &assets, false, capture_sequence);
        assert!(rust == native, "Rust and C++ particle frames differ");
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn rust_puppet_deforms_the_composited_effect() {
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/puppet-effects")
            .canonicalize()
            .unwrap();
        let project = fixture_support::TempDir::new();
        fs::copy(assets.join("project.json"), project.0.join("project.json")).unwrap();
        let scene_path = project.0.join("scene.json");
        fs::copy(assets.join("scene.json"), &scene_path).unwrap();
        let capture = |backend: &mut SceneBackend<'_>, id| {
            let first = read_rust_scene_at(backend, id, Duration::ZERO);
            let offset = (48 * 160 + 104) * 4;
            assert_eq!(first[offset..offset + 4], [32, 184, 144, 255]);
            let frame = backend
                .capture_frame(
                    id,
                    Duration::from_millis(500),
                    Duration::from_millis(500),
                    true,
                )
                .unwrap()
                .unwrap();
            (first, normalize_scene_image(frame))
        };
        let rust = with_rust_scene(&project.0, &assets, capture);
        let mut scene: serde_json::Value =
            serde_json::from_slice(&fs::read(&scene_path).unwrap()).unwrap();
        scene["objects"][0]["brightness"] = serde_json::json!({
            "value": 1, "script": "export function update(value) { return value; }"
        });
        fs::write(scene_path, scene.to_string()).unwrap();
        let native = with_scene_backend(&project.0, &assets, false, capture);
        assert!(rust == native, "Rust and C++ Puppet effect frames differ");
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn rust_puppet_plays_the_first_clip_without_authored_layers() {
        use serde_json::{Value, json};
        use std::fs;

        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/puppet-effects")
            .canonicalize()
            .unwrap();
        let project = fixture_support::TempDir::new();
        fs::copy(assets.join("project.json"), project.0.join("project.json")).unwrap();
        project.dir("models");
        let mut mdl = fs::read(assets.join("models/card.mdl")).unwrap();
        // The first clip has two identical keys. Move the second key back to the origin.
        let key = [40.0_f32, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0].map(f32::to_le_bytes);
        let key = key.as_flattened();
        let pair = [key, key].concat();
        let second = mdl
            .windows(pair.len())
            .position(|bytes| bytes == pair)
            .unwrap()
            + key.len();
        mdl[second..second + size_of::<f32>()].copy_from_slice(&0.0_f32.to_le_bytes());
        fs::write(project.0.join("models/card.mdl"), mdl).unwrap();

        let scene_path = project.0.join("scene.json");
        let mut scene: Value =
            serde_json::from_slice(&fs::read(assets.join("scene.json")).unwrap()).unwrap();
        let objects = scene["objects"].as_array_mut().unwrap();
        objects.truncate(1);
        objects[0]
            .as_object_mut()
            .unwrap()
            .remove("animationlayers");
        fs::write(&scene_path, scene.to_string()).unwrap();
        let capture = |backend: &mut SceneBackend<'_>, id| {
            let first = read_rust_scene_at(backend, id, Duration::ZERO);
            let midpoint = read_rust_scene_at(backend, id, Duration::from_millis(250));
            (first, midpoint)
        };
        let rust = with_rust_scene(&project.0, &assets, capture);
        scene["objects"][0]["brightness"] = json!({
            "value": 1, "script": "export function update(value) { return value; }"
        });
        fs::write(scene_path, scene.to_string()).unwrap();
        let native = with_scene_backend(&project.0, &assets, false, capture);
        assert!(
            native.0 != native.1,
            "the native Puppet must move between keys"
        );
        assert!(
            rust == native,
            "Rust and C++ Puppet default clip frames differ"
        );
    }

    fn capture_rust_scene(project: &std::path::Path, assets: &std::path::Path) -> Vec<u8> {
        with_rust_scene(project, assets, read_rust_scene)
    }

    fn with_rust_scene<T>(
        project: &std::path::Path,
        assets: &std::path::Path,
        run: impl FnOnce(&mut SceneBackend<'_>, NativeId) -> T,
    ) -> T {
        with_scene_backend(project, assets, true, run)
    }

    fn with_scene_backend<T>(
        project: &std::path::Path,
        assets: &std::path::Path,
        rust: bool,
        run: impl FnOnce(&mut SceneBackend<'_>, NativeId) -> T,
    ) -> T {
        let path = FilePath::new(project.to_str().unwrap()).unwrap();
        let mut wallpaper = Wallpaper::new(WallpaperSource::Path { path: path.clone() });
        wallpaper.assets_override = Some(FilePath::new(assets.to_str().unwrap()).unwrap());
        wallpaper.playback.layer = Layer::Background;
        wallpaper.playback.pause_on_fullscreen = false;
        wallpaper.playback.automute = false;
        wallpaper.playback.mouse_enabled = false;
        wallpaper.playback.audio_enabled = false;
        wallpaper.playback.audio_processing = false;
        wallpaper.presentation.scaling = Scaling::Stretch;
        let cpu = Budget::default();
        let gpu = Budget::default();
        let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
        let host = SharedSceneHost::connect(60, gpu.clone(), Default::default()).unwrap();
        let mut backend = SceneBackend::connect_offscreen(
            &service,
            cpu.clone(),
            gpu.clone(),
            host,
            Dimensions {
                width: 160.try_into().unwrap(),
                height: 96.try_into().unwrap(),
            },
        )
        .unwrap();
        let lease = wallpaperengine_runtime::session::SessionLease::allocate().unwrap();
        let id = lease.id();
        backend.command(BackendCommand::Prepare {
            session: id,
            generation: RequestGeneration(1),
            wallpaper: Box::new(wallpaper),
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        'ready: loop {
            backend.tick();
            while let Some(event) = backend.poll() {
                match event {
                    BackendEvent::Ready { session } if session == id => break 'ready,
                    BackendEvent::Failed { .. } => panic!("{:?}", backend.take_diagnostics()),
                    _ => {}
                }
            }
            assert!(
                Instant::now() < deadline,
                "{:?}",
                backend.take_diagnostics()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        let result = run(&mut backend, id);
        assert_eq!(
            service.stats().conversions == 0,
            rust,
            "unexpected Scene preparation path"
        );
        drop(backend);
        assert_eq!(cpu.used(), 0);
        assert_eq!(gpu.used(), 0);
        result
    }

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn fullscreen_release_recreates_the_same_assignment_and_honors_stop() {
        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .canonicalize()
            .unwrap();
        with_rust_scene(&assets, &assets, |backend, id| {
            let original = read_rust_scene(backend, id);
            {
                let slot = backend.slots.get_mut(&id).unwrap();
                slot.wallpaper.playback.fullscreen_release_resources = true;
                slot.displayed = true;
            }
            // The offscreen harness preserves this injected detector state.
            backend.fullscreen_paused = true;
            let deadline = Instant::now() + Duration::from_secs(10);
            while !matches!(backend.slots[&id].phase, Phase::Suspended) {
                backend.tick();
                assert!(Instant::now() < deadline);
                while let Some(event) = backend.poll() {
                    assert!(!matches!(
                        event,
                        BackendEvent::Released { .. } | BackendEvent::Failed { .. }
                    ));
                }
            }
            assert!(backend.activity_wait().is_some());
            // A resumed Video gets a fresh first-frame timeout even when the
            // original assignment was created more than thirty seconds ago.
            backend.slots.get_mut(&id).unwrap().started = Instant::now() - Duration::from_secs(120);
            let resumed_at = Instant::now();
            backend.fullscreen_paused = false;
            backend.tick();
            assert!(backend.slots[&id].started >= resumed_at);
            assert!(backend.slots[&id].last >= resumed_at);
            while !matches!(backend.slots[&id].phase, Phase::Live { .. }) {
                backend.tick();
                assert!(Instant::now() < deadline);
            }
            assert_eq!(read_rust_scene(backend, id), original);
            backend.fullscreen_paused = true;
            while !matches!(backend.slots[&id].phase, Phase::Suspended) {
                backend.tick();
                assert!(Instant::now() < deadline);
            }
            backend.command(BackendCommand::Stop { session: id });
            backend.fullscreen_paused = false;
            backend.tick();
            assert!(!backend.slots.contains_key(&id));
        });
    }

    fn read_rust_scene(backend: &mut SceneBackend<'_>, id: NativeId) -> Vec<u8> {
        read_rust_scene_at(backend, id, Duration::ZERO)
    }

    fn read_rust_scene_at(backend: &mut SceneBackend<'_>, id: NativeId, time: Duration) -> Vec<u8> {
        let frame = backend
            .capture_frame(id, time, Duration::ZERO, true)
            .unwrap()
            .unwrap();
        normalize_scene_image(frame)
    }

    fn normalize_scene_image(mut frame: scene::CapturePixels) -> Vec<u8> {
        assert_eq!(
            (frame.width, frame.height, frame.rgba.len()),
            (160, 96, 160 * 96 * 4)
        );
        let mut rgba = std::mem::take(&mut frame.rgba);
        if !frame.top_left {
            for y in 0..48 {
                let (top, bottom) = rgba.split_at_mut((95 - y) * 640);
                top[y * 640..(y + 1) * 640].swap_with_slice(&mut bottom[..640]);
            }
        }
        rgba
    }

    #[test]
    fn window_ack_cannot_complete_a_new_endpoint_with_an_old_submitted_frame() {
        let lease = wallpaperengine_runtime::session::SessionLease::allocate().unwrap();
        let endpoint = Mix {
            opacity: 1.,
            gain: 1.,
        };
        let old = WindowContentFrame {
            session: lease.id(),
            mix: Mix {
                opacity: 0.5,
                gain: 0.5,
            },
            final_requested: false,
        };
        assert!(!old.confirms_endpoint(true, endpoint));
        let early_full = WindowContentFrame {
            session: lease.id(),
            mix: endpoint,
            final_requested: false,
        };
        assert!(!early_full.confirms_endpoint(true, endpoint));
        let final_frame = WindowContentFrame {
            session: lease.id(),
            mix: endpoint,
            final_requested: true,
        };
        assert!(final_frame.confirms_endpoint(true, endpoint));
        assert!(!final_frame.confirms_endpoint(false, endpoint));
        assert!(!final_frame.confirms_endpoint(
            true,
            Mix {
                opacity: 1.,
                gain: 0.
            }
        ));
    }

    #[test]
    fn span_canvas_crops_rotated_negative_origin_and_scaled_outputs() {
        let left = OutputId::new("left").unwrap();
        let right = OutputId::new("right").unwrap();
        let vertical = OutputId::new("vertical").unwrap();
        let geometry = BTreeMap::from([
            (
                left.clone(),
                OutputGeometry {
                    position: (-100, 0),
                    size: BufferSize::new((100, 100), 1).unwrap(),
                },
            ),
            (
                right.clone(),
                OutputGeometry {
                    position: (0, 0),
                    size: BufferSize::new((100, 100), 2).unwrap(),
                },
            ),
            (
                vertical.clone(),
                OutputGeometry {
                    position: (100, -100),
                    size: BufferSize::new((200, 200), 1).unwrap(),
                },
            ),
        ]);
        let layout = OutputLayout::new(&geometry, SpanScale::Highest).unwrap();
        assert_eq!(layout.canvas.pixels, (800, 400));
        assert_eq!(layout.crops[&left], [0., 0., 0.25, 0.5]);
        assert_eq!(layout.crops[&right], [0.25, 0., 0.25, 0.5]);
        assert_eq!(layout.crops[&vertical], [0.5, 0., 0.5, 1.]);

        let low = OutputLayout::new(&geometry, SpanScale::Lowest).unwrap();
        assert_eq!(low.canvas.pixels, (400, 200));
        assert_eq!(low.canvas.logical, layout.canvas.logical);
        assert_eq!(low.crops, layout.crops);
        assert_eq!(
            low.pointer(&right, geometry[&right], (50., 50.)),
            layout.pointer(&right, geometry[&right], (50., 50.))
        );
    }
    #[test]
    fn pointer_coordinates_follow_span_crops_and_logical_rotated_extents() {
        let left = OutputId::new("left").unwrap();
        let portrait = OutputId::new("portrait").unwrap();
        let geometry = BTreeMap::from([
            (
                left.clone(),
                OutputGeometry {
                    position: (-200, 50),
                    size: BufferSize::new((200, 100), 2).unwrap(),
                },
            ),
            (
                portrait.clone(),
                OutputGeometry {
                    position: (0, -50),
                    size: BufferSize::new((100, 200), 1).unwrap(),
                },
            ),
        ]);
        let layout = OutputLayout::new(&geometry, SpanScale::default()).unwrap();
        let (x, y) = layout
            .pointer(&left, geometry[&left], (100.0, 50.0))
            .unwrap();
        assert!((x - 1.0 / 3.0).abs() < 0.00001);
        assert!((y - 0.75).abs() < 0.00001);
        let (x, y) = layout
            .pointer(&portrait, geometry[&portrait], (50.0, 100.0))
            .unwrap();
        assert!((x - 5.0 / 6.0).abs() < 0.00001);
        assert!((y - 0.5).abs() < 0.00001);
        assert_eq!(
            CanvasPointer {
                position: (0.25, 0.75),
                buttons: 7
            }
            .scene(false, true),
            None
        );
        assert_eq!(
            CanvasPointer {
                position: (0.25, 0.75),
                buttons: 7
            }
            .scene(true, true),
            Some((0.25, 0.75, 3))
        );
    }
    #[test]
    fn product_accepts_pointer_enabled_playback_and_explicit_disable() {
        let mut wallpaper = Wallpaper::new(WallpaperSource::Path {
            path: FilePath::new("/project").unwrap(),
        });
        wallpaper.assets_override = Some(FilePath::new("/assets").unwrap());
        wallpaper.playback.pause_on_fullscreen = false;
        wallpaper.playback.automute = false;
        wallpaper.presentation.scaling = Scaling::Stretch;
        assert!(wallpaper.playback.mouse_enabled);
        assert!(SceneCatalog::product().supports(&wallpaper));
        wallpaper.playback.mouse_enabled = false;
        assert!(SceneCatalog::product().supports(&wallpaper));
    }

    #[test]
    fn scene_pointer_queue_keeps_click_positions_during_a_motion_burst() {
        let mut pending = VecDeque::new();
        let pressed = Some((0.25, 0.5, 1));
        let released = Some((0.75, 0.5, 0));
        queue_scene_pointer(&mut pending, pressed);
        for index in 1..=1024 {
            queue_scene_pointer(&mut pending, Some((index as f32 / 2048.0, 0.5, 1)));
        }
        queue_scene_pointer(&mut pending, released);
        queue_scene_pointer(&mut pending, None);
        assert_eq!(pending, [pressed, Some((0.5, 0.5, 1)), released, None]);
    }

    #[test]
    fn scene_does_not_receive_a_pointer_from_outside_its_output() {
        assert_eq!(CanvasPointer::default().scene(true, false), None);
        let last_pointer = CanvasPointer {
            position: (0.25, 0.75),
            buttons: 1,
        };
        assert_eq!(last_pointer.scene(true, false), None);
    }
}
