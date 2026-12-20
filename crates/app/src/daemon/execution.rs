//! Settings and transition integration for one playback group.
use super::{Clock, Execution};
mod playlist;
use crate::playlist::playback::Cursor;
use playlist::PlaylistState;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::{self, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::{
    session::{
        self, Action, AttemptGeneration, Persistence, Request, SaveResult, SaveToken,
        SavedPlayback, SessionLease, Transition,
    },
    settings::{AcceptedChange, Change, SettingsStore, StoreError},
    *,
};
type NativeId = session::SessionId;
pub(super) type SettingsRead = Result<Arc<settings::Snapshot>, Arc<StoreError>>;
// Two complete assignments (saved/displayed) plus a reserved 64 KiB for the
// single output, at most two sessions, diagnostic text and every wire envelope.
const MAX_ASSIGNMENT_BYTES: usize = (MAX_BODY_BYTES - 64 * 1024) / 2;
const MAX_OUTPUT_JSON_BYTES: usize = 4096;
const CAPACITY: usize = 160; // all queued + executing Ledger lanes

// Leave room for assignments and other metadata in a state frame.
pub(crate) fn bounded_failure_reason(reason: &str) -> &str {
    let mut end = reason.len().min(2048);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    &reason[..end]
}

/// When installed in SettingsExecution, methods run on control and must not block,
/// except terminal shutdown after serving ends.
/// Native implementations may instead run inside ThreadedBackend. Ready means a renderable
/// first frame; Presented acknowledges the final frame/gain; Released means all
/// callbacks and native resources have been reclaimed, including failed loads.
/// IDs are process-unique. Delayed events for retired IDs are ignored.
pub trait Backend {
    fn begin_retirement(&mut self) {}
    fn retired(&self) -> bool {
        true
    }
    /// Terminal owner reclamation after serving; unlike tick, this may block.
    /// Repeated calls must not repeat reclamation or lose a failed outcome.
    fn shutdown(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Whether a live output has actually been observed (independent of routing eligibility).
    fn output_observed(&self) -> bool {
        true
    }
    /// Side-effect-free health check; known owner loss forbids new apply/save work.
    fn restart_required(&self) -> bool {
        false
    }
    fn supports(&self, operation: &Operation) -> bool;
    /// Current durable settings, supplied before Prepare; must not perform I/O.
    fn configure(&mut self, _: &settings::GeneralSettings) {}
    fn command(&mut self, command: BackendCommand);
    /// Publish one complete control tick; default backends execute commands inline.
    fn flush(&mut self) {}
    fn tick(&mut self);
    fn poll(&mut self) -> Option<BackendEvent>;
}
#[derive(Debug)]
pub enum BackendCommand {
    Prepare {
        session: NativeId,
        generation: RequestGeneration,
        wallpaper: Box<Wallpaper>,
    },
    Stop {
        session: NativeId,
    },
    Mix {
        session: NativeId,
        mix: session::Mix,
    },
    Pause {
        session: NativeId,
        paused: bool,
    },
    Present {
        session: NativeId,
    },
    SetProperty {
        session: NativeId,
        request: RequestKey,
        property: RawProperty,
    },
    SetProperties {
        session: NativeId,
        request: RequestKey,
        properties: Vec<Property>,
    },
}
#[derive(Debug)]
pub enum BackendEvent {
    Identified {
        session: NativeId,
        workshop_id: WorkshopId,
    },
    /// The output owner's fullscreen policy changed. Applied to transition and playlist clocks.
    PauseChanged {
        paused: bool,
    },
    /// Must precede events for sessions retired by this loss.
    OutputsLost,
    /// Old cleanup and new surface configure have both completed.
    OutputsReconnected,
    /// Some members of a live span lost or regained their output surfaces.
    OutputsChanged {
        missing: Vec<OutputId>,
    },
    /// Owner cannot prove cleanup. Stop this execution and restart with a new boot ID.
    OwnerLost,
    Ready {
        session: NativeId,
    },
    Presented {
        session: NativeId,
    },
    Failed {
        session: NativeId,
        reason: String,
    },
    Released {
        session: NativeId,
    },
    PropertyUpdated {
        request: RequestKey,
        result: Result<(), ProtocolError>,
    },
}
#[derive(Debug)]
enum Ticket {
    Local(RequestKey),
    Follow(AttemptGeneration),
    GroupStop,
}
enum Job {
    Playlist(NativeId, Box<Wallpaper>),
    PlaylistItem(NativeId, Cursor),
    Read,
    Latest(RequestKey),
    Reconnect(u64),
    FollowGate(RequestKey, ConfigGeneration, Arc<AcceptedChange>),
    Accept(RequestKey, Change, BTreeSet<OutputId>),
    Check(AttemptGeneration, Arc<AcceptedChange>),
    CheckFollow(AttemptGeneration, Box<SavedPlayback>, Vec<OutputId>),
    CheckStop(RequestKey, Arc<AcceptedChange>),
    Save(SaveToken, Arc<AcceptedChange>),
    SaveProperties(RequestKey, Box<Wallpaper>, Vec<RawProperty>, Vec<Property>),
}
enum Reply {
    Playlist(NativeId, io::Result<(Cursor, Box<Wallpaper>)>),
    Initial(Result<settings::Snapshot, StoreError>),
    Latest(RequestKey, Result<settings::Snapshot, StoreError>),
    Reconnect(u64, Result<settings::Snapshot, StoreError>),
    FollowGate(RequestKey, ConfigGeneration, Result<bool, StoreError>),
    StopChecked(RequestKey, Result<bool, StoreError>),
    Accepted(
        RequestKey,
        Result<Arc<AcceptedChange>, StoreError>,
        Option<Result<settings::Snapshot, StoreError>>,
    ),
    Checked(AttemptGeneration, Result<Option<u64>, StoreError>),
    Saved(Box<SaveReply>),
    Resolved(RequestKey, Box<Wallpaper>),
    PropertiesSaved(RequestKey, Result<settings::Snapshot, StoreError>),
}
fn prepare_playlist_item(
    store: &SettingsStore,
    cursor: Cursor,
) -> io::Result<(Cursor, Box<Wallpaper>)> {
    let wallpaper = cursor.wallpaper_with_properties(store)?;
    Ok((cursor, Box::new(wallpaper)))
}

struct SaveReply {
    token: SaveToken,
    result: Result<settings::Snapshot, StoreError>,
    visible: Option<Result<settings::Snapshot, StoreError>>,
    committed: Option<Box<settings::Snapshot>>,
}
struct Worker {
    send: Option<mpsc::SyncSender<Job>>,
    receive: Option<mpsc::Receiver<Reply>>,
    stopping: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    failed: bool,
}
impl Worker {
    fn new(store: SettingsStore) -> io::Result<Self> {
        let (send, jobs) = mpsc::sync_channel(CAPACITY);
        let (results, receive) = mpsc::sync_channel(CAPACITY);
        let stopping = Arc::new(AtomicBool::new(false));
        let stopped = stopping.clone();
        let thread = std::thread::Builder::new()
            .name("settings-control".into())
            .spawn(move || {
                if stopped.load(Ordering::Acquire)
                    || results.send(Reply::Initial(store.read())).is_err()
                {
                    return;
                }
                while let Ok(job) = jobs.recv() {
                    // Passing this check starts a job. Already started I/O is
                    // allowed to finish; queued jobs do not gain new side effects.
                    if stopped.load(Ordering::Acquire) {
                        break;
                    }
                    let reply = match job {
                        Job::Playlist(session, wallpaper) => Reply::Playlist(
                            session,
                            Cursor::load(*wallpaper)
                                .and_then(|cursor| prepare_playlist_item(&store, cursor)),
                        ),
                        Job::PlaylistItem(session, cursor) => {
                            Reply::Playlist(session, prepare_playlist_item(&store, cursor))
                        }
                        Job::FollowGate(key, g, token) => {
                            Reply::FollowGate(key, g, store.is_current(&token))
                        }
                        Job::Reconnect(epoch) => Reply::Reconnect(epoch, store.read()),
                        Job::Latest(key) => Reply::Latest(key, store.read()),
                        Job::Read => Reply::Initial(store.read()),
                        Job::SaveProperties(key, wallpaper, raw, typed) => Reply::PropertiesSaved(
                            key,
                            store
                                .save_properties(&wallpaper, &raw, &typed)
                                .and_then(|()| store.read()),
                        ),
                        Job::Accept(key, change, allowed_outputs) => {
                            if let Change::Switch { target, wallpaper } = &change {
                                let mut resolved = wallpaper.as_ref().clone();
                                if let Err(error) = store
                                    .resolve_selection(&mut resolved, target.outputs().iter().min())
                                {
                                    if results
                                        .send(Reply::Accepted(key, Err(error), None))
                                        .is_err()
                                    {
                                        break;
                                    }
                                    continue;
                                }
                                if results
                                    .send(Reply::Resolved(key.clone(), Box::new(resolved)))
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            let resume = matches!(change, Change::Resume { .. });
                            let result =
                                store.accept_within(change, &allowed_outputs).map(Arc::new);
                            let visible = matches!(result, Err(StoreError::DurabilityUnknown(_)))
                                .then(|| store.read());
                            if resume && result.is_ok() {
                                if results
                                    .send(Reply::Accepted(key.clone(), result, visible))
                                    .is_err()
                                {
                                    break;
                                }
                                Reply::Latest(key, store.read())
                            } else {
                                Reply::Accepted(key, result, visible)
                            }
                        }
                        Job::CheckStop(key, token) => {
                            Reply::StopChecked(key, store.is_current(&token))
                        }
                        Job::CheckFollow(g, expected, outputs) => Reply::Checked(
                            g,
                            store.read().map(|s| {
                                let output = &outputs[0];
                                let actual = playback(&s, output);
                                (actual.generation >= expected.generation
                                    && same_saved_target(&actual, &expected)
                                    && matches_saved_outputs(&s, output, &outputs))
                                .then_some(s.general.fade_ms)
                            }),
                        ),
                        Job::Check(g, token) => Reply::Checked(
                            g,
                            store
                                .general_if_current(&token)
                                .map(|general| general.map(|general| general.fade_ms)),
                        ),
                        Job::Save(save, token) => {
                            let (result, committed) = match store.persist_with_receipt(&token) {
                                Ok(snapshot) => (Ok(snapshot), None),
                                Err(settings::PersistFailure { error, committed }) => {
                                    (Err(error), committed)
                                }
                            };
                            // The receipt is captured under the committing flock.
                            // A later read is always external, even for equal content.
                            let visible = matches!(result, Err(StoreError::DurabilityUnknown(_)))
                                .then(|| store.read());
                            Reply::Saved(Box::new(SaveReply {
                                token: save,
                                result,
                                visible,
                                committed,
                            }))
                        }
                    };
                    if results.send(reply).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            send: Some(send),
            receive: Some(receive),
            stopping,
            thread: Some(thread),
            failed: false,
        })
    }
    fn stop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        // Disconnect both ends before joining: a full reply queue or idle job
        // receive must not prevent the worker from leaving its loop.
        self.send.take();
        self.receive.take();
    }
    fn finish(&mut self) -> io::Result<()> {
        self.stop();
        if let Some(thread) = self.thread.take() {
            self.failed = thread.join().is_err();
        }
        if self.failed {
            Err(io::Error::other(
                "settings worker panicked; pending operation results are unknown",
            ))
        } else {
            Ok(())
        }
    }
    fn poll(&self) -> Option<Reply> {
        self.receive.as_ref()?.try_recv().ok()
    }
    fn unexpectedly_stopped(&self) -> bool {
        !self.stopping.load(Ordering::Acquire)
            && self
                .thread
                .as_ref()
                .is_some_and(|thread| thread.is_finished())
    }
    fn submit(&self, job: Job) -> Result<(), Box<Job>> {
        let Some(send) = &self.send else {
            return Err(Box::new(job));
        };
        send.try_send(job).map_err(|e| match e {
            mpsc::TrySendError::Full(job) | mpsc::TrySendError::Disconnected(job) => Box::new(job),
        })
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        if self.thread.is_some() {
            if let Err(error) = self.finish() {
                eprintln!("{error}");
            }
        }
    }
}
struct Work {
    key: RequestKey,
    operation: Operation,
    token: Option<CompletionToken>,
    accepted: Option<Arc<AcceptedChange>>,
    attempt: Option<AttemptGeneration>,
    property_target: Option<NativeId>,
    error: Option<ErrorCode>,
    saved: Option<ConfigGeneration>,
    stop_check: Option<bool>,
    stop_check_sent: bool,
    diagnostic: Option<String>,
    failure_logged: bool,
    durability_unknown: bool,
    playback: Option<SavedPlayback>,
}
struct PropertySync {
    request: RequestKey,
    session: NativeId,
    wallpaper: Wallpaper,
    remaining: usize,
}
struct RetrySave {
    key: RequestKey,
    attempt: AttemptGeneration,
    accepted: Arc<AcceptedChange>,
}
struct Follow {
    saved: SavedPlayback,
    local_frontier: Option<RequestKey>,
    playlist: Option<Cursor>,
}
struct Lease {
    lease: SessionLease,
    attempt: AttemptGeneration,
    stopping: bool,
    checking: bool,
    assignment: Assignment,
    source: WallpaperSource,
    workshop_id: Option<WorkshopId>,
    protocol_id: wallpaperengine_protocol::SessionId,
    error: Option<ProtocolError>,
    playlist: Option<PlaylistState>,
    playlist_pending: bool,
    request_generation: RequestGeneration,
}
impl Lease {
    fn log_failure(&self, request: Option<&RequestKey>, reason: &str) {
        log_wallpaper_failure(
            &self.source,
            self.workshop_id.as_ref(),
            format_args!(
                "outputs={:?} session={} request_generation={} request_id={:?}",
                self.assignment.target.outputs(),
                self.protocol_id.as_str(),
                self.request_generation.0,
                request.map(|key| key.request_id.as_str()),
            ),
            reason,
        );
    }
}

pub(crate) fn log_wallpaper_failure(
    source: &WallpaperSource,
    workshop_id: Option<&WorkshopId>,
    context: std::fmt::Arguments<'_>,
    reason: &str,
) {
    // A closed stderr stream or a full log filesystem cannot interrupt cleanup.
    let mut stderr = io::stderr().lock();
    let _ = match source {
        WallpaperSource::Workshop { id } => writeln!(
            stderr,
            "wallpaper failed {context} workshop_id={} reason={reason:?}",
            id.as_str(),
        ),
        WallpaperSource::Path { path } => {
            let installed_id =
                crate::discovery::installed_workshop_id(std::path::Path::new(path.as_str()))
                    .map(|id| id.to_string());
            if let Some(id) = workshop_id
                .map(WorkshopId::as_str)
                .or(installed_id.as_deref())
            {
                writeln!(
                    stderr,
                    "wallpaper failed {context} workshop_id={id} path={:?} reason={reason:?}",
                    path.as_str()
                )
            } else {
                writeln!(
                    stderr,
                    "wallpaper failed {context} path={:?} reason={reason:?}",
                    path.as_str()
                )
            }
        }
        WallpaperSource::Playlist {
            name, catalog_path, ..
        } => writeln!(
            stderr,
            "wallpaper failed {context} playlist={:?} catalog={:?} initial_workshop_id={:?} reason={reason:?}",
            name.as_str(),
            catalog_path.as_str(),
            workshop_id.map(WorkshopId::as_str),
        ),
    };
}
/// Coordinates settings and transitions for one independent output or span.
pub struct SettingsExecution<B, C = Clock> {
    output: OutputId,
    outputs: Vec<OutputId>,
    span: bool,
    backend: B,
    worker: Worker,
    transition: Transition<Ticket, C>,
    clock: C,
    work: Vec<Work>,
    property_update: Option<(RequestKey, SessionId)>,
    property_sync: Option<PropertySync>,
    leases: BTreeMap<NativeId, Lease>,
    latest: Option<RequestKey>,
    completions: Vec<ValidatedMessage>,
    terminal: Vec<(RequestKey, TerminalOutcome)>,
    visible: settings::Snapshot,
    published: Option<PublishedGroup>,
    initialized: bool,
    initial_read_pending: bool,
    next_initial_read: BootTimeMs,
    local_settings_poll: bool,
    metadata_read: Option<SettingsRead>,
    publication_error: Option<ProtocolError>,
    request_generation: RequestGeneration,
    error: Option<ProtocolError>,
    current_intent: PlaybackIntent,
    follow_cursor: settings::FollowCursor,
    following: BTreeMap<AttemptGeneration, Follow>,
    deferred_snapshot: Option<(settings::Snapshot, bool)>,
    pending_follow: Option<(SavedPlayback, bool)>,
    follow_gate: Option<(RequestKey, ConfigGeneration)>,
    saving: bool,
    reassignment_pending: bool,
    connected: bool,
    missing_outputs: Vec<OutputId>,
    retry_save: Option<RetrySave>,
    observed: Option<SavedPlayback>,
    read_error: Option<ProtocolError>,
    loss_pending: bool,
    reconnect_pending: bool,
    connection_epoch: u64,
    reconnect_read: Option<u64>,
    reconnect_wanted: bool,
    reconnect_origin: Option<RequestKey>,
    owner_lost: bool,
    follow_enabled: bool,
}
struct PublishedGroup {
    displayed: Option<NativeId>,
    state: Arc<Snapshot>,
}

impl<B, C> Drop for SettingsExecution<B, C> {
    fn drop(&mut self) {
        // Startup failures and unwinding can bypass explicit shutdown. Stop
        // admission before field drops begin potentially slow backend cleanup.
        self.worker.stop();
    }
}
impl<B: Backend> SettingsExecution<B> {
    /// Open/validate the store before constructing the render loop. All subsequent
    /// flock/read/fsync operations run on the bounded, single settings worker.
    pub fn new(output: OutputId, store: SettingsStore, backend: B) -> io::Result<Self> {
        Self::with_clock(output, store, backend, Clock(Instant::now()))
    }
    pub(crate) fn group(
        target: SelectionTarget,
        store: SettingsStore,
        backend: B,
        snapshot: settings::Snapshot,
        restore: bool,
    ) -> io::Result<Self> {
        let span = matches!(target, SelectionTarget::Span { .. });
        let mut execution = Self::with_outputs(
            target.outputs().to_vec(),
            span,
            store,
            backend,
            Clock(Instant::now()),
        )?;
        execution.local_settings_poll = false;
        if !restore {
            execution.observed = Some(playback(&snapshot, &execution.output));
            execution.visible = snapshot;
            execution.initialized = true;
            execution.publication_error = None;
            execution.follow_enabled = false;
        }
        Ok(execution)
    }
}
impl<B: Backend, C: MonotonicClock + Clone> SettingsExecution<B, C> {
    /// Use one monotonic clock for transition time and settings polling deadlines.
    /// Clones must observe the same nondecreasing timeline.
    pub fn with_clock(
        output: OutputId,
        store: SettingsStore,
        backend: B,
        clock: C,
    ) -> io::Result<Self> {
        Self::with_outputs(vec![output], false, store, backend, clock)
    }

    fn with_outputs(
        outputs: Vec<OutputId>,
        span: bool,
        store: SettingsStore,
        backend: B,
        clock: C,
    ) -> io::Result<Self> {
        let output = outputs
            .first()
            .ok_or_else(|| io::Error::other("empty playback group"))?
            .clone();
        if outputs.iter().any(|output| {
            serde_json::to_vec(output).map_or(true, |bytes| bytes.len() > MAX_OUTPUT_JSON_BYTES)
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "output ID exceeds 4096 JSON bytes of execution-state metadata",
            ));
        }
        let now = clock.now();
        Ok(Self {
            output,
            backend,
            worker: Worker::new(store)?,
            outputs,
            span,
            transition: Transition::new(clock.clone()),
            clock,
            work: vec![],
            property_update: None,
            property_sync: None,
            leases: BTreeMap::new(),
            latest: None,
            completions: vec![],
            terminal: vec![],
            visible: settings::Snapshot::default(),
            published: None,
            initialized: false,
            initial_read_pending: true,
            next_initial_read: now,
            local_settings_poll: true,
            metadata_read: None,
            publication_error: Some(ProtocolError {
                code: ErrorCode::Io,
                message: "initial settings read is pending; execution state is not yet available"
                    .into(),
            }),
            request_generation: RequestGeneration(0),
            error: None,
            current_intent: PlaybackIntent::Stopped,
            follow_cursor: settings::FollowCursor::default(),
            following: BTreeMap::new(),
            deferred_snapshot: None,
            pending_follow: None,
            follow_gate: None,
            saving: false,
            reassignment_pending: false,
            connected: true,
            missing_outputs: Vec::new(),
            retry_save: None,
            observed: None,
            read_error: None,
            loss_pending: false,
            reconnect_pending: false,
            connection_epoch: 0,
            reconnect_read: None,
            reconnect_wanted: false,
            reconnect_origin: None,
            owner_lost: false,
            follow_enabled: true,
        })
    }
    pub(crate) fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub(super) fn queue_settings_read(&mut self, read: SettingsRead) {
        self.metadata_read = Some(read);
    }
    pub(crate) fn backend(&self) -> &B {
        &self.backend
    }
    pub(crate) fn visible_snapshot(&self) -> &settings::Snapshot {
        &self.visible
    }
    pub(crate) fn idle(&self) -> bool {
        self.work.is_empty() && self.leases.is_empty() && !self.saving && self.following.is_empty()
    }
    pub(crate) fn evictable(&self) -> bool {
        self.idle() && self.retry_save.is_none()
    }
    pub(crate) fn reassignable(&self) -> bool {
        self.initialized
            && self.publication_error.is_none()
            && !self.restart_required()
            && !self.reassignment_pending
            && self.work.is_empty()
            && self.property_update.is_none()
            && self.property_sync.is_none()
            && !self.saving
            && self.following.is_empty()
            && self.pending_follow.is_none()
            && self.follow_gate.is_none()
            && self.deferred_snapshot.is_none()
            && !self.loss_pending
            && !self.reconnect_pending
            && !self.reconnect_wanted
            && self.reconnect_read.is_none()
            && self.transition.live_count() == usize::from(self.has_displayed())
    }
    pub(crate) fn set_reassignment_pending(&mut self, pending: bool) {
        self.reassignment_pending = pending;
    }

    pub(crate) fn reservation_pending(&self, key: &RequestKey) -> bool {
        self.index(key)
            .is_some_and(|i| self.work[i].accepted.is_none() && self.work[i].error.is_none())
    }

    /// A desktop Stop owns the single settings transaction. This group only
    /// stops its transition and reclaims the corresponding render resources.
    pub(crate) fn stop_for_reassignment(
        &mut self,
        request_generation: Option<RequestGeneration>,
        ledger: &mut Ledger<Clock>,
    ) -> Result<(), ErrorCode> {
        let generation = self
            .transition
            .next_attempt()
            .map_err(|_| ErrorCode::ResourceExhausted)?;
        let actions = self
            .transition
            .stop(Request {
                ticket: Ticket::GroupStop,
                generation,
                persistence: Persistence::Volatile,
            })
            .map_err(|_| ErrorCode::CapacityExceeded)?;
        self.latest = None;
        self.retry_save = None;
        self.current_intent = PlaybackIntent::Stopped;
        if let Some(generation) = request_generation {
            self.request_generation = self.request_generation.max(generation);
        }
        let preparing: Vec<_> = self
            .work
            .iter()
            .filter(|work| {
                matches!(work.operation, Operation::Select { .. }) && work.attempt.is_none()
            })
            .map(|work| work.key.clone())
            .collect();
        for key in preparing {
            self.finish(
                &key,
                TerminalOutcome::Cancelled {
                    reason: CancellationReason::Stopped,
                },
                ledger,
            );
        }
        self.actions(actions, ledger);
        Ok(())
    }
    pub(crate) fn has_displayed(&self) -> bool {
        self.displayed_lease().is_some()
    }
    /// Retain the old session on the outputs that were not reassigned.
    pub(crate) fn retain_outputs(&mut self, outputs: Vec<OutputId>, snapshot: &settings::Snapshot) {
        self.output = outputs
            .first()
            .expect("nonempty remaining playback group")
            .clone();
        self.span = outputs.len() > 1;
        self.outputs = outputs;
        self.retry_save = None;
        self.missing_outputs
            .retain(|output| self.outputs.contains(output));
        let target = self.target();
        for lease in self.leases.values_mut() {
            lease.assignment.target = target.clone();
        }
        if snapshot.generation >= self.visible.generation {
            self.update_visible(snapshot.clone());
        }
        let observed = playback(&self.visible, &self.output);
        if self
            .pending_follow
            .as_ref()
            .is_some_and(|(pending, _)| !same_saved_target(pending, &observed))
        {
            self.pending_follow = None;
        }
        self.observed = Some(observed);
        self.published = None;
    }
    pub(crate) fn begin_retirement(&mut self) {
        self.worker.stop();
        self.backend.begin_retirement();
    }
    pub(crate) fn retired(&self) -> bool {
        self.worker
            .thread
            .as_ref()
            .is_none_or(|thread| thread.is_finished())
            && self.backend.retired()
    }
    /// A supervisor must retire this daemon boot; pending results remain unknown
    /// after restart, never synthetic success or resource-release acknowledgments.
    pub fn restart_required(&self) -> bool {
        self.owner_lost || self.backend.restart_required() || self.worker.unexpectedly_stopped()
    }
    fn check_owner(&mut self) -> Result<(), ErrorCode> {
        if self.restart_required() {
            self.owner_lost = true;
            self.publication_error = Some(ProtocolError {
                code: ErrorCode::Io,
                message: if self.worker.unexpectedly_stopped() {
                    "settings worker stopped unexpectedly; restart required; pending operation results are unknown"
                } else {
                    "render owner lost; restart required; pending operation results are unknown"
                }.into(),
            });
            Err(ErrorCode::Io)
        } else {
            Ok(())
        }
    }

    /// Queue loss on the control loop; native release acknowledgments still gate recovery.
    pub fn notify_outputs_lost(&mut self) {
        if self.loss_pending
            || (!self.connected
                && !self.reconnect_pending
                && !self.reconnect_wanted
                && self.reconnect_read.is_none())
        {
            return;
        }
        self.loss_pending = true;
        self.reconnect_pending = false;
        self.reconnect_wanted = false;
        if let Some((_, explicit)) = &mut self.pending_follow {
            *explicit = false;
        }
        if let Some((_, explicit)) = &mut self.deferred_snapshot {
            *explicit = false;
        }
        // Exhausting a 64-bit event counter is outside a process lifetime.
        self.connection_epoch = self
            .connection_epoch
            .checked_add(1)
            .expect("connection epoch exhausted");
    }
    /// Physical discovery is supplied by the caller, not performed by this adapter.
    pub fn notify_outputs_reconnected(&mut self) {
        if self.connected && !self.loss_pending {
            return;
        }
        self.reconnect_pending = true;
    }
    fn index(&self, key: &RequestKey) -> Option<usize> {
        self.work.iter().position(|w| &w.key == key)
    }
    fn attempt_index(&self, g: AttemptGeneration) -> Option<usize> {
        self.work.iter().position(|w| w.attempt == Some(g))
    }
    fn displayed_lease(&self) -> Option<&Lease> {
        let displayed = self.transition.displayed()?;
        self.leases
            .values()
            .find(|lease| lease.attempt == displayed && !lease.stopping && lease.error.is_none())
    }
    fn finish(&mut self, key: &RequestKey, mut outcome: TerminalOutcome, _: &mut Ledger<Clock>) {
        let Some(i) = self.index(key) else { return };
        if self.work[i].token.is_none() || self.terminal.iter().any(|(k, _)| k == key) {
            return;
        }
        if let TerminalOutcome::Failed { error, effect } = &mut outcome {
            if self.work[i].durability_unknown {
                error.code = ErrorCode::DurabilityUnknown;
                if *effect == FailureEffect::AppliedNotSaved {
                    *effect = FailureEffect::AppliedDurabilityUnknown;
                }
            }
            if let Some(diagnostic) = &self.work[i].diagnostic {
                error.message = bounded_failure_reason(diagnostic).into();
            }
            if !self.work[i].failure_logged
                && let Operation::Select { target, wallpaper } = &self.work[i].operation
            {
                log_wallpaper_failure(
                    &wallpaper.source,
                    wallpaper.workshop_id.as_ref(),
                    format_args!(
                        "outputs={:?} request_id={:?}",
                        target.outputs(),
                        key.request_id.as_str()
                    ),
                    self.work[i].diagnostic.as_deref().unwrap_or(&error.message),
                );
            }
        }
        if self.latest.as_ref() == Some(key) {
            self.error = match &outcome {
                TerminalOutcome::Failed { error, .. } => Some(error.clone()),
                _ => None,
            };
        }
        self.terminal.push((key.clone(), outcome));
    }
    fn saved_assignment(&self) -> Option<Assignment> {
        self.saved_assignment_for(&self.visible, &self.output)
    }
    fn saved_assignment_for(
        &self,
        snapshot: &settings::Snapshot,
        output: &OutputId,
    ) -> Option<Assignment> {
        snapshot.assignments.get(output).map(|a| {
            let target = match a.ownership {
                settings::Ownership::Independent => SelectionTarget::Independent {
                    outputs: vec![output.clone()],
                },
                settings::Ownership::Span { id } => {
                    let outputs: Vec<_> = snapshot
                        .assignments
                        .iter()
                        .filter(|(_, a)| a.ownership == settings::Ownership::Span { id })
                        .map(|(o, _)| o.clone())
                        .collect();
                    if outputs.len() == 1 {
                        SelectionTarget::Independent { outputs }
                    } else {
                        SelectionTarget::Span { outputs }
                    }
                }
            };
            Assignment {
                target,
                wallpaper: a.wallpaper.clone(),
            }
        })
    }
    fn update_visible(&mut self, snapshot: settings::Snapshot) {
        if self.visible != snapshot {
            self.visible = snapshot;
            self.published = None;
        }
    }
    fn publish(&mut self, hub: &mut StateHub) -> Result<(), ErrorCode> {
        if !self.initialized {
            return Ok(());
        }
        let displayed_lease = self
            .transition
            .displayed()
            .and_then(|attempt| self.leases.values().find(|lease| lease.attempt == attempt));
        let displayed_id = displayed_lease.map(|lease| lease.lease.id());
        let group_connected = self.connected && self.backend.output_observed();
        let is_connected =
            |output: &OutputId| group_connected && !self.missing_outputs.contains(output);
        let current = hub.snapshot();
        let sessions = || {
            self.leases.values().filter_map(|lease| {
                let lifecycle = self.transition.lifecycle(lease.lease.id())?;
                Some((lease, lifecycle))
            })
        };
        if self.leases.len() > 2 {
            return Err(ErrorCode::CapacityExceeded);
        }
        if let Some(previous) = &self.published
            && Arc::ptr_eq(&current, &previous.state)
            && previous.displayed == displayed_id
            && current.outputs.iter().all(|output| {
                output.connected == is_connected(&output.output_id)
                    && output.current_intent == self.current_intent
                    && output.request_generation == self.request_generation
                    && output.error == self.error
            })
            && sessions()
                .map(|(lease, lifecycle)| (&lease.protocol_id, lifecycle, &lease.error))
                .eq(current
                    .sessions
                    .iter()
                    .map(|session| (&session.session_id, session.lifecycle, &session.error)))
        {
            return Ok(());
        }
        let displayed = displayed_lease.map(|lease| {
            let mut assignment = lease.assignment.clone();
            assignment.wallpaper.source = lease.source.clone();
            assignment.wallpaper.workshop_id = lease.workshop_id.clone();
            assignment
        });
        let saved = self.saved_assignment();
        if saved.as_ref().is_some_and(|a| !assignment_fits(a))
            || displayed.as_ref().is_some_and(|a| !assignment_fits(a))
        {
            return Err(ErrorCode::CapacityExceeded);
        }
        let outputs = self
            .outputs
            .iter()
            .map(|output| OutputState {
                output_id: output.clone(),
                connected: is_connected(output),
                saved: self.saved_assignment_for(&self.visible, output),
                displayed: displayed.as_ref().filter(|_| is_connected(output)).cloned(),
                saved_intent: if self.visible.intents.get(output)
                    == Some(&settings::PlaybackIntent::Stopped)
                {
                    PlaybackIntent::Stopped
                } else {
                    PlaybackIntent::Playing
                },
                current_intent: self.current_intent,
                request_generation: self.request_generation,
                error: self.error.clone(),
            })
            .collect();
        let sessions = sessions()
            .map(|(l, lifecycle)| SessionState {
                session_id: l.protocol_id.clone(),
                purpose: SessionPurpose::Production,
                outputs: l.assignment.target.outputs().to_vec(),
                lifecycle,
                error: l.error.clone(),
            })
            .collect::<Vec<_>>();
        if current.config_generation != self.visible.generation
            || current.outputs != outputs
            || current.sessions != sessions
        {
            super::publish_state(hub, self.visible.generation, outputs, sessions)?;
        }
        self.published = Some(PublishedGroup {
            displayed: displayed_id,
            state: hub.snapshot(),
        });
        Ok(())
    }
    fn actions(&mut self, actions: Vec<Action<Ticket>>, ledger: &mut Ledger<Clock>) {
        let mut actions: VecDeque<_> = actions.into();
        while let Some(action) = actions.pop_front() {
            if self.check_owner().is_err() {
                return;
            }
            match action {
                Action::Prepare { lease, generation } => {
                    let (assignment, request_generation) = if let Some(i) =
                        self.attempt_index(generation)
                    {
                        let assignment = if let Some(saved) = &self.work[i].playback {
                            Assignment {
                                target: self.target(),
                                wallpaper: saved.assignment.as_ref().unwrap().wallpaper.clone(),
                            }
                        } else {
                            let Operation::Select { target, wallpaper } = &self.work[i].operation
                            else {
                                unreachable!()
                            };
                            Assignment {
                                target: target.clone(),
                                wallpaper: wallpaper.clone(),
                            }
                        };
                        (
                            assignment,
                            self.work[i].accepted.as_ref().map_or_else(
                                || {
                                    self.work[i]
                                        .playback
                                        .as_ref()
                                        .map_or(RequestGeneration(0), |s| s.request_generation)
                                },
                                |t| t.generation(),
                            ),
                        )
                    } else {
                        let saved = &self.following[&generation].saved;
                        (
                            Assignment {
                                target: self.target(),
                                wallpaper: saved.assignment.as_ref().unwrap().wallpaper.clone(),
                            },
                            saved.request_generation,
                        )
                    };
                    let cursor = self
                        .following
                        .get(&generation)
                        .and_then(|f| f.playlist.clone());
                    let playlist_pending = matches!(
                        assignment.wallpaper.source,
                        WallpaperSource::Playlist { .. }
                    );
                    let wallpaper = cursor
                        .as_ref()
                        .map_or_else(|| assignment.wallpaper.clone(), Cursor::wallpaper);
                    let source = wallpaper.source.clone();
                    let workshop_id = wallpaper.workshop_id.clone();
                    let command = BackendCommand::Prepare {
                        session: lease.id(),
                        generation: request_generation,
                        wallpaper: Box::new(wallpaper),
                    };
                    let session = lease.id();
                    self.leases.insert(
                        lease.id(),
                        Lease {
                            protocol_id: wallpaperengine_protocol::SessionId::new(format!(
                                "control-{}",
                                lease.id().get()
                            ))
                            .expect("bounded generated ID"),
                            lease,
                            attempt: generation,
                            stopping: false,
                            checking: false,
                            assignment,
                            source,
                            workshop_id,
                            error: None,
                            playlist: cursor
                                .clone()
                                .map(|cursor| PlaylistState::new(cursor, self.clock.now())),
                            playlist_pending,
                            request_generation,
                        },
                    );
                    self.backend.configure(&self.visible.general);
                    if playlist_pending {
                        let BackendCommand::Prepare { wallpaper, .. } = command else {
                            unreachable!()
                        };
                        let job = match cursor {
                            Some(cursor) => Job::PlaylistItem(session, cursor),
                            None => Job::Playlist(session, wallpaper),
                        };
                        if self.worker.submit(job).is_err() {
                            self.playlist_loaded(
                                session,
                                Err(io::Error::other("playlist worker capacity exhausted")),
                                ledger,
                            );
                        }
                    } else {
                        self.backend.command(command);
                    }
                }
                Action::Stop { session } => {
                    if let Some(l) = self.leases.get_mut(&session) {
                        l.stopping = true;
                        if l.playlist_pending {
                            continue;
                        }
                    }
                    self.backend.command(BackendCommand::Stop { session });
                }
                Action::Mix { session, mix } => {
                    self.backend.command(BackendCommand::Mix { session, mix })
                }
                Action::Pause { session, paused } => self
                    .backend
                    .command(BackendCommand::Pause { session, paused }),
                Action::Present { session } => {
                    self.backend.command(BackendCommand::Present { session })
                }
                Action::Lifecycle { .. } => {} // published from Transition::lifecycle below
                Action::Persist { token } => {
                    let i = self.attempt_index(token.generation).expect("save ticket");
                    let accepted = self.work[i].accepted.as_ref().unwrap().clone();
                    self.saving = true;
                    if let Err(job) = self.worker.submit(Job::Save(token, accepted)) {
                        self.saving = false;
                        let Job::Save(token, _) = *job else {
                            unreachable!()
                        };
                        actions.extend(self.transition.saved(token, SaveResult::Failed));
                    }
                }
                Action::Terminal { ticket, outcome } => {
                    let ticket = match ticket {
                        Ticket::Local(key) => key,
                        Ticket::GroupStop => continue,
                        Ticket::Follow(g) => {
                            let playlist = self
                                .following
                                .remove(&g)
                                .is_some_and(|f| f.playlist.is_some());
                            if outcome == session::Outcome::Success {
                                self.error = None;
                            }
                            if outcome == session::Outcome::Failed {
                                self.error = Some(ProtocolError {
                                    code: ErrorCode::LoadFailed,
                                    message: if playlist {
                                        "playlist item failed; current wallpaper retained"
                                    } else {
                                        "shared settings follow failed; explicit retry is required"
                                    }
                                    .into(),
                                });
                            }
                            continue;
                        }
                    };
                    let i = self.index(&ticket).expect("terminal ticket");
                    let outcome = match outcome {
                        session::Outcome::Success => TerminalOutcome::Success {
                            result: SuccessResult::Applied {
                                generation: self.work[i]
                                    .saved
                                    .or_else(|| {
                                        self.work[i].playback.as_ref().map(|s| s.generation)
                                    })
                                    .expect("successful persistence or follow response"),
                            },
                        },
                        session::Outcome::Cancelled(reason) => {
                            TerminalOutcome::Cancelled { reason }
                        }
                        session::Outcome::Failed => failure(
                            self.work[i].error.unwrap_or(ErrorCode::LoadFailed),
                            FailureEffect::Unchanged,
                        ),
                        session::Outcome::AppliedNotSaved => {
                            failure(ErrorCode::SaveFailed, FailureEffect::AppliedNotSaved)
                        }
                    };
                    self.finish(&ticket, outcome, ledger);
                }
            }
        }
    }
    fn launch(&mut self, ledger: &mut Ledger<Clock>) {
        // The worker returns acceptance in submission order. A dispatch may arrive
        // later; never reorder those accepted changes by the priority lane.
        let keys: Vec<_> = self
            .work
            .iter()
            .filter(|w| w.token.is_some() && w.attempt.is_none())
            .map(|w| w.key.clone())
            .collect();
        for key in keys {
            let Some(i) = self.index(&key) else { continue };
            if self.terminal.iter().any(|(k, _)| k == &key) {
                continue;
            }
            if ledger.phase(self.work[i].token.as_ref().unwrap()) == Some(Phase::Cancelling) {
                self.finish(
                    &key,
                    TerminalOutcome::Cancelled {
                        reason: CancellationReason::Requested,
                    },
                    ledger,
                );
                continue;
            }
            if !matches!(self.work[i].operation, Operation::Cancel { .. })
                && self.work.iter().any(|w| {
                    w.token.is_some()
                        && matches!(&w.operation,Operation::Cancel{target} if target==&key)
                        && w.key != key
                })
            {
                continue;
            }
            if let Operation::Cancel { target } = self.work[i].operation.clone() {
                self.cancel(&key, &target, ledger);
                continue;
            }
            if let Some(code) = self.work[i].error {
                self.finish(&key, failure(code, FailureEffect::Unchanged), ledger);
                continue;
            }
            if matches!(
                self.work[i].operation,
                Operation::SetProperty { .. } | Operation::SetProperties { .. }
            ) {
                if self.property_update.is_some() || self.property_sync.is_some() {
                    continue;
                }
                let Some(lease) = self.displayed_lease() else {
                    self.finish(
                        &key,
                        failure(ErrorCode::NotFound, FailureEffect::Unchanged),
                        ledger,
                    );
                    continue;
                };
                let session = lease.lease.id();
                if self.work[i].property_target != Some(session) {
                    self.finish(
                        &key,
                        failure(ErrorCode::StaleGeneration, FailureEffect::Unchanged),
                        ledger,
                    );
                    continue;
                }
                let protocol_id = lease.protocol_id.clone();
                if ledger.begin_apply(self.work[i].token.as_ref().unwrap()) {
                    self.property_update = Some((key.clone(), protocol_id));
                    let command = match &self.work[i].operation {
                        Operation::SetProperty { property, .. } => BackendCommand::SetProperty {
                            session,
                            request: key,
                            property: property.clone(),
                        },
                        Operation::SetProperties { properties, .. } => {
                            BackendCommand::SetProperties {
                                session,
                                request: key,
                                properties: properties.clone(),
                            }
                        }
                        _ => unreachable!(),
                    };
                    self.backend.command(command);
                }
                continue;
            }
            if let Operation::RetrySave {
                ref target,
                generation,
            } = self.work[i].operation
            {
                let Some(retry) = self
                    .retry_save
                    .as_ref()
                    .filter(|r| &r.key == target && r.accepted.generation() == generation)
                else {
                    self.finish(
                        &key,
                        failure(ErrorCode::StaleGeneration, FailureEffect::Unchanged),
                        ledger,
                    );
                    continue;
                };
                if self.work[i].stop_check.is_none() {
                    if !self.work[i].stop_check_sent {
                        self.work[i].stop_check_sent = true;
                        self.work[i].accepted = Some(retry.accepted.clone());
                        if self
                            .worker
                            .submit(Job::CheckStop(key.clone(), retry.accepted.clone()))
                            .is_err()
                        {
                            self.work[i].error = Some(ErrorCode::CapacityExceeded);
                        }
                    }
                    continue;
                }
                if self.work[i].stop_check == Some(false) || self.latest.as_ref() != Some(&key) {
                    self.finish(
                        &key,
                        failure(ErrorCode::StaleGeneration, FailureEffect::Unchanged),
                        ledger,
                    );
                    continue;
                }
                let attempt = retry.attempt;
                if !ledger.begin_apply(self.work[i].token.as_ref().unwrap()) {
                    continue;
                }
                self.work[i].attempt = Some(attempt);
                match self
                    .transition
                    .retry_save(Ticket::Local(key.clone()), attempt)
                {
                    Ok(actions) => self.actions(actions, ledger),
                    Err(_) => self.finish(
                        &key,
                        failure(ErrorCode::StaleGeneration, FailureEffect::Unchanged),
                        ledger,
                    ),
                }
                continue;
            }
            if matches!(self.work[i].operation, Operation::Retry { .. }) {
                if let Some(saved) = self.work[i].playback.clone() {
                    if self.latest.as_ref() != Some(&key) {
                        self.finish(
                            &key,
                            TerminalOutcome::Cancelled {
                                reason: CancellationReason::Superseded,
                            },
                            ledger,
                        );
                        continue;
                    }
                    if !self.follow_cursor.claim(&self.visible, true) {
                        self.finish(
                            &key,
                            failure(ErrorCode::StaleGeneration, FailureEffect::Unchanged),
                            ledger,
                        );
                        continue;
                    }
                    let Ok(generation) = self.transition.next_attempt() else {
                        self.finish(
                            &key,
                            failure(ErrorCode::CapacityExceeded, FailureEffect::Unchanged),
                            ledger,
                        );
                        continue;
                    };
                    self.work[i].attempt = Some(generation);
                    let request = Request {
                        ticket: Ticket::Local(key.clone()),
                        generation,
                        persistence: Persistence::Follow(Box::new(saved.clone())),
                    };
                    let result = if saved.intent == PlaybackIntent::Stopped {
                        if !ledger.begin_apply(self.work[i].token.as_ref().unwrap()) {
                            continue;
                        }
                        self.current_intent = PlaybackIntent::Stopped;
                        self.transition.stop(request)
                    } else {
                        self.transition.replace(request)
                    };
                    match result {
                        Ok(actions) => {
                            self.observed = Some(saved);
                            self.actions(actions, ledger)
                        }
                        Err(_) => self.finish(
                            &key,
                            failure(ErrorCode::StaleGeneration, FailureEffect::Unchanged),
                            ledger,
                        ),
                    }
                }
                continue;
            }
            if matches!(self.work[i].operation, Operation::Resume { .. })
                && self.work[i].playback.is_none()
            {
                continue;
            }
            let Some(accepted) = self.work[i].accepted.as_ref() else {
                continue;
            };
            let operation = &self.work[i].operation;
            let outputs = match operation {
                Operation::Select { target, .. } => target.outputs(),
                _ => &self.outputs,
            };
            if (!matches!(operation, Operation::Select { .. })
                && accepted.outputs().len() != outputs.len())
                || !outputs
                    .iter()
                    .all(|output| accepted.outputs().contains(output))
            {
                self.finish(
                    &key,
                    failure(ErrorCode::UnsupportedOperation, FailureEffect::Unchanged),
                    ledger,
                );
                continue;
            }
            // A newer admitted local operation fences an old worker response.
            if self.latest.as_ref() != Some(&key) {
                self.finish(
                    &key,
                    TerminalOutcome::Cancelled {
                        reason: CancellationReason::Superseded,
                    },
                    ledger,
                );
                continue;
            }
            if matches!(self.work[i].operation, Operation::Stop { .. })
                && self.work[i].stop_check.is_none()
            {
                if !self.work[i].stop_check_sent {
                    let accepted = self.work[i].accepted.as_ref().unwrap().clone();
                    self.work[i].stop_check_sent = true;
                    if self
                        .worker
                        .submit(Job::CheckStop(key.clone(), accepted))
                        .is_err()
                    {
                        self.work[i].error = Some(ErrorCode::CapacityExceeded);
                    }
                }
                continue;
            }
            if self.work[i].stop_check == Some(false) {
                self.finish(
                    &key,
                    TerminalOutcome::Cancelled {
                        reason: CancellationReason::Superseded,
                    },
                    ledger,
                );
                continue;
            }
            let generation = match self.transition.next_attempt() {
                Ok(g) => g,
                Err(_) => {
                    self.finish(
                        &key,
                        failure(ErrorCode::ResourceExhausted, FailureEffect::Unchanged),
                        ledger,
                    );
                    continue;
                }
            };
            self.work[i].attempt = Some(generation);
            let request = Request {
                ticket: Ticket::Local(key.clone()),
                generation,
                persistence: Persistence::Save,
            };
            let result = if matches!(self.work[i].operation, Operation::Stop { .. }) {
                if !ledger.begin_apply(self.work[i].token.as_ref().unwrap()) {
                    continue;
                }
                self.current_intent = PlaybackIntent::Stopped;
                self.transition.stop(request)
            } else {
                self.transition.replace(request)
            };
            match result {
                Ok(actions) => self.actions(actions, ledger),
                Err((_, _request)) => self.finish(
                    &key,
                    failure(ErrorCode::CapacityExceeded, FailureEffect::Unchanged),
                    ledger,
                ),
            }
        }
    }
    fn cancel(&mut self, key: &RequestKey, target: &RequestKey, ledger: &mut Ledger<Clock>) {
        let actions = if let Some(i) = self.index(target) {
            // A pending reservation may already be blocked inside flock. Do not
            // report cancellation until that possible write has settled.
            if self.work[i].accepted.is_none()
                && self.work[i].error.is_none()
                && matches!(
                    self.work[i].operation,
                    Operation::Select { .. } | Operation::Stop { .. } | Operation::Resume { .. }
                )
            {
                return;
            }
            if let Some(g) = self.work[i].attempt {
                match self.transition.cancel(g) {
                    Ok(actions) => actions,
                    Err(_) => {
                        self.finish(
                            key,
                            failure(ErrorCode::ApplyStarted, FailureEffect::Unchanged),
                            ledger,
                        );
                        return;
                    }
                }
            } else {
                vec![]
            }
        } else {
            vec![]
        };
        let outcome = match ledger.request_cancel(target) {
            Ok(decision) => {
                if let Some(done) = decision.completion {
                    self.completions.push(done);
                    if let Some(i) = self.index(target) {
                        self.work.remove(i);
                    }
                }
                TerminalOutcome::Success {
                    result: match decision.status {
                        CancelStatus::Requested => SuccessResult::CancelRequested {
                            target: target.clone(),
                        },
                        CancelStatus::AlreadyCompleted => SuccessResult::AlreadyCompleted {
                            target: target.clone(),
                        },
                    },
                }
            }
            Err(code) => failure(code, FailureEffect::Unchanged),
        };
        self.actions(actions, ledger);
        // Self-cancel must not strand its own cancellation acknowledgment.
        if key == target {
            self.finish(
                key,
                TerminalOutcome::Cancelled {
                    reason: CancellationReason::Requested,
                },
                ledger,
            );
        } else {
            self.finish(key, outcome, ledger);
        }
    }
    fn observe_local_snapshot(&mut self, token: &SaveToken, snapshot: settings::Snapshot) {
        self.transition
            .observe_local_save(token, &playback(&snapshot, &self.output));
        if snapshot.generation >= self.visible.generation {
            self.observed = Some(playback(&snapshot, &self.output));
            self.follow_cursor.claim(&snapshot, false);
            self.update_visible(snapshot);
        }
        self.initialized = true;
    }

    fn handle_settings_read(
        &mut self,
        result: Result<settings::Snapshot, &StoreError>,
        ledger: &mut Ledger<Clock>,
    ) {
        self.initial_read_pending = false;
        self.next_initial_read = BootTimeMs(self.clock.now().0.saturating_add(100));
        match result {
            Ok(snapshot) => {
                self.read_error = None;
                self.initialized = true;
                self.observe_external(snapshot, ledger);
            }
            Err(error) => {
                let error = settings_failure(
                    "settings read failed; execution state is unavailable; retrying read",
                    error,
                );
                if self.read_error.as_ref() != Some(&error) {
                    let _ = writeln!(
                        io::stderr(),
                        "settings read failed outputs={:?} reason={:?}",
                        self.outputs,
                        error.message
                    );
                }
                self.read_error = Some(error);
                self.publication_error = self.read_error.clone();
            }
        }
    }

    fn reply(&mut self, reply: Reply, ledger: &mut Ledger<Clock>) {
        match reply {
            Reply::Resolved(key, wallpaper) => {
                if let Some(i) = self.index(&key) {
                    if let Operation::Select {
                        wallpaper: current, ..
                    } = &mut self.work[i].operation
                    {
                        *current = *wallpaper;
                    }
                }
            }
            Reply::PropertiesSaved(key, result) => {
                if self
                    .property_update
                    .as_ref()
                    .is_some_and(|(pending, _)| pending == &key)
                {
                    let (_, session_id) = self.property_update.take().unwrap();
                    let outcome = match result {
                        Ok(snapshot) => {
                            self.observe_external(snapshot, ledger);
                            TerminalOutcome::Success {
                                result: SuccessResult::PropertyUpdated { session_id },
                            }
                        }
                        Err(error) => TerminalOutcome::Failed {
                            error: settings_failure("could not save wallpaper properties", &error),
                            effect: FailureEffect::AppliedNotSaved,
                        },
                    };
                    self.finish(&key, outcome, ledger);
                }
            }
            Reply::Playlist(session, result) => self.playlist_loaded(session, result, ledger),
            Reply::FollowGate(key, g, result) => {
                if self.follow_gate.as_ref() == Some(&(key.clone(), g)) {
                    self.follow_gate = None;
                }
                if self
                    .pending_follow
                    .as_ref()
                    .is_some_and(|(saved, _)| saved.generation == g)
                    && self.latest.as_ref() == Some(&key)
                {
                    match result {
                        Ok(true) => {
                            self.pending_follow = None;
                        }
                        Ok(false)
                            if !self.saving
                                && self.reconnect_read.is_none()
                                && !self.reconnect_wanted =>
                        {
                            if let Some(i) = self.index(&key) {
                                self.work[i].stop_check = Some(false);
                            }
                            let (saved, explicit) = self.pending_follow.take().unwrap();
                            self.start_follow(saved, explicit, ledger);
                        }
                        Ok(false) => {}
                        Err(e) => {
                            self.pending_follow = None;
                            self.error = Some(settings_failure(
                                "shared follow ordering check failed; explicit retry required",
                                &e,
                            ));
                        }
                    }
                }
            }
            Reply::Reconnect(epoch, result) => {
                if self.reconnect_read == Some(epoch) {
                    self.reconnect_read = None;
                }
                if epoch == self.connection_epoch && self.connected && !self.loss_pending {
                    match result {
                        Ok(snapshot) => {
                            let explicit = self.latest == self.reconnect_origin
                                && self.transition.reconnect_intent() == PlaybackIntent::Playing;
                            self.observe_external_with(snapshot, ledger, explicit);
                        }
                        Err(e) => {
                            self.error = Some(settings_failure(
                                "reconnect settings read failed; explicit retry required",
                                &e,
                            ));
                        }
                    }
                }
            }
            Reply::Latest(key, result) => {
                if let Some(i) = self.index(&key) {
                    match result {
                        Ok(snapshot) => {
                            let mut saved = playback(&snapshot, &self.output);
                            if matches!(self.work[i].operation, Operation::Resume { .. }) {
                                saved.intent = PlaybackIntent::Playing;
                            }
                            let assignment = saved.assignment.as_ref().map(|a| Assignment {
                                target: self.target(),
                                wallpaper: a.wallpaper.clone(),
                            });
                            if !self.matches_saved(&snapshot) {
                                self.work[i].error = Some(ErrorCode::UnsupportedOperation);
                                self.work[i].diagnostic = Some(
                                    "saved output membership no longer matches this playback group"
                                        .into(),
                                );
                            } else if assignment.as_ref().is_some_and(|a| !assignment_fits(a)) {
                                self.work[i].error = Some(ErrorCode::CapacityExceeded);
                                self.work[i].diagnostic =
                                    Some("saved wallpaper exceeds execution-state capacity".into());
                            } else if saved.intent == PlaybackIntent::Playing
                                && assignment.is_none()
                            {
                                self.work[i].error = Some(ErrorCode::LoadFailed);
                                self.work[i].diagnostic =
                                    Some("no wallpaper is saved for the requested output".into());
                            } else if !self.supports_playback(&saved) {
                                self.work[i].error = Some(ErrorCode::UnsupportedOperation);
                                self.work[i].diagnostic = Some(
                                    "saved wallpaper settings are unsupported by this renderer"
                                        .into(),
                                );
                            } else {
                                self.work[i].playback = Some(saved);
                            }
                            if snapshot.generation >= self.visible.generation {
                                self.update_visible(snapshot);
                            }
                        }
                        Err(e) => {
                            self.work[i].error = Some(store_code(&e));
                            self.work[i].diagnostic =
                                Some(format!("could not read saved playback: {e}"));
                        }
                    }
                }
            }
            Reply::Initial(Ok(snapshot)) => self.handle_settings_read(Ok(snapshot), ledger),
            Reply::Initial(Err(error)) => self.handle_settings_read(Err(&error), ledger),
            Reply::StopChecked(key, result) => {
                if let Some(i) = self.index(&key) {
                    match result {
                        Ok(current) => self.work[i].stop_check = Some(current),
                        Err(e) => {
                            self.work[i].error = Some(store_code(&e));
                            self.work[i].diagnostic =
                                Some(format!("could not verify the stop or save request: {e}"));
                        }
                    }
                }
            }
            Reply::Accepted(key, result, readback) => {
                if let Some(i) = self.index(&key) {
                    match result {
                        Ok(token) => {
                            self.request_generation =
                                self.request_generation.max(token.generation());
                            self.work[i].accepted = Some(token);
                        }
                        Err(e) => {
                            self.work[i].error = Some(store_code(&e));
                            let mut diagnostic =
                                format!("could not reserve the settings change: {e}");
                            if let Some(visible) = readback {
                                self.work[i].durability_unknown = true;
                                let readback = match visible {
                                    Ok(snapshot) => {
                                        self.visible = snapshot;
                                        "request ordering may have changed; durability unknown; readback succeeded".into()
                                    }
                                    Err(read_error) => format!(
                                        "request ordering and saved visibility unknown; durability unknown; settings readback failed: {read_error}"
                                    ),
                                };
                                diagnostic.push_str(&format!("; {readback}"));
                            }
                            self.work[i].diagnostic = Some(diagnostic);
                        }
                    }
                }
            }
            Reply::Checked(g, result) => {
                if let Ok(Some(fade_ms)) = &result {
                    self.transition.set_fade_ms(*fade_ms);
                }
                if self.following.contains_key(&g) {
                    if let Some(l) = self.leases.values().find(|l| l.attempt == g && !l.stopping) {
                        let actions = if let Err(error) = &result {
                            l.log_failure(
                                None,
                                &format!("could not verify current settings: {error}"),
                            );
                            self.transition.failed(&l.lease)
                        } else {
                            self.transition.begin_fade(
                                &l.lease,
                                matches!(result, Ok(Some(_)))
                                    && self.following[&g].local_frontier == self.latest,
                            )
                        };
                        self.actions(actions, ledger);
                    }
                    return;
                }
                let Some(i) = self.attempt_index(g) else {
                    return;
                };
                let Some(l) = self.leases.values().find(|l| l.attempt == g && !l.stopping) else {
                    return;
                };
                let current = matches!(result, Ok(Some(_)))
                    && self.latest.as_ref() == Some(&self.work[i].key);
                let actions = if let Err(e) = result {
                    self.work[i].error = Some(store_code(&e));
                    self.work[i].diagnostic =
                        Some(format!("could not verify current settings: {e}"));
                    self.transition.failed(&l.lease)
                } else if current && ledger.begin_apply(self.work[i].token.as_ref().unwrap()) {
                    self.transition.begin_fade(&l.lease, true)
                } else {
                    self.transition.begin_fade(&l.lease, false)
                };
                self.actions(actions, ledger);
            }
            Reply::Saved(reply) => {
                let SaveReply {
                    token,
                    result,
                    visible: readback,
                    committed,
                } = *reply;
                let Some(i) = self.attempt_index(token.generation) else {
                    return;
                };
                if let Some(snapshot) = committed {
                    self.observe_local_snapshot(&token, *snapshot);
                }
                if let Some(visible) = readback {
                    self.work[i].durability_unknown = true;
                    self.work[i].diagnostic = Some(match visible {
                        Ok(snapshot) => {
                            self.observe_external(snapshot, ledger);
                            "applied; visible settings were read back after rename; directory fsync failed; durability unknown".into()
                        }
                        Err(error) => {
                            self.read_error = Some(ProtocolError {
                                code: ErrorCode::DurabilityUnknown,
                                message: bounded_failure_reason(&format!("saved visibility and durability unknown; settings readback failed: {error}")).into(),
                            });
                            format!(
                                "applied; directory fsync failed; saved visibility and durability unknown; settings readback failed: {error}"
                            )
                        }
                    });
                }
                let status = match result {
                    Ok(snapshot) => {
                        self.work[i].saved = Some(snapshot.generation);
                        self.observe_local_snapshot(&token, snapshot);
                        SaveResult::Saved
                    }
                    Err(StoreError::Stale) => SaveResult::Stale,
                    Err(error) => {
                        let diagnostic = &mut self.work[i].diagnostic;
                        let detail = format!("could not save settings: {error}");
                        if let Some(previous) = diagnostic {
                            previous.push_str(&format!("; {detail}"));
                        } else {
                            *diagnostic = Some(detail);
                        }
                        SaveResult::Failed
                    }
                };
                self.saving = false;
                let actions = self.transition.saved(token, status);
                self.actions(actions, ledger);
                if !self.saving {
                    if let Some((snapshot, explicit)) = self.deferred_snapshot.take() {
                        self.observe_external_with(snapshot, ledger, explicit);
                    }
                }
            }
        }
    }
    fn target(&self) -> SelectionTarget {
        if self.span {
            SelectionTarget::Span {
                outputs: self.outputs.clone(),
            }
        } else {
            SelectionTarget::Independent {
                outputs: self.outputs.clone(),
            }
        }
    }

    fn matches_outputs(&self, outputs: &[OutputId]) -> bool {
        outputs.len() == self.outputs.len()
            && self.outputs.iter().all(|output| outputs.contains(output))
    }

    fn matches_target(&self, target: &SelectionTarget) -> bool {
        self.span == matches!(target, SelectionTarget::Span { .. })
            && self.matches_outputs(target.outputs())
    }

    fn matches_saved(&self, snapshot: &settings::Snapshot) -> bool {
        matches_saved_outputs(snapshot, &self.output, &self.outputs)
    }

    pub(crate) fn handles(&self, key: &RequestKey) -> bool {
        self.index(key).is_some()
            || self
                .retry_save
                .as_ref()
                .is_some_and(|retry| &retry.key == key)
    }

    fn supports_playback(&self, saved: &SavedPlayback) -> bool {
        if saved.intent == PlaybackIntent::Stopped {
            self.backend.supports(&Operation::Stop {
                targets: Targets::Outputs {
                    outputs: self.outputs.clone(),
                },
            })
        } else {
            saved.assignment.as_ref().is_some_and(|a| {
                self.backend.supports(&Operation::Select {
                    target: self.target(),
                    wallpaper: a.wallpaper.clone(),
                })
            })
        }
    }
    fn observe_external(&mut self, snapshot: settings::Snapshot, ledger: &mut Ledger<Clock>) {
        self.observe_external_with(snapshot, ledger, false);
    }
    fn observe_external_with(
        &mut self,
        snapshot: settings::Snapshot,
        ledger: &mut Ledger<Clock>,
        explicit: bool,
    ) {
        if snapshot.generation < self.visible.generation {
            return;
        }
        if self.saving || self.property_sync.is_some() {
            if self
                .deferred_snapshot
                .as_ref()
                .is_none_or(|(s, _)| s.generation <= snapshot.generation)
            {
                let explicit = explicit || self.deferred_snapshot.as_ref().is_some_and(|(_, e)| *e);
                self.deferred_snapshot = Some((snapshot, explicit));
            }
            return;
        }
        let saved = playback(&snapshot, &self.output);
        let property_only = self.observed.as_ref().is_some_and(|old| {
            let mut old = old.clone();
            if let (Some(previous), Some(next)) = (&mut old.assignment, &saved.assignment) {
                previous.wallpaper.properties = next.wallpaper.properties.clone();
                previous.wallpaper.raw_properties = next.wallpaper.raw_properties.clone();
            }
            same_saved_target(&old, &saved)
        });
        let properties_changed = self
            .observed
            .as_ref()
            .and_then(|old| old.assignment.as_ref())
            .zip(saved.assignment.as_ref())
            .is_some_and(|(old, next)| {
                old.wallpaper.properties != next.wallpaper.properties
                    || old.wallpaper.raw_properties != next.wallpaper.raw_properties
            });
        if property_only && properties_changed && !explicit && self.property_sync.is_none() {
            if let Some(next) = saved.assignment.as_ref().map(|a| &a.wallpaper) {
                if let Some(lease) = self.displayed_lease() {
                    let previous = &lease.assignment.wallpaper;
                    let removed = previous
                        .properties
                        .iter()
                        .map(|p| &p.name)
                        .chain(previous.raw_properties.iter().map(|p| &p.name))
                        .any(|name| {
                            !next.properties.iter().any(|p| &p.name == name)
                                && !next.raw_properties.iter().any(|p| &p.name == name)
                        });
                    if settings::same_project(previous, next) && !removed {
                        let raw: Vec<_> = next
                            .raw_properties
                            .iter()
                            .filter(|p| !previous.raw_properties.contains(p))
                            .cloned()
                            .collect();
                        let typed: Vec<_> = next
                            .properties
                            .iter()
                            .filter(|p| !previous.properties.contains(p))
                            .cloned()
                            .collect();
                        let remaining = raw.len() + usize::from(!typed.is_empty());
                        if remaining > 0 {
                            let session = lease.lease.id();
                            let request = RequestKey {
                                scope: ClientScope {
                                    boot_id: BootId::new("property-sync").unwrap(),
                                    client_id: ClientId::new(format!("session-{}", session.get()))
                                        .unwrap(),
                                },
                                request_id: RequestId::new(format!(
                                    "generation-{}",
                                    snapshot.generation.0
                                ))
                                .unwrap(),
                            };
                            self.property_sync = Some(PropertySync {
                                request: request.clone(),
                                session,
                                wallpaper: next.clone(),
                                remaining,
                            });
                            for property in raw {
                                self.backend.command(BackendCommand::SetProperty {
                                    session,
                                    request: request.clone(),
                                    property,
                                });
                            }
                            if !typed.is_empty() {
                                self.backend.command(BackendCommand::SetProperties {
                                    session,
                                    request,
                                    properties: typed,
                                });
                            }
                        }
                        self.update_visible(snapshot);
                        self.observed = Some(saved);
                        return;
                    }
                }
            }
        }
        self.update_visible(snapshot);
        let changed = self
            .observed
            .as_ref()
            .is_none_or(|old| !same_saved_target(old, &saved));
        self.observed = Some(saved.clone());
        if !self.follow_enabled {
            return;
        }
        if let Some((pending, _)) = &mut self.pending_follow {
            if same_saved_target(pending, &saved) {
                *pending = saved.clone();
            } else {
                self.pending_follow = None;
            }
        }
        if !changed && !explicit {
            return;
        }
        if self
            .saved_assignment()
            .as_ref()
            .is_some_and(|a| !assignment_fits(a))
        {
            return;
        }
        if !self.matches_saved(&self.visible) {
            self.error = Some(ProtocolError {
                code: ErrorCode::UnsupportedOperation,
                message: "shared span requires a multi-output router".into(),
            });
            return;
        }
        if saved.intent == PlaybackIntent::Playing && saved.assignment.is_none() {
            return;
        }
        if !self.supports_playback(&saved) {
            self.error = Some(ProtocolError {
                code: ErrorCode::UnsupportedOperation,
                message: "backend does not support saved playback".into(),
            });
            return;
        }
        self.pending_follow = Some((saved, explicit));
        self.try_follow(ledger);
    }
    fn try_follow(&mut self, ledger: &mut Ledger<Clock>) {
        if self.reassignment_pending
            || self.saving
            || self.follow_gate.is_some()
            || self.reconnect_read.is_some()
            || self.reconnect_wanted
        {
            return;
        }
        let Some((saved, _explicit)) = self.pending_follow.as_ref() else {
            return;
        };
        {
            if let Some(i) = self.latest.as_ref().and_then(|key| self.index(key)) {
                let Some(token) = self.work[i].accepted.as_ref() else {
                    return;
                };
                let key = self.work[i].key.clone();
                let generation = saved.generation;
                if self
                    .worker
                    .submit(Job::FollowGate(key.clone(), generation, token.clone()))
                    .is_ok()
                {
                    self.follow_gate = Some((key, generation));
                }
                return;
            }
        }
        let (saved, explicit) = self.pending_follow.take().unwrap();
        self.start_follow(saved, explicit, ledger);
    }
    fn start_follow(&mut self, saved: SavedPlayback, explicit: bool, ledger: &mut Ledger<Clock>) {
        if self.saving || saved.generation != self.visible.generation {
            return;
        }
        // Only an ordering-authorized external target change may alter recovery.
        self.transition.observe_saved_intent(&saved);
        if !self.connected {
            return;
        }
        if !self.follow_cursor.claim(&self.visible, explicit) {
            return;
        }
        let Ok(generation) = self.transition.next_attempt() else {
            return;
        };
        self.retry_save = None;
        self.following.insert(
            generation,
            Follow {
                saved: saved.clone(),
                local_frontier: self.latest.clone(),
                playlist: None,
            },
        );
        let request = Request {
            ticket: Ticket::Follow(generation),
            generation,
            persistence: Persistence::Follow(Box::new(saved.clone())),
        };
        let result = if saved.intent == PlaybackIntent::Stopped {
            self.current_intent = PlaybackIntent::Stopped;
            self.transition.stop(request)
        } else {
            self.transition.replace(request)
        };
        match result {
            Ok(actions) => self.actions(actions, ledger),
            Err(_) => {
                self.following.remove(&generation);
            }
        }
    }
    fn event(&mut self, event: BackendEvent, ledger: &mut Ledger<Clock>) {
        if let BackendEvent::Identified {
            session,
            workshop_id,
        } = event
        {
            if let Some(lease) = self.leases.get_mut(&session) {
                lease.workshop_id.get_or_insert(workshop_id);
            }
            return;
        }
        if let BackendEvent::PauseChanged { paused } = event {
            let now = self.clock.now();
            // Settle elapsed time under the previous pause state before changing lifecycle.
            for lease in self.leases.values_mut() {
                if let Some(playlist) = lease.playlist.as_mut() {
                    let previous =
                        self.transition.lifecycle(lease.lease.id()) == Some(Lifecycle::Paused);
                    playlist.due(now, previous);
                }
            }
            let actions = self.transition.set_paused(paused);
            self.actions(actions, ledger);
            return;
        }
        if let BackendEvent::PropertyUpdated { request, result } = event {
            if self
                .property_sync
                .as_ref()
                .is_some_and(|sync| sync.request == request)
            {
                if let Err(error) = result {
                    self.error = Some(error);
                    self.property_sync = None;
                } else {
                    let sync = self.property_sync.as_mut().unwrap();
                    sync.remaining -= 1;
                    if sync.remaining == 0 {
                        let sync = self.property_sync.take().unwrap();
                        if let Some(lease) = self.leases.get_mut(&sync.session) {
                            lease.assignment.wallpaper.properties = sync.wallpaper.properties;
                            lease.assignment.wallpaper.raw_properties =
                                sync.wallpaper.raw_properties;
                            self.published = None;
                        }
                    }
                }
                if self.property_sync.is_none() {
                    if let Some((snapshot, explicit)) = self.deferred_snapshot.take() {
                        self.observe_external_with(snapshot, ledger, explicit);
                    }
                }
                return;
            }
            if self
                .property_update
                .as_ref()
                .is_some_and(|(key, _)| key == &request)
            {
                match result {
                    Ok(()) => {
                        let work = self.index(&request).expect("active property request");
                        let (raw, typed) = match &self.work[work].operation {
                            Operation::SetProperty { property, .. } => {
                                (vec![property.clone()], vec![])
                            }
                            Operation::SetProperties { properties, .. } => {
                                (vec![], properties.clone())
                            }
                            _ => unreachable!(),
                        };
                        let Some(lease) =
                            self.leases.get(&self.work[work].property_target.unwrap())
                        else {
                            self.property_update = None;
                            self.finish(
                                &request,
                                failure(ErrorCode::StaleGeneration, FailureEffect::AppliedNotSaved),
                                ledger,
                            );
                            return;
                        };
                        let mut wallpaper = Box::new(lease.assignment.wallpaper.clone());
                        wallpaper.source = lease.source.clone();
                        wallpaper.workshop_id = lease.workshop_id.clone();
                        let lease = self
                            .leases
                            .get_mut(&self.work[work].property_target.unwrap())
                            .unwrap();
                        // Playlist assignment remains the durable template used by its timer.
                        if !matches!(
                            lease.assignment.wallpaper.source,
                            WallpaperSource::Playlist { .. }
                        ) {
                            for property in &raw {
                                lease
                                    .assignment
                                    .wallpaper
                                    .properties
                                    .retain(|p| p.name != property.name);
                                lease
                                    .assignment
                                    .wallpaper
                                    .raw_properties
                                    .retain(|p| p.name != property.name);
                                lease
                                    .assignment
                                    .wallpaper
                                    .raw_properties
                                    .push(property.clone());
                            }
                            for property in &typed {
                                lease
                                    .assignment
                                    .wallpaper
                                    .raw_properties
                                    .retain(|p| p.name != property.name);
                                lease
                                    .assignment
                                    .wallpaper
                                    .properties
                                    .retain(|p| p.name != property.name);
                                lease.assignment.wallpaper.properties.push(property.clone());
                            }
                        }
                        self.published = None;
                        if self
                            .worker
                            .submit(Job::SaveProperties(request.clone(), wallpaper, raw, typed))
                            .is_err()
                        {
                            self.property_update = None;
                            self.finish(
                                &request,
                                failure(ErrorCode::SaveFailed, FailureEffect::AppliedNotSaved),
                                ledger,
                            );
                        }
                    }
                    Err(error) => {
                        self.property_update = None;
                        self.finish(
                            &request,
                            TerminalOutcome::Failed {
                                error,
                                effect: FailureEffect::Unchanged,
                            },
                            ledger,
                        );
                    }
                }
            }
            return;
        }
        match &event {
            BackendEvent::OutputsLost => {
                self.notify_outputs_lost();
                self.loss_pending = false;
                self.connected = false;
                self.missing_outputs.clear();
                let actions = self.transition.outputs_lost();
                self.actions(actions, ledger);
                return;
            }
            BackendEvent::OutputsReconnected => {
                self.notify_outputs_reconnected();
                return;
            }
            BackendEvent::OutputsChanged { missing } => {
                self.missing_outputs.clone_from(missing);
                return;
            }
            BackendEvent::OwnerLost => {
                self.owner_lost = true;
                self.publication_error = Some(ProtocolError { code: ErrorCode::Io, message: "render owner lost; daemon restart with a new boot ID is required; pending results are unknown".into() });
                return;
            }
            _ => {}
        }
        let id = match &event {
            BackendEvent::Ready { session }
            | BackendEvent::Presented { session }
            | BackendEvent::Failed { session, .. }
            | BackendEvent::Released { session } => *session,
            _ => unreachable!(),
        };
        let Some(l) = self.leases.get_mut(&id) else {
            return;
        };
        let actions = match event {
            BackendEvent::OutputsLost
            | BackendEvent::OutputsReconnected
            | BackendEvent::OutputsChanged { .. }
            | BackendEvent::OwnerLost
            | BackendEvent::PropertyUpdated { .. }
            | BackendEvent::Identified { .. }
            | BackendEvent::PauseChanged { .. } => unreachable!(),
            BackendEvent::Ready { .. } => {
                if l.stopping || l.checking || !self.transition.first_frame(&l.lease) {
                    return;
                }
                l.checking = true;
                let g = l.attempt;
                let job = if let Some(saved) =
                    self.following.get(&g).map(|f| &f.saved).or_else(|| {
                        self.attempt_index(g).and_then(|i| {
                            self.work[i]
                                .playback
                                .as_ref()
                                .filter(|_| self.work[i].accepted.is_none())
                        })
                    }) {
                    Job::CheckFollow(g, Box::new(saved.clone()), self.outputs.clone())
                } else {
                    let i = self.attempt_index(g).expect("ready ticket");
                    Job::Check(g, self.work[i].accepted.as_ref().unwrap().clone())
                };
                if self.worker.submit(job).is_err() {
                    let reason = "could not queue settings verification after the first frame";
                    if let Some(i) = self.attempt_index(g) {
                        self.work[i].error = Some(ErrorCode::CapacityExceeded);
                        self.work[i].diagnostic = Some(reason.into());
                    } else {
                        self.leases[&id].log_failure(None, reason);
                    }
                    self.transition.failed(&self.leases[&id].lease)
                } else {
                    vec![]
                }
            }
            BackendEvent::Presented { .. } => {
                let actions = self.transition.presented(&l.lease);
                if self.transition.displayed() == Some(l.attempt) {
                    self.current_intent = PlaybackIntent::Playing;
                    if let Some(playlist) = &mut l.playlist {
                        playlist.presented(self.clock.now());
                    }
                }
                actions
            }
            BackendEvent::Failed { reason, .. } => {
                l.error = Some(ProtocolError {
                    code: ErrorCode::LoadFailed,
                    message: bounded_failure_reason(&reason).into(),
                });
                let attempt = l.attempt;
                let actions = self.transition.failed(&l.lease);
                let work = self
                    .work
                    .iter_mut()
                    .find(|work| work.attempt == Some(attempt));
                l.log_failure(work.as_ref().map(|work| &work.key), &reason);
                if let Some(work) = work {
                    work.diagnostic = Some(reason);
                    work.failure_logged = true;
                }
                actions
            }
            BackendEvent::Released { .. } => {
                if !l.stopping {
                    return;
                }
                let l = self.leases.remove(&id).unwrap();
                self.transition
                    .released(l.lease)
                    .expect("stop issued by transition")
            }
        };
        self.actions(actions, ledger);
    }
    /// A reassignment may reserve old saved span siblings without rendering there.
    pub(crate) fn admit_reassignment(
        &mut self,
        key: RequestKey,
        operation: Operation,
        allowed_outputs: BTreeSet<OutputId>,
    ) {
        assert!(matches!(operation, Operation::Select { .. }));
        self.admit_within(key, operation, allowed_outputs);
    }

    fn admit_within(
        &mut self,
        key: RequestKey,
        operation: Operation,
        allowed_outputs: BTreeSet<OutputId>,
    ) {
        if matches!(
            operation,
            Operation::Select { .. } | Operation::Resume { .. } | Operation::Retry { .. }
        ) {
            self.follow_enabled = true;
        }
        if !matches!(
            operation,
            Operation::Cancel { .. }
                | Operation::SetProperty { .. }
                | Operation::SetProperties { .. }
        ) {
            if let Some((_, explicit)) = &mut self.pending_follow {
                *explicit = false;
            }
            if let Some((_, explicit)) = &mut self.deferred_snapshot {
                *explicit = false;
            }
        }
        let change = match &operation {
            Operation::Select { target, wallpaper } => Some(Change::Switch {
                target: target.clone(),
                wallpaper: Box::new(wallpaper.clone()),
            }),
            Operation::Resume { .. } => Some(Change::Resume {
                outputs: self.outputs.clone(),
            }),
            Operation::Stop { .. } => Some(Change::Stop {
                outputs: self.outputs.clone(),
            }),
            _ => None,
        };
        let error = if matches!(operation, Operation::RetrySave { .. }) {
            self.latest = Some(key.clone());
            None
        } else if matches!(operation, Operation::Retry { .. }) {
            self.retry_save = None;
            self.latest = Some(key.clone());
            self.worker
                .submit(Job::Latest(key.clone()))
                .err()
                .map(|_| ErrorCode::CapacityExceeded)
        } else if let Some(change) = change {
            self.retry_save = None;
            self.latest = Some(key.clone());
            if !self.transition.can_accept()
                || self
                    .worker
                    .submit(Job::Accept(key.clone(), change, allowed_outputs))
                    .is_err()
            {
                Some(ErrorCode::CapacityExceeded)
            } else {
                None
            }
        } else {
            None
        };
        let property_target = if matches!(
            operation,
            Operation::SetProperty { .. } | Operation::SetProperties { .. }
        ) {
            self.displayed_lease().map(|lease| lease.lease.id())
        } else {
            None
        };
        self.work.push(Work {
            key,
            operation,
            token: None,
            accepted: None,
            attempt: None,
            property_target,
            error,
            saved: None,
            stop_check: None,
            stop_check_sent: false,
            diagnostic: None,
            failure_logged: false,
            durability_unknown: false,
            playback: None,
        });
    }
}
impl<B: Backend, C: MonotonicClock + Clone> Execution for SettingsExecution<B, C> {
    fn shutdown(&mut self) -> io::Result<()> {
        // Stop new settings work before potentially slow render reclamation.
        // Already started I/O finishes without synthesizing an operation result.
        self.worker.stop();
        let lost = self.restart_required();
        let render = self.backend.shutdown();
        let settings = self.worker.finish();
        let result = render.and(settings);
        if lost {
            Err(io::Error::other(
                "render owner lost; cleanup success is not confirmed",
            ))
        } else {
            result
        }
    }
    fn restart_required(&self) -> bool {
        SettingsExecution::restart_required(self)
    }
    fn supports(&self, operation: &Operation) -> bool {
        let supported = match operation {
            Operation::Select { target, .. } => self.matches_target(target),
            Operation::Stop {
                targets: Targets::Outputs { outputs },
            }
            | Operation::Retry {
                targets: Targets::Outputs { outputs },
            }
            | Operation::Resume {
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
            Operation::Cancel { .. } | Operation::RetrySave { .. } => true,
            _ => false,
        };
        supported
            && (matches!(operation, Operation::Cancel { .. }) || self.backend.supports(operation))
    }
    fn admission(&self, operation: &Operation) -> Result<(), ErrorCode> {
        if self.restart_required() {
            return Err(ErrorCode::Io);
        }
        if let Operation::RetrySave { target, generation } = operation {
            if !self
                .retry_save
                .as_ref()
                .is_some_and(|r| &r.key == target && r.accepted.generation() == *generation)
            {
                return Err(ErrorCode::StaleGeneration);
            }
        }
        if matches!(operation, Operation::Cancel { .. }) {
            return Ok(());
        }
        if !self.initialized
            || self.publication_error.is_some()
            || self
                .saved_assignment()
                .as_ref()
                .is_some_and(|a| !assignment_fits(a))
        {
            return Err(ErrorCode::CapacityExceeded);
        }
        if let Operation::Select { target, wallpaper } = operation {
            if !assignment_fits(&Assignment {
                target: target.clone(),
                wallpaper: wallpaper.clone(),
            }) {
                return Err(ErrorCode::CapacityExceeded);
            }
        }
        if matches!(
            operation,
            Operation::SetProperty { .. } | Operation::SetProperties { .. }
        ) && self.displayed_lease().is_none()
        {
            return Err(ErrorCode::NotFound);
        }
        Ok(())
    }
    fn state_error(&self) -> Option<ProtocolError> {
        if self.worker.unexpectedly_stopped() {
            return Some(ProtocolError {
                code: ErrorCode::Io,
                message: "settings worker stopped unexpectedly; restart required; pending operation results are unknown".into(),
            });
        }
        self.publication_error.clone()
    }
    fn admitted(&mut self, key: RequestKey, operation: Operation) {
        let allowed_outputs = self.outputs.iter().cloned().collect();
        self.admit_within(key, operation, allowed_outputs);
    }
    fn start(&mut self, dispatch: Dispatch) {
        if let Some(i) = self.index(&dispatch.key) {
            self.work[i].token = Some(dispatch.token);
        }
    }
    fn tick(
        &mut self,
        ledger: &mut Ledger<Clock>,
        hub: &mut StateHub,
    ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
        self.check_owner()?;
        if self.local_settings_poll
            && !self.initial_read_pending
            && self.clock.now().0 >= self.next_initial_read.0
        {
            self.next_initial_read = BootTimeMs(self.clock.now().0.saturating_add(100));
            self.initial_read_pending = self.worker.submit(Job::Read).is_ok();
        }
        self.backend.tick();
        self.check_owner()?;
        if self.loss_pending {
            self.loss_pending = false;
            self.connected = false;
            let actions = self.transition.outputs_lost();
            self.actions(actions, ledger);
        }
        if self.reconnect_pending && self.transition.live_count() == 0 {
            self.reconnect_pending = false;
            self.connected = true;
            self.reconnect_wanted = self.transition.reconnect();
        }
        if self.connected
            && self.reconnect_wanted
            && self.reconnect_read.is_none()
            && self
                .worker
                .submit(Job::Reconnect(self.connection_epoch))
                .is_ok()
        {
            self.reconnect_origin = self.latest.clone();
            self.reconnect_read = Some(self.connection_epoch);
            self.reconnect_wanted = false;
        }
        self.launch(ledger);
        self.check_owner()?;
        for _ in 0..CAPACITY {
            self.check_owner()?;
            let Some(reply) = self.worker.poll() else {
                break;
            };
            self.reply(reply, ledger);
            self.check_owner()?;
        }
        if let Some(read) = self.metadata_read.take() {
            self.handle_settings_read(read.as_deref().cloned().map_err(AsRef::as_ref), ledger);
        }
        self.launch(ledger);
        for _ in 0..CAPACITY {
            self.check_owner()?;
            let Some(event) = self.backend.poll() else {
                break;
            };
            self.event(event, ledger);
            if self.owner_lost {
                return Err(ErrorCode::Io);
            }
        }
        let actions = self.transition.tick();
        self.actions(actions, ledger);
        if !self.saving {
            if let Some((snapshot, explicit)) = self.deferred_snapshot.take() {
                self.observe_external_with(snapshot, ledger, explicit);
            }
        }
        self.try_follow(ledger);
        self.advance_playlist(ledger);
        self.check_owner()?;
        self.backend.flush();
        if self.initialized {
            self.publication_error=self.read_error.clone().or_else(||self.publish(hub).err().map(|code|ProtocolError {
            code,
            message: "execution state exceeds publication capacity; Status and Resync are unavailable; settings have not been truncated".into(),
        }));
        }
        for (key, outcome) in std::mem::take(&mut self.terminal) {
            if let Some(i) = self.index(&key) {
                if matches!(
                    &outcome,
                    TerminalOutcome::Failed {
                        effect: FailureEffect::AppliedNotSaved
                            | FailureEffect::AppliedDurabilityUnknown,
                        ..
                    }
                ) && self.latest.as_ref() == Some(&key)
                {
                    if let (Some(attempt), Some(accepted)) =
                        (self.work[i].attempt, self.work[i].accepted.clone())
                    {
                        let original =
                            if let Operation::RetrySave { target, .. } = &self.work[i].operation {
                                target.clone()
                            } else {
                                key.clone()
                            };
                        self.retry_save = Some(RetrySave {
                            key: original,
                            attempt,
                            accepted,
                        });
                    }
                }
                if let Some(done) = ledger.complete(
                    self.work[i].token.as_ref().expect("dispatched terminal"),
                    outcome,
                ) {
                    self.completions.push(done);
                    self.work.remove(i);
                }
            }
        }
        Ok(std::mem::take(&mut self.completions))
    }
}
pub(super) fn store_code(error: &StoreError) -> ErrorCode {
    match error {
        StoreError::Stale => ErrorCode::StaleGeneration,
        StoreError::CapacityExceeded => ErrorCode::CapacityExceeded,
        StoreError::UnsupportedTargets => ErrorCode::UnsupportedOperation,
        _ => ErrorCode::Io,
    }
}
fn settings_failure(operation: &str, error: &StoreError) -> ProtocolError {
    ProtocolError {
        code: store_code(error),
        message: bounded_failure_reason(&format!("{operation}: {error}")).into(),
    }
}
fn failure(code: ErrorCode, effect: FailureEffect) -> TerminalOutcome {
    TerminalOutcome::Failed {
        error: ProtocolError {
            code,
            message: format!("control execution: {code:?}"),
        },
        effect,
    }
}

pub(super) fn assignment_fits(assignment: &Assignment) -> bool {
    serde_json::to_vec(assignment).is_ok_and(|bytes| bytes.len() <= MAX_ASSIGNMENT_BYTES)
}

fn playback(snapshot: &settings::Snapshot, output: &OutputId) -> SavedPlayback {
    SavedPlayback {
        generation: snapshot.generation,
        request_generation: snapshot
            .saved_requests
            .get(output)
            .copied()
            .unwrap_or(RequestGeneration(0)),
        assignment: snapshot.assignments.get(output).cloned(),
        intent: if snapshot.intents.get(output) == Some(&settings::PlaybackIntent::Stopped) {
            PlaybackIntent::Stopped
        } else {
            PlaybackIntent::Playing
        },
    }
}

fn same_saved_target(a: &SavedPlayback, b: &SavedPlayback) -> bool {
    a.request_generation == b.request_generation
        && a.assignment == b.assignment
        && a.intent == b.intent
}

fn matches_saved_outputs(
    snapshot: &settings::Snapshot,
    output: &OutputId,
    outputs: &[OutputId],
) -> bool {
    let Some(assignment) = snapshot.assignments.get(output) else {
        return outputs.len() == 1;
    };
    match assignment.ownership {
        settings::Ownership::Independent => outputs.len() == 1,
        ownership @ settings::Ownership::Span { .. } => {
            let mut members = snapshot
                .assignments
                .iter()
                .filter(|(_, assignment)| assignment.ownership == ownership)
                .map(|(output, _)| output);
            members.clone().count() == outputs.len() && members.all(|id| outputs.contains(id))
        }
    }
}

#[cfg(test)]
#[path = "execution_worker_tests.rs"]
mod worker_tests;
