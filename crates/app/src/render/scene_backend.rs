//! Single-output Scene/Web backend sharing transition, presentation and cleanup.
pub(crate) mod av_trace;
use super::project::{LoadedKind, ProjectCleanup, ProjectPreparer, ProjectReceipt, ProjectTicket};
use super::scene_clock::WallClockSnapshot;
use super::scene_evaluation::PreparedEvaluation;
use super::web_session::WebSession;
use super::{
    compositor,
    scene::{self, SceneCancellation, SceneFrame, SceneHost, SceneShaders, SceneValidation},
};
use crate::daemon::{Backend, BackendCommand, BackendEvent};
use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};
use std::{collections::BTreeMap, io::Read, path::PathBuf};
use wallpaperengine_media::{
    audio_runtime::AudioClient,
    web::{Extent, PlaybackReceipt, RequestIdentity, SessionConfig, SharedBudget, StopProgress},
};
use wallpaperengine_platform::Result;
use wallpaperengine_platform::{
    gpu_cache::ProgramRequest,
    wayland::{Event, OutputKey},
};
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::session::{Mix, SessionId as NativeId};
use wallpaperengine_scene::{
    Budget, CleanupReceipt, Continuation, Generation, Preparation, PreparedScene, Request, Ticket,
};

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
    Project(ProjectTicket),
    ProjectCleanup(ProjectReceipt),
    Web(WebSession),
    WebCleanup {
        receipt: PlaybackReceipt,
        gpu_released: bool,
    },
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
    evaluation: Option<PreparedEvaluation>,
    stopping: bool,
    failed: bool,
    mix: Mix,
    av_last_web_gain: Option<(u32, u8, bool)>,
    present: bool,
    started: Instant,
    last: Instant,
    time: f32,
    paused: bool,
    cpu_receipt: Option<CleanupReceipt>,
    displayed: bool,
}
/// One fixed Wayland output. Construct inside the owning render thread after
/// Preparation; all stored continuations borrow that service, avoiding self-reference.
/// Native attach, SDL, swap and teardown may stall: this adapter does not claim
/// the Backend trait's nonblocking performance contract is fully satisfied yet.
pub struct SceneBackend<'a> {
    audio_client: Option<AudioClient>,
    projects: ProjectPreparer,
    web_budget: SharedBudget,
    failed_frame: bool,
    service: &'a Preparation,
    host: SceneHost,
    key: Option<OutputKey>,
    output: OutputId,
    smoke: Option<(u32, u32)>,
    catalog: SceneCatalog,
    cpu: Budget,
    gpu: Budget,
    compositor: Option<ProgramRequest>,
    compositing: bool,
    slots: BTreeMap<NativeId, Slot<'a>>,
    events: VecDeque<BackendEvent>,
    monitor: SceneMonitor,
    want_reopen: bool,
    reconnect_configuring: bool,
    transport_failed: bool,
    lost_group_released: bool,
    retry_open: bool,
    last_present: Option<Instant>,
    av_trace: Option<av_trace::AvTrace>,
    presentation_trace: Option<super::presentation_trace::PresentationTrace>,
    wall_clock: Box<dyn Fn() -> Result<WallClockSnapshot> + 'a>,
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
        let mut host = SceneHost::connect(catalog.fps)?;
        let presentation_trace = super::presentation_trace::PresentationTrace::from_environment()?;
        host.set_av_trace(av_trace::optional("scene"));
        host.set_program_gpu_budget(gpu.clone())?;
        let key = match smoke {
            Some(size) => host.open_smoke(output.as_str(), size)?,
            None => host.open_output(output.as_str())?,
        };
        let monitor = SceneMonitor(Rc::new(RefCell::new(Observation::default())));
        Ok((
            Self {
                audio_client: None,
                projects: ProjectPreparer::new(cpu.clone()),
                web_budget: SharedBudget::with_cpu_budget(
                    cpu.clone(),
                    256 * 1024 * 1024,
                    std::num::NonZeroUsize::new(16).unwrap(),
                ),
                failed_frame: false,
                service,
                host,
                key: Some(key),
                output,
                smoke,
                catalog,
                cpu,
                gpu,
                compositor: None,
                compositing: false,
                slots: BTreeMap::new(),
                events: VecDeque::new(),
                monitor: monitor.clone(),
                want_reopen: false,
                reconnect_configuring: false,
                transport_failed: false,
                lost_group_released: true,
                retry_open: false,
                last_present: None,
                av_trace: av_trace::optional("render"),
                presentation_trace,
                wall_clock: Box::new(WallClockSnapshot::system),
            },
            monitor,
        ))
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
        self.host.configure_program_cache(limits)
    }
    /// Observe this backend's own live surface without touching another output.
    pub fn has_surface(&self) -> bool {
        self.key
            .is_some_and(|key| self.host.snapshot(key).is_some())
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
        self.diagnostic(error);
        if !slot.failed {
            self.events.push_back(BackendEvent::Failed { session: id });
        }
        self.failed_frame = true;
        slot.failed = true;
        slot.stopping = true;
        slot.present = false;
    }
    fn reject_prepare(&mut self, id: NativeId) {
        self.events.push_back(BackendEvent::Failed { session: id });
        if self.catalog.dynamic && self.slots.is_empty() {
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
        if self.key.is_none()
            && self.slots.is_empty()
            && !self.transport_failed
            && (self.catalog.dynamic || self.retry_open)
        {
            // Drain retirement notifications from our previous generation before
            // opening another surface; its AllOutputsLost must not retire the new one.
            if let Err(error) = self.host.poll_events() {
                self.diagnostic(error);
                self.owner_lost();
                return;
            }
            if self
                .host
                .output_names()
                .iter()
                .filter(|name| name.as_str() == self.output.as_str())
                .count()
                != 1
            {
                self.reject_prepare(id);
                return;
            }
            let opened = match self.smoke {
                Some(size) => self.host.open_smoke(self.output.as_str(), size),
                None => self.host.open_output(self.output.as_str()),
            };
            match opened {
                Ok(key) => {
                    self.key = Some(key);
                    self.retry_open = false;
                }
                Err(error) => {
                    // The named output exists, but opening/flushing its surface
                    // failed. Ownership of a partial surface cannot be acknowledged.
                    self.diagnostic(error);
                    self.owner_lost();
                    return;
                }
            }
        }
        if self.slots.len() >= 2 || !self.supports_wallpaper(&wallpaper) || self.key.is_none() {
            self.reject_prepare(id);
            return;
        }
        let WallpaperSource::Path { path } = &wallpaper.source else {
            unreachable!()
        };
        let generation = Generation::new(generation.0.max(1));
        let assets = self.catalog.assets(&wallpaper).expect("supported assets");
        let submitted = self.projects.submit(
            PathBuf::from(path.as_str()),
            PathBuf::from(assets),
            generation.current(),
        );
        match submitted {
            Ok(ticket) => {
                let now = Instant::now();
                self.slots.insert(
                    id,
                    Slot {
                        generation,
                        wallpaper,
                        phase: Phase::Project(ticket),
                        evaluation: None,
                        stopping: false,
                        failed: false,
                        mix: Mix {
                            opacity: 0.,
                            gain: 0.,
                        },
                        av_last_web_gain: None,
                        present: false,
                        started: now,
                        last: now,
                        time: 0.,
                        paused: false,
                        cpu_receipt: None,
                        displayed: false,
                    },
                );
            }
            Err(error) => {
                self.diagnostic(error);
                self.reject_prepare(id);
            }
        }
    }
    fn progress(&mut self, id: NativeId, slot: &mut Slot<'a>, wall: WallClockSnapshot) -> bool {
        let phase = std::mem::replace(&mut slot.phase, Phase::Cleanup(None));
        slot.phase = match phase {
            Phase::Project(mut ticket) => {
                if slot.stopping {
                    Phase::ProjectCleanup(ticket.cancel())
                } else {
                    match ticket.poll() {
                        None => Phase::Project(ticket),
                        Some(Err(error)) => {
                            self.failed(id, slot, error);
                            Phase::ProjectCleanup(ticket.cancel())
                        }
                        Some(Ok(project)) => {
                            match project.kind {
                                LoadedKind::Scene(mut evaluation) => {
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
                                            properties: &[],
                                            generation: &slot.generation,
                                        },
                                        evaluation.take_mesh_plan(),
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
                                LoadedKind::Web { entry, host } => {
                                    let result = (|| -> Result<WebSession> {
                                        let output = self
                                            .host
                                            .snapshot(self.key.ok_or("Web output absent")?)
                                            .ok_or("Web output absent")?;
                                        let size = output.size.ok_or("Web output unconfigured")?;
                                        let extent = Extent::new(
                                            size.pixels.0 as u32,
                                            size.pixels.1 as u32,
                                        )?;
                                        let mut config =
                                            SessionConfig::new(host, project.root, extent);
                                        // Reserve the current physical output extent even for a
                                        // smaller owned smoke surface. No deprecated modes or
                                        // speculative global maximum are charged.
                                        for mode in output.info.modes.iter().filter(|m| m.current) {
                                            if let Ok(mode) = Extent::new(
                                                mode.dimensions.0 as u32,
                                                mode.dimensions.1 as u32,
                                            ) {
                                                config.slot_capacity =
                                                    config.slot_capacity.max(mode.byte_len());
                                            }
                                        }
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
                                        WebSession::start(
                                            config,
                                            RequestIdentity::new(slot.generation.current())?,
                                            self.web_budget.clone(),
                                            audio,
                                        )
                                    })();
                                    match result {
                                        Ok(web) => Phase::Web(web),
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
            Phase::Web(web) if slot.stopping => Phase::WebCleanup {
                receipt: web.stop(),
                gpu_released: false,
            },
            Phase::Web(mut web) => {
                let was_ready = web.ready();
                let result = (|| -> Result<()> {
                    let key = self.key.ok_or("Web output absent")?;
                    let size = self
                        .host
                        .snapshot(key)
                        .and_then(|o| o.size)
                        .ok_or("Web output unconfigured")?;
                    let volume = slot.wallpaper.playback.volume.get();
                    let gain_result = web.update_gain(volume, slot.mix.gain);
                    if let Some(trace) = &mut self.av_trace {
                        let observation = (slot.mix.gain.to_bits(), volume, web.gain_accepted());
                        if slot.av_last_web_gain != Some(observation) || gain_result.is_err() {
                            slot.av_last_web_gain = Some(observation);
                            trace.record("web_mailbox", || serde_json::json!({
                                "session": format_args!("{id:?}").to_string(),
                                "generation": slot.generation.current(),
                                "gain": slot.mix.gain, "volume": volume,
                                "accepted": web.gain_accepted(),
                                "error": gain_result.as_ref().err().map(ToString::to_string),
                            }));
                        }
                    }
                    gain_result?;
                    web.update(
                        &mut self.host,
                        key,
                        id,
                        Extent::new(size.pixels.0 as u32, size.pixels.1 as u32)?,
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
                if !gpu_released {
                    if let Some(key) = self.key {
                        match self.host.stop_session(key, id) {
                            Ok(()) => gpu_released = true,
                            Err(error) => {
                                self.diagnostic(error);
                                self.owner_lost();
                            }
                        }
                    } else {
                        gpu_released = self.lost_group_released;
                    }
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
                    Some(Ok(ready)) => match SceneShaders::submit(ready, &mut self.host) {
                        Ok(shaders) => Phase::Shaders(shaders),
                        Err(error) => {
                            self.failed(id, slot, error.error);
                            Phase::GpuCleanup(error.cleanup)
                        }
                    },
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
                    match shaders.poll(&mut self.host) {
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
                        let options = legacy_scene::Options {
                            generation: slot.generation.current(),
                            audio_enabled: slot.wallpaper.playback.audio_enabled,
                            volume: slot.wallpaper.playback.volume.get() as u32,
                            initial_daytime: wall.daytime(),
                            unix_time_ms: wall.unix_time_ms(),
                            ..Default::default()
                        };
                        let audio = self
                            .audio_client
                            .as_ref()
                            .filter(|_| options.audio_enabled)
                            .map(|client| super::scene_audio::Bridge::new(client.clone()));
                        match self.host.attach_session(
                            self.key.unwrap(),
                            id,
                            attachment,
                            &options,
                            &self.gpu,
                            scene::SceneSessionResources {
                                audio: audio.as_ref(),
                                evaluation: slot.evaluation.take().expect("prepared Scene"),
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
                if let Some(key) = self.key {
                    if let Err(error) = self.host.stop_session(key, id) {
                        if error.is::<wallpaperengine_platform::wayland::ContextLost>() {
                            self.owner_lost();
                        }
                        self.diagnostic(error);
                        slot.phase = Phase::Live { awaiting_audio };
                        return false;
                    }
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
    fn retire_surface(&mut self) -> Result<()> {
        self.last_present = None;
        if let Some(key) = self.key.take() {
            self.reconnect_configuring = false;
            self.host.close(key);
            if let Some(request) = self.compositor.take() {
                request.cancel();
            }
            self.lost_group_released = false;
            self.host.release_retired()?;
            self.lost_group_released = self.host.generation().is_none();
            if !self.lost_group_released {
                return Err("retired Scene group remains owned".into());
            }
            self.compositing = false;
        }
        Ok(())
    }
    fn lose_output(&mut self) {
        if self.key.is_some() {
            self.events.push_back(BackendEvent::OutputsLost);
            for slot in self.slots.values_mut() {
                slot.stopping = true;
            }
            if let Err(error) = self.retire_surface() {
                self.diagnostic(error);
                self.owner_lost();
            }
            self.output_diagnostic(OutputChange::Lost);
        }
    }
    fn initialization_failed(&mut self, error: impl std::fmt::Display) {
        self.diagnostic(error);
        // This is an admitted request failure, not an external disconnect. CPU
        // work is still drained below; no Released is emitted before group cleanup.
        let ids = self.slots.keys().copied().collect::<Vec<_>>();
        for id in ids {
            let mut slot = self.slots.remove(&id).unwrap();
            self.failed(id, &mut slot, "Scene output initialization failed");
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
        let events = if self.transport_failed {
            vec![]
        } else {
            match self.host.poll_events() {
                Ok(events) => events,
                Err(error) => {
                    self.diagnostic(error);
                    self.want_reopen = false;
                    self.lose_output();
                    self.owner_lost();
                    vec![]
                }
            }
        };
        if events.iter().any(|e| {
            matches!(e, Event::AllOutputsLost { .. })
                || matches!(e, Event::OutputRetired(key) if Some(*key) == self.key)
        }) && self.key.is_some()
        {
            self.want_reopen = true;
            self.lose_output();
        }
        // A quarantined group is not a successful release. Leave retirement
        // receipts unresolved and let the ordered OwnerLost end this daemon boot.
        if self.transport_failed {
            return Ok(());
        }
        self.want_reopen |= reopen;
        if self.want_reopen
            && !self.transport_failed
            && self.key.is_none()
            && self.slots.is_empty()
            && self
                .host
                .output_names()
                .iter()
                .any(|name| name == self.output.as_str())
        {
            self.key = Some(match self.smoke {
                Some(size) => self.host.open_smoke(self.output.as_str(), size)?,
                None => self.host.open_output(self.output.as_str())?,
            });
            self.reconnect_configuring = true;
            self.want_reopen = false;
        }
        if let (Some(key), Some(size)) = (self.key, resize) {
            self.host.resize_smoke(key, size)?;
        }
        if let Some(key) = self
            .key
            .filter(|key| self.host.snapshot(*key).and_then(|o| o.size).is_some())
        {
            if self.reconnect_configuring && self.slots.is_empty() {
                // A configured size is only published after the new surface's
                // configure acknowledgment. Old slots were drained before open.
                self.reconnect_configuring = false;
                self.events.push_back(BackendEvent::OutputsReconnected);
                self.output_diagnostic(OutputChange::Reconnected);
            }
            if !self.compositing && self.compositor.is_none() {
                self.host.install_empty(key)?;
                self.compositor = Some(
                    self.host
                        .request_compositor(compositor::artifact(&self.cpu)?)?,
                );
            }
            self.host.poll_program_cache()?;
            if let Some(result) = self.compositor.as_ref().and_then(ProgramRequest::poll) {
                self.host.install_compositor(
                    key,
                    result.map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?,
                    &self.gpu,
                )?;
                self.compositor.take();
                self.compositing = true;
            }
        }
        let mut released = Vec::new();
        {
            let ids: Vec<_> = self.slots.keys().copied().collect();
            for id in ids {
                let mut slot = self.slots.remove(&id).unwrap();
                if !self.compositing && self.key.is_some() && !slot.stopping {
                    self.slots.insert(id, slot);
                    continue;
                }
                if !self.progress(id, &mut slot, wall) {
                    self.slots.insert(id, slot);
                } else {
                    released.push(id);
                }
                if self.transport_failed {
                    return Ok(());
                }
            }
        }
        if self.slots.is_empty() && self.catalog.dynamic && !self.reconnect_configuring {
            if let Err(error) = self.retire_surface() {
                self.diagnostic(error);
                self.owner_lost();
                return Ok(());
            }
        }
        for session in released {
            self.events.push_back(BackendEvent::Released { session });
        }
        if let Some(key) = self.key.filter(|_| self.compositing) {
            let now = Instant::now();
            let frames: Vec<_> = self
                .slots
                .iter_mut()
                .filter(|(_, s)| {
                    (matches!(s.phase, Phase::Live { .. })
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
                        mix: slot.mix,
                        preserve_resize: slot.displayed,
                        wall,
                    }
                })
                .collect();
            let read_pixels = self.monitor.0.borrow().read_pixels;
            let report = self
                .host
                .render_sessions(key, &frames, &self.gpu, read_pixels)?;
            let frame_failed = !report.failed.is_empty();
            for id in report.failed {
                if let Some(mut slot) = self.slots.remove(&id) {
                    self.failed(id, &mut slot, "Scene frame failed");
                    self.slots.insert(id, slot);
                }
            }
            // An unbuffered product surface must remain invisible while the
            // first request is preparing or Ready at gain/opacity zero.
            let visible =
                !self.catalog.dynamic || frames.iter().any(|frame| frame.mix.opacity > 0.);
            let fps = self
                .slots
                .values()
                .filter(|slot| !slot.stopping && slot.mix.opacity > 0.)
                .map(|slot| slot.wallpaper.playback.fps.get())
                .max()
                .unwrap_or(self.catalog.fps);
            let submitted_at = Instant::now();
            let pacing_ready = !self.catalog.product_rates
                || fps == self.catalog.fps
                || self.last_present.is_none_or(|last| {
                    submitted_at.duration_since(last) >= Duration::from_secs_f64(1. / fps as f64)
                });
            let can_present = visible && !frame_failed && !self.failed_frame && pacing_ready;
            let presented = if can_present {
                if let Some(trace) = &self.presentation_trace {
                    let before = super::presentation_trace::clock_ns(libc::CLOCK_MONOTONIC);
                    let submission = self.host.present_with_feedback(key)?;
                    let after = super::presentation_trace::clock_ns(libc::CLOCK_MONOTONIC);
                    if let Some(submission) = submission {
                        trace.submitted(submission, before, after);
                        if let Some(trace) = &mut self.av_trace {
                            trace.record("submitted_mix", || serde_json::json!({
                                "output": submission.output.generation(),
                                "sequence": submission.sequence,
                                "sessions": av_trace::frame_mixes(&frames),
                            }));
                        }
                    }
                    submission.is_some()
                } else {
                    let presented = self.host.present(key)?;
                    if presented && let Some(trace) = &mut self.av_trace {
                        trace.record("swap_mix", || av_trace::frame_mixes(&frames));
                    }
                    presented
                }
            } else {
                false
            };
            if presented {
                self.last_present = Some(submitted_at);
            }
            let gains_accepted = self.slots.values().all(|slot| {
                slot.stopping || !matches!(&slot.phase, Phase::Web(web) if !web.gain_accepted())
            });
            if presented && gains_accepted {
                for (id, slot) in &mut self.slots {
                    if slot.present
                        && !slot.stopping
                        && report.current_size.contains(id)
                        && !matches!(&slot.phase, Phase::Web(web) if !web.current_frame())
                    {
                        slot.present = false;
                        slot.displayed = true;
                        self.events
                            .push_back(BackendEvent::Presented { session: *id });
                    }
                }
            }
            let mut observation = self.monitor.0.borrow_mut();
            if observation.frames.len() == 256 {
                observation.frames.pop_front();
            }
            observation.frames.push_back(FrameSample {
                at: now,
                pixel: report.pixel,
                mixes: frames.iter().map(|f| (f.session, f.mix)).collect(),
                presented,
            });
        }
        let mut observation = self.monitor.0.borrow_mut();
        observation.live = self.slots.len();
        observation.max_live = observation.max_live.max(observation.live);
        Ok(())
    }
}
impl Backend for SceneBackend<'_> {
    fn restart_required(&self) -> bool {
        self.transport_failed
    }
    fn supports(&self, operation: &Operation) -> bool {
        match operation {
            Operation::Select {
                target: SelectionTarget::Independent { outputs },
                wallpaper,
            } => outputs.as_slice() == [self.output.clone()] && self.supports_wallpaper(wallpaper),
            Operation::Stop {
                targets: Targets::Outputs { outputs },
            }
            | Operation::Resume {
                targets: Targets::Outputs { outputs },
            }
            | Operation::Retry {
                targets: Targets::Outputs { outputs },
            } => outputs.as_slice() == [self.output.clone()],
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
                    slot.stopping = true;
                    slot.present = false;
                }
            }
            BackendCommand::Mix { session, mix } => {
                if let Some(slot) = self.slots.get_mut(&session) {
                    slot.mix = mix;
                    if let Some(trace) = &mut self.av_trace {
                        trace.record("render_mix", || serde_json::json!({
                            "session": format_args!("{session:?}").to_string(),
                            "generation": slot.generation.current(),
                            "opacity": mix.opacity, "gain": mix.gain,
                        }));
                    }
                }
            }
            BackendCommand::Pause { session, paused } => {
                if let Some(slot) = self.slots.get_mut(&session) {
                    slot.paused = paused;
                }
            }
            BackendCommand::Present { session } => {
                if let Some(slot) = self.slots.get_mut(&session) {
                    slot.present = true;
                }
            }
        }
    }
    fn tick(&mut self) {
        if let Err(error) = self.tick_inner() {
            if error.is::<wallpaperengine_platform::wayland::ContextLost>() {
                self.diagnostic(error);
                self.lose_output();
                self.owner_lost();
            } else if !self.compositing {
                self.initialization_failed(error);
            } else {
                self.diagnostic(error);
                self.lose_output();
            }
        }
        if let Some(trace) = &self.presentation_trace {
            trace.feedback(self.host.take_presentation_feedback());
        }
    }
    fn poll(&mut self) -> Option<BackendEvent> {
        self.events.pop_front()
    }
}
impl SceneCatalog {
    const PRODUCT_RATES: [u32; 2] = [30, 60];

    /// Desktop selects an FPS per wallpaper. A mixed transition may use the
    /// faster rate while both wallpapers are visible on the same output.
    pub fn product() -> Self {
        Self {
            projects: BTreeMap::new(),
            fps: Self::PRODUCT_RATES[1],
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
            if !matches!(metadata["type"].as_str(), Some("scene" | "web")) {
                return Err(
                    "catalog accepts only Scene/Web projects; Video is not supported".into(),
                );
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
            && wallpaper.properties.is_empty()
            && wallpaper.raw_properties.is_empty()
            && wallpaper
                .assets_override
                .as_ref()
                .is_none_or(|a| a.as_str() == assets)
            && (if self.product_rates {
                Self::PRODUCT_RATES.contains(&p.fps.get())
            } else {
                p.fps.get() == self.fps
            })
            && p.hwdec == HardwareDecoder::Auto
            && p.layer == Layer::Background
            && !p.pause_on_fullscreen
            && !p.fullscreen_pause_only_active
            && p.fullscreen_pause_ignore_app_ids.is_empty()
            && !p.automute
            && !p.audio_processing
            && !p.mouse_enabled
            && p.parallax_enabled
            && p.particles_enabled
            && !p.dump_structure
            && p.render_debug.is_empty()
            && wallpaper.presentation.scaling == Scaling::Stretch
            && wallpaper.presentation.clamp == Clamp::Clamp
    }
}

impl Drop for SceneBackend<'_> {
    fn drop(&mut self) {
        // The render loop has ended. Keep the owning closure alive while Web
        // workers release native children/audio, just as Preparation teardown
        // retains its CPU workers. Main continues pumping AudioRuntime.
        let mut receipts = Vec::new();
        for (id, slot) in std::mem::take(&mut self.slots) {
            match slot.phase {
                Phase::Web(web) => receipts.push((id, web.stop())),
                Phase::WebCleanup { receipt, .. } => receipts.push((id, receipt)),
                _ => {}
            }
        }
        let mut unverified = false;
        for (id, receipt) in receipts {
            loop {
                match receipt.poll() {
                    StopProgress::Pending => {
                        std::thread::sleep(std::time::Duration::from_millis(2))
                    }
                    StopProgress::Completed => {
                        if let Some(trace) = &mut self.av_trace {
                            trace.record("web_quiesced_on_drop", || av_trace::web_receipt(id, &receipt));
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
