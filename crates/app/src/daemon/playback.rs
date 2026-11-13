//! Product Scene/Web activation. Settings metadata precedes any render owner.
use super::threaded_backend::{ShutdownState, ThreadedBackend};
use super::{Backend, BackendCommand, BackendEvent, Clock, Execution, SettingsExecution};
use crate::render::scene_backend::{
    SceneBackend, SceneCatalog,
    av_trace::{self, AvTrace},
};
use std::{
    cell::OnceCell,
    collections::VecDeque,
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

fn output(operation: &Operation) -> Option<&OutputId> {
    let outputs = match operation {
        Operation::Select {
            target: SelectionTarget::Independent { outputs },
            ..
        }
        | Operation::Stop {
            targets: Targets::Outputs { outputs },
        }
        | Operation::Resume {
            targets: Targets::Outputs { outputs },
        }
        | Operation::Retry {
            targets: Targets::Outputs { outputs },
        } => outputs,
        _ => return None,
    };
    (outputs.len() == 1).then(|| &outputs[0])
}
pub fn supported(operation: &Operation) -> bool {
    match operation {
        Operation::Select { wallpaper, .. } => {
            output(operation).is_some() && SceneCatalog::product().supports(wallpaper)
        }
        Operation::Stop { .. } | Operation::Resume { .. } | Operation::Retry { .. } => {
            output(operation).is_some()
        }
        Operation::Cancel { .. } | Operation::RetrySave { .. } => true,
        _ => false,
    }
}

fn supports_with_audio(operation: &Operation, has_audio: bool) -> bool {
    supported(operation)
        && (has_audio
            || !matches!(operation, Operation::Select { wallpaper, .. } if wallpaper.playback.audio_enabled))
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
    store: Option<SettingsStore>,
    snapshot: settings::Snapshot,
    execution: Option<SettingsExecution<Owner>>,
    pinned: Option<OutputId>,
    activation_error: Option<String>,
    failed: Vec<Dispatch>,
    failed_keys: Vec<RequestKey>,
    metadata_published: bool,
    restore: bool,
    metadata: Option<Metadata>,
    next_read: Instant,
    metadata_error: Option<ProtocolError>,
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
            store: Some(store),
            snapshot,
            execution: None,
            pinned: None,
            activation_error: None,
            failed: vec![],
            failed_keys: vec![],
            metadata_published: false,
            restore,
            metadata: Some(metadata),
            next_read: Instant::now(),
            metadata_error: None,
        })
    }
    pub fn with_audio_client(mut self, audio: AudioClient) -> Self {
        self.audio = Some(audio);
        self
    }
    fn audio_available(&self, operation: &Operation) -> bool {
        if self.audio.is_some() {
            return true;
        }
        match operation {
            Operation::Select { wallpaper, .. } => !wallpaper.playback.audio_enabled,
            Operation::Resume { .. } | Operation::Retry { .. } => {
                let snapshot = self
                    .execution
                    .as_ref()
                    .map_or(&self.snapshot, SettingsExecution::visible_snapshot);
                output(operation)
                    .and_then(|id| snapshot.assignments.get(id))
                    .is_none_or(|a| !a.wallpaper.playback.audio_enabled)
            }
            _ => true,
        }
    }
    fn activate(&mut self, output: OutputId, restore: bool) {
        let Some(store) = self.store.take() else {
            return;
        };
        self.metadata = None;
        let owner = Owner {
            trace: av_trace::optional("control").map(ControlAvTrace::new),
            audio: self.audio.clone(),
            output: output.clone(),
            settings: self.snapshot.general.clone(),
            backend: None,
            failed: VecDeque::new(),
            observed: false,
            shutdown_failed: false,
        };
        let result = if restore {
            SettingsExecution::new(output.clone(), store, owner).map(|mut execution| {
                execution.require_single_restore();
                execution
            })
        } else {
            SettingsExecution::dormant(output.clone(), store, owner, self.snapshot.clone())
        };
        match result {
            Ok(execution) => {
                self.execution = Some(execution);
            }
            Err(error) => self.activation_error = Some(error.to_string()),
        }
    }
    fn publish_metadata(&self, hub: &mut StateHub) -> Result<(), ErrorCode> {
        // Bound each expansion before retaining it; an offline span can otherwise
        // multiply a settings document into an unbounded wire snapshot.
        let ids = self
            .snapshot
            .assignments
            .keys()
            .chain(self.snapshot.intents.keys())
            .collect::<std::collections::BTreeSet<_>>();
        let mut outputs = Vec::new();
        let mut bytes: usize = 64 * 1024;
        for id in ids {
            let saved = match self.snapshot.assignments.get(id) {
                None => None,
                Some(assignment) => {
                    let target = match &assignment.ownership {
                        settings::Ownership::Independent => SelectionTarget::Independent {
                            outputs: vec![id.clone()],
                        },
                        settings::Ownership::Span { .. } => {
                            let members = self
                                .snapshot
                                .assignments
                                .iter()
                                .filter(|(_, a)| a.ownership == assignment.ownership)
                                .map(|(id, _)| id)
                                .collect::<Vec<_>>();
                            let member_bytes = members
                                .iter()
                                .try_fold(0usize, |n, id| {
                                    serde_json::to_vec(id).map(|v| n.saturating_add(v.len()))
                                })
                                .map_err(|_| ErrorCode::InvalidMessage)?;
                            if member_bytes > MAX_BODY_BYTES / 2 {
                                return Err(ErrorCode::CapacityExceeded);
                            }
                            SelectionTarget::Span {
                                outputs: members.into_iter().cloned().collect(),
                            }
                        }
                    };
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
            outputs.push(state);
        }
        if hub.snapshot().outputs != outputs
            || hub.snapshot().config_generation != self.snapshot.generation
        {
            super::publish_state(hub, self.snapshot.generation, outputs, vec![])?;
        }
        Ok(())
    }
}
impl Execution for Playback {
    fn shutdown(&mut self) -> io::Result<()> {
        self.execution.as_mut().map_or(Ok(()), Execution::shutdown)
    }
    fn restart_required(&self) -> bool {
        self.execution
            .as_ref()
            .is_some_and(Execution::restart_required)
    }
    fn supports(&self, operation: &Operation) -> bool {
        if !self.audio_available(operation) {
            return false;
        }
        if let Some(execution) = &self.execution {
            if self.pinned.is_some() || output(operation).is_none() {
                return execution.supports(operation);
            }
        }
        if !supported(operation) {
            return false;
        }
        match operation {
            Operation::Select { .. } | Operation::Stop { .. } => true,
            Operation::Resume { .. } | Operation::Retry { .. } => {
                let snapshot = self
                    .execution
                    .as_ref()
                    .map_or(&self.snapshot, SettingsExecution::visible_snapshot);
                if matches!(operation, Operation::Retry { .. })
                    && output(operation).is_some_and(|id| {
                        snapshot.intents.get(id) == Some(&settings::PlaybackIntent::Stopped)
                    })
                {
                    return false;
                }
                output(operation)
                    .and_then(|id| snapshot.assignments.get(id))
                    .is_some_and(|a| {
                        a.ownership == settings::Ownership::Independent
                            && SceneCatalog::product().supports(&a.wallpaper)
                    })
            }
            _ => false,
        }
    }
    fn admission(&self, operation: &Operation) -> Result<(), ErrorCode> {
        if !self.audio_available(operation) {
            return Err(ErrorCode::UnsupportedOperation);
        }
        let snapshot = self
            .execution
            .as_ref()
            .map_or(&self.snapshot, SettingsExecution::visible_snapshot);
        if output(operation)
            .and_then(|id| snapshot.assignments.get(id))
            .is_some_and(|a| a.ownership != settings::Ownership::Independent)
        {
            return Err(ErrorCode::UnsupportedOperation);
        }
        if let Some(execution) = &self.execution {
            if self.pinned.is_some() || execution.supports(operation) {
                return execution.admission(operation);
            }
            if !execution.can_retarget_dormant() {
                return Err(ErrorCode::CapacityExceeded);
            }
        }
        if self.metadata_error.is_some() {
            return Err(ErrorCode::Io);
        }
        if self.activation_error.is_some() {
            return Err(ErrorCode::Io);
        }
        // Same bounded output/assignment publication contract as SettingsExecution.
        if matches!(operation, Operation::Select { target, wallpaper } if !super::execution::assignment_fits(&Assignment { target: target.clone(), wallpaper: wallpaper.clone() }))
            || output(operation)
                .is_some_and(|o| serde_json::to_vec(o).map_or(true, |s| s.len() > 4096))
        {
            return Err(ErrorCode::CapacityExceeded);
        }
        Ok(())
    }
    fn state_error(&self) -> Option<ProtocolError> {
        self.execution
            .as_ref()
            .and_then(Execution::state_error)
            .or_else(|| self.metadata_error.clone())
    }
    fn admitted(&mut self, key: RequestKey, operation: Operation) {
        if self.execution.is_none() {
            self.activate(output(&operation).expect("supported output").clone(), false);
        }
        if let Some(execution) = &mut self.execution {
            if self.pinned.is_none() {
                if let Some(output) = output(&operation) {
                    if execution
                        .retarget_dormant(output.clone(), |owner| owner.output = output.clone())
                        .is_err()
                    {
                        self.failed_keys.push(key);
                        return;
                    }
                    if matches!(
                        operation,
                        Operation::Select { .. }
                            | Operation::Resume { .. }
                            | Operation::Retry { .. }
                    ) {
                        self.pinned = Some(output.clone());
                    }
                }
            }
            execution.admitted(key, operation);
        }
    }
    fn start(&mut self, dispatch: Dispatch) {
        if let Some(index) = self.failed_keys.iter().position(|key| *key == dispatch.key) {
            self.failed_keys.swap_remove(index);
            self.failed.push(dispatch);
        } else if let Some(execution) = &mut self.execution {
            execution.start(dispatch);
        } else {
            self.failed.push(dispatch);
        }
    }
    fn tick(
        &mut self,
        ledger: &mut Ledger<Clock>,
        hub: &mut StateHub,
    ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
        if let Some(metadata) = &self.metadata {
            if let Ok(snapshot) = metadata.replies.try_recv() {
                match snapshot {
                    Ok(snapshot) => {
                        self.metadata_error = None;
                        if snapshot.generation != self.snapshot.generation {
                            self.snapshot = snapshot;
                            self.metadata_published = false;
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
        if std::mem::take(&mut self.restore) && self.execution.is_none() {
            let playing = self
                .snapshot
                .assignments
                .iter()
                .filter(|(id, _)| {
                    self.snapshot.intents.get(*id) != Some(&settings::PlaybackIntent::Stopped)
                })
                .collect::<Vec<_>>();
            if let [(id, assignment)] = playing.as_slice() {
                if (self.audio.is_some() || !assignment.wallpaper.playback.audio_enabled)
                    && assignment.ownership == settings::Ownership::Independent
                    && SceneCatalog::product().supports(&assignment.wallpaper)
                {
                    self.activate((*id).clone(), true);
                }
            }
        }
        let mut result = if let Some(execution) = &mut self.execution {
            let result = execution.tick(ledger, hub)?;
            if self.pinned.is_none() {
                self.pinned = execution.restored_output();
            }
            result
        } else {
            if !self.metadata_published {
                if let Err(code) = self.publish_metadata(hub) {
                    self.metadata_error = Some(ProtocolError {
                        code,
                        message: "saved metadata exceeds publication capacity".into(),
                    });
                    return Err(code);
                }
                self.metadata_published = true;
            }
            vec![]
        };
        result.extend(self.failed.drain(..).filter_map(|dispatch| {
            ledger.complete(
                &dispatch.token,
                TerminalOutcome::Failed {
                    error: ProtocolError {
                        code: ErrorCode::Io,
                        message: "execution worker initialization failed".into(),
                    },
                    effect: FailureEffect::Unchanged,
                },
            )
        }));
        Ok(result)
    }
}

struct ControlAvTrace {
    writer: AvTrace,
    pending: [Option<(wallpaperengine_runtime::session::SessionId, wallpaperengine_runtime::session::Mix)>; 2],
}

impl ControlAvTrace {
    fn new(writer: AvTrace) -> Self {
        Self { writer, pending: [None, None] }
    }

    fn record(&mut self, command: &BackendCommand) {
        if let BackendCommand::Prepare { session, generation, .. } = command {
            self.writer.record("control_prepare", || serde_json::json!({
                "session": format_args!("{session:?}").to_string(),
                "generation": generation.0,
            }));
        }
        if let BackendCommand::Mix { session, mix } = command {
            let item = (*session, *mix);
            if let Some(slot) = self.pending.iter_mut().find(|slot| slot.is_some_and(|entry| entry.0 == *session)) {
                *slot = Some(item);
            } else if let Some(slot) = self.pending.iter_mut().find(|slot| slot.is_none()) {
                *slot = Some(item);
            } else {
                self.writer.record("control_mix_incomplete", || serde_json::json!({}));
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

/// Control-side lazy transport; no native values cross the owning closure.
struct Owner {
    trace: Option<ControlAvTrace>,
    audio: Option<AudioClient>,
    output: OutputId,
    settings: settings::GeneralSettings,
    backend: Option<ThreadedBackend<Capabilities>>,
    failed: VecDeque<BackendEvent>,
    observed: bool,
    shutdown_failed: bool,
}
impl Owner {
    fn spawn(&mut self) -> io::Result<()> {
        let output = self.output.clone();
        let caps_output = output.clone();
        let settings = self.settings.clone();
        let audio = self.audio.clone();
        let has_audio = audio.is_some();
        let capabilities: Capabilities = Box::new(move |op| {
            supports_with_audio(op, has_audio)
                && crate::daemon::playback::output(op).is_none_or(|o| *o == caps_output)
        });
        self.backend = Some(ThreadedBackend::spawn(capabilities, move |worker| {
            let service = OnceCell::new();
            let mut lazy = LazyScene {
                audio,
                service: &service,
                backend: None,
                output,
                settings,
                events: VecDeque::new(),
            };
            worker.run(&mut lazy);
            drop(lazy);
            drop(service);
        })?);
        Ok(())
    }
}
impl Backend for Owner {
    fn shutdown(&mut self) -> io::Result<()> {
        if let Some(backend) = self.backend.take() {
            let receipt = backend.shutdown();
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
    }
    fn supports(&self, op: &Operation) -> bool {
        supports_with_audio(op, self.audio.is_some())
            && output(op).is_none_or(|o| *o == self.output)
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
                    trace.writer.record("control_ready", || serde_json::json!({
                        "session": format_args!("{session:?}").to_string(),
                    }));
                }
                Some(BackendEvent::Presented { session }) => {
                    trace.writer.record("control_presented", || serde_json::json!({
                        "session": format_args!("{session:?}").to_string(),
                    }));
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
        if self.backend.is_some() {
            if let Err(error) = self.shutdown() {
                eprintln!("{error}");
            }
        }
    }
}
struct LazyScene<'a> {
    audio: Option<AudioClient>,
    service: &'a OnceCell<(Preparation, Budget, Budget)>,
    backend: Option<SceneBackend<'a>>,
    output: OutputId,
    settings: settings::GeneralSettings,
    events: VecDeque<BackendEvent>,
}
impl<'a> LazyScene<'a> {
    fn initialize(&mut self) -> wallpaperengine_platform::Result<()> {
        if self.service.get().is_none() {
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
            let _ = self.service.set((service, cpu, gpu));
        }
        let (service, cpu, gpu) = self.service.get().unwrap();
        let (mut backend, _) = SceneBackend::connect(
            service,
            SceneCatalog::product(),
            self.output.clone(),
            cpu.clone(),
            gpu.clone(),
            None,
        )?;
        if let Some(audio) = &self.audio {
            backend.set_audio_client(audio.clone());
        }
        backend.configure_cache(wallpaperengine_platform::gpu_cache::CacheLimits {
            in_use_bytes: usize::try_from(self.settings.gpu_active_bytes)?,
            unused_bytes: usize::try_from(self.settings.gpu_cache_bytes)?,
            unused_programs: usize::try_from(self.settings.gpu_cache_programs)?,
            ..Default::default()
        })?;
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
                playback.execution = Some(SettingsExecution::new(
                    output.clone(),
                    playback.store.take().unwrap(),
                    Owner {
                        trace: None,
                        audio: None,
                        output,
                        settings: settings::GeneralSettings::default(),
                        backend: Some(backend),
                        failed: VecDeque::new(),
                        observed: false,
                        shutdown_failed: false,
                    },
                )?);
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
                output: OutputId::new("drop-test").unwrap(),
                settings: settings::GeneralSettings::default(),
                backend: Some(backend),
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
