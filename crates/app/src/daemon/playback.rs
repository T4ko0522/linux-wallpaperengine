//! Product desktop playback activation. Settings metadata precedes any render owner.
use super::execution::{SettingsRead, store_code};
use super::playback_capture::{self, Capture, CaptureEvent, CaptureJob};
use super::playback_preview::{self, ActivePreview, PreviewEvent, PreviewJob, Previews};
use super::playback_window::{ActiveWindow, WindowEvent, WindowJob};
use super::threaded_backend::{
    RenderWake, RenderWorker, ShutdownReceipt, ShutdownState, ThreadedBackend,
};
use super::{Backend, BackendCommand, BackendEvent, Clock, Execution, SettingsExecution};
use crate::render::scene_backend::{
    ActivityWait, SceneBackend, SceneCatalog, SharedSceneHost, SurfaceHandoff,
    av_trace::{self, AvTrace},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use wallpaperengine_media::audio_runtime::AudioClient;
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::{
    CompletionToken, Dispatch, Ledger, Phase, StateHub,
    settings::{self, SettingsStore},
};
use wallpaperengine_scene::{Budget, Preparation};

#[path = "playback_watchdog.rs"]
mod watchdog;
use watchdog::RenderProgress;

type Capabilities = Box<dyn Fn(&Operation) -> bool>;

const MAX_GROUPS: usize = 16;
const MAX_GROUP_OUTPUTS: usize = 16;
const MAX_WINDOWS: usize = 8;
const RENDER_PROGRESS_TIMEOUT: Duration = Duration::from_secs(30);
const RENDER_PROBE_INTERVAL: Duration = Duration::from_secs(5);

pub(super) fn standalone_options(wallpaper: &mut Wallpaper) {
    let playback = &mut wallpaper.playback;
    playback.layer = Layer::Background;
    playback.pause_on_fullscreen = false;
    playback.fullscreen_pause_only_active = false;
    playback.fullscreen_pause_ignore_app_ids.clear();
    playback.automute = false;
    playback.mouse_enabled = false;
}

fn outputs(operation: &Operation) -> Option<&[OutputId]> {
    match operation {
        Operation::Select { target, .. } => Some(target.outputs()),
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
        } => Some(outputs),
        _ => None,
    }
}

fn supported_wallpaper(wallpaper: &Wallpaper) -> bool {
    if let WallpaperSource::Playlist { catalog_path, .. } = &wallpaper.source {
        if !Path::new(catalog_path.as_str()).is_absolute() || wallpaper.validate().is_err() {
            return false;
        }
        let mut concrete = wallpaper.clone();
        concrete.source = WallpaperSource::Path {
            path: FilePath::new("/playlist-item").unwrap(),
        };
        SceneCatalog::product().supports(&concrete)
    } else {
        SceneCatalog::product().supports(wallpaper)
    }
}

pub fn supported(operation: &Operation) -> bool {
    match operation {
        Operation::OpenPreview {
            wallpaper,
            size,
            muted,
        } => {
            let mut wallpaper = wallpaper.clone();
            standalone_options(&mut wallpaper);
            wallpaper.playback.audio_enabled &= !muted;
            playback_preview::valid_size(*size) && SceneCatalog::product().supports(&wallpaper)
        }
        Operation::ResizePreview { size, .. } => playback_preview::valid_size(*size),
        Operation::ClosePreview { .. } | Operation::PreviewFrame { .. } => true,
        Operation::Window {
            wallpaper,
            geometry,
        } => {
            let mut wallpaper = wallpaper.clone();
            standalone_options(&mut wallpaper);
            u16::try_from(geometry.size.width.get()).is_ok()
                && u16::try_from(geometry.size.height.get()).is_ok()
                && geometry.position.is_none_or(|position| {
                    i16::try_from(position.x).is_ok() && i16::try_from(position.y).is_ok()
                })
                && supported_wallpaper(&wallpaper)
        }
        Operation::Screenshot {
            wallpaper,
            output_path,
            size,
            ..
        } => {
            let mut wallpaper = wallpaper.clone();
            playback_capture::options(&mut wallpaper);
            (u64::from(size.width.get()) * u64::from(size.height.get())) <= 8192 * 4096
                && size.width.get() <= 8192
                && size.height.get() <= 8192
                && playback_capture::valid_path(output_path)
                && SceneCatalog::product().supports(&wallpaper)
        }
        Operation::Select { target, wallpaper } => {
            let size = target.outputs().len();
            (match target {
                SelectionTarget::Independent { .. } => size == 1,
                SelectionTarget::Span { .. } => (2..=MAX_GROUP_OUTPUTS).contains(&size),
            }) && supported_wallpaper(wallpaper)
        }
        Operation::Stop { .. }
        | Operation::Resume { .. }
        | Operation::Retry { .. }
        | Operation::SetProperty { .. }
        | Operation::SetProperties { .. } => outputs(operation)
            .is_some_and(|outputs| (1..=MAX_GROUP_OUTPUTS).contains(&outputs.len())),
        Operation::Cancel { .. } | Operation::RetrySave { .. } => true,
        _ => false,
    }
}

fn supports_with_audio(operation: &Operation, has_audio: bool) -> bool {
    supported(operation)
        && (has_audio
            || !matches!(operation, Operation::Select { wallpaper, .. } | Operation::Window { wallpaper, .. }
                if wallpaper.playback.audio_enabled)
                && !matches!(operation, Operation::OpenPreview { wallpaper, muted: false, .. } if wallpaper.playback.audio_enabled))
}

fn group_target(snapshot: &settings::Snapshot, output: &OutputId) -> SelectionTarget {
    let outputs = match snapshot
        .assignments
        .get(output)
        .map(|assignment| &assignment.ownership)
    {
        Some(ownership @ settings::Ownership::Span { .. }) => snapshot
            .assignments
            .iter()
            .filter(|(_, assignment)| &assignment.ownership == ownership)
            .map(|(output, _)| output.clone())
            .collect(),
        _ => vec![output.clone()],
    };
    target_for_outputs(outputs)
}

fn target_for_outputs(outputs: Vec<OutputId>) -> SelectionTarget {
    if outputs.len() == 1 {
        SelectionTarget::Independent { outputs }
    } else {
        SelectionTarget::Span { outputs }
    }
}

struct Group {
    execution: SettingsExecution<Owner>,
    state: StateHub,
    /// Outputs claimed by this group's current assignment. A reassignment
    /// candidate owns none until the renderer presents its fade endpoint.
    claimed: Vec<OutputId>,
    reassignment: Option<Reassignment>,
}

struct Reassignment {
    request: RequestKey,
    locked_outputs: BTreeSet<OutputId>,
    handoff: Arc<SurfaceHandoff>,
    stopped: bool,
}

struct ReassignmentStop {
    key: RequestKey,
    requested: BTreeSet<OutputId>,
    locked: BTreeSet<OutputId>,
    token: Option<CompletionToken>,
    retry: Option<ReassignmentStopSave>,
    stage: StopStage,
}

#[derive(Clone)]
struct ReassignmentStopSave {
    key: RequestKey,
    accepted: Arc<settings::AcceptedChange>,
}

type StopReservation = Result<settings::AcceptedChange, ErrorCode>;
type StopSave = Result<settings::Snapshot, settings::PersistFailure>;

enum StopStage {
    Waiting,
    Reserving(std::thread::JoinHandle<StopReservation>),
    Releasing(Box<StopReservation>),
    Saving(ReassignmentStopSave, std::thread::JoinHandle<StopSave>),
}

fn reassignment_stop_error(code: ErrorCode, effect: FailureEffect) -> TerminalOutcome {
    TerminalOutcome::Failed {
        error: ProtocolError {
            code,
            message: "could not complete stop during output reassignment".into(),
        },
        effect,
    }
}

fn xdg_directory(variable: &str, fallback: &str) -> io::Result<PathBuf> {
    let base = std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|home| home.join(fallback))
        })
        .ok_or_else(|| io::Error::other(format!("HOME or absolute {variable} is required")))?;
    Ok(base.join("linux-wallpaperengine"))
}

pub fn settings_directory() -> io::Result<PathBuf> {
    let directory = xdg_directory("XDG_STATE_HOME", ".local/state")?;
    std::fs::create_dir_all(directory.parent().unwrap())?;
    Ok(directory)
}
pub fn config_path() -> io::Result<PathBuf> {
    Ok(xdg_directory("XDG_CONFIG_HOME", ".config")?.join("config.json"))
}
pub fn settings_store() -> io::Result<SettingsStore> {
    let default = config_path()?;
    let active = match super::Endpoint::from_environment() {
        Ok(endpoint) => super::endpoint::active_config(&endpoint)?,
        Err(_) => None,
    };
    SettingsStore::open_at(
        settings_directory()?,
        active.as_deref().unwrap_or(&default),
        default.parent().unwrap(),
    )
    .map_err(io::Error::other)
}

pub struct Playback {
    audio: Option<AudioClient>,
    store: SettingsStore,
    snapshot: settings::Snapshot,
    groups: Vec<Group>,
    retired: Vec<Group>,
    reassignment_stops: VecDeque<ReassignmentStop>,
    reassignment_stop_saves: VecDeque<ReassignmentStopSave>,
    renderer: Option<RenderOwner>,
    screenshot_timer_start: Option<Instant>,
    capture_key: Option<RequestKey>,
    capture: Option<CaptureWork>,
    windows: Vec<(RequestKey, Option<WindowWork>)>,
    previews: Previews,
    restore_errors: BTreeMap<OutputId, ProtocolError>,
    failed: Vec<(Dispatch, String)>,
    cancel_dispatches: Vec<(Dispatch, RequestKey)>,
    failed_keys: Vec<(RequestKey, String)>,
    restore: bool,
    next_restore: Instant,
    metadata: Option<Metadata>,
    next_read: Instant,
    metadata_error: Option<ProtocolError>,
    publication_error: Option<ProtocolError>,
    published: Option<PublishedPlayback>,
}

struct PublishedPlayback {
    state: Arc<Snapshot>,
    groups: Vec<Arc<Snapshot>>,
    local_sessions: Vec<(SessionId, SessionPurpose, Lifecycle)>,
}

struct CaptureWork {
    token: CompletionToken,
    path: FilePath,
    release: Arc<AtomicBool>,
    replies: mpsc::Receiver<CaptureEvent>,
    stage: CaptureStage,
}

struct WindowWork {
    token: Option<CompletionToken>,
    session: Option<SessionId>,
    stop: Arc<AtomicBool>,
    replies: mpsc::Receiver<WindowEvent>,
    presented: Option<mpsc::Sender<()>>,
    settings: Option<std::thread::JoinHandle<io::Result<()>>>,
}

enum CaptureStage {
    Rendering,
    Saving(std::thread::JoinHandle<wallpaperengine_platform::Result<()>>),
    Releasing(wallpaperengine_platform::Result<()>),
}

impl Playback {
    /// Called only after the socket lock, before the control loop.
    pub fn open(directory: impl AsRef<Path>, restore: bool) -> io::Result<Self> {
        let store = SettingsStore::open(directory.as_ref()).map_err(io::Error::other)?;
        Self::from_store(store, restore)
    }
    pub fn from_store(store: SettingsStore, restore: bool) -> io::Result<Self> {
        let metadata = Metadata::new(store.clone())?;
        let snapshot = store.read().map_err(io::Error::other)?;
        let restore = restore || snapshot.general.autostart;
        Ok(Self {
            audio: None,
            store,
            snapshot,
            groups: Vec::new(),
            retired: Vec::new(),
            reassignment_stops: VecDeque::new(),
            reassignment_stop_saves: VecDeque::new(),
            renderer: None,
            screenshot_timer_start: None,
            capture_key: None,
            capture: None,
            windows: Vec::new(),
            previews: Previews::default(),
            restore_errors: BTreeMap::new(),
            failed: vec![],
            cancel_dispatches: vec![],
            failed_keys: vec![],
            restore,
            next_restore: Instant::now(),
            metadata: Some(metadata),
            next_read: Instant::now(),
            metadata_error: None,
            publication_error: None,
            published: None,
        })
    }
    pub fn with_audio_client(mut self, audio: AudioClient) -> Self {
        self.audio = Some(audio);
        self
    }
    pub fn with_screenshot_timer_start(mut self, start: Option<Instant>) -> Self {
        self.screenshot_timer_start = start;
        self
    }
    fn target(&self, operation: &Operation) -> Option<SelectionTarget> {
        if let Operation::Select { target, .. } = operation {
            return Some(target.clone());
        }
        let outputs = outputs(operation)?;
        if let Some(group) = self.groups.iter().find(|group| {
            group.claimed.len() == outputs.len()
                && group.claimed.iter().all(|output| outputs.contains(output))
        }) {
            return Some(target_for_outputs(group.claimed.clone()));
        }
        let first = outputs.first()?;
        let target = group_target(&self.snapshot, first);
        if target.outputs().len() == outputs.len()
            && target
                .outputs()
                .iter()
                .all(|output| outputs.contains(output))
        {
            Some(target)
        } else {
            None
        }
    }

    fn group_key(target: &SelectionTarget) -> Vec<OutputId> {
        let mut outputs = target.outputs().to_vec();
        outputs.sort_unstable();
        outputs
    }

    fn route(&self, operation: &Operation) -> Option<usize> {
        if let Operation::Cancel { target } | Operation::RetrySave { target, .. } = operation {
            return self
                .groups
                .iter()
                .position(|group| group.execution.handles(target));
        }
        let key = Self::group_key(&self.target(operation)?);
        self.groups.iter().position(|group| {
            group.claimed == key
                && (!matches!(operation, Operation::Select { .. })
                    || Self::group_key(&group.execution.backend().target) == key)
        })
    }

    fn activate(&mut self, target: SelectionTarget, restore: bool) -> io::Result<()> {
        let key = Self::group_key(&target);
        if !self.groups.iter().any(|group| group.claimed == key) {
            self.add_group(target, restore, None)?;
        }
        Ok(())
    }

    fn add_group(
        &mut self,
        target: SelectionTarget,
        restore: bool,
        reassignment: Option<Reassignment>,
    ) -> io::Result<usize> {
        let claimed = if reassignment.is_some() {
            Vec::new()
        } else {
            Self::group_key(&target)
        };
        let owner = Owner {
            trace: av_trace::optional("control").map(ControlAvTrace::new),
            audio: self.audio.clone(),
            target: target.clone(),
            renderer: self.renderer.as_ref().map(RenderOwner::registration),
            settings: self.snapshot.general.clone(),
            backend: None,
            retirement: None,
            failed: VecDeque::new(),
            observed: false,
            shutdown_failed: false,
            surface_transfer: if reassignment.is_some() {
                SurfaceTransfer::Pending
            } else {
                SurfaceTransfer::None
            },
            handoff: reassignment.as_ref().map(|pending| pending.handoff.clone()),
        };
        let execution = SettingsExecution::group(
            target,
            self.store.clone(),
            owner,
            self.snapshot.clone(),
            restore,
        )?;
        let state = StateHub::new(
            BootId::new("playback-group").unwrap(),
            wallpaperengine_runtime::Limits::default(),
        );
        let index = self.groups.len();
        self.groups.push(Group {
            execution,
            state,
            claimed,
            reassignment,
        });
        Ok(index)
    }

    fn ensure_renderer(&mut self) -> io::Result<()> {
        if self.renderer.is_none() {
            self.renderer = Some(RenderOwner::start(self.snapshot.general.clone())?);
        }
        Ok(())
    }

    fn restore_saved(&mut self) {
        if !self.restore || Instant::now() < self.next_restore {
            return;
        }
        self.next_restore = Instant::now() + Duration::from_millis(100);
        let targets = self
            .snapshot
            .assignments
            .iter()
            .filter(|(id, _)| {
                self.snapshot.intents.get(*id) != Some(&settings::PlaybackIntent::Stopped)
            })
            .map(|(id, _)| {
                let target = group_target(&self.snapshot, id);
                (Self::group_key(&target), target)
            })
            .collect::<BTreeMap<_, _>>();
        let mut errors = Vec::new();
        let mut deferred = false;
        for target in targets.into_values() {
            let key = Self::group_key(&target);
            if self
                .groups
                .iter()
                .filter_map(|group| group.reassignment.as_ref())
                .any(|pending| {
                    target
                        .outputs()
                        .iter()
                        .any(|output| pending.locked_outputs.contains(output))
                })
            {
                deferred = true;
                continue;
            }
            if self.groups.iter().any(|group| group.claimed == key) {
                continue;
            }
            let wallpaper = &self.snapshot.assignments[&target.outputs()[0]].wallpaper;
            let result =
                if target.outputs().len() > MAX_GROUP_OUTPUTS || self.groups.len() >= MAX_GROUPS {
                    Err(io::Error::other(
                        "saved playback target exceeds live execution capacity",
                    ))
                } else if !supported_wallpaper(wallpaper) {
                    Err(io::Error::other(
                        "saved wallpaper or its assets are unsupported",
                    ))
                } else if wallpaper.playback.audio_enabled && self.audio.is_none() {
                    Err(io::Error::other(
                        "saved wallpaper requires the unavailable audio service",
                    ))
                } else {
                    self.ensure_renderer()
                        .and_then(|()| self.activate(target.clone(), true))
                };
            if let Err(error) = result {
                errors.push((target, format!("could not restore saved playback: {error}")));
            }
        }
        let mut restore_errors = BTreeMap::new();
        for (target, reason) in &errors {
            let error = ProtocolError {
                code: ErrorCode::Io,
                message: super::execution::bounded_failure_reason(reason).into(),
            };
            if target
                .outputs()
                .iter()
                .any(|output| self.restore_errors.get(output) != Some(&error))
            {
                let wallpaper = &self.snapshot.assignments[&target.outputs()[0]].wallpaper;
                super::log_wallpaper_failure(
                    &wallpaper.source,
                    wallpaper.workshop_id.as_ref(),
                    format_args!("outputs={:?} operation=restore", target.outputs()),
                    reason,
                );
            }
            for output in target.outputs() {
                restore_errors.insert(output.clone(), error.clone());
            }
        }
        if restore_errors != self.restore_errors {
            self.published = None;
        }
        self.restore_errors = restore_errors;
        self.restore = deferred || !self.restore_errors.is_empty();
    }

    fn start_window(&mut self, dispatch: Dispatch) {
        let Operation::Window {
            mut wallpaper,
            geometry,
        } = dispatch.operation
        else {
            unreachable!("window dispatch");
        };
        let (reply, replies) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (presented, confirmation) = mpsc::channel();
        let result = self.ensure_renderer().and_then(|()| {
            let registration = self.renderer.as_ref().unwrap().registration();
            let store = self.store.clone();
            let general = self.snapshot.general.clone();
            let audio = self.audio.clone();
            let stop = stop.clone();
            let reply = reply.clone();
            std::thread::Builder::new()
                .name("window-settings".into())
                .spawn(move || {
                    let changes = wallpaper.clone();
                    if let Err(error) = store.resolve_selection(&mut wallpaper, None) {
                        let _ =
                            reply.send(WindowEvent::Released(Err(io::Error::other(error).into())));
                        return Ok(());
                    }
                    if stop.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    standalone_options(&mut wallpaper);
                    let job = WindowJob {
                        wallpaper,
                        geometry,
                        audio,
                        stop,
                        reply: reply.clone(),
                        store: store.clone(),
                    };
                    if registration.windows.try_send((job, general)).is_err() {
                        let _ = reply.send(WindowEvent::Released(Err(
                            "window renderer unavailable".into(),
                        )));
                        return Ok(());
                    }
                    (registration.wake)();
                    drop(registration);
                    drop(reply);
                    // Only the first presented frame, accepted by the ledger, can commit edits.
                    if confirmation.recv().is_ok() {
                        store
                            .save_selection_properties(&changes)
                            .map_err(io::Error::other)?;
                    }
                    Ok(())
                })
        });
        let settings = match result {
            Ok(worker) => Some(worker),
            Err(error) => {
                let _ = reply.send(WindowEvent::Released(Err(error.into())));
                None
            }
        };
        let (_, work) = self
            .windows
            .iter_mut()
            .find(|(key, _)| *key == dispatch.key)
            .expect("admitted window");
        *work = Some(WindowWork {
            settings,
            presented: Some(presented),
            token: Some(dispatch.token),
            session: None,
            stop,
            replies,
        });
    }

    fn tick_windows(
        &mut self,
        ledger: &mut Ledger<Clock>,
        completions: &mut Vec<ValidatedMessage>,
    ) {
        self.windows.retain_mut(|(key, slot)| {
            let Some(work) = slot else {
                return matches!(ledger.result(key), ResultState::Pending {});
            };
            let cancelled = work
                .token
                .as_ref()
                .is_some_and(|token| ledger.phase(token) == Some(Phase::Cancelling));
            if cancelled {
                work.stop.store(true, Ordering::Release);
            }
            if let (Some(session_id), Some(worker)) = (&work.session, &work.settings) {
                if !worker.is_finished() {
                    return true;
                }
                let result = work
                    .settings
                    .take()
                    .unwrap()
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("window settings worker failed")));
                let outcome = match result {
                    Ok(()) => TerminalOutcome::Success {
                        result: SuccessResult::SessionOpened {
                            session_id: session_id.clone(),
                        },
                    },
                    Err(error) => TerminalOutcome::Failed {
                        error: ProtocolError {
                            code: ErrorCode::SaveFailed,
                            message: error.to_string(),
                        },
                        effect: FailureEffect::AppliedNotSaved,
                    },
                };
                completions.extend(ledger.complete(&work.token.take().unwrap(), outcome));
            }
            let result = loop {
                match work.replies.try_recv() {
                    Ok(WindowEvent::Opened(session_id)) => {
                        if let Some(token) = &work.token
                            && ledger.begin_apply(token)
                        {
                            work.session = Some(session_id);
                            let _ = work.presented.take().unwrap().send(());
                            return true;
                        } else {
                            work.stop.store(true, Ordering::Release);
                        }
                    }
                    Ok(WindowEvent::Released(result)) => break result,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        break Err("window renderer stopped".into());
                    }
                    Err(mpsc::TryRecvError::Empty) => return true,
                }
            };
            if let Some(token) = &work.token {
                let outcome = if cancelled {
                    TerminalOutcome::Cancelled {
                        reason: CancellationReason::Requested,
                    }
                } else {
                    TerminalOutcome::Failed {
                        error: ProtocolError {
                            code: ErrorCode::Io,
                            message: result.err().map_or_else(
                                || "Xwayland window closed before its first frame".into(),
                                |error| error.to_string(),
                            ),
                        },
                        effect: FailureEffect::Unchanged,
                    }
                };
                completions.extend(ledger.complete(token, outcome));
            } else if let Err(error) = result {
                eprintln!("Xwayland window session ended: {error}");
            }
            false
        });
    }

    fn start_capture(&mut self, dispatch: Dispatch) {
        let Operation::Screenshot {
            mut wallpaper,
            at_ms,
            output_path,
            size,
        } = dispatch.operation
        else {
            unreachable!("capture dispatch");
        };
        let (reply, replies) = mpsc::channel();
        let release = Arc::new(AtomicBool::new(false));
        let result = self.ensure_renderer().and_then(|()| {
            let renderer = self.renderer.as_ref().unwrap().registration();
            playback_capture::options(&mut wallpaper);
            let delay = Duration::from_millis(at_ms.0);
            let job = CaptureJob {
                wallpaper,
                delay,
                deadline: self.screenshot_timer_start.map(|start| start + delay),
                size,
                release: release.clone(),
                reply: reply.clone(),
            };
            renderer
                .capture
                .try_send((job, self.snapshot.general.clone()))
                .map_err(|_| io::Error::other("screenshot render worker unavailable"))?;
            (renderer.wake)();
            Ok(())
        });
        if let Err(error) = result {
            let _ = reply.send(CaptureEvent::Released(Err(error.into())));
        }
        self.capture = Some(CaptureWork {
            token: dispatch.token,
            path: output_path,
            release,
            replies,
            stage: CaptureStage::Rendering,
        });
    }

    fn tick_capture(
        &mut self,
        ledger: &mut Ledger<Clock>,
        completions: &mut Vec<ValidatedMessage>,
    ) {
        let Some(mut work) = self.capture.take() else {
            if self
                .capture_key
                .as_ref()
                .is_some_and(|key| !matches!(ledger.result(key), ResultState::Pending {}))
            {
                self.capture_key = None;
            }
            return;
        };
        let cancelled = ledger.phase(&work.token) == Some(Phase::Cancelling);
        if cancelled {
            work.release.store(true, Ordering::Relaxed);
        }
        let mut effect = FailureEffect::Unchanged;
        let result = match work.stage {
            CaptureStage::Rendering => match work.replies.try_recv() {
                Ok(CaptureEvent::Frame(pixels)) => {
                    if !cancelled && ledger.begin_apply(&work.token) {
                        let path = work.path.clone();
                        match std::thread::Builder::new()
                            .name("screenshot-save".into())
                            .spawn(move || playback_capture::save(pixels, &path))
                        {
                            Ok(worker) => work.stage = CaptureStage::Saving(worker),
                            Err(error) => {
                                work.release.store(true, Ordering::Relaxed);
                                work.stage = CaptureStage::Releasing(Err(error.into()));
                            }
                        }
                    } else {
                        work.release.store(true, Ordering::Relaxed);
                    }
                    self.capture = Some(work);
                    return;
                }
                Ok(CaptureEvent::Released(result)) => {
                    result.and(Err("screenshot has no frame".into()))
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.capture = Some(work);
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err("screenshot render worker stopped".into())
                }
            },
            CaptureStage::Saving(worker) if worker.is_finished() => {
                let saved = worker
                    .join()
                    .unwrap_or_else(|_| Err("screenshot save worker stopped".into()));
                work.release.store(true, Ordering::Relaxed);
                work.stage = CaptureStage::Releasing(saved);
                self.capture = Some(work);
                return;
            }
            CaptureStage::Saving(_) => {
                self.capture = Some(work);
                return;
            }
            CaptureStage::Releasing(saved) => {
                let released = match work.replies.try_recv() {
                    Ok(CaptureEvent::Released(released)) => released,
                    Ok(CaptureEvent::Frame(_)) => {
                        Err("screenshot renderer sent a second frame".into())
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        work.stage = CaptureStage::Releasing(saved);
                        self.capture = Some(work);
                        return;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Err("screenshot render worker stopped".into())
                    }
                };
                match (saved, released) {
                    (Ok(()), Err(error)) => {
                        effect = FailureEffect::ScreenshotWritten;
                        Err(format!(
                            "screenshot written to {:?}, but renderer cleanup failed: {error}",
                            work.path.as_str()
                        )
                        .into())
                    }
                    (Err(save), Err(cleanup)) => Err(format!(
                        "screenshot save failed: {save}; renderer cleanup failed: {cleanup}"
                    )
                    .into()),
                    (saved, _) => saved,
                }
            }
        };
        let outcome = if cancelled {
            TerminalOutcome::Cancelled {
                reason: CancellationReason::Requested,
            }
        } else {
            match result {
                Ok(()) => TerminalOutcome::Success {
                    result: SuccessResult::ScreenshotSaved { path: work.path },
                },
                Err(error) => TerminalOutcome::Failed {
                    error: ProtocolError {
                        code: ErrorCode::Io,
                        message: error.to_string(),
                    },
                    effect,
                },
            }
        };
        self.capture_key = None;
        completions.extend(ledger.complete(&work.token, outcome));
    }

    fn retire_group(&mut self, index: usize) {
        let mut group = self.groups.remove(index);
        group.execution.begin_retirement();
        self.retired.push(group);
        self.published = None;
    }

    fn reassignment_scope(&self, target: &SelectionTarget) -> BTreeSet<OutputId> {
        let outputs = target.outputs();
        let mut scope: BTreeSet<_> = outputs.iter().cloned().collect();
        for output in outputs {
            scope.extend(
                group_target(&self.snapshot, output)
                    .outputs()
                    .iter()
                    .cloned(),
            );
        }
        for group in &self.groups {
            if group.claimed.iter().any(|output| outputs.contains(output)) {
                scope.extend(group.claimed.iter().cloned());
            }
        }
        scope
    }

    fn overlaps_reassignment<'a>(&self, outputs: impl IntoIterator<Item = &'a OutputId>) -> bool {
        outputs.into_iter().any(|output| {
            self.groups.iter().any(|group| {
                group
                    .reassignment
                    .as_ref()
                    .is_some_and(|reassignment| reassignment.locked_outputs.contains(output))
            }) || self
                .reassignment_stops
                .iter()
                .any(|stop| stop.locked.contains(output))
        })
    }

    fn needs_reassignment_stop(&self, operation: &Operation) -> bool {
        matches!(operation, Operation::Stop { .. })
            && outputs(operation).is_some_and(|outputs| self.overlaps_reassignment(outputs))
    }

    fn update_reassignment_locks(&mut self) {
        let locked: BTreeSet<_> = self
            .groups
            .iter()
            .filter_map(|group| group.reassignment.as_ref())
            .flat_map(|reassignment| reassignment.locked_outputs.iter().cloned())
            .chain(
                self.reassignment_stops
                    .iter()
                    .flat_map(|stop| stop.locked.iter().cloned()),
            )
            .collect();
        for group in &mut self.groups {
            group.execution.set_reassignment_pending(
                group.reassignment.is_some()
                    || group.claimed.iter().any(|output| locked.contains(output)),
            );
        }
    }

    fn queue_reassignment_stop(&mut self, key: RequestKey, requested: &[OutputId]) {
        let requested: BTreeSet<_> = requested.iter().cloned().collect();
        let mut locked = self.stop_scope(&requested);
        for group in &self.groups {
            if let Some(pending) = &group.reassignment
                && !pending.locked_outputs.is_disjoint(&requested)
            {
                locked.extend(pending.locked_outputs.iter().cloned());
            }
        }
        for pending in &self.reassignment_stops {
            if !pending.locked.is_disjoint(&requested) {
                locked.extend(pending.locked.iter().cloned());
            }
        }
        self.reassignment_stops.push_back(ReassignmentStop {
            key,
            requested,
            locked,
            token: None,
            retry: None,
            stage: StopStage::Waiting,
        });
        self.update_reassignment_locks();
    }

    fn reassignment_stop_save(&self, key: &RequestKey) -> Option<&ReassignmentStopSave> {
        self.reassignment_stop_saves
            .iter()
            .find(|save| &save.key == key)
    }

    fn save_reassignment_stop(
        &mut self,
        stop: &mut ReassignmentStop,
        save: ReassignmentStopSave,
    ) -> Option<TerminalOutcome> {
        let store = self.store.clone();
        let accepted = save.accepted.clone();
        match std::thread::Builder::new()
            .name("reassignment-stop-save".into())
            .spawn(move || store.persist_with_receipt(&accepted))
        {
            Ok(worker) => {
                stop.stage = StopStage::Saving(save, worker);
                None
            }
            Err(_) => {
                self.remember_reassignment_stop_save(save);
                Some(reassignment_stop_error(
                    ErrorCode::SaveFailed,
                    FailureEffect::AppliedNotSaved,
                ))
            }
        }
    }

    fn remember_reassignment_stop_save(&mut self, save: ReassignmentStopSave) {
        self.reassignment_stop_saves
            .retain(|old| old.accepted.outputs().is_disjoint(save.accepted.outputs()));
        if self.reassignment_stop_saves.len() == MAX_GROUPS {
            self.reassignment_stop_saves.pop_front();
        }
        self.reassignment_stop_saves.push_back(save);
    }

    fn stop_scope(&self, requested: &BTreeSet<OutputId>) -> BTreeSet<OutputId> {
        let mut scope = requested.clone();
        loop {
            let previous = scope.len();
            for output in scope.clone() {
                scope.extend(
                    group_target(&self.snapshot, &output)
                        .outputs()
                        .iter()
                        .cloned(),
                );
            }
            for group in &self.groups {
                if group.claimed.iter().any(|output| scope.contains(output)) {
                    scope.extend(group.claimed.iter().cloned());
                }
            }
            if scope.len() == previous {
                return scope;
            }
        }
    }

    fn tick_reassignment_stop(
        &mut self,
        ledger: &mut Ledger<Clock>,
        completions: &mut Vec<ValidatedMessage>,
    ) -> Result<(), ErrorCode> {
        let Some(mut stop) = self.reassignment_stops.pop_front() else {
            return Ok(());
        };
        let outcome = self.advance_reassignment_stop(&mut stop, ledger);
        match outcome {
            Ok(Some(outcome)) => {
                if let Some(token) = stop.token {
                    completions.extend(ledger.complete(&token, outcome));
                }
                self.update_reassignment_locks();
            }
            result => {
                self.reassignment_stops.push_front(stop);
                result?;
            }
        }
        Ok(())
    }

    fn advance_reassignment_stop(
        &mut self,
        stop: &mut ReassignmentStop,
        ledger: &mut Ledger<Clock>,
    ) -> Result<Option<TerminalOutcome>, ErrorCode> {
        let Some(token) = &stop.token else {
            return Ok(
                (!matches!(ledger.result(&stop.key), ResultState::Pending {})).then_some(
                    TerminalOutcome::Cancelled {
                        reason: CancellationReason::Requested,
                    },
                ),
            );
        };
        match &stop.stage {
            StopStage::Waiting => {
                if ledger.phase(token) == Some(Phase::Cancelling) {
                    return Ok(Some(TerminalOutcome::Cancelled {
                        reason: CancellationReason::Requested,
                    }));
                }
                if ledger.phase(token) == Some(Phase::Preparing) && !ledger.begin_apply(token) {
                    return Err(ErrorCode::Io);
                }
                if let Some(save) = stop.retry.take() {
                    return Ok(self.save_reassignment_stop(stop, save));
                }
                let mut pending = false;
                for group in &mut self.groups {
                    if let Some(reassignment) = &mut group.reassignment
                        && !reassignment.locked_outputs.is_disjoint(&stop.requested)
                    {
                        if !reassignment.stopped && group.claimed.is_empty() {
                            reassignment.stopped = reassignment.handoff.claim();
                        }
                        // An older reservation must reach the store before Stop. If
                        // the renderer won, wait for its ownership notification.
                        pending |= group.execution.reservation_pending(&reassignment.request)
                            || (!reassignment.stopped && group.claimed.is_empty());
                    }
                }
                if !pending {
                    let scope = self.stop_scope(&stop.requested);
                    let store = self.store.clone();
                    let allowed = stop.locked.clone();
                    let worker = std::thread::Builder::new()
                        .name("reassignment-stop".into())
                        .spawn(move || {
                            let accepted = store
                                .accept_within(
                                    settings::Change::Stop {
                                        outputs: scope.into_iter().collect(),
                                    },
                                    &allowed,
                                )
                                .map_err(|error| store_code(&error))?;
                            if store
                                .is_current(&accepted)
                                .map_err(|error| store_code(&error))?
                            {
                                Ok(accepted)
                            } else {
                                Err(ErrorCode::StaleGeneration)
                            }
                        });
                    stop.stage = match worker {
                        Ok(worker) => StopStage::Reserving(worker),
                        Err(_) => {
                            self.apply_reassignment_stop(stop, None, ledger)?;
                            StopStage::Releasing(Box::new(Err(ErrorCode::Io)))
                        }
                    };
                }
            }
            StopStage::Reserving(worker) if worker.is_finished() => {
                let StopStage::Reserving(worker) =
                    std::mem::replace(&mut stop.stage, StopStage::Waiting)
                else {
                    unreachable!()
                };
                let result = worker.join().unwrap_or(Err(ErrorCode::Io));
                self.apply_reassignment_stop(stop, result.as_ref().ok(), ledger)?;
                stop.stage = StopStage::Releasing(Box::new(result));
            }
            StopStage::Releasing(result) => {
                let accepted = result.as_ref().as_ref().ok();
                if self.groups.iter().any(|group| {
                    Self::stopped_group(group, stop, accepted) && !group.execution.idle()
                }) || self.retired.iter().any(|group| {
                    group
                        .execution
                        .backend()
                        .target
                        .outputs()
                        .iter()
                        .any(|output| stop.locked.contains(output))
                }) {
                    return Ok(None);
                }
                let StopStage::Releasing(result) =
                    std::mem::replace(&mut stop.stage, StopStage::Waiting)
                else {
                    unreachable!()
                };
                match *result {
                    Ok(accepted) => {
                        return Ok(self.save_reassignment_stop(
                            stop,
                            ReassignmentStopSave {
                                key: stop.key.clone(),
                                accepted: Arc::new(accepted),
                            },
                        ));
                    }
                    Err(ErrorCode::StaleGeneration) => {
                        return Ok(Some(TerminalOutcome::Cancelled {
                            reason: CancellationReason::Superseded,
                        }));
                    }
                    Err(code) => {
                        return Ok(Some(reassignment_stop_error(
                            code,
                            FailureEffect::Unchanged,
                        )));
                    }
                }
            }
            StopStage::Saving(_, worker) if worker.is_finished() => {
                let StopStage::Saving(save, worker) =
                    std::mem::replace(&mut stop.stage, StopStage::Waiting)
                else {
                    unreachable!()
                };
                self.reassignment_stop_saves
                    .retain(|old| old.key != save.key);
                let outcome = match worker.join() {
                    Ok(Ok(snapshot)) => {
                        let generation = snapshot.generation;
                        self.observe_stop_snapshot(snapshot);
                        TerminalOutcome::Success {
                            result: SuccessResult::Applied { generation },
                        }
                    }
                    Ok(Err(failure)) => {
                        if let Some(snapshot) = failure.committed {
                            self.observe_stop_snapshot(*snapshot);
                            self.remember_reassignment_stop_save(save);
                            reassignment_stop_error(
                                ErrorCode::DurabilityUnknown,
                                FailureEffect::AppliedDurabilityUnknown,
                            )
                        } else if matches!(failure.error, settings::StoreError::Stale) {
                            if save.key == stop.key {
                                TerminalOutcome::Cancelled {
                                    reason: CancellationReason::Superseded,
                                }
                            } else {
                                reassignment_stop_error(
                                    ErrorCode::StaleGeneration,
                                    FailureEffect::Unchanged,
                                )
                            }
                        } else {
                            self.remember_reassignment_stop_save(save);
                            reassignment_stop_error(
                                ErrorCode::SaveFailed,
                                FailureEffect::AppliedNotSaved,
                            )
                        }
                    }
                    Err(_) => {
                        self.remember_reassignment_stop_save(save);
                        reassignment_stop_error(
                            ErrorCode::SaveFailed,
                            FailureEffect::AppliedNotSaved,
                        )
                    }
                };
                return Ok(Some(outcome));
            }
            _ => (),
        }
        Ok(None)
    }

    fn stopped_group(
        group: &Group,
        stop: &ReassignmentStop,
        accepted: Option<&settings::AcceptedChange>,
    ) -> bool {
        group.reassignment.as_ref().is_some_and(|reassignment| {
            reassignment.stopped && !reassignment.locked_outputs.is_disjoint(&stop.requested)
        }) || accepted.is_some_and(|accepted| {
            group
                .claimed
                .iter()
                .any(|output| accepted.outputs().contains(output))
        })
    }

    fn apply_reassignment_stop(
        &mut self,
        stop: &ReassignmentStop,
        accepted: Option<&settings::AcceptedChange>,
        ledger: &mut Ledger<Clock>,
    ) -> Result<(), ErrorCode> {
        for group in &mut self.groups {
            if Self::stopped_group(group, stop, accepted) {
                group.execution.stop_for_reassignment(
                    accepted.map(settings::AcceptedChange::generation),
                    ledger,
                )?;
            }
        }
        Ok(())
    }

    fn observe_stop_snapshot(&mut self, snapshot: settings::Snapshot) {
        if snapshot.generation > self.snapshot.generation {
            self.snapshot = snapshot.clone();
        }
        let snapshot = Arc::new(snapshot);
        for group in &mut self.groups {
            group.execution.queue_settings_read(Ok(snapshot.clone()));
        }
    }

    fn settle_reassignments(&mut self, ledger: &Ledger<Clock>) {
        let applied: Vec<_> = self
            .groups
            .iter()
            .enumerate()
            .filter(|(_, group)| {
                group.reassignment.is_some()
                    && group.claimed.is_empty()
                    && group.execution.backend().surface_transfer == SurfaceTransfer::Presented
            })
            .map(|(index, group)| (index, Self::group_key(&group.execution.backend().target)))
            .collect();
        for (incoming, outputs) in applied {
            for (index, group) in self.groups.iter_mut().enumerate() {
                if index == incoming {
                    group.claimed = outputs.clone();
                    continue;
                }
                let previous = group.claimed.len();
                group.claimed.retain(|output| !outputs.contains(output));
                if group.claimed.len() < previous && !group.claimed.is_empty() {
                    if group.execution.idle() {
                        // A stopped group can reopen from its remaining saved
                        // members instead of keeping the original render footprint.
                        group.claimed.clear();
                    } else {
                        group
                            .execution
                            .retain_outputs(group.claimed.clone(), &self.snapshot);
                    }
                }
            }
            self.published = None;
        }
        let mut locks_changed = false;
        for index in (0..self.groups.len()).rev() {
            let group = &mut self.groups[index];
            if group.reassignment.as_ref().is_some_and(|reassignment| {
                !matches!(
                    ledger.result(&reassignment.request),
                    ResultState::Pending {}
                )
            }) {
                group.reassignment = None;
                locks_changed = true;
            }
            if group.reassignment.is_none() && group.claimed.is_empty() {
                self.retire_group(index);
            }
        }
        if locks_changed {
            self.update_reassignment_locks();
        }
    }

    fn metadata_outputs(&self) -> Result<BTreeMap<OutputId, OutputState>, ErrorCode> {
        // Bound each expansion before retaining it; an offline span can otherwise
        // multiply a settings document into an unbounded wire snapshot.
        let ids = self
            .snapshot
            .assignments
            .keys()
            .chain(self.snapshot.intents.keys())
            .collect::<std::collections::BTreeSet<_>>();
        let mut outputs = BTreeMap::new();
        let mut bytes: usize = 64 * 1024;
        for id in ids {
            let saved = match self.snapshot.assignments.get(id) {
                None => None,
                Some(assignment) => {
                    let target = group_target(&self.snapshot, id);
                    Some(Assignment {
                        target,
                        wallpaper: assignment.wallpaper.clone(),
                    })
                }
            };
            let state = OutputState {
                output_id: id.clone(),
                connected: false,
                saved,
                displayed: None,
                saved_intent: if self.snapshot.intents.get(id)
                    == Some(&settings::PlaybackIntent::Stopped)
                {
                    PlaybackIntent::Stopped
                } else {
                    PlaybackIntent::Playing
                },
                current_intent: PlaybackIntent::Stopped,
                request_generation: self
                    .snapshot
                    .saved_requests
                    .get(id)
                    .copied()
                    .unwrap_or(RequestGeneration(0)),
                error: self.restore_errors.get(id).cloned(),
            };
            bytes = bytes.saturating_add(
                serde_json::to_vec(&state)
                    .map_err(|_| ErrorCode::InvalidMessage)?
                    .len(),
            );
            if bytes > MAX_BODY_BYTES {
                return Err(ErrorCode::CapacityExceeded);
            }
            outputs.insert(id.clone(), state);
        }
        Ok(outputs)
    }
    fn local_sessions(&self) -> impl Iterator<Item = (&SessionId, SessionPurpose, Lifecycle)> {
        self.previews
            .sessions()
            .map(|(session, lifecycle)| (session, SessionPurpose::Preview, lifecycle))
            .chain(self.windows.iter().filter_map(|(_, work)| {
                Some((
                    work.as_ref()?.session.as_ref()?,
                    SessionPurpose::Window,
                    Lifecycle::Running,
                ))
            }))
    }

    fn publish(&mut self, hub: &mut StateHub) -> Result<(), ErrorCode> {
        let current = hub.snapshot();
        if let Some(previous) = &self.published
            && Arc::ptr_eq(&current, &previous.state)
            && current.config_generation == self.snapshot.generation
            && self.groups.len() == previous.groups.len()
            && self
                .groups
                .iter()
                .zip(&previous.groups)
                .all(|(group, snapshot)| Arc::ptr_eq(&group.state.snapshot(), snapshot))
            && self.local_sessions().eq(previous
                .local_sessions
                .iter()
                .map(|(id, purpose, lifecycle)| (id, *purpose, *lifecycle)))
        {
            return Ok(());
        }
        let mut outputs = self.metadata_outputs()?;
        let mut sessions = Vec::new();
        let groups: Vec<_> = self
            .groups
            .iter()
            .map(|group| group.state.snapshot())
            .collect();
        for (snapshot, group) in groups.iter().zip(&self.groups) {
            for output in &snapshot.outputs {
                if !group.claimed.contains(&output.output_id) {
                    continue;
                }
                let mut output = output.clone();
                if let Some(displayed) = &mut output.displayed
                    && displayed.target.outputs().len() != group.claimed.len()
                {
                    displayed.target = target_for_outputs(group.claimed.clone());
                }
                if let Some(metadata) = outputs.get(&output.output_id) {
                    output.saved = metadata.saved.clone();
                    output.saved_intent = metadata.saved_intent;
                    output.request_generation =
                        output.request_generation.max(metadata.request_generation);
                }
                outputs.insert(output.output_id.clone(), output);
            }
            sessions.extend(snapshot.sessions.iter().cloned().map(|mut session| {
                if !group.claimed.is_empty() {
                    session
                        .outputs
                        .retain(|output| group.claimed.contains(output));
                }
                session
            }));
        }
        let local_sessions: Vec<_> = self
            .local_sessions()
            .map(|(id, purpose, lifecycle)| (id.clone(), purpose, lifecycle))
            .collect();
        sessions.extend(
            local_sessions
                .iter()
                .map(|(id, purpose, lifecycle)| SessionState {
                    session_id: id.clone(),
                    purpose: *purpose,
                    outputs: vec![],
                    lifecycle: *lifecycle,
                    error: None,
                }),
        );
        let outputs = outputs.into_values().collect::<Vec<_>>();
        if current.outputs != outputs
            || current.sessions != sessions
            || current.config_generation != self.snapshot.generation
        {
            super::publish_state(hub, self.snapshot.generation, outputs, sessions)?;
        }
        self.published = Some(PublishedPlayback {
            state: hub.snapshot(),
            groups,
            local_sessions,
        });
        Ok(())
    }
}
impl Execution for Playback {
    fn control_message_limit(&self) -> usize {
        // Settings validation keeps this within the 1 MiB protocol ceiling.
        self.snapshot.general.control_message_bytes as usize
    }
    fn authorize_connection(
        &self,
        connection: u64,
        operation: &Operation,
    ) -> std::result::Result<(), ErrorCode> {
        self.previews.authorize(connection, operation)
    }
    fn admitted_on_connection(&mut self, connection: u64, key: RequestKey, operation: Operation) {
        if matches!(
            operation,
            Operation::OpenPreview { .. }
                | Operation::ClosePreview { .. }
                | Operation::ResizePreview { .. }
        ) {
            self.previews.admitted(connection, key, &operation);
        } else {
            self.admitted(key, operation);
        }
    }
    fn connection_closed(&mut self, connection: u64) {
        self.previews.disconnected(connection);
    }
    fn query_connection(
        &mut self,
        connection: u64,
        operation: &Operation,
    ) -> Option<std::result::Result<QueryResult, ErrorCode>> {
        self.previews.query(connection, operation)
    }

    fn shutdown(&mut self) -> io::Result<()> {
        let metadata = self.metadata.as_mut().and_then(Metadata::stop);
        let mut result = Ok(());
        self.previews.shutdown();
        for (_, work) in &mut self.windows {
            if let Some(work) = work {
                work.stop.store(true, Ordering::Release);
                work.presented.take();
                if let Some(worker) = work.settings.take() {
                    if worker.join().is_err() {
                        result = Err(io::Error::other("window settings worker failed"));
                    }
                }
            }
        }
        if let Some(capture) = self.capture.take() {
            if let CaptureStage::Saving(worker) = capture.stage {
                let _ = worker.join();
            }
            capture.release.store(true, Ordering::Relaxed);
        }
        for stop in self.reassignment_stops.drain(..) {
            let joined = match stop.stage {
                StopStage::Reserving(worker) => worker.join().map(|_| ()),
                StopStage::Saving(_, worker) => worker.join().map(|_| ()),
                _ => Ok(()),
            };
            if joined.is_err() {
                result = Err(io::Error::other("reassignment stop worker failed"));
            }
        }
        for group in self.groups.iter_mut().chain(&mut self.retired) {
            result = group.execution.shutdown().and(result);
        }
        self.groups.clear();
        self.retired.clear();
        if let Some(renderer) = self.renderer.take() {
            result = renderer.shutdown().and(result);
        }
        result.and(Metadata::join(metadata))
    }

    fn restart_required(&self) -> bool {
        self.metadata
            .as_ref()
            .is_some_and(Metadata::unexpectedly_stopped)
            || self.renderer.as_ref().is_some_and(RenderOwner::lost)
            || self
                .groups
                .iter()
                .chain(&self.retired)
                .any(|group| group.execution.restart_required())
    }

    fn supports(&self, operation: &Operation) -> bool {
        if !supports_with_audio(operation, self.audio.is_some()) {
            return false;
        }
        match operation {
            Operation::Stop { .. } if self.needs_reassignment_stop(operation) => {
                let outputs = outputs(operation).unwrap();
                self.target(operation).is_some()
                    || self.groups.iter().any(|group| {
                        if group.reassignment.is_none() {
                            return false;
                        }
                        let candidate = group.execution.backend().target.outputs();
                        candidate.len() == outputs.len()
                            && candidate.iter().all(|output| outputs.contains(output))
                    })
            }
            Operation::Cancel { .. }
            | Operation::RetrySave { .. }
            | Operation::Window { .. }
            | Operation::OpenPreview { .. }
            | Operation::ClosePreview { .. }
            | Operation::ResizePreview { .. }
            | Operation::PreviewFrame { .. }
            | Operation::Screenshot { .. } => true,
            Operation::Resume { .. } | Operation::Retry { .. } => {
                self.target(operation).is_some_and(|target| {
                    let output = &target.outputs()[0];
                    if matches!(operation, Operation::Retry { .. })
                        && self.snapshot.intents.get(output)
                            == Some(&settings::PlaybackIntent::Stopped)
                    {
                        return false;
                    }
                    self.snapshot
                        .assignments
                        .get(output)
                        .is_some_and(|assignment| {
                            (self.audio.is_some() || !assignment.wallpaper.playback.audio_enabled)
                                && supported_wallpaper(&assignment.wallpaper)
                        })
                })
            }
            _ => self.target(operation).is_some(),
        }
    }

    fn admission(&self, operation: &Operation) -> Result<(), ErrorCode> {
        if !self.supports(operation) {
            return Err(ErrorCode::UnsupportedOperation);
        }
        if matches!(
            operation,
            Operation::OpenPreview { .. }
                | Operation::ClosePreview { .. }
                | Operation::ResizePreview { .. }
        ) {
            if self.restart_required() {
                return Err(ErrorCode::Io);
            }
            return self.previews.admission(operation);
        }
        if matches!(operation, Operation::Window { .. }) {
            return if self.restart_required() {
                Err(ErrorCode::Io)
            } else if self.windows.len() >= MAX_WINDOWS {
                Err(ErrorCode::CapacityExceeded)
            } else {
                Ok(())
            };
        }
        if matches!(operation, Operation::Screenshot { .. }) {
            return if self.capture_key.is_some() {
                Err(ErrorCode::CapacityExceeded)
            } else {
                Ok(())
            };
        }
        if self.metadata_error.is_some() || self.restart_required() {
            return Err(ErrorCode::Io);
        }
        if let Operation::RetrySave { target, generation } = operation {
            if let Some(save) = self.reassignment_stop_save(target) {
                return if save.accepted.generation() != *generation {
                    Err(ErrorCode::StaleGeneration)
                } else if self.overlaps_reassignment(save.accepted.outputs()) {
                    Err(ErrorCode::RequestConflict)
                } else {
                    Ok(())
                };
            }
            if self.route(operation).is_none() {
                return Err(ErrorCode::StaleGeneration);
            }
        }
        if self.needs_reassignment_stop(operation) {
            return Ok(());
        }
        let route = self.route(operation);
        let target = self.target(operation);
        if !matches!(operation, Operation::Cancel { .. })
            && target
                .as_ref()
                .map(SelectionTarget::outputs)
                .or_else(|| route.map(|index| self.groups[index].claimed.as_slice()))
                .is_some_and(|outputs| self.overlaps_reassignment(outputs))
        {
            return Err(ErrorCode::RequestConflict);
        }
        if let Some(index) = route {
            return self.groups[index].execution.admission(operation);
        }
        if let Some(target) = &target {
            if matches!(
                operation,
                Operation::SetProperty { .. } | Operation::SetProperties { .. }
            ) {
                return Err(ErrorCode::NotFound);
            }
            if self.groups.len() + self.retired.len() >= 2 * MAX_GROUPS {
                return Err(ErrorCode::CapacityExceeded);
            }
            let scope = self.reassignment_scope(target);
            if self.groups.len() >= MAX_GROUPS
                && !self.groups.iter().any(|group| {
                    group.execution.evictable()
                        && group.claimed.iter().all(|output| !scope.contains(output))
                })
            {
                return Err(ErrorCode::CapacityExceeded);
            }
            if self.overlaps_reassignment(&scope) {
                return Err(ErrorCode::RequestConflict);
            }
            if matches!(operation, Operation::Select { .. }) {
                if self.groups.iter().any(|group| {
                    group.claimed.iter().any(|output| scope.contains(output))
                        && !group.execution.reassignable()
                }) {
                    return Err(ErrorCode::RequestConflict);
                }
            } else if self
                .groups
                .iter()
                .any(|group| group.claimed.iter().any(|output| scope.contains(output)))
            {
                return Err(ErrorCode::UnsupportedOperation);
            }
        }
        if matches!(operation, Operation::Select { target, wallpaper }
            if !super::execution::assignment_fits(&Assignment { target: target.clone(), wallpaper: wallpaper.clone() }))
            || outputs(operation).is_some_and(|outputs| {
                outputs
                    .iter()
                    .any(|output| serde_json::to_vec(output).map_or(true, |json| json.len() > 4096))
            })
        {
            return Err(ErrorCode::CapacityExceeded);
        }
        Ok(())
    }

    fn state_error(&self) -> Option<ProtocolError> {
        if self
            .metadata
            .as_ref()
            .is_some_and(Metadata::unexpectedly_stopped)
        {
            return Some(ProtocolError {
                code: ErrorCode::Io,
                message: "metadata worker stopped unexpectedly; restart required; pending operation results are unknown".into(),
            });
        }
        self.publication_error
            .clone()
            .or_else(|| self.metadata_error.clone())
            .or_else(|| {
                self.groups
                    .iter()
                    .find_map(|group| group.execution.state_error())
            })
    }

    fn admitted(&mut self, key: RequestKey, operation: Operation) {
        if matches!(
            operation,
            Operation::OpenPreview { .. }
                | Operation::ClosePreview { .. }
                | Operation::ResizePreview { .. }
        ) {
            self.previews.admitted(0, key, &operation);
            return;
        }
        if matches!(operation, Operation::Window { .. }) {
            self.windows.push((key, None));
            return;
        }
        if matches!(operation, Operation::Screenshot { .. }) {
            self.capture_key = Some(key);
            return;
        }
        if self.needs_reassignment_stop(&operation) {
            self.queue_reassignment_stop(key, outputs(&operation).unwrap());
            return;
        }
        if let Operation::RetrySave { target, .. } = &operation
            && let Some(save) = self.reassignment_stop_save(target).cloned()
        {
            self.reassignment_stops.push_back(ReassignmentStop {
                key,
                requested: BTreeSet::new(),
                locked: save.accepted.outputs().clone(),
                token: None,
                retry: Some(save),
                stage: StopStage::Waiting,
            });
            self.update_reassignment_locks();
            return;
        }
        let route = self.route(&operation);
        let target = self.target(&operation);
        if route.is_none() && target.is_none() {
            if !matches!(operation, Operation::Cancel { .. }) {
                self.failed_keys
                    .push((key, "no playback group is available for the request".into()));
            }
            return;
        }
        if matches!(
            operation,
            Operation::Select { .. } | Operation::Resume { .. } | Operation::Retry { .. }
        ) && let Err(error) = self.ensure_renderer()
        {
            let reason = format!("could not start the shared renderer: {error}");
            self.failed_keys.push((key, reason));
            return;
        }
        let index = if let Some(index) = route {
            index
        } else {
            let target = target.expect("new playback target");
            let scope = self.reassignment_scope(&target);
            let reassigning = matches!(operation, Operation::Select { .. })
                && (scope.len() != target.outputs().len()
                    || self
                        .groups
                        .iter()
                        .any(|group| group.claimed.iter().any(|output| scope.contains(output))));
            if self.groups.len() == MAX_GROUPS
                && let Some(idle) = self.groups.iter().position(|group| {
                    group.execution.evictable()
                        && group.claimed.iter().all(|output| !scope.contains(output))
                })
            {
                self.retire_group(idle);
            }
            let reassignment = reassigning.then(|| Reassignment {
                request: key.clone(),
                locked_outputs: scope,
                handoff: Arc::new(SurfaceHandoff::default()),
                stopped: false,
            });
            match self.add_group(target, false, reassignment) {
                Ok(index) => {
                    if reassigning {
                        self.update_reassignment_locks();
                    }
                    index
                }
                Err(error) => {
                    let reason = format!("could not create the playback group: {error}");
                    self.failed_keys.push((key, reason));
                    return;
                }
            }
        };
        let group = &mut self.groups[index];
        if let Some(renderer) = &self.renderer {
            group.execution.backend_mut().renderer = Some(renderer.registration());
        }
        if let Some(reassignment) = &group.reassignment
            && reassignment.request == key
        {
            group
                .execution
                .admit_reassignment(key, operation, reassignment.locked_outputs.clone());
        } else {
            group.execution.admitted(key, operation);
        }
    }

    fn start(&mut self, dispatch: Dispatch) {
        if matches!(
            dispatch.operation,
            Operation::OpenPreview { .. }
                | Operation::ClosePreview { .. }
                | Operation::ResizePreview { .. }
        ) {
            let registration = self
                .ensure_renderer()
                .map(|()| self.renderer.as_ref().unwrap().registration());
            let settings = self.snapshot.general.clone();
            self.previews.start(dispatch, self.audio.clone(), |job| {
                let registration = registration?;
                registration
                    .previews
                    .try_send((job, settings))
                    .map_err(|_| "preview renderer unavailable")?;
                (registration.wake)();
                Ok(())
            });
            return;
        }
        if matches!(dispatch.operation, Operation::Window { .. }) {
            self.start_window(dispatch);
            return;
        }
        if let Operation::Screenshot { .. } = dispatch.operation {
            self.start_capture(dispatch);
            return;
        }
        if let Some(stop) = self
            .reassignment_stops
            .iter_mut()
            .find(|stop| stop.key == dispatch.key)
        {
            stop.token = Some(dispatch.token);
            return;
        }
        let reason = if let Some(index) = self
            .failed_keys
            .iter()
            .position(|(key, _)| *key == dispatch.key)
        {
            let (_, reason) = self.failed_keys.swap_remove(index);
            reason
        } else if let Some(group) = self
            .groups
            .iter_mut()
            .find(|group| group.execution.handles(&dispatch.key))
        {
            group.execution.start(dispatch);
            return;
        } else {
            "playback group disappeared before dispatch".into()
        };
        if let Operation::Cancel { target } = &dispatch.operation {
            let target = target.clone();
            self.cancel_dispatches.push((dispatch, target));
        } else {
            self.failed.push((dispatch, reason));
        }
    }

    fn tick(
        &mut self,
        ledger: &mut Ledger<Clock>,
        hub: &mut StateHub,
    ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
        if self.restart_required() {
            return Err(ErrorCode::Io);
        }
        self.retired.retain(|group| !group.execution.retired());
        if let Some((requests, replies)) = self.metadata.as_ref().and_then(|m| m.channels.as_ref())
        {
            if let Ok(read) = replies.try_recv() {
                match &read {
                    Ok(snapshot) => {
                        self.metadata_error = None;
                        if snapshot.generation > self.snapshot.generation {
                            self.snapshot = snapshot.as_ref().clone();
                        }
                    }
                    Err(error) => {
                        self.metadata_error = Some(ProtocolError {
                            code: ErrorCode::Io,
                            message: error.to_string(),
                        })
                    }
                }
                for group in &mut self.groups {
                    group.execution.queue_settings_read(read.clone());
                }
            }
            if Instant::now() >= self.next_read {
                let _ = requests.try_send(());
                self.next_read = Instant::now() + Duration::from_millis(100);
            }
        }
        ledger.configure_admission(
            usize::try_from(self.snapshot.general.operation_queue)
                .map_err(|_| ErrorCode::CapacityExceeded)?,
            usize::try_from(self.snapshot.general.result_history)
                .map_err(|_| ErrorCode::CapacityExceeded)?,
            self.snapshot.general.client_lease_ms,
        )?;
        self.restore_saved();
        if let Some(renderer) = &self.renderer {
            renderer.configure(&self.snapshot.general);
        }
        let mut result = Vec::new();
        self.tick_reassignment_stop(ledger, &mut result)?;
        for group in &mut self.groups {
            match group.execution.tick(ledger, &mut group.state) {
                Ok(completions) => result.extend(completions),
                Err(code) if result.is_empty() => {
                    self.tick_capture(ledger, &mut result);
                    self.tick_windows(ledger, &mut result);
                    self.previews.tick(ledger, &mut result);
                    if result.is_empty() {
                        return Err(code);
                    }
                    break;
                }
                Err(_) => break,
            }
            let visible = group.execution.visible_snapshot();
            if visible.generation > self.snapshot.generation {
                self.snapshot = visible.clone();
            }
        }
        self.settle_reassignments(ledger);
        result.extend(self.failed.drain(..).filter_map(|(dispatch, reason)| {
            if let Operation::Select { target, wallpaper } = &dispatch.operation {
                super::log_wallpaper_failure(
                    &wallpaper.source,
                    wallpaper.workshop_id.as_ref(),
                    format_args!(
                        "outputs={:?} request_id={}",
                        target.outputs(),
                        dispatch.key.request_id.as_str()
                    ),
                    &reason,
                );
            }
            ledger.complete(
                &dispatch.token,
                TerminalOutcome::Failed {
                    error: ProtocolError {
                        code: ErrorCode::Io,
                        message: super::execution::bounded_failure_reason(&reason).into(),
                    },
                    effect: FailureEffect::Unchanged,
                },
            )
        }));
        for (dispatch, target) in self.cancel_dispatches.drain(..) {
            let outcome = match ledger.request_cancel(&target) {
                Ok(decision) => {
                    result.extend(decision.completion);
                    TerminalOutcome::Success {
                        result: match decision.status {
                            wallpaperengine_runtime::CancelStatus::Requested => {
                                SuccessResult::CancelRequested { target }
                            }
                            wallpaperengine_runtime::CancelStatus::AlreadyCompleted => {
                                SuccessResult::AlreadyCompleted { target }
                            }
                        },
                    }
                }
                Err(code) => TerminalOutcome::Failed {
                    error: ProtocolError {
                        code,
                        message: "cancel target unavailable".into(),
                    },
                    effect: FailureEffect::Unchanged,
                },
            };
            result.extend(ledger.complete(&dispatch.token, outcome));
        }
        self.tick_capture(ledger, &mut result);
        self.tick_windows(ledger, &mut result);
        self.previews.tick(ledger, &mut result);
        self.publication_error = self.publish(hub).err().map(|code| ProtocolError {
            code,
            message: "desktop playback state exceeds publication capacity".into(),
        });
        Ok(result)
    }
}

struct ControlAvTrace {
    writer: AvTrace,
    pending: [Option<(
        wallpaperengine_runtime::session::SessionId,
        wallpaperengine_runtime::session::Mix,
    )>; 2],
}

impl ControlAvTrace {
    fn new(writer: AvTrace) -> Self {
        Self {
            writer,
            pending: [None, None],
        }
    }

    fn record(&mut self, command: &BackendCommand) {
        if let BackendCommand::Prepare {
            session,
            generation,
            ..
        } = command
        {
            self.writer.record("control_prepare", || {
                serde_json::json!({
                    "session": format_args!("{session:?}").to_string(),
                    "generation": generation.0,
                })
            });
        }
        if let BackendCommand::Mix { session, mix } = command {
            let item = (*session, *mix);
            if let Some(slot) = self
                .pending
                .iter_mut()
                .find(|slot| slot.is_some_and(|entry| entry.0 == *session))
            {
                *slot = Some(item);
            } else if let Some(slot) = self.pending.iter_mut().find(|slot| slot.is_none()) {
                *slot = Some(item);
            } else {
                self.writer
                    .record("control_mix_incomplete", || serde_json::json!({}));
            }
        }
    }

    fn flush(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        if pending.iter().any(Option::is_some) {
            self.writer.record("control_flush_attempt", || serde_json::json!({
                "sessions": pending.into_iter().flatten().map(|(session, mix)| serde_json::json!({
                    "session": format_args!("{session:?}").to_string(),
                    "gain": mix.gain, "opacity": mix.opacity,
                })).collect::<Vec<_>>(),
            }));
        }
    }
}

type RenderConfiguration = (Preparation, Budget, Budget, SharedSceneHost);

#[derive(Clone, Debug, PartialEq, Eq)]
struct RenderLimits {
    cpu_active: usize,
    gpu_active: usize,
    cpu_cache: usize,
    gpu_cache: usize,
    gpu_programs: usize,
    disk: u64,
    queue_capacity: usize,
    queue_bytes: usize,
    image_bytes: usize,
    image_slots: std::num::NonZeroUsize,
    web_shutdown: Duration,
    span_scale: settings::SpanScale,
}

impl RenderLimits {
    fn from_settings(
        settings: &settings::GeneralSettings,
    ) -> wallpaperengine_platform::Result<Self> {
        Ok(Self {
            cpu_active: usize::try_from(settings.cpu_active_bytes)?,
            gpu_active: if settings.gpu_active_bytes == 0 {
                usize::MAX
            } else {
                usize::try_from(settings.gpu_active_bytes)?
            },
            cpu_cache: usize::try_from(settings.cpu_cache_bytes)?,
            gpu_cache: usize::try_from(settings.gpu_cache_bytes)?,
            gpu_programs: usize::try_from(settings.gpu_cache_programs)?,
            disk: settings.disk_cache_bytes,
            queue_capacity: usize::try_from(settings.cpu_queue)?,
            queue_bytes: usize::try_from(settings.cpu_queue_bytes)?,
            image_bytes: usize::try_from(settings.image_buffer_bytes)?,
            image_slots: std::num::NonZeroUsize::new(usize::try_from(
                settings.image_buffers_per_path,
            )?)
            .ok_or_else(|| io::Error::other("image count must be positive"))?,
            web_shutdown: Duration::from_millis(settings.cef_shutdown_ms),
            span_scale: settings.span_scale,
        })
    }

    fn preparation_config(&self) -> wallpaperengine_scene::Config {
        wallpaperengine_scene::Config {
            queue_capacity: self.queue_capacity,
            queue_bytes: self.queue_bytes,
            unused_cache_bytes: self.cpu_cache,
            disk_bytes: self.disk,
            disk_directory: xdg_directory("XDG_CACHE_HOME", ".cache")
                .ok()
                .map(|directory| directory.join("scene")),
            ..Default::default()
        }
    }

    fn apply_cpu(
        &self,
        service: &Preparation,
        cpu: &Budget,
        gpu: &Budget,
    ) -> wallpaperengine_platform::Result<()> {
        cpu.set_limit(self.cpu_active)?;
        gpu.set_limit(self.gpu_active)?;
        service.set_queue_limits(self.queue_capacity, self.queue_bytes)?;
        service.set_unused_cache_limit(self.cpu_cache);
        service.set_disk_limit(self.disk)?;
        Ok(())
    }

    fn program_cache(&self) -> wallpaperengine_platform::gpu_cache::CacheLimits {
        wallpaperengine_platform::gpu_cache::CacheLimits {
            in_use_bytes: self.gpu_active,
            unused_bytes: self.gpu_cache,
            unused_programs: self.gpu_programs,
            ..Default::default()
        }
    }

    fn apply(&self, configuration: &RenderConfiguration) -> wallpaperengine_platform::Result<()> {
        let (service, cpu, gpu, host) = configuration;
        self.apply_cpu(service, cpu, gpu)?;
        host.configure_web(self.image_bytes, self.image_slots, self.web_shutdown)?;
        host.configure_span_scale(self.span_scale);
        host.configure_cache(self.program_cache())
    }
}

struct RenderGroup {
    target: SelectionTarget,
    audio: Option<AudioClient>,
    worker: RenderWorker,
    handoff: Option<Arc<SurfaceHandoff>>,
}

struct RenderSignal(OwnedFd);

impl RenderSignal {
    fn new() -> io::Result<Self> {
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    fn notify(&self) {
        while unsafe { libc::eventfd_write(self.0.as_raw_fd(), 1) } < 0 {
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                // A full eventfd is already readable.
                break;
            }
        }
    }

    fn clear(&self) -> io::Result<()> {
        let mut count = 0;
        while unsafe { libc::eventfd_read(self.0.as_raw_fd(), &mut count) } < 0 {
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::Interrupted => (),
                io::ErrorKind::WouldBlock => return Ok(()),
                _ => return Err(error),
            }
        }
        Ok(())
    }

    fn wake(self: &Arc<Self>, thread: std::thread::Thread) -> RenderWake {
        let signal = self.clone();
        Arc::new(move || {
            signal.notify();
            thread.unpark();
        })
    }
}

#[derive(Clone)]
struct RenderRegistration {
    settings: Arc<Mutex<settings::GeneralSettings>>,
    wake: RenderWake,
    sender: mpsc::SyncSender<RenderGroup>,
    capture: mpsc::SyncSender<(CaptureJob, settings::GeneralSettings)>,
    windows: mpsc::SyncSender<(WindowJob, settings::GeneralSettings)>,
    previews: mpsc::SyncSender<(PreviewJob, settings::GeneralSettings)>,
}

struct RenderOwner {
    health_lost: Arc<AtomicBool>,
    registration: Option<RenderRegistration>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl RenderOwner {
    fn start(settings: settings::GeneralSettings) -> io::Result<Self> {
        let settings = Arc::new(Mutex::new(settings));
        let render_settings = settings.clone();
        let (sender, incoming) = mpsc::sync_channel::<RenderGroup>(MAX_GROUPS);
        let (capture, captures) = mpsc::sync_channel::<(CaptureJob, settings::GeneralSettings)>(1);
        let (windows, window_requests) =
            mpsc::sync_channel::<(WindowJob, settings::GeneralSettings)>(MAX_WINDOWS);
        let (previews, preview_requests) = mpsc::sync_channel::<(
            PreviewJob,
            settings::GeneralSettings,
        )>(playback_preview::MAX_PREVIEWS);
        let health_lost = Arc::new(AtomicBool::new(false));
        let render_lost = health_lost.clone();
        let signal = Arc::new(RenderSignal::new()?);
        let wait_signal = signal.clone();
        let probe_signal = signal.clone();
        let progress = RenderProgress::watch(
            RENDER_PROGRESS_TIMEOUT,
            RENDER_PROBE_INTERVAL,
            move || probe_signal.notify(),
            || {
                use std::io::Write;
                let _ = writeln!(
                    std::io::stderr(),
                    "Wayland render owner made no progress for {} seconds; restarting daemon",
                    RENDER_PROGRESS_TIMEOUT.as_secs()
                );
                std::process::abort();
            },
        )?;
        let join = std::thread::Builder::new()
            .name("wayland-render".into())
            .spawn(move || {
                // Declare before native owners so monitoring also covers their destruction.
                let mut progress = progress;
                let wake = wait_signal.wake(std::thread::current());
                let configuration = std::cell::OnceCell::<RenderConfiguration>::new();
                let mut groups = Vec::<(LazyScene<'_>, RenderWorker)>::new();
                let mut disconnected = false;
                let mut active_capture = None;
                let mut active_windows = Vec::new();
                let mut active_previews = Vec::new();
                let mut applied_limits = None;
                loop {
                    progress.report();
                    let mut poll_soon = false;
                    let settings = render_settings
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone();
                    if let Some(configuration) = configuration.get() {
                        let limits = RenderLimits::from_settings(&settings);
                        match limits.and_then(|limits| {
                            if applied_limits.as_ref() != Some(&limits) {
                                limits.apply(configuration)?;
                                applied_limits = Some(limits);
                            }
                            Ok(())
                        }) {
                            Ok(()) => (),
                            Err(error)
                                if error.downcast_ref::<wallpaperengine_scene::Error>()
                                    == Some(&wallpaperengine_scene::Error::Busy) =>
                            {
                                poll_soon = true;
                            }
                            Err(error) => {
                                eprintln!("render resource configuration failed: {error}");
                                render_lost.store(true, Ordering::Release);
                            }
                        }
                    }
                    match incoming.try_recv() {
                        Ok(group) => {
                            poll_soon = true;
                            groups.push((
                                LazyScene {
                                    audio: group.audio,
                                    configuration: &configuration,
                                    backend: None,
                                    target: group.target,
                                    handoff: group.handoff,
                                    settings: render_settings.clone(),
                                    wake: wake.clone(),
                                    events: VecDeque::new(),
                                },
                                group.worker,
                            ));
                        }
                        Err(mpsc::TryRecvError::Disconnected) => disconnected = true,
                        Err(mpsc::TryRecvError::Empty) => (),
                    }
                    let previous_dispatch = if groups.len() > 1
                        || active_capture.is_some()
                        || !active_windows.is_empty()
                        || !active_previews.is_empty()
                    {
                        configuration
                            .get()
                            .map(|(_, _, _, host)| host.dispatch_revision())
                    } else {
                        None
                    };
                    let mut index = 0;
                    while index < groups.len() {
                        let (backend, worker) = &mut groups[index];
                        if worker.step(backend) {
                            index += 1;
                        } else {
                            let (backend, worker) = groups.swap_remove(index);
                            drop(backend);
                            drop(worker);
                        }
                    }
                    if !disconnected
                        && active_capture.is_none()
                        && let Ok((job, _)) = captures.try_recv()
                    {
                        poll_soon = true;
                        let reply = job.reply.clone();
                        let settings = render_settings
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone();
                        let result = render_configuration(&configuration, &settings, &wake)
                            .and_then(|(service, cpu, gpu, host)| {
                                SceneBackend::connect_offscreen(
                                    service,
                                    cpu.clone(),
                                    gpu.clone(),
                                    host.clone(),
                                    job.size,
                                )
                            })
                            .and_then(|backend| Capture::new(job, backend));
                        match result {
                            Ok(capture) => active_capture = Some(capture),
                            Err(error) => {
                                let _ = reply.send(CaptureEvent::Released(Err(error)));
                            }
                        }
                    }
                    if let Some(capture) = &mut active_capture
                        && let Some(outcome) = capture.tick(disconnected)
                    {
                        if capture.owner_lost()
                            || outcome.as_ref().is_err_and(|error| {
                                error.is::<wallpaperengine_platform::wayland::ContextLost>()
                            })
                        {
                            render_lost.store(true, Ordering::Release);
                        }
                        active_capture.take().unwrap().finish(outcome);
                    }
                    if !disconnected && let Ok((job, _)) = window_requests.try_recv() {
                        poll_soon = true;
                        let reply = job.reply.clone();
                        let settings = render_settings
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone();
                        let result = render_configuration(&configuration, &settings, &wake)
                            .and_then(|(service, cpu, gpu, host)| {
                                SceneBackend::connect_offscreen(
                                    service,
                                    cpu.clone(),
                                    gpu.clone(),
                                    host.clone(),
                                    job.geometry.size,
                                )
                            })
                            .and_then(|backend| ActiveWindow::new(job, backend));
                        match result {
                            Ok(window) => active_windows.push(window),
                            Err(error) => {
                                let _ = reply.send(WindowEvent::Released(Err(error)));
                            }
                        }
                    }
                    let mut index = 0;
                    while index < active_windows.len() {
                        let window = &mut active_windows[index];
                        if let Some(result) = window.tick(disconnected, settings.fade_ms) {
                            if window.owner_lost()
                                || result.as_ref().is_err_and(|error| {
                                    error.is::<wallpaperengine_platform::wayland::ContextLost>()
                                })
                            {
                                render_lost.store(true, Ordering::Release);
                            }
                            active_windows.swap_remove(index).finish(result);
                        } else {
                            index += 1;
                        }
                    }
                    if !disconnected && let Ok((job, _)) = preview_requests.try_recv() {
                        poll_soon = true;
                        let reply = job.reply.clone();
                        let settings = render_settings
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone();
                        let result = render_configuration(&configuration, &settings, &wake)
                            .and_then(|(service, cpu, gpu, host)| {
                                SceneBackend::connect_offscreen(
                                    service,
                                    cpu.clone(),
                                    gpu.clone(),
                                    host.clone(),
                                    job.size,
                                )
                            })
                            .and_then(|backend| ActivePreview::new(job, backend));
                        match result {
                            Ok(preview) => active_previews.push(preview),
                            Err(error) => {
                                let _ = reply.send(PreviewEvent::Released(Err(error)));
                            }
                        }
                    }
                    let mut index = 0;
                    while index < active_previews.len() {
                        let preview = &mut active_previews[index];
                        preview.configure_image_slots(
                            std::num::NonZeroUsize::new(settings.image_buffers_per_path as usize)
                                .expect("validated positive image count"),
                        );
                        if let Some(result) = preview.tick(disconnected) {
                            if preview.owner_lost()
                                || result.as_ref().is_err_and(|error| {
                                    error.is::<wallpaperengine_platform::wayland::ContextLost>()
                                })
                            {
                                render_lost.store(true, Ordering::Release);
                            }
                            active_previews.swap_remove(index).finish(result);
                        } else {
                            index += 1;
                        }
                    }
                    let no_jobs = active_capture.is_none()
                        && active_windows.is_empty()
                        && active_previews.is_empty();
                    let idle = groups.is_empty() && no_jobs;
                    if disconnected && idle {
                        break;
                    }
                    let mut activity_deadline: Option<Instant> = None;
                    let mut frame_sources = Vec::new();
                    if !idle
                        && no_jobs
                        && !disconnected
                        && !poll_soon
                        && !render_lost.load(Ordering::Acquire)
                        && groups.iter().all(|(route, worker)| {
                            let Some(wait) = route.activity_wait() else {
                                return false;
                            };
                            if let Some(deadline) = wait.deadline {
                                activity_deadline = Some(
                                    activity_deadline.map_or(deadline, |other| other.min(deadline)),
                                );
                            }
                            frame_sources.extend(wait.frame_source);
                            worker.can_wait_for_activity()
                        })
                        && let Some((_, _, _, host)) = configuration.get()
                    {
                        let wait = host
                            .wait_for_activity(
                                wait_signal.0.as_fd(),
                                previous_dispatch,
                                activity_deadline,
                                &frame_sources,
                            )
                            .and_then(|notification| {
                                if notification == Some(true) {
                                    wait_signal.clear()?;
                                }
                                Ok(notification.is_some())
                            });
                        match wait {
                            Ok(true) => continue,
                            Ok(false) => (),
                            Err(error) => {
                                eprintln!("Wayland render wait failed: {error}");
                                render_lost.store(true, Ordering::Release);
                            }
                        }
                    }
                    // Requests wake the owner, but wakeups can coalesce. Poll
                    // again after receiving work or while a limit needs retry.
                    // With no routes or jobs, the timeout only checks for
                    // disconnections that did not send a wakeup.
                    let wait = if idle && !poll_soon {
                        Duration::from_secs(1)
                    } else {
                        Duration::from_millis(1)
                    };
                    std::thread::park_timeout(wait);
                }
            })?;
        let wake = signal.wake(join.thread().clone());
        Ok(Self {
            health_lost,
            registration: Some(RenderRegistration {
                settings,
                wake,
                sender,
                capture,
                windows,
                previews,
            }),
            join: Some(join),
        })
    }

    fn lost(&self) -> bool {
        self.health_lost.load(Ordering::Acquire)
            || self
                .join
                .as_ref()
                .is_some_and(|thread| thread.is_finished())
    }

    fn registration(&self) -> RenderRegistration {
        self.registration
            .as_ref()
            .expect("running render thread")
            .clone()
    }

    fn configure(&self, settings: &settings::GeneralSettings) {
        let registration = self.registration.as_ref().expect("running render thread");
        let mut current = registration
            .settings
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if *current != *settings {
            *current = settings.clone();
            (registration.wake)();
        }
    }

    fn shutdown(mut self) -> io::Result<()> {
        let wake = self.registration.take().unwrap().wake;
        wake();
        let join = self.join.take().unwrap();
        join.join()
            .map_err(|_| io::Error::other("shared render thread failed"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SurfaceTransfer {
    None,
    Pending,
    Presented,
}

/// Each control group keeps its bounded transition transport. Native resources
/// for all groups live on the desktop's common Wayland render thread.
struct Owner {
    trace: Option<ControlAvTrace>,
    audio: Option<AudioClient>,
    target: SelectionTarget,
    renderer: Option<RenderRegistration>,
    settings: settings::GeneralSettings,
    backend: Option<ThreadedBackend<Capabilities>>,
    retirement: Option<ShutdownReceipt>,
    failed: VecDeque<BackendEvent>,
    observed: bool,
    shutdown_failed: bool,
    surface_transfer: SurfaceTransfer,
    handoff: Option<Arc<SurfaceHandoff>>,
}
impl Owner {
    fn spawn(&mut self) -> io::Result<()> {
        let renderer = self
            .renderer
            .as_ref()
            .ok_or_else(|| io::Error::other("render thread unavailable"))?;
        let capabilities: Capabilities = Box::new(supported);
        let (backend, worker) = ThreadedBackend::pair(capabilities, renderer.wake.clone());
        renderer
            .sender
            .try_send(RenderGroup {
                target: self.target.clone(),
                audio: self.audio.clone(),
                worker,
                handoff: self.handoff.take(),
            })
            .map_err(|_| io::Error::other("render registration queue unavailable"))?;
        (renderer.wake)();
        self.backend = Some(backend);
        Ok(())
    }
}
impl Backend for Owner {
    fn begin_retirement(&mut self) {
        self.retirement = self.backend.take().map(ThreadedBackend::shutdown);
    }
    fn retired(&self) -> bool {
        self.retirement.as_ref().is_none_or(|receipt| {
            receipt.is_finished() && receipt.state() == ShutdownState::Complete
        })
    }
    fn shutdown(&mut self) -> io::Result<()> {
        if self.backend.is_some() {
            self.begin_retirement();
        }
        if let Some(receipt) = self.retirement.take() {
            while !receipt.is_finished() {
                std::thread::sleep(Duration::from_millis(2));
            }
            self.shutdown_failed = receipt.state() != ShutdownState::Complete;
        }
        if self.shutdown_failed {
            Err(io::Error::other(
                "render owner lost; closure finished but cleanup success is not confirmed",
            ))
        } else {
            Ok(())
        }
    }
    fn configure(&mut self, settings: &settings::GeneralSettings) {
        if self.backend.is_none() {
            self.settings = settings.clone();
        }
    }
    fn output_observed(&self) -> bool {
        self.observed
    }
    fn restart_required(&self) -> bool {
        self.backend
            .as_ref()
            .is_some_and(ThreadedBackend::restart_required)
            || self
                .retirement
                .as_ref()
                .is_some_and(|receipt| receipt.state() == ShutdownState::OwnerLost)
    }
    fn supports(&self, op: &Operation) -> bool {
        supports_with_audio(op, self.audio.is_some())
    }
    fn command(&mut self, command: BackendCommand) {
        if let BackendCommand::Prepare { session, .. } = &command {
            if self.backend.is_none() {
                if let Err(error) = self.spawn() {
                    self.failed.push_back(BackendEvent::Failed {
                        session: *session,
                        reason: format!("render worker initialization failed: {error}"),
                    });
                    self.failed
                        .push_back(BackendEvent::Released { session: *session });
                    return;
                }
            }
        }
        if let Some(backend) = &mut self.backend {
            if let Some(trace) = &mut self.trace {
                trace.record(&command);
            }
            backend.command(command);
        }
    }
    fn flush(&mut self) {
        if let Some(trace) = &mut self.trace {
            trace.flush();
        }
        if let Some(backend) = &mut self.backend {
            backend.flush();
        }
    }
    fn tick(&mut self) {
        if let Some(backend) = &mut self.backend {
            backend.tick();
        }
    }
    fn poll(&mut self) -> Option<BackendEvent> {
        let event = self
            .failed
            .pop_front()
            .or_else(|| self.backend.as_mut().and_then(Backend::poll));
        if let Some(trace) = &mut self.trace {
            match &event {
                Some(BackendEvent::Ready { session }) => {
                    trace.writer.record("control_ready", || {
                        serde_json::json!({
                            "session": format_args!("{session:?}").to_string(),
                        })
                    });
                }
                Some(BackendEvent::Presented { session }) => {
                    trace.writer.record("control_presented", || {
                        serde_json::json!({
                            "session": format_args!("{session:?}").to_string(),
                        })
                    });
                }
                _ => {}
            }
        }
        match &event {
            Some(BackendEvent::Ready { .. } | BackendEvent::OutputsReconnected) => {
                self.observed = true
            }
            Some(BackendEvent::Presented { .. })
                if self.surface_transfer == SurfaceTransfer::Pending =>
            {
                // Keep the handoff even if an output-loss event is received
                // later in the same batch.
                self.surface_transfer = SurfaceTransfer::Presented;
            }
            Some(BackendEvent::OutputsLost | BackendEvent::OwnerLost) => self.observed = false,
            _ => {}
        }
        event
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        // Exceptional paths still reclaim; explicit shutdown already consumed
        // the receipt and returned its outcome to the daemon.
        if self.backend.is_some() || self.retirement.is_some() {
            if let Err(error) = self.shutdown() {
                eprintln!("{error}");
            }
        }
    }
}
struct LazyScene<'a> {
    audio: Option<AudioClient>,
    configuration: &'a std::cell::OnceCell<RenderConfiguration>,
    backend: Option<SceneBackend<'a>>,
    target: SelectionTarget,
    handoff: Option<Arc<SurfaceHandoff>>,
    settings: Arc<Mutex<settings::GeneralSettings>>,
    wake: RenderWake,
    events: VecDeque<BackendEvent>,
}
fn render_configuration<'a>(
    configuration: &'a std::cell::OnceCell<RenderConfiguration>,
    settings: &settings::GeneralSettings,
    wake: &RenderWake,
) -> wallpaperengine_platform::Result<&'a RenderConfiguration> {
    if configuration.get().is_none() {
        let limits = RenderLimits::from_settings(settings)?;
        let cpu = Budget::new(limits.cpu_active)?;
        let gpu = Budget::gpu(limits.gpu_active)?;
        let service = Preparation::new(limits.preparation_config(), cpu.clone())?;
        let host = SharedSceneHost::connect(60, gpu.clone(), limits.program_cache())?;
        host.set_wakeup(wake.clone());
        host.configure_span_scale(limits.span_scale);
        host.configure_web(limits.image_bytes, limits.image_slots, limits.web_shutdown)?;
        let _ = configuration.set((service, cpu, gpu, host));
    }
    Ok(configuration.get().unwrap())
}

impl<'a> LazyScene<'a> {
    fn activity_wait(&self) -> Option<ActivityWait<'_>> {
        if !self.events.is_empty() {
            return None;
        }
        self.backend.as_ref()?.activity_wait()
    }

    fn initialize(&mut self) -> wallpaperengine_platform::Result<()> {
        let settings = self
            .settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let (service, cpu, gpu, host) =
            render_configuration(self.configuration, &settings, &self.wake)?;
        let catalog = SceneCatalog::product();
        let outputs = self.target.outputs().to_vec();
        let (mut backend, _) = if let Some(handoff) = &self.handoff {
            SceneBackend::connect_reassigning(
                service,
                catalog,
                outputs,
                cpu.clone(),
                gpu.clone(),
                host.clone(),
                handoff.clone(),
            )
        } else {
            SceneBackend::connect_shared(
                service,
                catalog,
                outputs,
                cpu.clone(),
                gpu.clone(),
                host.clone(),
            )
        }?;
        if let Some(audio) = &self.audio {
            backend.set_audio_client(audio.clone());
        }
        self.backend = Some(backend);
        Ok(())
    }
}
impl Backend for LazyScene<'_> {
    fn restart_required(&self) -> bool {
        self.backend.as_ref().is_some_and(Backend::restart_required)
    }
    fn supports(&self, op: &Operation) -> bool {
        supports_with_audio(op, self.audio.is_some())
    }
    fn command(&mut self, command: BackendCommand) {
        if let BackendCommand::Prepare { session, .. } = &command {
            if self.backend.is_none() {
                if let Err(error) = self.initialize() {
                    self.events.push_back(BackendEvent::Failed {
                        session: *session,
                        reason: format!("render initialization failed: {error}"),
                    });
                    self.events
                        .push_back(BackendEvent::Released { session: *session });
                    return;
                }
            }
        }
        if let Some(backend) = &mut self.backend {
            backend.command(command);
        }
    }
    fn tick(&mut self) {
        if let Some(backend) = &mut self.backend {
            backend.tick();
        }
    }
    fn poll(&mut self) -> Option<BackendEvent> {
        self.events
            .pop_front()
            .or_else(|| self.backend.as_mut().and_then(Backend::poll))
    }
}

struct Metadata {
    channels: Option<(mpsc::SyncSender<()>, mpsc::Receiver<SettingsRead>)>,
    stopping: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Metadata {
    fn unexpectedly_stopped(&self) -> bool {
        !self.stopping.load(Ordering::Acquire)
            && self
                .worker
                .as_ref()
                .is_some_and(|worker| worker.is_finished())
    }
    fn new(store: SettingsStore) -> io::Result<Self> {
        let (requests, receive) = mpsc::sync_channel(1);
        let (send, replies) = mpsc::sync_channel(1);
        let stopping = Arc::new(AtomicBool::new(false));
        let stopped = stopping.clone();
        let worker = std::thread::Builder::new()
            .name("settings-metadata".into())
            .spawn(move || {
                while receive.recv().is_ok() {
                    if stopped.load(Ordering::Acquire)
                        || send
                            .send(store.read().map(Arc::new).map_err(Arc::new))
                            .is_err()
                    {
                        break;
                    }
                }
            })?;
        Ok(Self {
            channels: Some((requests, replies)),
            stopping,
            worker: Some(worker),
        })
    }

    fn stop(&mut self) -> Option<std::thread::JoinHandle<()>> {
        // Do not start queued reads. Release a worker blocked on send.
        self.stopping.store(true, Ordering::Release);
        self.channels.take();
        self.worker.take()
    }

    fn join(worker: Option<std::thread::JoinHandle<()>>) -> io::Result<()> {
        worker.map_or(Ok(()), |worker| {
            worker
                .join()
                .map_err(|_| io::Error::other("metadata worker panicked"))
        })
    }
}

impl Drop for Metadata {
    fn drop(&mut self) {
        let worker = self.stop();
        if let Err(error) = Self::join(worker) {
            eprintln!("{error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_release_failure_reports_that_the_file_was_saved() {
        let directory =
            std::env::temp_dir().join(format!("lwe-capture-release-{}", std::process::id()));
        let mut playback = Playback::open(&directory, false).unwrap();
        let destination = directory.join("capture.png");
        std::fs::write(&destination, b"saved screenshot").unwrap();
        let path = FilePath::new(destination.to_str().unwrap()).unwrap();
        let mut ledger = Ledger::new(BootId::new("capture-test").unwrap(), Clock(Instant::now()));
        let scope = ledger.acquire_client().unwrap().scope;
        let key = ledger
            .submit(
                validate(Message::Request {
                    id: RequestId::new("capture").unwrap(),
                    scope: Some(scope),
                    operation: Box::new(Operation::Screenshot {
                        wallpaper: Wallpaper::new(WallpaperSource::Path {
                            path: FilePath::new("/fixture").unwrap(),
                        }),
                        at_ms: Milliseconds(0),
                        output_path: path.clone(),
                        size: Dimensions {
                            width: 1.try_into().unwrap(),
                            height: 1.try_into().unwrap(),
                        },
                    }),
                })
                .unwrap(),
            )
            .unwrap();
        let token = ledger.next_dispatch().unwrap().token;
        assert!(ledger.begin_apply(&token));
        let (reply, replies) = mpsc::channel();
        reply
            .send(CaptureEvent::Released(Err("GPU cleanup failed".into())))
            .unwrap();
        playback.capture = Some(CaptureWork {
            token,
            path,
            release: Arc::new(AtomicBool::new(true)),
            replies,
            stage: CaptureStage::Releasing(Ok(())),
        });
        playback.tick_capture(&mut ledger, &mut Vec::new());
        let result = ledger.result(&key);
        let bytes = std::fs::read(&destination).unwrap();
        drop(playback);
        std::fs::remove_dir_all(directory).unwrap();
        assert_eq!(bytes, b"saved screenshot");
        assert!(
            matches!(result, ResultState::Terminal {
            outcome: TerminalOutcome::Failed { ref error, effect }
        } if effect == FailureEffect::ScreenshotWritten && error.message.contains("GPU cleanup failed")),
            "{result:?}"
        );
    }

    #[test]
    fn settings_reload_reaches_every_group_without_republishing_an_idle_revision() {
        let path = std::env::temp_dir().join(format!("lwe-group-settings-{}", std::process::id()));
        let mut playback = Playback::open(&path, false).unwrap();
        for name in ["left", "right"] {
            let target = SelectionTarget::Independent {
                outputs: vec![OutputId::new(name).unwrap()],
            };
            playback.activate(target, false).unwrap();
        }
        let boot = BootId::new("settings-test").unwrap();
        let mut ledger = Ledger::new(boot.clone(), Clock(Instant::now()));
        let mut hub = StateHub::new(boot, Default::default());
        playback.tick(&mut ledger, &mut hub).unwrap();
        let update = SettingsStore::open(&path)
            .unwrap()
            .update_general(settings::GeneralPatch {
                span_scale: Some(settings::SpanScale::Lowest),
                ..Default::default()
            })
            .unwrap();

        let until = Instant::now() + Duration::from_secs(3);
        loop {
            playback.tick(&mut ledger, &mut hub).unwrap();
            if playback
                .groups
                .iter()
                .all(|group| group.state.snapshot().config_generation == update.generation)
            {
                break;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        }
        let published = hub.snapshot();
        assert_eq!(published.config_generation, update.generation);
        playback.tick(&mut ledger, &mut hub).unwrap();
        assert!(Arc::ptr_eq(&published, &hub.snapshot()));
        playback.shutdown().unwrap();
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn persisted_control_limits_reach_the_live_ledger_without_losing_accepted_keys() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("lwe-ledger-settings-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let store = SettingsStore::open(&path).unwrap();
        store
            .update_general(settings::GeneralPatch {
                operation_queue: Some(1),
                result_history: Some(4),
                client_lease_ms: Some(600_000),
                control_message_bytes: Some(512),
                ..Default::default()
            })
            .unwrap();
        let mut playback = Playback::open(&path, false).unwrap();
        let boot = BootId::new("settings").unwrap();
        let started = Instant::now();
        let clock = Clock(started);
        let mut ledger = Ledger::new(boot.clone(), clock);
        let mut hub = StateHub::new(boot, wallpaperengine_runtime::Limits::default());
        playback.tick(&mut ledger, &mut hub).unwrap();
        assert_eq!(playback.control_message_limit(), 512);
        let before = started.elapsed().as_millis() as u64;
        let original = ledger.acquire_client().unwrap();
        let after = started.elapsed().as_millis() as u64;
        assert!((before + 600_000..=after + 600_000).contains(&original.expires_at.0));
        let request = |id: &str| {
            validate(Message::Request {
                id: RequestId::new(id).unwrap(),
                scope: Some(original.scope.clone()),
                operation: Box::new(Operation::Resume {
                    targets: Targets::All {},
                }),
            })
            .unwrap()
        };
        let first = request("one");
        let key = ledger.submit(first.clone()).unwrap();
        assert_eq!(
            ledger.submit(request("two")),
            Err(ErrorCode::CapacityExceeded)
        );

        let updated = store
            .update_general(settings::GeneralPatch {
                operation_queue: Some(2),
                client_lease_ms: Some(60_000),
                control_message_bytes: Some(128),
                ..Default::default()
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while playback.snapshot.generation != updated.generation {
            playback.next_read = Instant::now();
            playback.tick(&mut ledger, &mut hub).unwrap();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let before = started.elapsed().as_millis() as u64;
        let short = ledger.acquire_client().unwrap();
        let after = started.elapsed().as_millis() as u64;
        assert_eq!(playback.control_message_limit(), 128);
        assert!((before + 60_000..=after + 60_000).contains(&short.expires_at.0));
        ledger.submit(request("two")).unwrap();

        let updated = store
            .update_general(settings::GeneralPatch {
                result_history: Some(1),
                ..Default::default()
            })
            .unwrap();
        while playback.snapshot.generation != updated.generation {
            playback.next_read = Instant::now();
            playback.tick(&mut ledger, &mut hub).unwrap();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(ledger.submit(first).unwrap(), key);
        assert_eq!(ledger.result(&key), ResultState::Pending {});
        assert_eq!(
            ledger.submit(request("three")),
            Err(ErrorCode::CapacityExceeded)
        );
        playback.shutdown().unwrap();
        drop(playback);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn scene_conversions_use_the_xdg_cache_directory() {
        let limits = RenderLimits::from_settings(&Default::default()).unwrap();
        let config = limits.preparation_config();
        let root = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap()).join(".cache"));
        assert_eq!(
            config.disk_directory,
            Some(root.join("linux-wallpaperengine/scene"))
        );
    }

    #[test]
    fn live_resource_limits_preserve_charges_and_limit_future_reservations() {
        let cpu = Budget::new(4096).unwrap();
        let gpu = Budget::new(4096).unwrap();
        let cpu_live = cpu.reserve(256).unwrap();
        let gpu_live = gpu.reserve(512).unwrap();
        let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
        let settings = settings::GeneralSettings {
            cpu_active_bytes: 128,
            gpu_active_bytes: 256,
            cpu_cache_bytes: 0,
            gpu_cache_bytes: 0,
            gpu_cache_programs: 0,
            disk_cache_bytes: 0,
            cpu_queue: 1,
            cpu_queue_bytes: 64,
            ..Default::default()
        };
        let limits = RenderLimits::from_settings(&settings).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match limits.apply_cpu(&service, &cpu, &gpu) {
                Ok(()) => break,
                Err(error)
                    if error.downcast_ref::<wallpaperengine_scene::Error>()
                        == Some(&wallpaperengine_scene::Error::Busy) =>
                {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                Err(error) => panic!("{error}"),
            }
        }
        assert_eq!((cpu.limit(), cpu.used()), (128, 256));
        assert_eq!((gpu.limit(), gpu.used()), (256, 512));
        assert!(cpu.reserve(1).is_err());
        assert!(gpu.reserve(1).is_err());
        drop((cpu_live, gpu_live));
        assert!(cpu.reserve(128).is_ok());
        assert!(gpu.reserve(256).is_ok());
    }

    #[test]
    fn disabling_the_gpu_cap_preserves_existing_charges_and_allows_new_reservations() {
        let cpu = Budget::default();
        let gpu = Budget::gpu(256).unwrap();
        let live = gpu.reserve(256).unwrap();
        assert!(gpu.reserve(1).is_err());
        let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
        let limits = RenderLimits::from_settings(&settings::GeneralSettings::default()).unwrap();
        assert_eq!(limits.program_cache().in_use_bytes, usize::MAX);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match limits.apply_cpu(&service, &cpu, &gpu) {
                Ok(()) => break,
                Err(error)
                    if error.downcast_ref::<wallpaperengine_scene::Error>()
                        == Some(&wallpaperengine_scene::Error::Busy) =>
                {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                Err(error) => panic!("{error}"),
            }
        }
        assert_eq!(gpu.used(), 256);
        let additional = gpu.reserve(512).unwrap();
        assert_eq!(gpu.used(), 768);
        drop((live, additional));
        assert_eq!(gpu.used(), 0);
    }

    #[test]
    fn live_render_configuration_keeps_only_latest_settings() {
        let initial = settings::GeneralSettings::default();
        let renderer = RenderOwner::start(initial.clone()).unwrap();
        let registration = renderer.registration();
        let updated = settings::GeneralSettings {
            cpu_cache_bytes: 4096,
            gpu_cache_bytes: 8192,
            ..initial
        };
        renderer.configure(&updated);
        assert_eq!(*registration.settings.lock().unwrap(), updated);
        drop(registration);
        renderer.shutdown().unwrap();
    }

    #[test]
    fn shutdown_reports_a_failed_metadata_worker() {
        use std::os::unix::fs::PermissionsExt;
        let path =
            std::env::temp_dir().join(format!("lwe-metadata-failure-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut playback = Playback::open(&path, false).unwrap();
        let metadata = playback.metadata.as_mut().unwrap();
        Metadata::join(metadata.stop()).unwrap();
        metadata.worker = Some(std::thread::spawn(|| panic!("metadata worker failed")));
        let result = playback.shutdown();
        std::fs::remove_dir_all(path).unwrap();
        assert!(result.is_err());
    }

    #[test]
    fn metadata_worker_exit_requires_restart_before_serving_stale_settings() {
        let path = std::env::temp_dir().join(format!("lwe-metadata-exit-{}", std::process::id()));
        let mut playback = Playback::open(&path, false).unwrap();
        let metadata = playback.metadata.as_mut().unwrap();
        Metadata::join(metadata.stop()).unwrap();
        let (requests, _commands) = mpsc::sync_channel(1);
        let (responses, replies) = mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            drop(responses);
            panic!("injected metadata worker exit");
        });
        while !worker.is_finished() {
            std::thread::yield_now();
        }
        *metadata = Metadata {
            channels: Some((requests, replies)),
            stopping: Arc::new(AtomicBool::new(false)),
            worker: Some(worker),
        };
        let boot = BootId::new("metadata-exit").unwrap();
        let mut ledger = Ledger::new(boot.clone(), Clock(Instant::now()));
        let mut hub = StateHub::new(boot, Default::default());
        assert!(playback.restart_required());
        assert_eq!(playback.tick(&mut ledger, &mut hub), Err(ErrorCode::Io));
        assert!(playback.state_error().unwrap().message.contains("metadata"));
        assert!(playback.shutdown().is_err());
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn restoration_failure_is_visible_and_is_retried_after_saved_intent_changes() {
        let path = std::env::temp_dir().join(format!("lwe-restore-retry-{}", std::process::id()));
        let store = SettingsStore::open(&path).unwrap();
        let output = OutputId::new("requires-audio").unwrap();
        let mut wallpaper = Wallpaper::new(WallpaperSource::Path {
            path: FilePath::new("/restore-fixture").unwrap(),
        });
        wallpaper.playback.audio_enabled = true;
        wallpaper.assets_override = Some(FilePath::new("/restore-assets").unwrap());
        let accepted = store
            .accept(settings::Change::Switch {
                target: SelectionTarget::Independent {
                    outputs: vec![output.clone()],
                },
                wallpaper: Box::new(wallpaper),
            })
            .unwrap();
        store.persist(&accepted).unwrap();
        let healthy = OutputId::new("already-active").unwrap();
        let mut healthy_wallpaper = Wallpaper::new(WallpaperSource::Path {
            path: FilePath::new("/healthy-fixture").unwrap(),
        });
        store
            .patch_config(r#"{"outputs":{"already-active":{"playback":{"audio_enabled":false}}}}"#)
            .unwrap();
        healthy_wallpaper.assets_override = Some(FilePath::new("/restore-assets").unwrap());
        let healthy_target = SelectionTarget::Independent {
            outputs: vec![healthy.clone()],
        };
        let accepted = store
            .accept(settings::Change::Switch {
                target: healthy_target.clone(),
                wallpaper: Box::new(healthy_wallpaper),
            })
            .unwrap();
        store.persist(&accepted).unwrap();
        let mut playback = Playback::open(&path, true).unwrap();
        // Register a live group without starting rendering in this metadata test.
        playback.activate(healthy_target, false).unwrap();
        let boot = BootId::new("restore-retry").unwrap();
        let mut ledger = Ledger::new(boot.clone(), Clock(Instant::now()));
        let mut hub = StateHub::new(boot, Default::default());
        playback.tick(&mut ledger, &mut hub).unwrap();
        assert!(
            playback.state_error().is_none(),
            "Status must remain usable"
        );
        let snapshot = hub.snapshot();
        let error = snapshot
            .outputs
            .iter()
            .find(|state| state.output_id == output)
            .and_then(|state| state.error.as_ref())
            .expect("failed restoration must remain visible on its output");
        assert!(error.message.contains("audio service"), "{error:?}");
        assert!(
            snapshot
                .outputs
                .iter()
                .find(|state| state.output_id == healthy)
                .unwrap()
                .error
                .is_none()
        );
        assert_eq!(playback.groups.len(), 1);
        assert!(
            playback.restore,
            "failed targets need a later restore attempt"
        );
        assert!(!playback.restart_required());
        // A later user Stop changes the durable intent. Restoration must observe
        // that correction rather than keeping an obsolete error forever.
        let stopped = store
            .accept(settings::Change::Stop {
                outputs: vec![output],
            })
            .unwrap();
        playback.snapshot = store.persist(&stopped).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while playback.restore {
            let _ = playback.tick(&mut ledger, &mut hub);
            assert!(Instant::now() < deadline, "restoration did not recover");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(playback.restore_errors.is_empty());
        assert_eq!(
            playback.groups.len(),
            1,
            "successful groups must not be created again"
        );
        playback.shutdown().unwrap();
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn failed_activation_does_not_block_a_later_stop_request() {
        let path =
            std::env::temp_dir().join(format!("lwe-activation-retry-{}", std::process::id()));
        let mut playback = Playback::open(&path, false).unwrap();
        let output = OutputId::new("retry-output").unwrap();
        playback
            .activate(
                SelectionTarget::Independent {
                    outputs: vec![output.clone()],
                },
                false,
            )
            .unwrap();
        playback.restore_errors.insert(
            output.clone(),
            ProtocolError {
                code: ErrorCode::Io,
                message: "injected thread creation EAGAIN".into(),
            },
        );
        assert_eq!(
            playback.admission(&Operation::Stop {
                targets: Targets::Outputs {
                    outputs: vec![output]
                },
            }),
            Ok(())
        );
        playback.shutdown().unwrap();
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn restoration_waits_for_an_explicit_reassignment_of_the_same_output() {
        let path =
            std::env::temp_dir().join(format!("lwe-restore-reassignment-{}", std::process::id()));
        let store = SettingsStore::open(&path).unwrap();
        let output = OutputId::new("restore-reassignment").unwrap();
        let target = SelectionTarget::Independent {
            outputs: vec![output.clone()],
        };
        let mut wallpaper = Wallpaper::new(WallpaperSource::Path {
            path: FilePath::new("/restore-fixture").unwrap(),
        });
        store
            .patch_config(r#"{"playback":{"audio_enabled":false}}"#)
            .unwrap();
        wallpaper.assets_override = Some(FilePath::new("/restore-assets").unwrap());
        let accepted = store
            .accept(settings::Change::Switch {
                target: target.clone(),
                wallpaper: Box::new(wallpaper),
            })
            .unwrap();
        store.persist(&accepted).unwrap();
        let mut playback = Playback::open(&path, true).unwrap();
        let request = RequestKey {
            scope: ClientScope {
                boot_id: BootId::new("restore-reassignment").unwrap(),
                client_id: ClientId::new("1").unwrap(),
            },
            request_id: RequestId::new("explicit-select").unwrap(),
        };
        playback
            .add_group(
                target,
                false,
                Some(Reassignment {
                    request,
                    locked_outputs: [output].into_iter().collect(),
                    handoff: Arc::new(SurfaceHandoff::default()),
                    stopped: false,
                }),
            )
            .unwrap();
        playback.restore_saved();
        assert_eq!(
            playback.groups.len(),
            1,
            "restoration must not create a competing playback group"
        );
        assert!(playback.restore);
        assert!(playback.renderer.is_none());
        playback.shutdown().unwrap();
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn signal_shutdown_reports_render_destructor_failure_after_reclamation() {
        use std::os::unix::fs::PermissionsExt;
        struct Idle;
        impl Backend for Idle {
            fn supports(&self, _: &Operation) -> bool {
                false
            }
            fn command(&mut self, _: BackendCommand) {}
            fn tick(&mut self) {}
            fn poll(&mut self) -> Option<BackendEvent> {
                None
            }
        }
        let path = std::env::temp_dir().join(format!("lwe-signal-failure-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let endpoint = super::super::Endpoint::new(&path, "failure").unwrap();
        let (entered, waiting) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let (done, result) = mpsc::channel();
        let worker_endpoint = endpoint.clone();
        let worker_path = path.clone();
        let control = std::thread::spawn(move || {
            let server = super::super::Server::with_execution_factory(&worker_endpoint, || {
                let mut playback = Playback::open(worker_path.join("settings"), false)?;
                let backend = ThreadedBackend::spawn(
                    Box::new(|_: &Operation| false) as Capabilities,
                    move |worker| {
                        worker.run(&mut Idle);
                        entered.send(()).unwrap();
                        gate.recv_timeout(Duration::from_secs(3)).unwrap();
                        panic!("injected render destructor failure");
                    },
                )?;
                let output = OutputId::new("failure").unwrap();
                playback.groups.push(Group {
                    claimed: vec![output.clone()],
                    reassignment: None,
                    state: StateHub::new(BootId::new("test").unwrap(), Default::default()),
                    execution: SettingsExecution::new(
                        output.clone(),
                        playback.store.clone(),
                        Owner {
                            trace: None,
                            audio: None,
                            target: SelectionTarget::Independent {
                                outputs: vec![output],
                            },
                            renderer: None,
                            settings: settings::GeneralSettings::default(),
                            backend: Some(backend),
                            retirement: None,
                            failed: VecDeque::new(),
                            observed: false,
                            shutdown_failed: false,
                            surface_transfer: SurfaceTransfer::None,
                            handoff: None,
                        },
                    )?,
                });
                super::super::PropertyQueries::new(playback, None)
            })
            .unwrap();
            done.send(server.run_until(|| true)).unwrap();
        });
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(
            matches!(super::super::Server::bind(&endpoint), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
        );
        assert!(matches!(
            result.recv_timeout(Duration::from_millis(40)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        release.send(()).unwrap();
        let outcome = result.recv_timeout(Duration::from_secs(3)).unwrap();
        control.join().unwrap();
        drop(super::super::Server::bind(&endpoint).unwrap());
        std::fs::remove_dir_all(path).unwrap();
        assert!(
            outcome.is_err(),
            "unknown cleanup must not report successful shutdown"
        );
    }

    #[test]
    fn lost_render_owner_drop_waits_for_closure_destructors() {
        struct Lost;
        impl Backend for Lost {
            fn restart_required(&self) -> bool {
                true
            }
            fn supports(&self, _: &Operation) -> bool {
                false
            }
            fn command(&mut self, _: BackendCommand) {}
            fn tick(&mut self) {}
            fn poll(&mut self) -> Option<BackendEvent> {
                None
            }
        }
        let (entered, waiting) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let (done, dropped) = mpsc::channel();
        let control = std::thread::spawn(move || {
            let capabilities: Capabilities = Box::new(|_| false);
            let backend = ThreadedBackend::spawn(capabilities, move |worker| {
                worker.run(&mut Lost);
                entered.send(()).unwrap();
                gate.recv_timeout(Duration::from_secs(3)).unwrap();
            })
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while !backend.restart_required() {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            let owner = Owner {
                trace: None,
                audio: None,
                target: SelectionTarget::Independent {
                    outputs: vec![OutputId::new("drop-test").unwrap()],
                },
                renderer: None,
                settings: settings::GeneralSettings::default(),
                backend: Some(backend),
                retirement: None,
                failed: VecDeque::new(),
                observed: false,
                shutdown_failed: false,
                surface_transfer: SurfaceTransfer::None,
                handoff: None,
            };
            drop(owner);
            done.send(()).unwrap();
        });
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(
            dropped.recv_timeout(Duration::from_millis(40)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        release.send(()).unwrap();
        dropped.recv_timeout(Duration::from_secs(3)).unwrap();
        control.join().unwrap();
    }
}
