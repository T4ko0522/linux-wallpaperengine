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
    thread,
    time::Duration,
};
use wallpaperengine_protocol::Operation;
use wallpaperengine_runtime::session::{Mix, SessionId};

pub const SESSION_CAPACITY: usize = 2;
pub const EVENT_CAPACITY: usize = 16;
pub(super) type RenderWake = Arc<dyn Fn() + Send + Sync>;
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
#[derive(Default)]
struct Mailbox {
    slots: [Option<Slot>; SESSION_CAPACITY],
    property: Option<BackendCommand>,
}
struct Shared {
    mailbox: Mutex<Mailbox>,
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
    property: Option<BackendCommand>,
    events: mpsc::Receiver<BackendEvent>,
    wake: RenderWake,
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
    live: Vec<SessionId>,
    pending: Option<BackendEvent>,
    stopping: bool,
    ended: bool,
    finish_on_drop: bool,
}
impl<C: Fn(&Operation) -> bool> ThreadedBackend<C> {
    pub fn spawn(
        capabilities: C,
        owner: impl FnOnce(RenderWorker) + Send + 'static,
    ) -> io::Result<Self> {
        let (worker, events) = RenderWorker::new(false);
        let shared = worker.shared.clone();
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
        Ok(Self::new(
            capabilities,
            shared,
            events,
            Arc::new(move || thread.unpark()),
        ))
    }

    /// Create a route on an existing render thread. Drop the worker after
    /// destroying the backend and any resources covered by its shutdown receipt.
    pub(super) fn pair(capabilities: C, wake: RenderWake) -> (Self, RenderWorker) {
        let (worker, events) = RenderWorker::new(true);
        let control = Self::new(capabilities, worker.shared.clone(), events, wake);
        (control, worker)
    }

    fn new(
        capabilities: C,
        shared: Arc<Shared>,
        events: mpsc::Receiver<BackendEvent>,
        wake: RenderWake,
    ) -> Self {
        Self {
            capabilities,
            shared,
            staged: [None, None],
            property: None,
            events,
            wake,
            dirty: false,
            highest: None,
            lost_reported: false,
        }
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
        (self.wake)();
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
            BackendCommand::SetProperty { .. } | BackendCommand::SetProperties { .. } => {
                // SettingsExecution waits for the previous update's receipt.
                assert!(self.property.replace(command).is_none());
                self.dirty = true;
                return;
            }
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
        for (destination, source) in mailbox.slots.iter_mut().zip(&mut self.staged) {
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
        if let Some(property) = self.property.take() {
            assert!(mailbox.property.replace(property).is_none());
        }
        self.dirty = false;
        drop(mailbox);
        (self.wake)();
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
        (self.wake)();
    }
}
impl RenderWorker {
    pub(super) fn can_wait_for_activity(&self) -> bool {
        self.pending.is_none() && !self.stopping && !self.shared.shutdown.load(Ordering::Acquire)
    }

    fn new(finish_on_drop: bool) -> (Self, mpsc::Receiver<BackendEvent>) {
        let shared = Arc::new(Shared {
            mailbox: Mutex::new(Mailbox::default()),
            shutdown: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            terminal: AtomicBool::new(false),
        });
        let (events, receiver) = mpsc::sync_channel(EVENT_CAPACITY);
        let worker = Self {
            shared,
            events,
            live: Vec::with_capacity(SESSION_CAPACITY),
            pending: None,
            stopping: false,
            ended: false,
            finish_on_drop,
        };
        (worker, receiver)
    }

    /// Run until control drops. Backend output events must share `poll` ordering:
    /// Lost before retired-session events, Reconnected only after cleanup/configure.
    /// A backend must eventually acknowledge Stop with a real Released receipt.
    pub fn run(mut self, backend: &mut impl Backend) {
        while self.step(backend) {
            thread::park_timeout(Duration::from_millis(1));
        }
    }

    /// Process bounded work for this route. A full event channel defers this
    /// route without blocking other workers sharing the render thread.
    pub(super) fn step(&mut self, backend: &mut impl Backend) -> bool {
        if self.ended {
            return false;
        }
        if backend.restart_required() {
            self.shared.lost.store(true, Ordering::Release);
        }
        let shutdown = self.shared.shutdown.load(Ordering::Acquire);
        if shutdown && !self.stopping {
            for &session in &self.live {
                backend.command(BackendCommand::Stop { session });
            }
            backend.flush();
            self.stopping = true;
        }
        // Drain before ticking. Keep at most one polled event outside the
        // channel and retry it first when the control loop drains the channel.
        for _ in 0..=EVENT_CAPACITY {
            if let Some(event) = self.pending.take()
                && !shutdown
                && let Err(mpsc::TrySendError::Full(event)) = self.events.try_send(event)
            {
                self.pending = Some(event);
                return true;
            }
            let Some(event) = backend.poll() else {
                if backend.restart_required() {
                    return self.owner_lost();
                }
                if shutdown && self.live.is_empty() {
                    self.ended = true;
                    return false;
                }
                if !shutdown {
                    self.apply_mailbox(backend);
                }
                backend.tick();
                if backend.restart_required() {
                    // Publish health before control can save, then drain queued
                    // receipts before publishing terminal on the next step.
                    self.shared.lost.store(true, Ordering::Release);
                }
                return true;
            };
            match event {
                BackendEvent::OwnerLost => return self.owner_lost(),
                BackendEvent::Released { session } => {
                    self.live.retain(|id| *id != session);
                    reclaim_unused_memory();
                }
                _ => {}
            }
            self.pending = Some(event);
        }
        true
    }

    fn owner_lost(&mut self) -> bool {
        self.shared.lost.store(true, Ordering::Release);
        self.shared.terminal.store(true, Ordering::Release);
        self.ended = true;
        false
    }

    fn apply_mailbox(&mut self, backend: &mut impl Backend) {
        let batch = {
            let mut mailbox = self.shared.mailbox.lock().expect("render mailbox poisoned");
            std::mem::take(&mut *mailbox)
        };
        let mut presents = [None, None];
        for (index, slot) in batch.slots.into_iter().flatten().enumerate() {
            let s = slot.snapshot;
            if let Some(prepare) = slot.prepare {
                self.live.push(s.session);
                backend.command(prepare);
            }
            if !self.live.contains(&s.session) {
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
        if let Some(property) = batch.property {
            backend.command(property);
        }
        backend.flush();
    }
}

// Native and Rust allocations share glibc arenas. Returning a session's
// allocations can otherwise leave tens of MiB resident after playback stops.
// The render thread only signals this process-wide, bounded worker.
pub(crate) fn reclaim_unused_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        use std::sync::OnceLock;
        use std::time::Instant;

        static REQUESTS: OnceLock<Option<mpsc::SyncSender<()>>> = OnceLock::new();
        let sender = REQUESTS.get_or_init(|| {
            let (send, requests) = mpsc::sync_channel(1);
            thread::Builder::new()
                .name("heap-reclaim".into())
                .spawn(move || {
                    let mut next = Instant::now() + Duration::from_millis(250);
                    while requests.recv().is_ok() {
                        while let Some(remaining) = next.checked_duration_since(Instant::now()) {
                            match requests.recv_timeout(remaining) {
                                Ok(()) => {}
                                Err(mpsc::RecvTimeoutError::Timeout) => break,
                                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                            }
                        }
                        // No application locks or native owners cross into this worker.
                        // malloc_trim returns only free pages and preserves live objects.
                        unsafe { libc::malloc_trim(0) };
                        next = Instant::now() + Duration::from_secs(5);
                    }
                })
                .ok()
                .map(|_| send)
        });
        if let Some(sender) = sender {
            let _ = sender.try_send(());
        }
    }
}

impl Drop for RenderWorker {
    fn drop(&mut self) {
        if thread::panicking()
            || !self.shared.shutdown.load(Ordering::Acquire)
            || (self.finish_on_drop && !self.ended)
        {
            self.owner_lost();
        }
        if self.finish_on_drop {
            self.shared.finished.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OutputEvents {
        remaining: usize,
        ticks: usize,
    }

    impl Backend for OutputEvents {
        fn supports(&self, _: &Operation) -> bool {
            true
        }

        fn command(&mut self, _: BackendCommand) {}

        fn tick(&mut self) {
            self.ticks += 1;
        }

        fn poll(&mut self) -> Option<BackendEvent> {
            self.remaining = self.remaining.checked_sub(1)?;
            Some(BackendEvent::OutputsReconnected)
        }
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn released_session_returns_unused_heap_pages() {
        const CHILD: &str = "LWE_TEST_HEAP_RECLAIM_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "daemon::threaded_backend::tests::released_session_returns_unused_heap_pages",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            return;
        }
        fn anonymous_kib() -> usize {
            std::fs::read_to_string("/proc/self/status")
                .unwrap()
                .lines()
                .find_map(|line| line.strip_prefix("RssAnon:"))
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap()
                .parse()
                .unwrap()
        }
        struct Released(bool);
        impl Backend for Released {
            fn supports(&self, _: &Operation) -> bool {
                true
            }
            fn command(&mut self, _: BackendCommand) {}
            fn tick(&mut self) {}
            fn poll(&mut self) -> Option<BackendEvent> {
                std::mem::take(&mut self.0).then_some(BackendEvent::Released {
                    session: wallpaperengine_runtime::session::SessionLease::allocate()
                        .unwrap()
                        .id(),
                })
            }
        }
        // Isolate allocator policy in this subprocess and retain a tail allocation
        // so free cannot immediately return the large arena allocation itself.
        let (allocation, tail) = unsafe {
            assert_ne!(libc::mallopt(libc::M_MMAP_THRESHOLD, 64 << 20), 0);
            assert_ne!(libc::mallopt(libc::M_TRIM_THRESHOLD, 64 << 20), 0);
            let allocation = libc::malloc(32 << 20);
            assert!(!allocation.is_null());
            libc::memset(allocation, 0x42, 32 << 20);
            let tail = libc::malloc(4096);
            assert!(!tail.is_null());
            std::hint::black_box((allocation, tail))
        };
        let resident = anonymous_kib();
        unsafe { libc::free(allocation) };
        assert!(anonymous_kib() > resident.saturating_sub(8 * 1024));
        let (mut control, mut worker) = ThreadedBackend::pair(|_| true, Arc::new(|| {}));
        assert!(worker.step(&mut Released(true)));
        assert!(matches!(
            control.poll(),
            Some(BackendEvent::Released { .. })
        ));
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while anonymous_kib() > resident.saturating_sub(24 * 1024) {
            assert!(
                std::time::Instant::now() < deadline,
                "released pages remain resident"
            );
            thread::sleep(Duration::from_millis(10));
        }
        unsafe { libc::free(tail) };
        let _receipt = control.shutdown();
        assert!(!worker.step(&mut Released(false)));
    }

    #[test]
    fn full_route_preserves_events_and_leaves_other_route_free_to_tick() {
        let (mut control, mut worker) = ThreadedBackend::pair(|_| true, Arc::new(|| {}));
        let (other_control, mut other_worker) = ThreadedBackend::pair(|_| true, Arc::new(|| {}));
        let mut busy = OutputEvents {
            remaining: EVENT_CAPACITY + 2,
            ticks: 0,
        };
        let mut other = OutputEvents {
            remaining: 0,
            ticks: 0,
        };
        assert!(worker.step(&mut busy));
        assert!(worker.step(&mut busy));
        assert_eq!(busy.ticks, 0);
        assert!(!worker.can_wait_for_activity());
        assert!(other_worker.step(&mut other));
        assert_eq!(other.ticks, 1);
        assert!(other_worker.can_wait_for_activity());

        let drained = std::iter::from_fn(|| control.poll()).count();
        assert_eq!(drained, EVENT_CAPACITY);
        assert!(worker.step(&mut busy));
        assert_eq!(std::iter::from_fn(|| control.poll()).count(), 2);

        let receipt = control.shutdown();
        assert!(!worker.step(&mut busy));
        assert_eq!(receipt.state(), ShutdownState::Draining);
        drop(worker);
        assert_eq!(receipt.state(), ShutdownState::Complete);
        let receipt = other_control.shutdown();
        assert!(!other_worker.step(&mut other));
        drop(other_worker);
        assert_eq!(receipt.state(), ShutdownState::Complete);
    }
}
