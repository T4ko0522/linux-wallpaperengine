//! A serialized, nonblocking transition for one conflicting output domain.
//!
//! `T` owns the caller's Ledger completion token and settings AcceptedChange.
//! Drain every returned action. Prepare transfers a unique lease to the backend;
//! return it through `released` only after callbacks, workers, GPU/audio/script
//! resources are quiescent. Dropping a lease is NOT a cleanup acknowledgment.
//! Before `begin_fade`, check SettingsStore::is_current and Ledger::begin_apply.
//! Mark stop/retry-save Applying before calling them. For cancel, decide in this
//! core before mutating Ledger to Cancelling, on the same serialized event loop.
//! Persist must use SettingsStore::persist (including its locked generation check),
//! never a blind write. No terminal history is retained here: forward Terminal to
//! Ledger::complete. Backend failures never imply that resources were released.
mod targets;
pub use targets::{SpanOutputs, Target, TargetError};

use crate::{
    MonotonicClock,
    settings::{DEFAULT_FADE_MS, SavedAssignment},
};
use std::sync::atomic::{AtomicU64, Ordering};
use wallpaperengine_protocol::{CancellationReason, ConfigGeneration, Lifecycle, PlaybackIntent};

/// Process-local execution order, distinct from shared request/config generations.
/// The settings AcceptedChange stays in T and is checked by the adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct AttemptGeneration(pub u64);
const MAX_DEFERRED_STOPS: usize = 64;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SessionId(u64);
impl SessionId {
    pub fn get(self) -> u64 {
        self.0
    }
}
/// Unique backend ownership capability; deliberately neither Clone nor Copy.
#[derive(Debug)]
pub struct SessionLease {
    id: SessionId,
}
impl SessionLease {
    pub fn allocate() -> Result<Self, Rejection> {
        next_id().map(|id| Self { id: SessionId(id) })
    }

    pub fn id(&self) -> SessionId {
        self.id
    }
}
/// A follow carries the authoritative snapshot generation, after FollowCursor
/// has permitted this attempt. Local unsaved requests cannot claim that authority.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedPlayback {
    pub generation: ConfigGeneration,
    /// Last committed request for this target; unrelated config updates keep it.
    pub request_generation: wallpaperengine_protocol::RequestGeneration,
    pub assignment: Option<SavedAssignment>,
    pub intent: PlaybackIntent,
}
impl SavedPlayback {
    fn same_target(&self, other: &Self) -> bool {
        self.request_generation == other.request_generation
            && self.assignment == other.assignment
            && self.intent == other.intent
    }
}
#[derive(Debug, Clone, PartialEq)]
pub enum Persistence {
    Save,
    Follow(Box<SavedPlayback>),
    /// Another item of the same durable assignment. Unlike an external follow,
    /// admission does not invalidate the currently saved display on failure.
    Advance(Box<SavedPlayback>),
    /// Independent content without durable settings, such as a window playlist.
    Volatile,
}
#[derive(Debug)]
pub struct Request<T> {
    pub ticket: T,
    /// Monotonic local execution order, not ConfigGeneration. The adapter keeps
    /// the settings AcceptedChange generation inside T and checks it externally.
    /// Every explicit follow/reconnect attempt receives a fresh local order.
    pub generation: AttemptGeneration,
    pub persistence: Persistence,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Cancelled(CancellationReason),
    Failed,
    AppliedNotSaved,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveResult {
    Saved,
    Failed,
    Stale,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    Stale,
    ApplyStarted,
    NotPending,
    Busy,
    Exhausted,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mix {
    pub opacity: f32,
    pub gain: f32,
}
/// Single-use acknowledgment for this particular save attempt, not just a generation.
#[derive(Debug)]
pub struct SaveToken {
    owner: u64,
    serial: u64,
    pub generation: AttemptGeneration,
}
#[derive(Debug)]
pub enum Action<T> {
    /// Backend must start silent and invisible, including during partial creation.
    Prepare {
        lease: SessionLease,
        generation: AttemptGeneration,
    },
    /// Stop is idempotent; release acknowledgment includes notification shutdown.
    Stop {
        session: SessionId,
    },
    Mix {
        session: SessionId,
        mix: Mix,
    },
    Pause {
        session: SessionId,
        paused: bool,
    },
    Persist {
        token: SaveToken,
    },
    /// Apply/present the final mix before acknowledging via `presented`.
    Present {
        session: SessionId,
    },
    Lifecycle {
        session: SessionId,
        state: Lifecycle,
    },
    Terminal {
        ticket: T,
        outcome: Outcome,
    },
}
struct Session<T> {
    id: SessionId,
    generation: AttemptGeneration,
    phase: Lifecycle,
    applied: bool,
    mix: f32,
    request: Option<Request<T>>,
    terminal: Option<Outcome>,
}
#[derive(Clone, Copy)]
struct Retry {
    generation: AttemptGeneration,
    displayed: Option<AttemptGeneration>,
}
struct Saving<T> {
    request: Request<T>,
    serial: u64,
    displayed: Option<AttemptGeneration>,
    result: Option<SaveResult>,
    failed: bool,
}
/// One instance per independent screen or shared span, never per span output.
/// Target::conflicts identifies conflicting routing domains. A partial-span
/// change must first plan the unaffected outputs (Target::remaining_outputs).
/// A single event loop orders tick/stop/ack calls, including at the fade boundary.
pub struct Transition<T, C> {
    clock: C,
    owner: u64,
    current: Option<Session<T>>,
    incoming: Option<Session<T>>,
    retiring: Vec<Session<T>>,
    pending: Option<Request<T>>,
    stopping: Option<Request<T>>,
    deferred_stops: Vec<Request<T>>,
    saving: Option<Saving<T>>,
    save_serial: u64,
    latest: Option<AttemptGeneration>,
    displayed: Option<AttemptGeneration>,
    saved: Option<AttemptGeneration>,
    saved_order: Option<AttemptGeneration>,
    retryable: Option<Retry>,
    configured_fade_ms: u64,
    fade_ms: u64,
    elapsed: u64,
    last_tick: u64,
    fading: bool,
    awaiting_frame: bool,
    paused: bool,
    muted: bool,
    disconnected: bool,
    applied_intent: PlaybackIntent,
    reconnect_intent: PlaybackIntent,
    observed_intent: Option<SavedPlayback>,
    external_change: Option<ConfigGeneration>,
    fade_external_change: Option<ConfigGeneration>,
}
fn next_id() -> Result<u64, Rejection> {
    NEXT_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| Rejection::Exhausted)
}
impl<T, C: MonotonicClock> Transition<T, C> {
    pub fn new(clock: C) -> Self {
        Self {
            clock,
            owner: next_id().expect("session identity space exhausted"),
            current: None,
            incoming: None,
            retiring: Vec::new(),
            pending: None,
            stopping: None,
            deferred_stops: Vec::new(),
            saving: None,
            save_serial: 0,
            latest: None,
            displayed: None,
            saved: None,
            saved_order: None,
            retryable: None,
            configured_fade_ms: DEFAULT_FADE_MS,
            fade_ms: DEFAULT_FADE_MS,
            elapsed: 0,
            last_tick: 0,
            fading: false,
            awaiting_frame: false,
            paused: false,
            muted: false,
            disconnected: false,
            applied_intent: PlaybackIntent::Playing,
            reconnect_intent: PlaybackIntent::Playing,
            observed_intent: None,
            external_change: None,
            fade_external_change: None,
        }
    }
    pub fn applied_intent(&self) -> PlaybackIntent {
        self.applied_intent
    }
    pub fn reconnect_intent(&self) -> PlaybackIntent {
        self.reconnect_intent
    }
    fn can_observe(&self, snapshot: &SavedPlayback, intent: PlaybackIntent) -> bool {
        snapshot.intent == intent
            && self.observed_intent.as_ref().is_none_or(|seen| {
                snapshot.generation > seen.generation
                    || (snapshot.generation == seen.generation && snapshot.same_target(seen))
            })
    }
    /// Observe a verified snapshot for this target, initially before dispatching
    /// operations and later on external settings notifications. A global config
    /// revision alone cannot undo a local unsaved stop: the assignment or intent
    /// must actually change. This does not schedule a retry; use FollowCursor.
    pub fn observe_saved_intent(&mut self, snapshot: &SavedPlayback) -> bool {
        self.observe_snapshot(snapshot, true)
    }
    fn observe_snapshot(&mut self, snapshot: &SavedPlayback, external: bool) -> bool {
        if self
            .observed_intent
            .as_ref()
            .is_some_and(|seen| snapshot.generation <= seen.generation)
        {
            return false;
        }
        let changed = self
            .observed_intent
            .as_ref()
            .is_none_or(|seen| !snapshot.same_target(seen));
        self.observed_intent = Some(snapshot.clone());
        if external && changed {
            self.external_change = Some(snapshot.generation);
            self.reconnect_intent = snapshot.intent;
        }
        changed
    }
    /// Record the SettingsStore snapshot returned by this exact local save before
    /// `saved`. A delayed local acknowledgment never changes reconnect intent;
    /// the apply/stop operation has already established it. External notifications
    /// of this same snapshot then remain idempotent. The adapter must defer
    /// watcher/poll snapshots while a local save is outstanding, recording this
    /// owned acknowledgment first, then processing the latest deferred snapshot.
    /// Settings snapshots have no writer identity; do not classify a local commit
    /// notification as an external change before its owned save result arrives.
    pub fn observe_local_save(&mut self, token: &SaveToken, snapshot: &SavedPlayback) -> bool {
        if token.owner != self.owner
            || !self.saving.as_ref().is_some_and(|s| {
                s.serial == token.serial && s.request.generation == token.generation
            })
        {
            return false;
        }
        self.observe_snapshot(snapshot, false)
    }
    /// Allocate an order for a new local attempt, including an explicitly
    /// permitted retry of the same FollowCursor configuration generation.
    pub fn next_attempt(&self) -> Result<AttemptGeneration, Rejection> {
        self.latest
            .map_or(Some(1), |g| g.0.checked_add(1))
            .map(AttemptGeneration)
            .ok_or(Rejection::Exhausted)
    }
    pub fn displayed(&self) -> Option<AttemptGeneration> {
        self.displayed
    }
    pub fn saved_generation(&self) -> Option<AttemptGeneration> {
        self.saved
    }
    pub fn unsaved(&self) -> bool {
        self.displayed != self.saved || self.retryable.is_some()
    }
    pub fn live_count(&self) -> usize {
        usize::from(self.current.is_some())
            + usize::from(self.incoming.is_some())
            + self.retiring.len()
    }
    pub fn lifecycle(&self, id: SessionId) -> Option<Lifecycle> {
        self.sessions().find(|s| s.id == id).map(|s| s.phase)
    }
    fn sessions(&self) -> impl Iterator<Item = &Session<T>> {
        self.current
            .iter()
            .chain(self.incoming.iter())
            .chain(self.retiring.iter())
    }
    pub fn mix(&self, id: SessionId) -> Option<Mix> {
        self.sessions().find(|s| s.id == id).map(|s| Mix {
            opacity: s.mix,
            gain: if self.muted || self.paused {
                0.0
            } else {
                s.mix
            },
        })
    }
    fn emit_mix(&self, actions: &mut Vec<Action<T>>) {
        for s in self.current.iter().chain(self.incoming.iter()) {
            actions.push(Action::Mix {
                session: s.id,
                mix: self.mix(s.id).unwrap(),
            });
        }
    }
    fn terminal(request: Request<T>, outcome: Outcome, actions: &mut Vec<Action<T>>) {
        actions.push(Action::Terminal {
            ticket: request.ticket,
            outcome,
        });
    }
    fn accept(&mut self, generation: AttemptGeneration) -> Result<(), Rejection> {
        if self.latest.is_some_and(|g| generation <= g) {
            return Err(Rejection::Stale);
        }
        self.latest = Some(generation);
        self.retryable = None;
        Ok(())
    }
    /// The returned rejection retains the owned request so its caller can complete it.
    pub fn replace(
        &mut self,
        request: Request<T>,
    ) -> Result<Vec<Action<T>>, (Rejection, Request<T>)> {
        if self.disconnected || !self.can_accept() {
            return Err((Rejection::Busy, request));
        }
        if let Persistence::Follow(ref snapshot) | Persistence::Advance(ref snapshot) =
            request.persistence
        {
            if !self.can_observe(snapshot, PlaybackIntent::Playing) {
                return Err((Rejection::Stale, request));
            }
        }
        if let Err(e) = self.accept(request.generation) {
            return Err((e, request));
        }
        if let Persistence::Follow(ref snapshot) = request.persistence {
            self.observe_saved_intent(snapshot);
            self.saved = Some(request.generation);
            self.saved_order = Some(request.generation);
        } else if let Persistence::Advance(ref snapshot) = request.persistence {
            self.observe_saved_intent(snapshot);
        }
        let mut actions = Vec::new();
        if let Some(old) = self.stopping.take() {
            self.defer_stop(old, &mut actions);
        }
        if let Some(old) = self.pending.replace(request) {
            Self::terminal(
                old,
                Outcome::Cancelled(CancellationReason::Superseded),
                &mut actions,
            );
        }
        if self.fading {
            if let Some(s) = &mut self.incoming {
                s.terminal = Some(Outcome::Cancelled(CancellationReason::Superseded));
            }
        } else if let Some(s) = self.incoming.take() {
            self.retire(
                s,
                Outcome::Cancelled(CancellationReason::Superseded),
                &mut actions,
            );
        }
        self.advance(&mut actions);
        Ok(actions)
    }
    fn retire(&mut self, mut s: Session<T>, outcome: Outcome, actions: &mut Vec<Action<T>>) {
        s.phase = Lifecycle::Stopping;
        s.mix = 0.0;
        // A superseded request cannot become failed/successful later.
        s.terminal = Some(s.terminal.unwrap_or(outcome));
        actions.push(Action::Mix {
            session: s.id,
            mix: Mix {
                opacity: 0.0,
                gain: 0.0,
            },
        });
        actions.push(Action::Stop { session: s.id });
        self.retiring.push(s);
    }
    fn advance(&mut self, actions: &mut Vec<Action<T>>) {
        if !self.retiring.is_empty() {
            return;
        }
        for r in self.deferred_stops.drain(..) {
            Self::terminal(
                r,
                Outcome::Cancelled(CancellationReason::Superseded),
                actions,
            );
        }
        self.finish_save(actions);
        if self.saving.is_none() {
            if let Some(r) = self.stopping.take() {
                self.persist_or_finish(r, actions);
                return;
            }
        }
        if self.stopping.is_some() {
            return;
        }
        if self.disconnected {
            return;
        }
        if let Some(s) = self.current.as_mut().filter(|_| self.saving.is_none()) {
            if let Some(r) = s.request.take() {
                if let Some(outcome) = s.terminal.take() {
                    Self::terminal(r, outcome, actions);
                } else {
                    self.persist_or_finish(r, actions);
                }
            }
        }
        if self.incoming.is_none() && !self.fading {
            if let Some(request) = self.pending.take() {
                match next_id() {
                    Ok(id) => {
                        let id = SessionId(id);
                        let generation = request.generation;
                        self.incoming = Some(Session {
                            id,
                            generation,
                            phase: Lifecycle::Loading,
                            applied: false,
                            mix: 0.0,
                            request: Some(request),
                            terminal: None,
                        });
                        actions.push(Action::Prepare {
                            lease: SessionLease { id },
                            generation,
                        });
                    }
                    Err(_) => Self::terminal(request, Outcome::Failed, actions),
                }
            }
        }
    }
    fn persist_or_finish(&mut self, r: Request<T>, actions: &mut Vec<Action<T>>) {
        if self.latest != Some(r.generation) {
            Self::terminal(
                r,
                Outcome::Cancelled(CancellationReason::Superseded),
                actions,
            );
        } else if matches!(r.persistence, Persistence::Volatile) {
            Self::terminal(r, Outcome::Success, actions);
        } else if matches!(
            r.persistence,
            Persistence::Follow(_) | Persistence::Advance(_)
        ) {
            self.saved = self.displayed;
            self.saved_order = Some(r.generation);
            Self::terminal(r, Outcome::Success, actions);
        } else if let Some(serial) = self.save_serial.checked_add(1) {
            self.save_serial = serial;
            actions.push(Action::Persist {
                token: SaveToken {
                    owner: self.owner,
                    serial,
                    generation: r.generation,
                },
            });
            self.saving = Some(Saving {
                request: r,
                serial,
                displayed: self.displayed,
                result: None,
                failed: false,
            });
        } else {
            self.retryable = Some(Retry {
                generation: r.generation,
                displayed: self.displayed,
            });
            Self::terminal(r, Outcome::AppliedNotSaved, actions);
        }
    }
    /// A prepared program is insufficient: ack only a renderable first frame.
    pub fn first_frame(&mut self, lease: &SessionLease) -> bool {
        if let Some(s) = self
            .incoming
            .as_mut()
            .filter(|s| s.id == lease.id && s.phase == Lifecycle::Loading)
        {
            s.phase = Lifecycle::Ready;
            true
        } else {
            false
        }
    }
    /// `current` is the external, fresh settings-generation check. This call is
    /// the irreversible boundary; the adapter must mark Ledger Applying here.
    pub fn begin_fade(&mut self, lease: &SessionLease, current: bool) -> Vec<Action<T>> {
        let mut actions = Vec::new();
        let Some(s) = self
            .incoming
            .as_ref()
            .filter(|s| s.id == lease.id && s.phase == Lifecycle::Ready)
        else {
            return actions;
        };
        if !current || self.latest != Some(s.generation) {
            let s = self.incoming.take().unwrap();
            self.retire(
                s,
                Outcome::Cancelled(CancellationReason::Superseded),
                &mut actions,
            );
            return actions;
        }
        let s = self.incoming.as_mut().unwrap();
        s.applied = true;
        s.phase = if self.paused {
            Lifecycle::Paused
        } else {
            Lifecycle::Running
        };
        actions.push(Action::Pause {
            session: s.id,
            paused: self.paused,
        });
        self.fade_external_change = self.external_change;
        self.fading = true;
        self.fade_ms = self.configured_fade_ms;
        self.elapsed = 0;
        self.last_tick = self.clock.now().0;
        if self.fade_ms == 0 {
            actions.extend(self.tick());
        } else {
            self.emit_mix(&mut actions);
        }
        actions
    }
    /// Update the duration for the next fade.
    pub fn set_fade_ms(&mut self, duration: u64) {
        self.configured_fade_ms = duration;
    }
    pub fn tick(&mut self) -> Vec<Action<T>> {
        let mut actions = Vec::new();
        let now = self.clock.now().0;
        if self.fading && !self.awaiting_frame {
            if !self.paused {
                self.elapsed = self
                    .elapsed
                    .saturating_add(now.saturating_sub(self.last_tick))
                    .min(self.fade_ms);
            }
            self.last_tick = self.last_tick.max(now);
            let t = if self.fade_ms == 0 {
                1.0
            } else {
                self.elapsed as f32 / self.fade_ms as f32
            };
            if let Some(s) = &mut self.current {
                s.mix = 1.0 - t;
            }
            if let Some(s) = &mut self.incoming {
                s.mix = t;
            }
            self.emit_mix(&mut actions);
            if self.elapsed == self.fade_ms {
                self.awaiting_frame = true;
                actions.push(Action::Present {
                    session: self.incoming.as_ref().unwrap().id,
                });
            }
        }
        actions
    }
    /// Confirms the final blended frame/gain were applied successfully. Failure
    /// before this ack uses `failed`, preserving the old session for rollback.
    pub fn presented(&mut self, lease: &SessionLease) -> Vec<Action<T>> {
        let mut actions = Vec::new();
        if !self.awaiting_frame || self.incoming.as_ref().is_none_or(|s| s.id != lease.id) {
            return actions;
        }
        self.awaiting_frame = false;
        self.fading = false;
        if let Some(s) = self.current.take() {
            self.retire(
                s,
                Outcome::Cancelled(CancellationReason::Superseded),
                &mut actions,
            );
        }
        self.current = self.incoming.take();
        self.applied_intent = PlaybackIntent::Playing;
        if self.fade_external_change == self.external_change {
            self.reconnect_intent = PlaybackIntent::Playing;
        }
        self.displayed = self.current.as_ref().map(|s| s.generation);
        self.advance(&mut actions);
        actions
    }
    /// Access the adapter's owned capability/specification while preparing,
    /// applying or saving. Use Arc inside T when an async worker needs ownership.
    pub fn ticket(&self, generation: AttemptGeneration) -> Option<&T> {
        self.sessions()
            .filter_map(|s| s.request.as_ref())
            .chain(self.pending.iter())
            .chain(self.stopping.iter())
            .chain(self.deferred_stops.iter())
            .chain(self.saving.iter().map(|s| &s.request))
            .find(|r| r.generation == generation)
            .map(|r| &r.ticket)
    }
    pub fn set_muted(&mut self, muted: bool) -> Vec<Action<T>> {
        self.muted = muted;
        let mut actions = Vec::new();
        self.emit_mix(&mut actions);
        actions
    }
    pub fn set_paused(&mut self, paused: bool) -> Vec<Action<T>> {
        let mut actions = self.tick();
        self.paused = paused;
        for s in self.current.iter_mut().chain(self.incoming.iter_mut()) {
            if matches!(s.phase, Lifecycle::Running | Lifecycle::Paused) {
                s.phase = if paused {
                    Lifecycle::Paused
                } else {
                    Lifecycle::Running
                };
                actions.push(Action::Pause {
                    session: s.id,
                    paused,
                });
            }
        }
        self.last_tick = self.clock.now().0;
        self.emit_mix(&mut actions);
        actions
    }
    /// Includes budget denial and partial initialization failure; never stop the
    /// old session to make room. Cleanup must still return the acquired lease.
    pub fn failed(&mut self, lease: &SessionLease) -> Vec<Action<T>> {
        let mut actions = Vec::new();
        if self.incoming.as_ref().is_some_and(|s| s.id == lease.id) {
            let mut s = self.incoming.take().unwrap();
            s.phase = Lifecycle::Failed;
            self.fading = false;
            self.awaiting_frame = false;
            actions.push(Action::Lifecycle {
                session: s.id,
                state: Lifecycle::Failed,
            });
            self.retire(s, Outcome::Failed, &mut actions);
            if let Some(s) = &mut self.current {
                s.mix = 1.0;
            }
            self.emit_mix(&mut actions);
        } else if self.current.as_ref().is_some_and(|s| s.id == lease.id) {
            let s = self.current.take().unwrap();
            if let Some(saving) = &mut self.saving {
                if saving.request.generation == s.generation {
                    saving.failed = true;
                }
            }
            self.retryable = None;
            self.displayed = None;
            actions.push(Action::Lifecycle {
                session: s.id,
                state: Lifecycle::Failed,
            });
            self.retire(s, Outcome::Failed, &mut actions);
        }
        actions
    }
    /// Explicit cancellation only accepts pending/preparing work. No retained
    /// history: query Ledger for already-completed requests.
    pub fn cancel(&mut self, generation: AttemptGeneration) -> Result<Vec<Action<T>>, Rejection> {
        let mut actions = Vec::new();
        if self
            .pending
            .as_ref()
            .is_some_and(|r| r.generation == generation)
        {
            Self::terminal(
                self.pending.take().unwrap(),
                Outcome::Cancelled(CancellationReason::Requested),
                &mut actions,
            );
        } else if self
            .incoming
            .as_ref()
            .is_some_and(|s| s.generation == generation)
        {
            if self.fading {
                return Err(Rejection::ApplyStarted);
            }
            let s = self.incoming.take().unwrap();
            self.retire(
                s,
                Outcome::Cancelled(CancellationReason::Requested),
                &mut actions,
            );
        } else if let Some(s) = self
            .retiring
            .iter_mut()
            .find(|s| s.generation == generation && s.request.is_some())
        {
            if s.applied {
                return Err(Rejection::ApplyStarted);
            }
            s.terminal = Some(Outcome::Cancelled(CancellationReason::Requested));
        } else if self.ticket(generation).is_some() {
            return Err(Rejection::ApplyStarted);
        } else {
            return Err(Rejection::NotPending);
        }
        Ok(actions)
    }
    /// All calls, including a tick at exactly 300ms, are serialized. Stop first
    /// suppresses that fade completion; tick first may issue a save whose store
    /// generation check must reject it after the stop has been accepted.
    pub fn stop(&mut self, request: Request<T>) -> Result<Vec<Action<T>>, (Rejection, Request<T>)> {
        if !self.can_accept() {
            return Err((Rejection::Busy, request));
        }
        if let Persistence::Follow(ref snapshot) | Persistence::Advance(ref snapshot) =
            request.persistence
        {
            if !self.can_observe(snapshot, PlaybackIntent::Stopped) {
                return Err((Rejection::Stale, request));
            }
        }
        if let Err(e) = self.accept(request.generation) {
            return Err((e, request));
        }
        if let Persistence::Follow(ref snapshot) = request.persistence {
            self.observe_saved_intent(snapshot);
            self.saved = None;
            self.saved_order = Some(request.generation);
        } else if let Persistence::Advance(ref snapshot) = request.persistence {
            self.observe_saved_intent(snapshot);
        }
        let mut actions = Vec::new();
        self.applied_intent = PlaybackIntent::Stopped;
        self.reconnect_intent = PlaybackIntent::Stopped;
        if let Some(old) = self.stopping.replace(request) {
            self.defer_stop(old, &mut actions);
        }
        self.stop_sessions(&mut actions);
        self.advance(&mut actions);
        Ok(actions)
    }
    /// Check before SettingsStore acceptance on the same event loop. Bounded
    /// cleanup completions have separate capacity from the latest pending load.
    pub fn can_accept(&self) -> bool {
        self.stopping.is_none()
            || self.retiring.is_empty()
            || self.deferred_stops.len() < MAX_DEFERRED_STOPS
    }
    fn defer_stop(&mut self, request: Request<T>, actions: &mut Vec<Action<T>>) {
        if self.retiring.is_empty() {
            Self::terminal(
                request,
                Outcome::Cancelled(CancellationReason::Superseded),
                actions,
            );
        } else {
            self.deferred_stops.push(request);
        }
    }
    fn stop_sessions(&mut self, actions: &mut Vec<Action<T>>) {
        self.fading = false;
        self.awaiting_frame = false;
        if let Some(r) = self.pending.take() {
            Self::terminal(r, Outcome::Cancelled(CancellationReason::Stopped), actions);
        }
        if let Some(s) = self.incoming.take() {
            self.retire(s, Outcome::Cancelled(CancellationReason::Stopped), actions);
        }
        if let Some(s) = self.current.take() {
            self.retire(s, Outcome::Cancelled(CancellationReason::Stopped), actions);
        }
        self.displayed = None;
    }
    /// Full output loss releases all resource classes. The caller keeps the
    /// assignment intent; no automatic attempt is generated here.
    pub fn outputs_lost(&mut self) -> Vec<Action<T>> {
        let mut actions = Vec::new();
        self.disconnected = true;
        self.stop_sessions(&mut actions);
        actions
    }
    /// Reconnection permits a fresh generation only after cleanup; explicit
    /// stop requires a subsequent explicit replace/resume instead.
    pub fn reconnect(&mut self) -> bool {
        if self.live_count() != 0 {
            return false;
        }
        self.disconnected = false;
        self.reconnect_intent == PlaybackIntent::Playing
    }
    pub fn released(&mut self, lease: SessionLease) -> Result<Vec<Action<T>>, SessionLease> {
        let mut actions = Vec::new();
        if let Some(i) = self.retiring.iter().position(|s| s.id == lease.id) {
            let mut s = self.retiring.remove(i);
            s.phase = Lifecycle::Stopped;
            actions.push(Action::Lifecycle {
                session: s.id,
                state: Lifecycle::Stopped,
            });
            if let Some(r) = s.request {
                Self::terminal(
                    r,
                    s.terminal
                        .unwrap_or(Outcome::Cancelled(CancellationReason::Superseded)),
                    &mut actions,
                );
            }
            self.advance(&mut actions);
            Ok(actions)
        } else {
            Err(lease)
        }
    }
    pub fn saved(&mut self, token: SaveToken, result: SaveResult) -> Vec<Action<T>> {
        let mut actions = Vec::new();
        if token.owner != self.owner
            || !self.saving.as_ref().is_some_and(|s| {
                s.serial == token.serial && s.request.generation == token.generation
            })
        {
            return actions;
        }
        self.saving.as_mut().unwrap().result = Some(result);
        self.advance(&mut actions);
        actions
    }
    fn finish_save(&mut self, actions: &mut Vec<Action<T>>) {
        if self.saving.as_ref().is_none_or(|s| s.result.is_none()) {
            return;
        }
        let s = self.saving.take().unwrap();
        let result = s.result.unwrap();
        // Record the assignment actually committed, even if a later request or
        // disconnection changed the display before this acknowledgment arrived.
        if result == SaveResult::Saved && self.saved_order.is_none_or(|g| g <= s.request.generation)
        {
            self.saved = s.displayed;
            self.saved_order = Some(s.request.generation);
        }
        let outcome = if self.latest != Some(s.request.generation) || result == SaveResult::Stale {
            Outcome::Cancelled(CancellationReason::Superseded)
        } else if s.failed {
            Outcome::Failed
        } else if result == SaveResult::Failed {
            self.retryable = Some(Retry {
                generation: s.request.generation,
                displayed: s.displayed,
            });
            Outcome::AppliedNotSaved
        } else {
            self.retryable = None;
            Outcome::Success
        };
        Self::terminal(s.request, outcome, actions);
    }

    /// A retry is a separate Ledger operation, using the original AcceptedChange.
    /// The failed operation's terminal result is never rewritten.
    pub fn retry_save(
        &mut self,
        ticket: T,
        generation: AttemptGeneration,
    ) -> Result<Vec<Action<T>>, (Rejection, T)> {
        if self.retryable.map(|r| r.generation) != Some(generation)
            || self.latest != Some(generation)
        {
            return Err((Rejection::Stale, ticket));
        }
        if self.saving.is_some() {
            return Err((Rejection::Busy, ticket));
        }
        let displayed = self.retryable.unwrap().displayed;
        let mut actions = Vec::new();
        self.persist_or_finish(
            Request {
                ticket,
                generation,
                persistence: Persistence::Save,
            },
            &mut actions,
        );
        if let Some(saving) = &mut self.saving {
            saving.displayed = displayed;
        }
        Ok(actions)
    }
}

#[cfg(test)]
mod tests;
