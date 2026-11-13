//! Bounded transport for one output's two-session transition. Native owners are
//! constructed, used and dropped inside `spawn`'s closure, never sent across threads.
use super::{Backend, BackendCommand, BackendEvent};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, Thread},
    time::Duration,
};
use wallpaperengine_protocol::Operation;
use wallpaperengine_runtime::session::{Mix, SessionId};

pub const SESSION_CAPACITY: usize = 2;
pub const EVENT_CAPACITY: usize = 16;
#[derive(Clone, Copy)]
struct Snapshot {
    session: SessionId,
    mix: Option<Mix>,
    paused: Option<bool>,
    present: bool,
    stop: bool,
}
struct Slot {
    snapshot: Snapshot,
    prepare: Option<BackendCommand>,
}
struct Shared {
    mailbox: Mutex<[Option<Slot>; SESSION_CAPACITY]>,
    shutdown: AtomicBool,
    lost: AtomicBool,
    finished: AtomicBool,
    terminal: AtomicBool,
}
/// `capabilities` must be an immutable, prevalidated capability lookup, without
/// native ownership, filesystem access or blocking work. It stays on control.
pub struct ThreadedBackend<C> {
    capabilities: C,
    shared: Arc<Shared>,
    staged: [Option<Slot>; SESSION_CAPACITY],
    events: mpsc::Receiver<BackendEvent>,
    thread: Thread,
    dirty: bool,
    highest: Option<SessionId>,
    lost_reported: bool,
}
/// Nonblocking observation of whole-owner shutdown, including destruction of
/// backend, context and Preparation after `run` returns. A process supervisor
/// must observe Complete before exiting normally; Drop alone only requests drain.
pub struct ShutdownReceipt(Arc<Shared>);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownState {
    Draining,
    Complete,
    OwnerLost,
}
impl ShutdownReceipt {
    /// The owner closure and its destructors have returned, including on loss.
    /// This does not turn failed cleanup into a successful shutdown receipt.
    pub fn is_finished(&self) -> bool {
        self.0.finished.load(Ordering::Acquire)
    }

    pub fn state(&self) -> ShutdownState {
        // Acquire completion first: its publication follows every loss write.
        // Reading loss first could race with panic and falsely report Complete.
        let finished = self.0.finished.load(Ordering::Acquire);
        if self.0.lost.load(Ordering::Acquire) {
            ShutdownState::OwnerLost
        } else if finished {
            ShutdownState::Complete
        } else {
            ShutdownState::Draining
        }
    }
}
/// Only this endpoint enters the render closure. `run` accepts borrowed !Send
/// backends, permitting Preparation -> SceneBackend -> monitor construction there.
pub struct RenderWorker {
    shared: Arc<Shared>,
    events: mpsc::SyncSender<BackendEvent>,
}
impl<C: Fn(&Operation) -> bool> ThreadedBackend<C> {
    pub fn spawn(
        capabilities: C,
        owner: impl FnOnce(RenderWorker) + Send + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            mailbox: Mutex::new([None, None]),
            shutdown: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            terminal: AtomicBool::new(false),
        });
        let (send, events) = mpsc::sync_channel(EVENT_CAPACITY);
        let worker = RenderWorker {
            shared: shared.clone(),
            events: send,
        };
        let guard = shared.clone();
        let handle = thread::Builder::new()
            .name("render-owner".into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| owner(worker)));
                if result.is_err() || !guard.shutdown.load(Ordering::Acquire) {
                    guard.lost.store(true, Ordering::Release);
                    guard.terminal.store(true, Ordering::Release);
                }
                guard.finished.store(true, Ordering::Release);
            })?;
        let thread = handle.thread().clone();
        // Never join on the control loop, including Drop. The owner drains its
        // receipts before leaving run, then drops native/context/Preparation locally.
        drop(handle);
        Ok(Self {
            capabilities,
            shared,
            staged: [None, None],
            events,
            thread,
            dirty: false,
            highest: None,
            lost_reported: false,
        })
    }
    pub fn shutdown(self) -> ShutdownReceipt {
        let receipt = ShutdownReceipt(self.shared.clone());
        drop(self);
        receipt
    }
    pub fn restart_required(&self) -> bool {
        self.shared.lost.load(Ordering::Acquire)
    }
}
impl<C: Fn(&Operation) -> bool> Backend for ThreadedBackend<C> {
    fn shutdown(&mut self) -> io::Result<()> {
        self.shared.shutdown.store(true, Ordering::Release);
        self.thread.unpark();
        let receipt = ShutdownReceipt(self.shared.clone());
        while !receipt.is_finished() {
            thread::sleep(Duration::from_millis(2));
        }
        match receipt.state() {
            ShutdownState::Complete => Ok(()),
            _ => Err(io::Error::other(
                "render owner lost; cleanup success is not confirmed",
            )),
        }
    }
    fn restart_required(&self) -> bool {
        ThreadedBackend::restart_required(self)
    }
    fn supports(&self, operation: &Operation) -> bool {
        !self.restart_required() && (self.capabilities)(operation)
    }
    fn command(&mut self, command: BackendCommand) {
        if self.restart_required() {
            return;
        }
        let session = match &command {
            BackendCommand::Prepare { session, .. }
            | BackendCommand::Stop { session }
            | BackendCommand::Mix { session, .. }
            | BackendCommand::Pause { session, .. }
            | BackendCommand::Present { session } => *session,
        };
        if matches!(command, BackendCommand::Prepare { .. }) {
            // IDs are process-unique and monotonic, not shared settings generations.
            if self.highest.is_some_and(|id| session <= id) {
                return;
            }
            let Some(slot) = self.staged.iter_mut().find(|s| s.is_none()) else {
                // Transition promises <=2; violating it is an owner contract error,
                // not permission to invent Released for an untracked allocation.
                self.shared.lost.store(true, Ordering::Release);
                self.shared.terminal.store(true, Ordering::Release);
                return;
            };
            self.highest = Some(session);
            *slot = Some(Slot {
                snapshot: Snapshot {
                    session,
                    mix: None,
                    paused: None,
                    present: false,
                    stop: false,
                },
                prepare: Some(command),
            });
        } else if let Some(slot) = self
            .staged
            .iter_mut()
            .flatten()
            .find(|s| s.snapshot.session == session)
        {
            match command {
                BackendCommand::Stop { .. } => {
                    slot.snapshot.stop = true;
                    slot.snapshot.present = false;
                }
                BackendCommand::Mix { mix, .. } if !slot.snapshot.stop => {
                    slot.snapshot.mix = Some(mix)
                }
                BackendCommand::Pause { paused, .. } if !slot.snapshot.stop => {
                    slot.snapshot.paused = Some(paused)
                }
                BackendCommand::Present { .. } if !slot.snapshot.stop => {
                    slot.snapshot.present = true
                }
                _ => {}
            }
        }
        self.dirty = true;
    }
    fn flush(&mut self) {
        if !self.dirty || self.restart_required() {
            return;
        }
        // Render never executes native work under this mutex. Control nevertheless
        // uses try_lock so a descheduled worker cannot delay a socket tick.
        let Ok(mut mailbox) = self.shared.mailbox.try_lock() else {
            return;
        };
        for (destination, source) in mailbox.iter_mut().zip(&mut self.staged) {
            let Some(source) = source else {
                continue;
            };
            let mut snapshot = source.snapshot;
            let prepare = source
                .prepare
                .take()
                .or_else(|| destination.as_mut().and_then(|s| s.prepare.take()));
            if let Some(old) = destination
                .as_ref()
                .filter(|s| s.snapshot.session == snapshot.session)
            {
                snapshot.present |= old.snapshot.present;
                snapshot.stop |= old.snapshot.stop;
            }
            if snapshot.stop {
                snapshot.present = false;
            }
            *destination = Some(Slot { snapshot, prepare });
            source.snapshot.present = false;
        }
        self.dirty = false;
        drop(mailbox);
        self.thread.unpark();
    }
    fn tick(&mut self) {
        self.flush();
    }
    fn poll(&mut self) -> Option<BackendEvent> {
        if self.lost_reported {
            return None;
        }
        // Sample terminal before draining. If worker publishes receipt then terminal
        // between an Empty receive and a terminal load, reversing these reads
        // would incorrectly put OwnerLost before that receipt.
        let terminal = self.shared.terminal.load(Ordering::Acquire);
        match self.events.try_recv() {
            Ok(event) => {
                if let BackendEvent::Released { session } = event {
                    if let Some(slot) = self
                        .staged
                        .iter_mut()
                        .find(|s| s.as_ref().is_some_and(|s| s.snapshot.session == session))
                    {
                        *slot = None;
                    }
                }
                Some(event)
            }
            Err(mpsc::TryRecvError::Empty) if !terminal => None,
            Err(_) => {
                self.shared.lost.store(true, Ordering::Release);
                if self.lost_reported {
                    None
                } else {
                    self.lost_reported = true;
                    Some(BackendEvent::OwnerLost)
                }
            }
        }
    }
}
impl<C> Drop for ThreadedBackend<C> {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.thread.unpark();
    }
}
impl RenderWorker {
    /// Run until control drops. Backend output events must share `poll` ordering:
    /// Lost before retired-session events, Reconnected only after cleanup/configure.
    /// A backend must eventually acknowledge Stop with a real Released receipt.
    pub fn run(self, backend: &mut impl Backend) {
        let mut live: Vec<SessionId> = Vec::with_capacity(SESSION_CAPACITY);
        let mut pending = None;
        let mut stopping = false;
        loop {
            if backend.restart_required() {
                self.shared.lost.store(true, Ordering::Release);
            }
            let shutdown = self.shared.shutdown.load(Ordering::Acquire);
            if shutdown && !stopping {
                for &session in &live {
                    backend.command(BackendCommand::Stop { session });
                }
                backend.flush();
                stopping = true;
            }
            if let Some(event) = pending.take() {
                if !shutdown {
                    match self.events.try_send(event) {
                        Ok(()) => {}
                        Err(mpsc::TrySendError::Full(event)) => {
                            pending = Some(event);
                            thread::park_timeout(Duration::from_millis(1));
                            continue;
                        }
                        Err(mpsc::TrySendError::Disconnected(_)) => continue,
                    }
                }
            }
            // Drain before another tick: full result queue pauses native polling,
            // retaining the exact receipt instead of dropping/coalescing it.
            if let Some(event) = backend.poll() {
                if let BackendEvent::Released { session } = &event {
                    live.retain(|id| id != session);
                }
                if matches!(event, BackendEvent::OwnerLost) {
                    self.shared.lost.store(true, Ordering::Release);
                    self.shared.terminal.store(true, Ordering::Release);
                    return;
                }
                pending = Some(event);
                continue;
            }
            if backend.restart_required() {
                self.shared.lost.store(true, Ordering::Release);
                self.shared.terminal.store(true, Ordering::Release);
                return;
            }
            if shutdown && live.is_empty() {
                return;
            }
            if !shutdown {
                let batch = {
                    let mut mailbox = self.shared.mailbox.lock().expect("render mailbox poisoned");
                    std::mem::take(&mut *mailbox)
                };
                let mut presents = [None, None];
                for (index, slot) in batch.into_iter().flatten().enumerate() {
                    let s = slot.snapshot;
                    if let Some(prepare) = slot.prepare {
                        live.push(s.session);
                        backend.command(prepare);
                    }
                    if !live.contains(&s.session) {
                        continue;
                    }
                    if let Some(mix) = s.mix {
                        backend.command(BackendCommand::Mix {
                            session: s.session,
                            mix,
                        });
                    }
                    if let Some(paused) = s.paused {
                        backend.command(BackendCommand::Pause {
                            session: s.session,
                            paused,
                        });
                    }
                    if s.stop {
                        backend.command(BackendCommand::Stop { session: s.session });
                    } else if s.present {
                        presents[index] = Some(s.session);
                    }
                }
                for session in presents.into_iter().flatten() {
                    backend.command(BackendCommand::Present { session });
                }
                backend.flush();
            }
            backend.tick();
            if backend.restart_required() {
                // Publish health immediately to prevent control-side saves, but
                // keep draining genuine receipts before publishing terminal.
                self.shared.lost.store(true, Ordering::Release);
            }
            thread::park_timeout(Duration::from_millis(1));
        }
    }
}

impl Drop for RenderWorker {
    fn drop(&mut self) {
        if std::thread::panicking() || !self.shared.shutdown.load(Ordering::Acquire) {
            self.shared.lost.store(true, Ordering::Release);
            self.shared.terminal.store(true, Ordering::Release);
        }
    }
}
