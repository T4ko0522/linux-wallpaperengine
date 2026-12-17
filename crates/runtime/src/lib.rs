//! In-memory operation ledger. The owner serializes calls on its event loop;
//! dispatch and subscription polling never call renderer or socket writers.
//! A fresh, unique boot ID must be supplied on every process start.
#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use wallpaperengine_protocol::*;

/// Milliseconds since process boot, never decreasing. Wall-clock time must not
/// be used for lease expiry.
pub trait MonotonicClock {
    fn now(&self) -> BootTimeMs;
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub history: usize,
    /// Maximum serialized bytes retained for terminal results; execution marks
    /// remain until lease expiry even when a result cannot be retained.
    pub result_bytes: usize,
    pub lease_ms: u64,
    pub clients: usize,
    pub queued: usize,
    pub stop_queued: usize,
    pub cancel_queued: usize,
    pub in_flight: usize,
    pub stop_in_flight: usize,
    pub cancel_in_flight: usize,
    pub subscribers: usize,
    pub notifications: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            history: 4096,
            result_bytes: 16 * 1024 * 1024,
            lease_ms: 600_000,
            clients: 4096,
            queued: 64,
            stop_queued: 8,
            cancel_queued: 8,
            in_flight: 64,
            stop_in_flight: 8,
            cancel_in_flight: 8,
            subscribers: 64,
            notifications: 64,
        }
    }
}

type Fingerprint = [u8; 32];
fn key_fingerprint(key: &RequestKey) -> Fingerprint {
    Sha256::digest(serde_json::to_vec(key).expect("protocol key serialization")).into()
}
fn operation_fingerprint(operation: &Operation) -> Fingerprint {
    Sha256::digest(serde_json::to_vec(operation).expect("protocol operation serialization")).into()
}

/// Result replies can carry any valid request ID. ASCII control bytes have the
/// largest JSON expansion (six bytes per input byte), so reserve that envelope.
fn outcome_fits_wire(key: &RequestKey, outcome: &TerminalOutcome) -> bool {
    let completed = Message::Completed {
        key: key.clone(),
        outcome: outcome.clone(),
    };
    let reply = Message::Reply {
        id: RequestId::new("\u{0001}".repeat(MAX_OPAQUE_ID_BYTES)).expect("bounded query ID"),
        result: QueryResult::Result {
            target: key.clone(),
            result: ResultState::Terminal {
                outcome: outcome.clone(),
            },
        },
    };
    [completed, reply]
        .into_iter()
        .all(|message| validate(message).and_then(|m| encode(&m)).is_ok())
}

fn compact_outcome(key: &RequestKey, mut outcome: TerminalOutcome) -> TerminalOutcome {
    if outcome_fits_wire(key, &outcome) {
        return outcome;
    }
    match &mut outcome {
        TerminalOutcome::Failed { error, .. } => {
            // Preserve the actual machine-readable failure and apply state.
            // Diagnostic prose is the only information truncated.
            let mut boundary = error.message.len().min(1024);
            while !error.message.is_char_boundary(boundary) {
                boundary -= 1;
            }
            error.message.truncate(boundary);
            error.message.push_str(" [details truncated]");
        }
        TerminalOutcome::Success { result } => {
            *result = SuccessResult::DetailsOmitted {};
        }
        TerminalOutcome::Cancelled { .. } => {}
    }
    assert!(
        outcome_fits_wire(key, &outcome),
        "bounded terminal representation"
    );
    outcome
}

#[derive(Debug, Clone)]
pub struct CompletionToken {
    boot: BootId,
    key: Fingerprint,
    serial: u64,
    request_key: RequestKey,
}
#[derive(Debug)]
pub struct Dispatch {
    pub key: RequestKey,
    pub operation: Operation,
    pub token: CompletionToken,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Preparing,
    Applying,
    Cancelling,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelStatus {
    Requested,
    AlreadyCompleted,
}

/// Cancellation acknowledgment and an optional terminal event for waiting work.
/// The caller must deliver `completion` independently of the cancel request's
/// own eventual completion. Executing targets finish through `complete` later.
#[derive(Debug, Clone, PartialEq)]
#[must_use = "deliver the target completion when present"]
pub struct CancelDecision {
    pub status: CancelStatus,
    pub completion: Option<ValidatedMessage>,
}

#[derive(Clone, Copy)]
enum Lane {
    Normal,
    Stop,
    Cancel,
}

struct Entry {
    contents: Fingerprint,
    expires: BootTimeMs,
    serial: u64,
    phase: Option<Phase>,
    dispatched: bool,
    lane: Lane,
    outcome: Option<TerminalOutcome>,
    result_bytes: usize,
}
struct Queued {
    key: RequestKey,
    operation: Operation,
    token: CompletionToken,
}

/// No connection owns production operations: dropping a connection or dispatch
/// transport cannot delete accepted entries. Integration must return completion
/// only after its real cleanup/apply/save work has finished.
pub struct Ledger<C> {
    clock: C,
    boot: BootId,
    limits: Limits,
    next_client: u64,
    next_serial: u64,
    clients: BTreeMap<ClientId, BootTimeMs>,
    entries: BTreeMap<Fingerprint, Entry>,
    normal: VecDeque<Queued>,
    stops: VecDeque<Queued>,
    cancels: VecDeque<Queued>,
    active: usize,
    active_stops: usize,
    active_cancels: usize,
    result_bytes: usize,
}
impl<C: MonotonicClock> Ledger<C> {
    pub fn new(boot: BootId, clock: C) -> Self {
        Self::with_limits(boot, clock, Limits::default())
    }
    pub fn with_limits(boot: BootId, clock: C, limits: Limits) -> Self {
        Self {
            clock,
            boot,
            limits,
            next_client: 0,
            next_serial: 0,
            clients: BTreeMap::new(),
            entries: BTreeMap::new(),
            normal: VecDeque::new(),
            stops: VecDeque::new(),
            cancels: VecDeque::new(),
            active: 0,
            active_stops: 0,
            active_cancels: 0,
            result_bytes: 0,
        }
    }
    /// Apply admission settings without changing accepted work, retained
    /// execution marks/results, or the expiry of already issued client leases.
    /// Lower bounds reject new admissions until existing usage falls below them.
    pub fn configure_admission(
        &mut self,
        queued: usize,
        history: usize,
        lease_ms: u64,
    ) -> Result<(), ErrorCode> {
        if queued == 0 || history == 0 || lease_ms == 0 {
            return Err(ErrorCode::InvalidArgument);
        }
        self.limits.queued = queued;
        self.limits.history = history;
        self.limits.lease_ms = lease_ms;
        Ok(())
    }
    fn prune(&mut self) {
        let now = self.clock.now();
        self.clients.retain(|_, expires| *expires > now);
        self.entries
            .retain(|_, e| e.phase.is_some() || e.expires > now);
        self.result_bytes = self.entries.values().map(|e| e.result_bytes).sum();
    }
    pub fn acquire_client(&mut self) -> Result<ClientLease, ErrorCode> {
        self.prune();
        if self.clients.len() >= self.limits.clients {
            return Err(ErrorCode::CapacityExceeded);
        }
        let expires_at = BootTimeMs(
            self.clock
                .now()
                .0
                .checked_add(self.limits.lease_ms)
                .ok_or(ErrorCode::ResourceExhausted)?,
        );
        self.next_client = self
            .next_client
            .checked_add(1)
            .ok_or(ErrorCode::ResourceExhausted)?;
        let client_id = ClientId::new(self.next_client.to_string()).expect("nonempty generated ID");
        self.clients.insert(client_id.clone(), expires_at);
        Ok(ClientLease {
            scope: ClientScope {
                boot_id: self.boot.clone(),
                client_id,
            },
            expires_at,
        })
    }
    fn expires(&self, scope: &ClientScope) -> Result<BootTimeMs, ErrorCode> {
        if scope.boot_id != self.boot {
            return Err(ErrorCode::BootChanged);
        }
        let Some(expires) = self.clients.get(&scope.client_id) else {
            return Err(ErrorCode::InvalidClient);
        };
        if *expires <= self.clock.now() {
            return Err(ErrorCode::ClientExpired);
        }
        Ok(*expires)
    }
    /// Accept a structurally validated mutation. Queries belong to the caller's
    /// protocol adapter; they never consume dispatch capacity here.
    pub fn submit(&mut self, message: ValidatedMessage) -> Result<RequestKey, ErrorCode> {
        // Also bound in-process callers, not just requests decoded from a socket.
        encode(&message).map_err(|_| ErrorCode::InvalidMessage)?;
        let Message::Request {
            id,
            scope: Some(scope),
            operation,
        } = message.into_message()
        else {
            return Err(ErrorCode::InvalidMessage);
        };
        let operation = *operation;
        if !operation.requires_scope() {
            return Err(ErrorCode::UnsupportedOperation);
        }
        let key = RequestKey {
            scope,
            request_id: id,
        };
        let hash = key_fingerprint(&key);
        let contents = operation_fingerprint(&operation);
        // Retained requests can still be observed after expiry, but cannot be
        // admitted again. Replay valid identities before checking capacity.
        if let Some(entry) = self.entries.get(&hash) {
            if entry.expires <= self.clock.now() {
                return Err(ErrorCode::ClientExpired);
            }
            return if entry.contents == contents {
                Ok(key)
            } else {
                Err(ErrorCode::RequestConflict)
            };
        }
        let expires = self.expires(&key.scope)?;
        self.prune();
        if self.entries.len() >= self.limits.history {
            return Err(ErrorCode::CapacityExceeded);
        }
        let lane = match operation {
            Operation::Stop { .. } => Lane::Stop,
            Operation::Cancel { .. } => Lane::Cancel,
            _ => Lane::Normal,
        };
        let (queue, max) = match lane {
            Lane::Stop => (&mut self.stops, self.limits.stop_queued),
            Lane::Cancel => (&mut self.cancels, self.limits.cancel_queued),
            Lane::Normal => (&mut self.normal, self.limits.queued),
        };
        if queue.len() >= max {
            return Err(ErrorCode::CapacityExceeded);
        }
        let serial = self
            .next_serial
            .checked_add(1)
            .ok_or(ErrorCode::ResourceExhausted)?;
        self.next_serial = serial;
        let token = CompletionToken {
            boot: self.boot.clone(),
            key: hash,
            serial,
            request_key: key.clone(),
        };
        queue.push_back(Queued {
            key: key.clone(),
            operation,
            token,
        });
        self.entries.insert(
            hash,
            Entry {
                contents,
                expires,
                serial,
                phase: Some(Phase::Preparing),
                dispatched: false,
                lane,
                outcome: None,
                result_bytes: 0,
            },
        );
        Ok(key)
    }
    /// Stop and cancel work have separate waiting and executing capacity. No synchronous
    /// renderer callback is invoked; a handler owns the returned operation.
    pub fn next_dispatch(&mut self) -> Option<Dispatch> {
        let item = if self.active_stops < self.limits.stop_in_flight && !self.stops.is_empty() {
            self.active_stops += 1;
            self.stops.pop_front()
        } else if self.active_cancels < self.limits.cancel_in_flight && !self.cancels.is_empty() {
            self.active_cancels += 1;
            self.cancels.pop_front()
        } else if self.active < self.limits.in_flight && !self.normal.is_empty() {
            self.active += 1;
            self.normal.pop_front()
        } else {
            None
        }?;
        self.entries.get_mut(&item.token.key)?.dispatched = true;
        Some(Dispatch {
            key: item.key,
            operation: item.operation,
            token: item.token,
        })
    }
    fn running(&mut self, token: &CompletionToken) -> Option<&mut Entry> {
        if token.boot != self.boot {
            return None;
        }
        self.entries
            .get_mut(&token.key)
            .filter(|e| e.serial == token.serial && e.dispatched && e.phase.is_some())
    }
    /// Must be called immediately before an irreversible apply/fade starts.
    pub fn begin_apply(&mut self, token: &CompletionToken) -> bool {
        let Some(e) = self.running(token) else {
            return false;
        };
        if e.phase != Some(Phase::Preparing) {
            return false;
        }
        e.phase = Some(Phase::Applying);
        true
    }
    /// Executing work only records intent: its handler must finish cleanup and
    /// complete it separately with Cancelled. Waiting work has acquired no
    /// external resources, so it is removed and cancelled without dispatch.
    pub fn request_cancel(&mut self, key: &RequestKey) -> Result<CancelDecision, ErrorCode> {
        let e = self
            .entries
            .get_mut(&key_fingerprint(key))
            .ok_or(ErrorCode::NotFound)?;
        match e.phase {
            None => Ok(CancelDecision {
                status: CancelStatus::AlreadyCompleted,
                completion: None,
            }),
            Some(Phase::Applying) => Err(ErrorCode::ApplyStarted),
            _ => {
                e.phase = Some(Phase::Cancelling);
                let completion = if !e.dispatched {
                    let queue = match e.lane {
                        Lane::Normal => &mut self.normal,
                        Lane::Stop => &mut self.stops,
                        Lane::Cancel => &mut self.cancels,
                    };
                    let hash = key_fingerprint(key);
                    let index = queue
                        .iter()
                        .position(|q| q.token.key == hash)
                        .expect("undispatched entry belongs to its queue");
                    let queued = queue.remove(index).expect("located queued request");
                    self.finish(
                        &queued.token,
                        TerminalOutcome::Cancelled {
                            reason: CancellationReason::Requested,
                        },
                    )
                } else {
                    None
                };
                Ok(CancelDecision {
                    status: CancelStatus::Requested,
                    completion,
                })
            }
        }
    }
    pub fn phase(&self, token: &CompletionToken) -> Option<Phase> {
        if token.boot != self.boot {
            return None;
        }
        self.entries
            .get(&token.key)
            .filter(|e| e.serial == token.serial)
            .and_then(|e| e.phase)
    }
    /// Emits exactly one validated live Completed event independently of lease
    /// expiry and history capacity. None means an old/duplicate token or an
    /// incompatible completion after cancellation. Transport must deliver this
    /// event rather than consulting the separately bounded result history.
    #[must_use = "deliver the live completion when present"]
    pub fn complete(
        &mut self,
        token: &CompletionToken,
        outcome: TerminalOutcome,
    ) -> Option<ValidatedMessage> {
        self.running(token)?;
        self.finish(token, outcome)
    }
    fn finish(
        &mut self,
        token: &CompletionToken,
        outcome: TerminalOutcome,
    ) -> Option<ValidatedMessage> {
        self.prune();
        let e = self.entries.get(&token.key)?;
        if token.boot != self.boot || e.serial != token.serial || e.phase.is_none() {
            return None;
        }
        if e.phase == Some(Phase::Cancelling)
            && !matches!(outcome, TerminalOutcome::Cancelled { .. })
        {
            return None;
        }
        let outcome = compact_outcome(&token.request_key, outcome);
        let completion = validate(Message::Completed {
            key: token.request_key.clone(),
            outcome: outcome.clone(),
        })
        .expect("terminal message structure");
        // compact_outcome verifies both the live and the largest query envelope.
        let size = serde_json::to_vec(&outcome)
            .expect("protocol outcome serialization")
            .len();
        let retain = size <= self.limits.result_bytes.saturating_sub(self.result_bytes);
        let e = self
            .entries
            .get_mut(&token.key)
            .expect("terminal entry retained");
        e.phase = None;
        if retain {
            e.outcome = Some(outcome);
            e.result_bytes = size;
            self.result_bytes += size;
        }
        if e.dispatched {
            match e.lane {
                Lane::Stop => self.active_stops -= 1,
                Lane::Cancel => self.active_cancels -= 1,
                Lane::Normal => self.active -= 1,
            }
        }
        Some(completion)
    }
    pub fn result(&self, key: &RequestKey) -> ResultState {
        if key.scope.boot_id != self.boot {
            return ResultState::Unknown {
                reason: UnknownReason::BootChanged,
            };
        }
        if let Some(e) = self.entries.get(&key_fingerprint(key)) {
            if e.phase.is_some() {
                return ResultState::Pending {};
            }
            if e.expires > self.clock.now() {
                return match &e.outcome {
                    Some(outcome) => ResultState::Terminal {
                        outcome: outcome.clone(),
                    },
                    None => ResultState::Unknown {
                        reason: UnknownReason::NotRetained,
                    },
                };
            }
        }
        ResultState::Unknown {
            reason: match self.expires(&key.scope) {
                Ok(_) => UnknownReason::NotFound,
                _ => UnknownReason::LeaseExpired,
            },
        }
    }
}

mod state;
pub use state::{StateHub, StateNotification, Subscription};

pub mod settings;

pub mod session;

pub mod routing;
