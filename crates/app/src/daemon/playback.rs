//! Product desktop playback activation. Settings metadata precedes any render owner.
use super::threaded_backend::{RenderWorker, ShutdownReceipt, ShutdownState, ThreadedBackend};
use super::{Backend, BackendCommand, BackendEvent, Clock, Execution, SettingsExecution};
use crate::render::scene_backend::{
    SceneBackend, SceneCatalog, SharedSceneHost,
    av_trace::{self, AvTrace},
};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};
use wallpaperengine_media::audio_runtime::AudioClient;
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::{
    Dispatch, Ledger, StateHub,
    settings::{self, SettingsStore},
};
use wallpaperengine_scene::{Budget, Preparation};

type Capabilities = Box<dyn Fn(&Operation) -> bool>;

const MAX_GROUPS: usize = 16;
const MAX_GROUP_OUTPUTS: usize = 16;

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
        } => Some(outputs),
        _ => None,
    }
}

pub fn supported(operation: &Operation) -> bool {
    match operation {
        Operation::Select { target, wallpaper } => {
            let size = target.outputs().len();
            (match target {
                SelectionTarget::Independent { .. } => size == 1,
                SelectionTarget::Span { .. } => (2..=MAX_GROUP_OUTPUTS).contains(&size),
            }) && SceneCatalog::product().supports(wallpaper)
        }
        Operation::Stop { .. }
        | Operation::Resume { .. }
        | Operation::Retry { .. }
        | Operation::SetProperty { .. } => outputs(operation)
            .is_some_and(|outputs| (1..=MAX_GROUP_OUTPUTS).contains(&outputs.len())),
        Operation::Cancel { .. } | Operation::RetrySave { .. } => true,
        _ => false,
    }
}

fn supports_with_audio(operation: &Operation, has_audio: bool) -> bool {
    supported(operation)
        && (has_audio
            || !matches!(operation, Operation::Select { wallpaper, .. } if wallpaper.playback.audio_enabled))
}

fn group_target(snapshot: &settings::Snapshot, output: &OutputId) -> SelectionTarget {
    match snapshot
        .assignments
        .get(output)
        .map(|assignment| &assignment.ownership)
    {
        Some(ownership @ settings::Ownership::Span { .. }) => SelectionTarget::Span {
            outputs: snapshot
                .assignments
                .iter()
                .filter(|(_, assignment)| &assignment.ownership == ownership)
                .map(|(output, _)| output.clone())
                .collect(),
        },
        _ => SelectionTarget::Independent {
            outputs: vec![output.clone()],
        },
    }
}

type Groups = BTreeMap<Vec<OutputId>, Group>;
struct Group {
    execution: SettingsExecution<Owner>,
    state: StateHub,
}

/// Configuration-directory selection does not inspect playback or display devices.
pub fn settings_directory() -> io::Result<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(path) if Path::new(&path).is_absolute() => PathBuf::from(path),
        _ => PathBuf::from(
            std::env::var_os("HOME")
                .ok_or_else(|| io::Error::other("HOME or absolute XDG_CONFIG_HOME is required"))?,
        )
        .join(".config"),
    };
    if !base.is_absolute() {
        return Err(io::Error::other("configuration directory must be absolute"));
    }
    std::fs::create_dir_all(&base)?;
    Ok(base.join("linux-wallpaperengine"))
}

pub struct Playback {
    audio: Option<AudioClient>,
    store: SettingsStore,
    snapshot: settings::Snapshot,
    groups: Groups,
    retired: Vec<Group>,
    renderer: Option<RenderOwner>,
    activation_error: Option<String>,
    failed: Vec<Dispatch>,
    cancel_dispatches: Vec<(Dispatch, RequestKey)>,
    failed_keys: Vec<RequestKey>,
    restore: bool,
    metadata: Option<Metadata>,
    next_read: Instant,
    metadata_error: Option<ProtocolError>,
    publication_error: Option<ProtocolError>,
}
impl Playback {
    /// Called only after the socket lock, before the control loop.
    pub fn open(directory: impl AsRef<Path>, restore: bool) -> io::Result<Self> {
        let store = SettingsStore::open(directory.as_ref()).map_err(io::Error::other)?;
        let metadata =
            Metadata::new(SettingsStore::open(directory.as_ref()).map_err(io::Error::other)?)?;
        let snapshot = store.read().map_err(io::Error::other)?;
        Ok(Self {
            audio: None,
            store,
            snapshot,
            groups: BTreeMap::new(),
            retired: Vec::new(),
            renderer: None,
            activation_error: None,
            failed: vec![],
            cancel_dispatches: vec![],
            failed_keys: vec![],
            restore,
            metadata: Some(metadata),
            next_read: Instant::now(),
            metadata_error: None,
            publication_error: None,
        })
    }
    pub fn with_audio_client(mut self, audio: AudioClient) -> Self {
        self.audio = Some(audio);
        self
    }
    fn target(&self, operation: &Operation) -> Option<SelectionTarget> {
        if let Operation::Select { target, .. } = operation {
            return Some(target.clone());
        }
        let outputs = outputs(operation)?;
        if matches!(
            operation,
            Operation::Stop { .. } | Operation::SetProperty { .. }
        ) {
            let mut key = outputs.to_vec();
            key.sort_unstable();
            if let Some(group) = self.groups.get(&key) {
                return Some(group.execution.backend().target.clone());
            }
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

    fn route(&self, operation: &Operation) -> Option<Vec<OutputId>> {
        if let Operation::Cancel { target } | Operation::RetrySave { target, .. } = operation {
            return self
                .groups
                .iter()
                .find(|(_, group)| group.execution.handles(target))
                .map(|(key, _)| key.clone());
        }
        self.target(operation)
            .map(|target| Self::group_key(&target))
    }

    fn activate(&mut self, target: SelectionTarget, restore: bool) -> io::Result<()> {
        let key = Self::group_key(&target);
        if self.groups.contains_key(&key) {
            return Ok(());
        }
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
        self.groups.insert(key, Group { execution, state });
        Ok(())
    }

    fn ensure_renderer(&mut self) -> io::Result<()> {
        if self.renderer.is_none() {
            self.renderer = Some(RenderOwner::start()?);
        }
        Ok(())
    }

    fn retire_group(&mut self, key: &[OutputId]) {
        let mut group = self.groups.remove(key).expect("existing group");
        group.execution.begin_retirement();
        self.retired.push(group);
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
                error: None,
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
    fn publish(&self, hub: &mut StateHub) -> Result<(), ErrorCode> {
        let mut outputs = self.metadata_outputs()?;
        let mut sessions = Vec::new();
        for group in self.groups.values() {
            let snapshot = group.state.snapshot();
            for output in &snapshot.outputs {
                let mut output = output.clone();
                if let Some(metadata) = outputs.get(&output.output_id) {
                    output.saved = metadata.saved.clone();
                    output.saved_intent = metadata.saved_intent;
                    output.request_generation =
                        output.request_generation.max(metadata.request_generation);
                }
                outputs.insert(output.output_id.clone(), output);
            }
            sessions.extend(snapshot.sessions.iter().cloned());
        }
        let outputs = outputs.into_values().collect::<Vec<_>>();
        let current = hub.snapshot();
        if current.outputs != outputs
            || current.sessions != sessions
            || current.config_generation != self.snapshot.generation
        {
            super::publish_state(hub, self.snapshot.generation, outputs, sessions)?;
        }
        Ok(())
    }
}
impl Execution for Playback {
    fn shutdown(&mut self) -> io::Result<()> {
        let mut result = Ok(());
        for group in self.groups.values_mut().chain(&mut self.retired) {
            result = group.execution.shutdown().and(result);
        }
        self.groups.clear();
        self.retired.clear();
        if let Some(renderer) = self.renderer.take() {
            result = renderer.shutdown().and(result);
        }
        result
    }

    fn restart_required(&self) -> bool {
        self.groups
            .values()
            .chain(&self.retired)
            .any(|group| group.execution.restart_required())
    }

    fn supports(&self, operation: &Operation) -> bool {
        if !supports_with_audio(operation, self.audio.is_some()) {
            return false;
        }
        match operation {
            Operation::Cancel { .. } | Operation::RetrySave { .. } => true,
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
                                && SceneCatalog::product().supports(&assignment.wallpaper)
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
        if self.metadata_error.is_some()
            || self.activation_error.is_some()
            || self.restart_required()
        {
            return Err(ErrorCode::Io);
        }
        if matches!(operation, Operation::RetrySave { .. }) && self.route(operation).is_none() {
            return Err(ErrorCode::StaleGeneration);
        }
        if let Some(key) = self.route(operation) {
            if let Some(group) = self.groups.get(&key) {
                return group.execution.admission(operation);
            }
            if matches!(operation, Operation::SetProperty { .. }) {
                return Err(ErrorCode::NotFound);
            }
            if self.groups.len() + self.retired.len() >= 2 * MAX_GROUPS {
                return Err(ErrorCode::CapacityExceeded);
            }
            if self.groups.len() >= MAX_GROUPS
                && self
                    .groups
                    .values()
                    .all(|group| !group.execution.evictable())
            {
                return Err(ErrorCode::CapacityExceeded);
            }
            if self.groups.iter().any(|(other, group)| {
                !group.execution.idle() && key.iter().any(|output| other.contains(output))
            }) {
                return Err(ErrorCode::UnsupportedOperation);
            }
            if key.iter().any(|output| {
                !group_target(&self.snapshot, output)
                    .outputs()
                    .iter()
                    .all(|member| key.contains(member))
            }) {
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
        self.publication_error
            .clone()
            .or_else(|| self.metadata_error.clone())
            .or_else(|| {
                self.groups
                    .values()
                    .find_map(|group| group.execution.state_error())
            })
    }

    fn admitted(&mut self, key: RequestKey, operation: Operation) {
        let Some(route) = self.route(&operation) else {
            if !matches!(operation, Operation::Cancel { .. }) {
                self.failed_keys.push(key);
            }
            return;
        };
        if matches!(
            operation,
            Operation::Select { .. } | Operation::Resume { .. } | Operation::Retry { .. }
        ) && let Err(error) = self.ensure_renderer()
        {
            self.activation_error = Some(error.to_string());
            self.failed_keys.push(key);
            return;
        }
        if !self.groups.contains_key(&route) {
            let target = self.target(&operation).expect("new playback target");
            let overlapping: Vec<_> = self
                .groups
                .iter()
                .filter(|(outputs, group)| {
                    group.execution.idle() && outputs.iter().any(|output| route.contains(output))
                })
                .map(|(outputs, _)| outputs.clone())
                .collect();
            for outputs in overlapping {
                self.retire_group(&outputs);
            }
            if self.groups.len() == MAX_GROUPS {
                if let Some(idle) = self
                    .groups
                    .iter()
                    .find(|(_, group)| group.execution.evictable())
                    .map(|(key, _)| key.clone())
                {
                    self.retire_group(&idle);
                }
            }
            if let Err(error) = self.activate(target, false) {
                self.activation_error = Some(error.to_string());
                self.failed_keys.push(key);
                return;
            }
        }
        let group = self.groups.get_mut(&route).expect("active playback group");
        if let Some(renderer) = &self.renderer {
            group.execution.backend_mut().renderer = Some(renderer.registration());
        }
        group.execution.admitted(key, operation);
    }

    fn start(&mut self, dispatch: Dispatch) {
        if let Some(index) = self.failed_keys.iter().position(|key| *key == dispatch.key) {
            self.failed_keys.swap_remove(index);
        } else if let Some(group) = self
            .groups
            .values_mut()
            .find(|group| group.execution.handles(&dispatch.key))
        {
            group.execution.start(dispatch);
            return;
        }
        if let Operation::Cancel { target } = &dispatch.operation {
            let target = target.clone();
            self.cancel_dispatches.push((dispatch, target));
        } else {
            self.failed.push(dispatch);
        }
    }

    fn tick(
        &mut self,
        ledger: &mut Ledger<Clock>,
        hub: &mut StateHub,
    ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
        self.retired.retain(|group| !group.execution.retired());
        if let Some(metadata) = &self.metadata {
            if let Ok(snapshot) = metadata.replies.try_recv() {
                match snapshot {
                    Ok(snapshot) => {
                        self.metadata_error = None;
                        if snapshot.generation > self.snapshot.generation {
                            self.snapshot = snapshot;
                        }
                    }
                    Err(error) => {
                        self.metadata_error = Some(ProtocolError {
                            code: ErrorCode::Io,
                            message: error.to_string(),
                        })
                    }
                }
            }
            if Instant::now() >= self.next_read {
                let _ = metadata.requests.try_send(());
                self.next_read = Instant::now() + Duration::from_millis(100);
            }
        }
        if std::mem::take(&mut self.restore) {
            let targets = self
                .snapshot
                .assignments
                .iter()
                .filter(|(id, assignment)| {
                    self.snapshot.intents.get(*id) != Some(&settings::PlaybackIntent::Stopped)
                        && (self.audio.is_some() || !assignment.wallpaper.playback.audio_enabled)
                        && SceneCatalog::product().supports(&assignment.wallpaper)
                })
                .map(|(id, _)| {
                    let target = group_target(&self.snapshot, id);
                    (Self::group_key(&target), target)
                })
                .collect::<BTreeMap<_, _>>();
            if !targets.is_empty()
                && targets.len() <= MAX_GROUPS
                && targets.keys().all(|key| key.len() <= MAX_GROUP_OUTPUTS)
            {
                self.ensure_renderer().map_err(|_| ErrorCode::Io)?;
                for target in targets.into_values() {
                    self.activate(target, true).map_err(|_| ErrorCode::Io)?;
                }
            }
        }
        let mut result = Vec::new();
        for group in self.groups.values_mut() {
            match group.execution.tick(ledger, &mut group.state) {
                Ok(completions) => result.extend(completions),
                Err(code) if result.is_empty() => return Err(code),
                Err(_) => break,
            }
            let visible = group.execution.visible_snapshot();
            if visible.generation > self.snapshot.generation {
                self.snapshot = visible.clone();
            }
        }
        self.publication_error = self.publish(hub).err().map(|code| ProtocolError {
            code,
            message: "desktop playback state exceeds publication capacity".into(),
        });
        result.extend(self.failed.drain(..).filter_map(|dispatch| {
            ledger.complete(
                &dispatch.token,
                TerminalOutcome::Failed {
                    error: ProtocolError {
                        code: ErrorCode::Io,
                        message: "playback request could not be dispatched".into(),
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

struct RenderGroup {
    target: SelectionTarget,
    settings: settings::GeneralSettings,
    audio: Option<AudioClient>,
    worker: RenderWorker,
}

#[derive(Clone)]
struct RenderRegistration {
    thread: std::thread::Thread,
    sender: mpsc::SyncSender<RenderGroup>,
}

struct RenderOwner {
    registration: Option<RenderRegistration>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl RenderOwner {
    fn start() -> io::Result<Self> {
        let (sender, incoming) = mpsc::sync_channel::<RenderGroup>(MAX_GROUPS);
        let join = std::thread::Builder::new()
            .name("wayland-render".into())
            .spawn(move || {
                let configuration = std::cell::OnceCell::<RenderConfiguration>::new();
                let mut groups = Vec::<(LazyScene<'_>, RenderWorker)>::new();
                let mut disconnected = false;
                loop {
                    match incoming.try_recv() {
                        Ok(group) => groups.push((
                            LazyScene {
                                audio: group.audio,
                                configuration: &configuration,
                                backend: None,
                                target: group.target,
                                settings: group.settings,
                                events: VecDeque::new(),
                            },
                            group.worker,
                        )),
                        Err(mpsc::TryRecvError::Disconnected) => disconnected = true,
                        Err(mpsc::TryRecvError::Empty) => (),
                    }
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
                    if disconnected && groups.is_empty() {
                        break;
                    }
                    std::thread::park_timeout(Duration::from_millis(1));
                }
            })?;
        Ok(Self {
            registration: Some(RenderRegistration {
                thread: join.thread().clone(),
                sender,
            }),
            join: Some(join),
        })
    }

    fn registration(&self) -> RenderRegistration {
        self.registration
            .as_ref()
            .expect("running render thread")
            .clone()
    }

    fn shutdown(mut self) -> io::Result<()> {
        self.registration.take();
        self.join
            .take()
            .unwrap()
            .join()
            .map_err(|_| io::Error::other("shared render thread failed"))
    }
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
}
impl Owner {
    fn spawn(&mut self) -> io::Result<()> {
        let renderer = self
            .renderer
            .as_ref()
            .ok_or_else(|| io::Error::other("render thread unavailable"))?;
        let capabilities: Capabilities = Box::new(supported);
        let (backend, worker) = ThreadedBackend::pair(capabilities, renderer.thread.clone());
        renderer
            .sender
            .try_send(RenderGroup {
                target: self.target.clone(),
                settings: self.settings.clone(),
                audio: self.audio.clone(),
                worker,
            })
            .map_err(|_| io::Error::other("render registration queue unavailable"))?;
        renderer.thread.unpark();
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
                    eprintln!("render worker initialization failed: {error}");
                    self.failed
                        .push_back(BackendEvent::Failed { session: *session });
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
    settings: settings::GeneralSettings,
    events: VecDeque<BackendEvent>,
}
impl<'a> LazyScene<'a> {
    fn initialize(&mut self) -> wallpaperengine_platform::Result<()> {
        if self.configuration.get().is_none() {
            let cpu = Budget::new(usize::try_from(self.settings.cpu_active_bytes)?)?;
            let gpu = Budget::new(usize::try_from(self.settings.gpu_active_bytes)?)?;
            let config = wallpaperengine_scene::Config {
                queue_capacity: usize::try_from(self.settings.cpu_queue)?,
                queue_bytes: usize::try_from(self.settings.cpu_queue_bytes)?,
                unused_cache_bytes: usize::try_from(self.settings.cpu_cache_bytes)?,
                disk_bytes: self.settings.disk_cache_bytes,
                ..Default::default()
            };
            let service = Preparation::new(config, cpu.clone())?;
            let host = SharedSceneHost::connect(
                60,
                gpu.clone(),
                wallpaperengine_platform::gpu_cache::CacheLimits {
                    in_use_bytes: usize::try_from(self.settings.gpu_active_bytes)?,
                    unused_bytes: usize::try_from(self.settings.gpu_cache_bytes)?,
                    unused_programs: usize::try_from(self.settings.gpu_cache_programs)?,
                    ..Default::default()
                },
            )?;
            let _ = self.configuration.set((service, cpu, gpu, host));
        }
        let (service, cpu, gpu, host) = self.configuration.get().unwrap();
        let (mut backend, _) = SceneBackend::connect_shared(
            service,
            SceneCatalog::product(),
            self.target.outputs().to_vec(),
            cpu.clone(),
            gpu.clone(),
            host.clone(),
        )?;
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
                    eprintln!("render initialization failed: {error}");
                    self.events
                        .push_back(BackendEvent::Failed { session: *session });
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
    requests: mpsc::SyncSender<()>,
    replies: mpsc::Receiver<Result<settings::Snapshot, settings::StoreError>>,
}
impl Metadata {
    fn new(store: SettingsStore) -> io::Result<Self> {
        let (requests, receive) = mpsc::sync_channel(1);
        let (send, replies) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("settings-metadata".into())
            .spawn(move || {
                while receive.recv().is_ok() {
                    if send.send(store.read()).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { requests, replies })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                playback.groups.insert(
                    vec![output.clone()],
                    Group {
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
                            },
                        )?,
                    },
                );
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
