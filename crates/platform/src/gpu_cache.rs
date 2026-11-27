//! Share-group-local completed programs. Artifacts carry their CPU reservations.
//! Cache limits also bound retained references and preparation work.
//! All cache operations and leases are render-thread affine. Drop never calls GL.
use crate::{Result, reflection::ProgramReflection};
use glow::HasContext;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
};
use wallpaperengine_resources::{Budget, Reservation};

/// Video shader source and ordered locations supplied by libmpv.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoProgramSource<'a> {
    Raster {
        vertex: &'a str,
        fragment: &'a str,
        attributes: &'a [&'a str],
    },
    Compute {
        source: &'a str,
    },
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
enum ProgramDomain {
    Scene,
    Video,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone)]
struct ProgramKey {
    domain: ProgramDomain,
    name: Arc<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum ProgramSource {
    Scene {
        vertex: String,
        fragment: String,
        conversion_json: String,
        fragment_outputs: Vec<String>,
    },
    VideoRaster {
        vertex: String,
        fragment: String,
        attributes: Vec<String>,
    },
    VideoCompute(String),
}

/// A bounded preparation artifact. Scene conversion metadata and native Video
/// inputs have distinct identities even when their printable keys coincide.
#[derive(Debug)]
pub struct ProgramArtifact {
    key: ProgramKey,
    source: ProgramSource,
    retained_bytes: usize,
    _charge: Reservation,
    cpu_budget: Budget,
}
impl PartialEq for ProgramArtifact {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.source == other.source
    }
}
impl Eq for ProgramArtifact {}
impl ProgramArtifact {
    /// Scene conversion identity and source/JSON must come from one conversion.
    /// This checks bounds and accounting. Native preparation checks provenance.
    pub fn new(
        budget: &Budget,
        key: String,
        vertex: String,
        fragment: String,
        conversion_json: String,
        fragment_outputs: Vec<String>,
        mut charge: Reservation,
    ) -> Result<Arc<Self>> {
        if key.is_empty()
            || key.len() > 256
            || conversion_json.len() > 32 * 1024 * 1024
            || fragment_outputs.len() > 16384
            || fragment_outputs
                .iter()
                .any(|s| s.len() > 65536 || s.contains('\0'))
        {
            return Err("invalid GPU artifact metadata limits".into());
        }
        crate::validate_shader_length(vertex.len())?;
        crate::validate_shader_length(fragment.len())?;
        let retained_bytes = [
            key.capacity(),
            vertex.capacity(),
            fragment.capacity(),
            conversion_json.capacity(),
            fragment_outputs.iter().map(|s| s.capacity()).sum(),
            fragment_outputs.capacity() * std::mem::size_of::<String>(),
        ]
        .into_iter()
        .try_fold(0usize, |a, b| a.checked_add(b))
        .ok_or("artifact size overflow")?;
        if !charge.belongs_to(budget) || charge.bytes() < retained_bytes {
            return Err("artifact allocation exceeds its CPU reservation".into());
        }
        charge.resize(retained_bytes)?;
        Ok(Arc::new(Self {
            key: ProgramKey {
                domain: ProgramDomain::Scene,
                name: Arc::new(key),
            },
            source: ProgramSource::Scene {
                vertex,
                fragment,
                conversion_json,
                fragment_outputs,
            },
            retained_bytes,
            _charge: charge,
            cpu_budget: budget.clone(),
        }))
    }

    /// Reserve every retained string and the attribute vector before copying
    /// libmpv's borrowed source. Numeric GL names and driver bytes are separate.
    pub fn new_video(budget: &Budget, input: VideoProgramSource<'_>) -> Result<Arc<Self>> {
        use std::{
            fmt::Write,
            hash::{DefaultHasher, Hash, Hasher},
        };

        const KEY_BYTES: usize = 16;
        let validate_source = |source: &str| -> Result<()> {
            if source.is_empty() || source.contains('\0') {
                return Err("invalid Video GLSL source".into());
            }
            crate::validate_shader_length(source.len())?;
            Ok(())
        };
        let payload_bytes = match input {
            VideoProgramSource::Raster {
                vertex,
                fragment,
                attributes,
            } => {
                validate_source(vertex)?;
                validate_source(fragment)?;
                if attributes.len() > 64 {
                    return Err("too many Video vertex attributes".into());
                }
                for (i, &name) in attributes.iter().enumerate() {
                    if name.is_empty()
                        || name.len() > 65536
                        || name.contains('\0')
                        || attributes[..i].contains(&name)
                    {
                        return Err("invalid Video vertex attribute".into());
                    }
                }
                vertex.len()
                    + fragment.len()
                    + attributes.len() * std::mem::size_of::<String>()
                    + attributes.iter().map(|name| name.len()).sum::<usize>()
            }
            VideoProgramSource::Compute { source } => {
                validate_source(source)?;
                source.len()
            }
        };
        let retained_bytes = KEY_BYTES
            .checked_add(payload_bytes)
            .ok_or("Video artifact size overflow")?;
        let charge = budget.reserve(retained_bytes)?;
        let mut hasher = DefaultHasher::new();
        input.hash(&mut hasher);
        let mut name = String::with_capacity(KEY_BYTES);
        write!(name, "{:016x}", hasher.finish())?;
        let source = match input {
            VideoProgramSource::Raster {
                vertex,
                fragment,
                attributes,
            } => ProgramSource::VideoRaster {
                vertex: vertex.to_owned(),
                fragment: fragment.to_owned(),
                attributes: attributes.iter().map(|name| (*name).to_owned()).collect(),
            },
            VideoProgramSource::Compute { source } => {
                ProgramSource::VideoCompute(source.to_owned())
            }
        };
        Ok(Arc::new(Self {
            key: ProgramKey {
                domain: ProgramDomain::Video,
                name: Arc::new(name),
            },
            source,
            retained_bytes,
            _charge: charge,
            cpu_budget: budget.clone(),
        }))
    }

    /// Match the exact callback request without allocating or hashing another key.
    pub fn matches_video(&self, input: VideoProgramSource<'_>) -> bool {
        match (&self.source, input) {
            (
                ProgramSource::VideoRaster {
                    vertex,
                    fragment,
                    attributes,
                },
                VideoProgramSource::Raster {
                    vertex: v,
                    fragment: f,
                    attributes: names,
                },
            ) => {
                vertex == v
                    && fragment == f
                    && attributes
                        .iter()
                        .map(String::as_str)
                        .eq(names.iter().copied())
            }
            (
                ProgramSource::VideoCompute(source),
                VideoProgramSource::Compute { source: other },
            ) => source == other,
            _ => false,
        }
    }

    pub fn key(&self) -> &str {
        &self.key.name
    }
    pub fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }
    /// Source byte count only; NOT measured driver program memory.
    pub fn estimated_program_bytes(&self) -> usize {
        match &self.source {
            ProgramSource::Scene {
                vertex, fragment, ..
            }
            | ProgramSource::VideoRaster {
                vertex, fragment, ..
            } => (vertex.len() + fragment.len()).max(1),
            ProgramSource::VideoCompute(source) => source.len(),
        }
    }
    pub fn conversion_json(&self) -> &str {
        match &self.source {
            ProgramSource::Scene {
                conversion_json, ..
            } => conversion_json,
            _ => "",
        }
    }
}
#[derive(Debug, Clone, Copy)]
pub struct CacheLimits {
    pub in_use_bytes: usize,
    pub unused_bytes: usize,
    pub unused_programs: usize,
    /// Pending + unconsumed completion waiters, including cancelled work until ack.
    pub requests: usize,
    /// Unique pending artifact references; upstream CPU accounting owns allocation.
    pub queue_bytes: usize,
    /// Bound for retained artifacts/reflection, separately from GPU estimates.
    pub metadata_bytes: usize,
}
impl Default for CacheLimits {
    fn default() -> Self {
        Self {
            in_use_bytes: 1024 * 1024 * 1024,
            unused_bytes: 256 * 1024 * 1024,
            unused_programs: 256,
            requests: 64,
            queue_bytes: 128 * 1024 * 1024,
            metadata_bytes: 128 * 1024 * 1024,
        }
    }
}

/// The current generation can admit more work after a waiter is consumed or a job is reclaimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramQueueFull {
    Waiters,
    Jobs,
    ArtifactBytes,
}

impl std::fmt::Display for ProgramQueueFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Waiters => "GPU waiter/completion queue full",
            Self::Jobs => "GPU job queue full",
            Self::ArtifactBytes => "GPU artifact queue bytes exceeded",
        })
    }
}

impl std::error::Error for ProgramQueueFull {}

#[derive(Debug, Default, Clone, Copy)]
pub struct CacheStats {
    pub compile_jobs: u64,
    pub shader_compile_calls: u64,
    pub program_link_calls: u64,
    pub hits: u64,
    pub deduplicated: u64,
    pub deleted_programs: u64,
    /// Preparation-owned programs deleted before publication (failure/cancel).
    pub unpublished_deleted_programs: u64,
    pub reflection_name_queries: u64,
    pub in_use_estimated_bytes: usize,
    pub unused_estimated_bytes: usize,
    pub unused_programs: usize,
    pub pending_jobs: usize,
    pub retained_requests: usize,
    pub queued_artifact_bytes: usize,
    /// Each unconsumed failure is capped at 64 KiB (at most requests entries).
    pub completion_error_bytes: usize,
    pub metadata_bytes: usize,
}
struct Entry {
    group: u64,
    native: glow::NativeProgram,
    artifact: Arc<ProgramArtifact>,
    reflection: Arc<ProgramReflection>,
    users: Cell<usize>,
    idle: Cell<u64>,
    clock: Rc<Cell<u64>>,
    collection_pending: Rc<Cell<bool>>,
    alive: Rc<Cell<bool>>,
    lost: Arc<AtomicBool>,
    gpu_charge: RefCell<Option<Reservation>>,
}
/// A use reference shared by any number of Scenes in a live group. Ordinary
/// prepared leases invalidate safely on group teardown. Native borrowing must
/// additionally register a RenderBinding::retain_native obligation (Wayland),
/// or retain the borrowed X11 host/current-context lifetime. Keep both through
/// failed-attach cleanup or Scene destruction.
/// ```compile_fail
/// fn send<T: Send>() {}
/// send::<wallpaperengine_platform::gpu_cache::ProgramLease>();
/// ```
pub struct ProgramLease(Rc<Entry>);
impl Clone for ProgramLease {
    fn clone(&self) -> Self {
        self.0.users.set(
            self.0
                .users
                .get()
                .checked_add(1)
                .expect("program lease count exhausted"),
        );
        Self(self.0.clone())
    }
}
impl Drop for ProgramLease {
    fn drop(&mut self) {
        let users = self.0.users.get() - 1;
        self.0.users.set(users);
        if users == 0 {
            let next = self.0.clock.get().saturating_add(1);
            self.0.clock.set(next);
            self.0.idle.set(next);
            self.0.collection_pending.set(true);
        }
    }
}
impl ProgramLease {
    fn new(entry: &Rc<Entry>) -> Self {
        entry.users.set(
            entry
                .users
                .get()
                .checked_add(1)
                .expect("program lease count exhausted"),
        );
        Self(entry.clone())
    }
    pub fn share_group(&self) -> u64 {
        self.0.group
    }
    /// Host context generation, NOT the native Plan/request generation.
    /// ProgramDescriptor.generation must come from the target Plan request;
    /// ProgramDescriptor.share_group comes from share_group().
    pub fn context_generation(&self) -> u64 {
        self.0.group
    }
    pub fn key(&self) -> &str {
        self.0.artifact.key()
    }
    /// CPU buffers retained even after invalidation. Their owned reservations
    /// already charge the shared CPU ledger; this value is diagnostic only.
    pub fn retained_metadata_bytes(&self) -> usize {
        self.0.artifact.retained_bytes() + self.0.reflection.retained_bytes()
    }

    pub fn completed(&self) -> Result<CompletedProgramRef<'_>> {
        if !self.0.alive.get() || self.0.lost.load(Ordering::SeqCst) {
            return Err("GPU generation expired".into());
        }
        Ok(CompletedProgramRef { lease: self })
    }
}
/// Borrow this value (or its lease) when constructing native CompletedProgram,
/// together with the host/native lifetime obligation described on ProgramLease.
/// Keeping an ordinary lease alone does not prohibit group teardown.
/// Accessors do not transfer GL ownership. All GL use remains unsafe and must be
/// serialized on a validated current render context of this exact share group.
/// Do not relink/delete; native Scene must restore every per-Scene uniform.
/// ```compile_fail
/// use wallpaperengine_platform::gpu_cache::ProgramLease;
/// fn escape(lease: ProgramLease) { let completed = lease.completed().unwrap(); drop(lease); let _ = completed.program(); }
/// ```
pub struct CompletedProgramRef<'a> {
    lease: &'a ProgramLease,
}
/// Sendable CPU records only. This snapshot grants no right to use the numeric
/// GL name and does not keep the program or group alive. Retain the original
/// render-thread lease and native obligation separately until native teardown.
#[derive(Clone)]
pub struct ProgramSnapshot {
    pub program: u32,
    pub share_group: u64,
    pub artifact: Arc<ProgramArtifact>,
    pub reflection: Arc<ProgramReflection>,
}
impl CompletedProgramRef<'_> {
    /// Only Arc increments; no JSON copying or parsing on the render thread.
    pub fn cpu_snapshot(&self) -> Result<ProgramSnapshot> {
        if self.lease.0.artifact.key.domain != ProgramDomain::Scene {
            return Err("Video program has no Scene snapshot".into());
        }
        Ok(ProgramSnapshot {
            program: self.program()?,
            share_group: self.share_group(),
            artifact: self.lease.0.artifact.clone(),
            reflection: self.lease.0.reflection.clone(),
        })
    }

    pub fn program(&self) -> Result<u32> {
        self.lease.completed()?;
        Ok(self.lease.0.native.0.get())
    }
    pub fn share_group(&self) -> u64 {
        self.lease.share_group()
    }
    pub fn context_generation(&self) -> u64 {
        self.lease.context_generation()
    }
    pub fn conversion_json(&self) -> &str {
        self.lease.0.artifact.conversion_json()
    }
    pub fn reflection(&self) -> &ProgramReflection {
        &self.lease.0.reflection
    }
}
struct RequestState {
    cancelled: Cell<bool>,
    acknowledged: Cell<bool>,
    result: RefCell<Option<std::result::Result<ProgramLease, String>>>,
}
/// Dropping a request cancels that waiter only. Explicit cancel keeps an ack
/// available; submitted compile work remains owned until host poll reclaims it.
pub struct ProgramRequest(Rc<RequestState>);
impl ProgramRequest {
    pub fn cancel(&self) {
        self.0.cancelled.set(true);
        self.0.result.borrow_mut().take();
    }
    pub fn is_acknowledged(&self) -> bool {
        self.0.acknowledged.get()
    }
    pub fn poll(&self) -> Option<std::result::Result<ProgramLease, String>> {
        self.0.result.borrow_mut().take()
    }
}
struct Pending {
    artifact: Arc<ProgramArtifact>,
    waiters: Vec<Weak<RequestState>>,
    gpu_charge: Option<Reservation>,
}
impl Pending {
    fn has_live_waiters(&self) -> bool {
        self.waiters
            .iter()
            .filter_map(Weak::upgrade)
            .any(|request| !request.cancelled.get())
    }
}
#[derive(Default)]
pub(crate) struct CompileCounters {
    pub shaders: AtomicU64,
    pub links: AtomicU64,
    pub unpublished_deleted: AtomicU64,
    pub reflection_name_queries: AtomicU64,
}
pub(crate) struct Compiled {
    pub native: glow::NativeProgram,
    pub reflection: ProgramReflection,
}
struct Active {
    pending: Pending,
    stop: Arc<AtomicBool>,
    join: thread::JoinHandle<()>,
    result: mpsc::Receiver<Result<Compiled>>,
}
struct WorkerWake(Option<Arc<dyn Fn() + Send + Sync>>);
impl Drop for WorkerWake {
    fn drop(&mut self) {
        if let Some(wakeup) = self.0.as_deref() {
            // A notification panic cannot interrupt result reclamation. A
            // compiler panic also reaches this guard after dropping the sender.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(wakeup));
        }
    }
}
pub(crate) struct WorkerSpec {
    pub library: String,
    pub handles: (usize, usize, usize),
    pub lost: Arc<AtomicBool>,
    pub notify: Option<Arc<dyn Fn(crate::egl::Error) + Send + Sync>>,
}
/// Stored inside the host, never separately from its EGL owner.
pub(crate) struct ProgramCache {
    group: u64,
    limits: CacheLimits,
    gpu_budget: Budget,
    entries: BTreeMap<ProgramKey, Rc<Entry>>,
    waiting: VecDeque<Pending>,
    requests: Vec<Weak<RequestState>>,
    active: Option<Active>,
    clock: Rc<Cell<u64>>,
    collection_pending: Rc<Cell<bool>>,
    alive: Rc<Cell<bool>>,
    lost: Arc<AtomicBool>,
    stats: CacheStats,
    counters: Arc<CompileCounters>,
    wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
}
impl ProgramCache {
    pub fn new(group: u64, lost: Arc<AtomicBool>, gpu_budget: Budget) -> Self {
        Self {
            group,
            limits: CacheLimits::default(),
            gpu_budget,
            entries: BTreeMap::new(),
            waiting: VecDeque::new(),
            requests: vec![],
            active: None,
            clock: Rc::new(Cell::new(0)),
            collection_pending: Rc::new(Cell::new(false)),
            alive: Rc::new(Cell::new(true)),
            stats: CacheStats::default(),
            lost,
            counters: Arc::new(CompileCounters::default()),
            wakeup: None,
        }
    }
    pub fn set_wakeup(&mut self, wakeup: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.wakeup = wakeup;
    }
    pub fn busy(&self) -> bool {
        self.active.is_some() || !self.waiting.is_empty()
    }
    pub fn needs_poll(&self) -> bool {
        self.busy() || self.collection_pending.get()
    }
    pub fn stats(&self) -> CacheStats {
        let mut stats = self.stats;
        stats.shader_compile_calls = self.counters.shaders.load(Ordering::Relaxed);
        stats.program_link_calls = self.counters.links.load(Ordering::Relaxed);
        stats.unpublished_deleted_programs =
            self.counters.unpublished_deleted.load(Ordering::Relaxed);
        stats.reflection_name_queries = self
            .counters
            .reflection_name_queries
            .load(Ordering::Relaxed);
        for e in self.entries.values() {
            let bytes = e.artifact.estimated_program_bytes();
            if e.users.get() == 0 {
                stats.unused_programs += 1;
                stats.unused_estimated_bytes += bytes;
            } else {
                stats.in_use_estimated_bytes += bytes;
            }
            stats.metadata_bytes += e.artifact.retained_bytes() + e.reflection.retained_bytes();
        }
        for p in self
            .waiting
            .iter()
            .chain(self.active.iter().map(|active| &active.pending))
        {
            stats.pending_jobs += 1;
            stats.queued_artifact_bytes += p.artifact.retained_bytes();
            stats.in_use_estimated_bytes += p.artifact.estimated_program_bytes();
        }
        stats.completion_error_bytes = self
            .requests
            .iter()
            .filter_map(Weak::upgrade)
            .map(|r| match r.result.borrow().as_ref() {
                Some(Err(e)) => e.len(),
                _ => 0,
            })
            .sum();
        stats.retained_requests = self
            .requests
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|r| !r.acknowledged.get() || r.result.borrow().is_some())
            .count();
        stats
    }
    /// Inject the process GPU ledger before admission. Other tracked GPU
    /// allocations reserve on the same ledger; do not replace a live ledger.
    pub fn set_gpu_budget(&mut self, budget: Budget) -> Result<()> {
        self.prune_requests();
        if !self.entries.is_empty() || self.busy() {
            return Err("GPU budget must be injected before cache admission".into());
        }
        self.gpu_budget = budget;
        Ok(())
    }
    pub fn configure(&mut self, limits: CacheLimits) -> Result<()> {
        self.prune_requests();
        self.limits = limits;
        self.collection_pending.set(true);
        Ok(())
    }
    fn release_idle_reservations(&self) {
        for entry in self.entries.values().filter(|entry| entry.users.get() == 0) {
            entry.gpu_charge.borrow_mut().take();
        }
    }
    unsafe fn evict_metadata(
        gl: &glow::Context,
        entries: &mut BTreeMap<ProgramKey, Rc<Entry>>,
        stats: &mut CacheStats,
        reserved: usize,
        limit: usize,
    ) {
        loop {
            let used: usize = entries
                .values()
                .map(|e| e.artifact.retained_bytes() + e.reflection.retained_bytes())
                .sum();
            if used.saturating_add(reserved) <= limit {
                break;
            }
            let Some(key) = entries
                .iter()
                .filter(|(_, e)| e.users.get() == 0)
                .min_by_key(|(_, e)| e.idle.get())
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            let entry = entries.remove(&key).unwrap();
            unsafe {
                gl.delete_program(entry.native);
            }
            stats.deleted_programs += 1;
        }
    }
    /// The host supplies its current GL context. Unit tests with no entries can
    /// omit it; production admission never lacks a context.
    pub unsafe fn request_current(
        &mut self,
        artifact: Arc<ProgramArtifact>,
        gl: Option<&glow::Context>,
    ) -> Result<ProgramRequest> {
        if !self.alive.get() || self.lost.load(Ordering::SeqCst) {
            return Err("GPU generation expired".into());
        }
        self.prune_requests();
        self.release_idle_reservations();
        let stats = self.stats();
        if self.limits.requests == 0 {
            return Err("GPU program admission disabled".into());
        }
        if stats.retained_requests >= self.limits.requests {
            return Err(ProgramQueueFull::Waiters.into());
        }
        let state = Rc::new(RequestState {
            cancelled: Cell::new(false),
            acknowledged: Cell::new(false),
            result: RefCell::new(None),
        });
        if let Some(entry) = self.entries.get(&artifact.key) {
            if *entry.artifact != *artifact {
                return Err("GPU content key collision".into());
            }
            if entry.users.get() == 0
                && stats
                    .in_use_estimated_bytes
                    .saturating_add(artifact.estimated_program_bytes())
                    > self.limits.in_use_bytes
            {
                return Err("GPU in-use budget exceeded".into());
            }
            if entry.users.get() == 0 {
                *entry.gpu_charge.borrow_mut() = Some(
                    self.gpu_budget
                        .reserve(artifact.estimated_program_bytes())?,
                );
            }
            *state.result.borrow_mut() = Some(Ok(ProgramLease::new(entry)));
            state.acknowledged.set(true);
            self.stats.hits += 1;
        } else if let Some(pending) = self
            .waiting
            .iter_mut()
            .chain(
                self.active
                    .iter_mut()
                    .filter(|a| !a.stop.load(Ordering::Acquire))
                    .map(|a| &mut a.pending),
            )
            .find(|p| p.artifact.key == artifact.key)
        {
            if *pending.artifact != *artifact {
                return Err("GPU content key collision".into());
            }
            pending.waiters.push(Rc::downgrade(&state));
            self.stats.deduplicated += 1;
        } else {
            if stats
                .in_use_estimated_bytes
                .saturating_add(artifact.estimated_program_bytes())
                > self.limits.in_use_bytes
            {
                return Err("GPU in-use budget exceeded".into());
            }
            if stats.pending_jobs >= self.limits.requests {
                return Err(ProgramQueueFull::Jobs.into());
            }
            if artifact.retained_bytes() > self.limits.queue_bytes {
                return Err("GPU artifact queue bytes exceeded".into());
            }
            let reserved = stats
                .queued_artifact_bytes
                .saturating_add(artifact.retained_bytes());
            if reserved > self.limits.queue_bytes {
                return Err(ProgramQueueFull::ArtifactBytes.into());
            }
            let live_metadata: usize = self
                .entries
                .values()
                .filter(|entry| entry.users.get() != 0)
                .map(|entry| entry.artifact.retained_bytes() + entry.reflection.retained_bytes())
                .sum();
            if live_metadata.saturating_add(reserved) > self.limits.metadata_bytes {
                return Err("GPU metadata budget exceeded".into());
            }
            let gpu_charge = Some(
                self.gpu_budget
                    .reserve(artifact.estimated_program_bytes())?,
            );
            if let Some(gl) = gl {
                unsafe {
                    Self::evict_metadata(
                        gl,
                        &mut self.entries,
                        &mut self.stats,
                        reserved,
                        self.limits.metadata_bytes,
                    );
                }
            }
            self.waiting.push_back(Pending {
                gpu_charge,
                artifact,
                waiters: vec![Rc::downgrade(&state)],
            });
        }
        self.requests.push(Rc::downgrade(&state));
        Ok(ProgramRequest(state))
    }
    #[cfg(test)]
    fn request(&mut self, artifact: Arc<ProgramArtifact>) -> Result<ProgramRequest> {
        // CPU tests never install GL entries through this entry point.
        unsafe { self.request_current(artifact, None) }
    }
    /// Nonblocking CPU-only reclamation after a confirmed context loss.
    pub fn reap_lost(&mut self) {
        self.invalidate();
        for (_, entry) in std::mem::take(&mut self.entries) {
            entry.gpu_charge.borrow_mut().take();
        }
        for pending in self.waiting.drain(..) {
            Self::finish_waiters(&pending, Err("GPU group lost"));
        }
        if let Some(active) = self.active.as_mut() {
            active.stop.store(true, Ordering::Release);
            active.pending.gpu_charge.take();
        }
        if self
            .active
            .as_ref()
            .is_none_or(|active| active.join.is_finished())
        {
            self.stop_worker();
            unsafe {
                self.release(None);
            }
        }
    }
    fn prune_requests(&mut self) {
        if let Some(active) = self.active.as_mut() {
            active.pending.waiters.retain(|w| w.strong_count() != 0);
            if active.pending.artifact.key.domain == ProgramDomain::Video
                && !active.pending.has_live_waiters()
            {
                active.stop.store(true, Ordering::Release);
            }
        }
        self.waiting.retain_mut(|p| {
            p.waiters.retain(|w| w.strong_count() != 0);
            if p.has_live_waiters() {
                true
            } else {
                Self::finish_waiters(p, Err("cancelled"));
                false
            }
        });
        self.requests.retain(|w| {
            w.upgrade()
                .is_some_and(|r| !r.acknowledged.get() || r.result.borrow().is_some())
        });
    }
    fn finish_waiters(pending: &Pending, result: std::result::Result<&Rc<Entry>, &str>) {
        for r in pending.waiters.iter().filter_map(Weak::upgrade) {
            if !r.cancelled.get() {
                *r.result.borrow_mut() = Some(result.map(ProgramLease::new).map_err(bounded_error));
            }
            r.acknowledged.set(true);
        }
    }
    // Called only after the owning host has established a valid current context.
    pub unsafe fn poll(&mut self, gl: &glow::Context, spec: WorkerSpec) -> Result<()> {
        if spec.lost.load(Ordering::SeqCst) {
            self.alive.set(false);
            return Err(crate::egl::Error::ContextLost.into());
        }
        self.prune_requests();
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.join.is_finished())
        {
            let mut active = self.active.take().unwrap();
            let _ = active.join.join();
            let result = active
                .result
                .try_recv()
                .unwrap_or_else(|_| Err("GPU preparation worker failed".into()));
            let pending = &mut active.pending;
            if spec.lost.load(Ordering::SeqCst) {
                self.alive.set(false);
                pending.gpu_charge.take();
                Self::finish_waiters(pending, Err("GPU group lost"));
                return Err(crate::egl::Error::ContextLost.into());
            }
            match result {
                Ok(compiled) if active.stop.load(Ordering::Acquire) => {
                    // A driver call can finish after cancellation. No native
                    // lease was issued, so reclaim on the current context.
                    unsafe {
                        gl.delete_program(compiled.native);
                    }
                    let lost = Cell::new(false);
                    let notify = |error| {
                        self.lost.store(true, Ordering::SeqCst);
                        if let Some(notify) = &spec.notify {
                            notify(error);
                        }
                    };
                    let cleanup = crate::check_preparation_gl_errors(
                        || unsafe { gl.get_error() },
                        &lost,
                        Some(&notify),
                    );
                    if lost.get() {
                        self.alive.set(false);
                    }
                    if cleanup.is_ok() {
                        self.stats.deleted_programs += 1;
                    }
                    pending.gpu_charge.take();
                    drop(compiled.reflection);
                    Self::finish_waiters(pending, Err("cancelled"));
                    cleanup?;
                }
                Ok(compiled) => unsafe { self.publish(gl, pending, compiled) },
                Err(error) => {
                    pending.gpu_charge.take();
                    Self::finish_waiters(pending, Err(&error.to_string()));
                }
            }
        }
        unsafe {
            self.collect(gl);
        }
        self.prune_requests();
        if self.active.is_none() {
            while let Some(pending) = self.waiting.pop_front() {
                if !pending.has_live_waiters() {
                    Self::finish_waiters(&pending, Err("cancelled"));
                    continue;
                }
                let artifact = pending.artifact.clone();
                let stop = Arc::new(AtomicBool::new(false));
                let worker_stop = stop.clone();
                let (tx, result) = mpsc::sync_channel(1);
                let lost = spec.lost.clone();
                let notify = spec.notify.clone();
                let counters = self.counters.clone();
                let wakeup = self.wakeup.clone();
                let join = thread::Builder::new()
                    .name("gpu-cache-prepare".into())
                    .spawn(move || {
                        let _wake = WorkerWake(wakeup);
                        let tx = tx;
                        let handler = notify
                            .clone()
                            .map(|f| Box::new(move |e| f(e)) as Box<dyn Fn(crate::egl::Error)>);
                        let prepared = match &artifact.source {
                            ProgramSource::Scene {
                                vertex,
                                fragment,
                                fragment_outputs,
                                ..
                            } => unsafe {
                                crate::prepare_reflected_program(
                                    &spec.library,
                                    spec.handles,
                                    vertex,
                                    fragment,
                                    fragment_outputs,
                                    &artifact.cpu_budget,
                                    &worker_stop,
                                    handler,
                                    &counters,
                                )
                            },
                            ProgramSource::VideoRaster {
                                vertex,
                                fragment,
                                attributes,
                            } => unsafe {
                                crate::prepare_video_program(
                                    &spec.library,
                                    spec.handles,
                                    crate::PreparationStages::Raster {
                                        vertex,
                                        fragment,
                                        attributes,
                                    },
                                    &artifact.cpu_budget,
                                    &worker_stop,
                                    handler,
                                    &counters,
                                )
                            },
                            ProgramSource::VideoCompute(source) => unsafe {
                                crate::prepare_video_program(
                                    &spec.library,
                                    spec.handles,
                                    crate::PreparationStages::Compute(source),
                                    &artifact.cpu_budget,
                                    &worker_stop,
                                    handler,
                                    &counters,
                                )
                            },
                        };
                        if prepared
                            .as_ref()
                            .err()
                            .and_then(|e| e.downcast_ref::<crate::egl::Error>())
                            == Some(&crate::egl::Error::ContextLost)
                        {
                            lost.store(true, Ordering::SeqCst);
                            if let Some(notify) = notify {
                                notify(crate::egl::Error::ContextLost);
                            }
                        }
                        // Receiver is retained until join, also on shutdown.
                        let bounded = prepared.map_err(|error| {
                            if error.downcast_ref::<crate::egl::Error>()
                                == Some(&crate::egl::Error::ContextLost)
                            {
                                error
                            } else {
                                bounded_error(&error.to_string()).into()
                            }
                        });
                        let _ = tx.send(bounded);
                    });
                match join {
                    Ok(join) => {
                        self.active = Some(Active {
                            pending,
                            stop,
                            join,
                            result,
                        });
                        self.stats.compile_jobs += 1;
                    }
                    Err(e) => Self::finish_waiters(&pending, Err(&e.to_string())),
                }
                break;
            }
        }
        Ok(())
    }
    unsafe fn publish(&mut self, gl: &glow::Context, pending: &mut Pending, compiled: Compiled) {
        let needed = self
            .waiting
            .iter()
            .map(|p| p.artifact.retained_bytes())
            .sum::<usize>()
            + pending.artifact.retained_bytes()
            + compiled.reflection.retained_bytes();
        unsafe {
            Self::evict_metadata(
                gl,
                &mut self.entries,
                &mut self.stats,
                needed,
                self.limits.metadata_bytes,
            );
        }
        let retained: usize = self
            .entries
            .values()
            .map(|e| e.artifact.retained_bytes() + e.reflection.retained_bytes())
            .sum();
        if retained.saturating_add(needed) > self.limits.metadata_bytes {
            unsafe {
                gl.delete_program(compiled.native);
            }
            self.stats.deleted_programs += 1;
            pending.gpu_charge.take();
            drop(compiled.reflection);
            Self::finish_waiters(pending, Err("GPU completed metadata budget exceeded"));
            return;
        }
        let entry = Rc::new(Entry {
            gpu_charge: RefCell::new(pending.gpu_charge.take()),
            group: self.group,
            native: compiled.native,
            artifact: pending.artifact.clone(),
            reflection: Arc::new(compiled.reflection),
            users: Cell::new(0),
            idle: Cell::new(self.clock.get()),
            clock: self.clock.clone(),
            collection_pending: self.collection_pending.clone(),
            alive: self.alive.clone(),
            lost: self.lost.clone(),
        });
        Self::finish_waiters(pending, Ok(&entry));
        self.entries.insert(entry.artifact.key.clone(), entry);
    }
    pub unsafe fn collect(&mut self, gl: &glow::Context) {
        self.release_idle_reservations();
        loop {
            let s = self.stats();
            if s.unused_programs <= self.limits.unused_programs
                && s.unused_estimated_bytes <= self.limits.unused_bytes
                && s.metadata_bytes.saturating_add(s.queued_artifact_bytes)
                    <= self.limits.metadata_bytes
            {
                break;
            }
            let Some(key) = self
                .entries
                .iter()
                .filter(|(_, e)| e.users.get() == 0)
                .min_by_key(|(_, e)| e.idle.get())
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            let entry = self.entries.remove(&key).unwrap();
            unsafe {
                gl.delete_program(entry.native);
            }
            self.stats.deleted_programs += 1;
        }
        self.collection_pending.set(false);
    }
    /// Shutdown only. Stop bypasses admission queues; joins before native cleanup.
    pub fn stop_worker(&mut self) {
        if let Some(mut active) = self.active.take() {
            active.stop.store(true, Ordering::Release);
            let _ = active.join.join();
            if let Ok(Ok(compiled)) = active.result.try_recv() {
                let entry = Rc::new(Entry {
                    gpu_charge: RefCell::new(active.pending.gpu_charge.take()),
                    group: self.group,
                    native: compiled.native,
                    artifact: active.pending.artifact.clone(),
                    reflection: Arc::new(compiled.reflection),
                    users: Cell::new(0),
                    idle: Cell::new(0),
                    clock: self.clock.clone(),
                    collection_pending: self.collection_pending.clone(),
                    alive: self.alive.clone(),
                    lost: self.lost.clone(),
                });
                self.entries.insert(entry.artifact.key.clone(), entry);
                self.collection_pending.set(true);
            }
            Self::finish_waiters(&active.pending, Err("GPU group stopped"));
        }
        for pending in self.waiting.drain(..) {
            Self::finish_waiters(&pending, Err("GPU group stopped"));
        }
        for r in self.requests.iter().filter_map(Weak::upgrade) {
            r.cancelled.set(true);
            r.result.borrow_mut().take();
            r.acknowledged.set(true);
        }
        self.requests.clear();
    }
    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }
    pub fn invalidate(&mut self) {
        self.alive.set(false);
    }
    pub unsafe fn release(&mut self, gl: Option<&glow::Context>) {
        self.invalidate();
        for (_, entry) in std::mem::take(&mut self.entries) {
            if let Some(gl) = gl {
                unsafe {
                    gl.delete_program(entry.native);
                }
            }
            entry.gpu_charge.borrow_mut().take();
        }
    }
    pub fn validate(&self, lease: &ProgramLease) -> Result<glow::NativeProgram> {
        if !self.alive.get()
            || self.lost.load(Ordering::SeqCst)
            || lease.context_generation() != self.group
            || !Rc::ptr_eq(&lease.0.alive, &self.alive)
        {
            return Err("stale or foreign program lease".into());
        }
        Ok(lease.0.native)
    }
}

// Driver logs cannot turn a finite waiter count into unbounded completions.
fn bounded_error(error: &str) -> String {
    let mut end = error.len().min(64 * 1024);
    while !error.is_char_boundary(end) {
        end -= 1;
    }
    error[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_shader_sources_are_admitted_by_the_shared_cpu_budget() -> Result<()> {
        let budget = Budget::new(3)?;
        let source = VideoProgramSource::Compute { source: "compute" };
        let source_bytes = "compute".len();
        assert!(ProgramArtifact::new_video(&budget, source).is_err());
        assert_eq!(budget.used(), 0);

        budget.set_limit(64)?;
        let artifact = ProgramArtifact::new_video(&budget, source)?;
        assert!(artifact.matches_video(source));
        assert_eq!(budget.used(), artifact.retained_bytes());
        assert!(artifact.retained_bytes() > source_bytes);
        assert_eq!(artifact.estimated_program_bytes(), 7);
        drop(artifact);
        assert_eq!(budget.used(), 0);
        Ok(())
    }

    #[test]
    fn cache_keeps_video_attribute_order_and_scene_identity_separate() -> Result<()> {
        let cpu = Budget::new(1024)?;
        let gpu = Budget::new(1024)?;
        let forward = VideoProgramSource::Raster {
            vertex: "vertex",
            fragment: "fragment",
            attributes: &["position", "uv"],
        };
        let reverse = VideoProgramSource::Raster {
            vertex: "vertex",
            fragment: "fragment",
            attributes: &["uv", "position"],
        };
        let video = ProgramArtifact::new_video(&cpu, forward)?;
        assert!(video.matches_video(forward));
        assert!(!video.matches_video(reverse));
        assert!(!video.matches_video(VideoProgramSource::Compute { source: "vertex" }));
        let scene = artifact(video.key(), 1);
        let mut cache = ProgramCache::new(1, Arc::new(AtomicBool::new(false)), gpu.clone());
        let _video = cache.request(video)?;
        let _deduplicated = cache.request(ProgramArtifact::new_video(&cpu, forward)?)?;
        let _reversed = cache.request(ProgramArtifact::new_video(&cpu, reverse)?)?;
        let _scene = cache.request(scene)?;
        assert_eq!(cache.stats().pending_jobs, 3);
        assert_eq!(cache.stats().deduplicated, 1);
        assert_eq!(gpu.used(), 42);
        Ok(())
    }

    #[test]
    fn worker_notification_panic_does_not_lose_the_result() -> Result<()> {
        let (tx, result) = mpsc::channel();
        let (notified, wakeup) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            let _wake = WorkerWake(Some(Arc::new(move || {
                notified.send(()).unwrap();
                panic!("injected notification failure");
            })));
            tx.send(73).unwrap();
        });
        wakeup.recv_timeout(std::time::Duration::from_secs(3))?;
        assert_eq!(result.try_recv()?, 73);
        worker.join().unwrap();
        Ok(())
    }

    #[test]
    fn video_cancel_keeps_active_reservation_until_reclamation_and_replacement_is_distinct()
    -> Result<()> {
        let cpu = Budget::new(1024)?;
        let gpu = Budget::new(16)?;
        let source = VideoProgramSource::Compute { source: "compute" };
        let input = ProgramArtifact::new_video(&cpu, source)?;
        let mut cache = ProgramCache::new(1, Arc::new(AtomicBool::new(false)), gpu.clone());
        let old = cache.request(input.clone())?;
        let pending = cache.waiting.pop_front().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let (allow_exit, gate) = mpsc::channel();
        let (done, result) = mpsc::channel();
        let join = thread::spawn(move || {
            if gate.recv_timeout(std::time::Duration::from_secs(3)).is_ok() {
                assert!(worker_stop.load(Ordering::Acquire));
                done.send(Ok(Compiled {
                    native: glow::NativeProgram(std::num::NonZeroU32::new(73).unwrap()),
                    reflection: ProgramReflection::empty(&Budget::default()).unwrap(),
                }))
                .unwrap();
            }
        });
        cache.active = Some(Active {
            pending,
            stop,
            join,
            result,
        });

        old.cancel();
        let replacement = cache.request(input)?;
        assert_eq!(gpu.used(), 14);
        assert!(!old.is_acknowledged());
        assert!(!replacement.is_acknowledged());
        allow_exit.send(())?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !cache.active.as_ref().unwrap().join.is_finished() {
            assert!(std::time::Instant::now() < deadline);
            thread::yield_now();
        }
        // Keep the replacement queued so this CPU test exercises completion
        // reclamation without starting a real EGL worker.
        let queued = cache.waiting.pop_front().unwrap();
        let gl = deletion_probe_gl();
        unsafe {
            cache.poll(
                &gl,
                WorkerSpec {
                    library: String::new(),
                    handles: (0, 0, 0),
                    lost: cache.lost.clone(),
                    notify: None,
                },
            )?;
        }
        assert_eq!(cache.stats().deleted_programs, 1);
        assert_eq!(cache.stats().unused_programs, 0);
        assert_eq!(gpu.used(), 7);
        assert!(old.is_acknowledged());
        assert!(old.poll().is_none());
        assert!(!replacement.is_acknowledged());
        drop(queued);
        assert_eq!(gpu.used(), 0);
        Ok(())
    }

    fn deletion_probe_gl() -> glow::Context {
        use std::ffi::c_void;

        unsafe extern "system" fn get_string(parameter: u32) -> *const u8 {
            assert_eq!(parameter, glow::VERSION);
            c"3.3".as_ptr().cast()
        }
        unsafe extern "system" fn get_integer(parameter: u32, value: *mut i32) {
            assert_eq!(parameter, glow::NUM_EXTENSIONS);
            unsafe { value.write(0) };
        }
        unsafe extern "system" fn delete_program(program: u32) {
            assert_eq!(program, 73);
        }
        unsafe extern "system" fn get_error() -> u32 {
            glow::NO_ERROR
        }
        unsafe {
            glow::Context::from_loader_function(|name| match name {
                "glGetString" => get_string as *const c_void,
                "glGetIntegerv" => get_integer as *const c_void,
                "glDeleteProgram" => delete_program as *const c_void,
                "glGetError" => get_error as *const c_void,
                _ => std::ptr::null(),
            })
        }
    }

    fn artifact(key: &str, capacity: usize) -> Arc<ProgramArtifact> {
        let mut outputs = Vec::with_capacity(capacity);
        outputs.push("color".into());
        let budget = wallpaperengine_resources::Budget::default();
        ProgramArtifact::new(
            &budget,
            key.into(),
            String::from("vertex"),
            String::from("fragment"),
            String::from("{}"),
            outputs,
            budget.reserve(1 << 20).unwrap(),
        )
        .unwrap()
    }
    #[test]
    fn cpu_snapshot_outlives_lease_without_gl_authority() {
        let entry = Rc::new(Entry {
            gpu_charge: RefCell::new(None),
            group: 71,
            native: glow::NativeProgram(std::num::NonZeroU32::new(19).unwrap()),
            artifact: artifact("snapshot", 1),
            reflection: Arc::new(ProgramReflection::empty(&Budget::default()).unwrap()),
            users: Cell::new(0),
            idle: Cell::new(0),
            clock: Rc::new(Cell::new(0)),
            collection_pending: Rc::new(Cell::new(false)),
            alive: Rc::new(Cell::new(true)),
            lost: Arc::new(AtomicBool::new(false)),
        });
        let lease = ProgramLease::new(&entry);
        let snapshot = lease.completed().unwrap().cpu_snapshot().unwrap();
        assert!(Arc::ptr_eq(&snapshot.artifact, &entry.artifact));
        assert!(Arc::ptr_eq(&snapshot.reflection, &entry.reflection));
        drop(lease);
        entry.alive.set(false);
        std::thread::spawn(move || {
            assert_eq!(snapshot.program, 19);
            assert_eq!(snapshot.share_group, 71);
            assert_eq!(snapshot.reflection.native_json(), "[]");
        })
        .join()
        .unwrap();
    }
    #[test]
    fn artifact_queue_saturation_retries_only_after_existing_work_is_reclaimed() -> Result<()> {
        let first = artifact("first", 1);
        let second = artifact("other", 1);
        let queue_bytes = first.retained_bytes().max(second.retained_bytes());
        let mut cache = ProgramCache::new(1, Arc::new(AtomicBool::new(false)), Budget::default());
        cache.configure(CacheLimits {
            queue_bytes,
            ..Default::default()
        })?;
        let pending = cache.request(first)?;

        let Err(error) = cache.request(second.clone()) else {
            panic!("both artifacts must not fit");
        };
        assert!(error.is::<ProgramQueueFull>(), "{error}");
        pending.cancel();
        let retry = cache.request(second.clone())?;
        assert!(pending.is_acknowledged());
        assert_eq!(cache.stats().queued_artifact_bytes, second.retained_bytes());

        cache.configure(CacheLimits {
            queue_bytes: second.retained_bytes() - 1,
            ..Default::default()
        })?;
        retry.cancel();
        let Err(error) = cache.request(second) else {
            panic!("one artifact alone must exceed this limit");
        };
        assert!(!error.is::<ProgramQueueFull>(), "{error}");
        assert!(retry.is_acknowledged());
        assert_eq!(cache.stats().queued_artifact_bytes, 0);
        Ok(())
    }

    #[test]
    fn cancelled_waiters_do_not_grow_admission_storage() {
        let mut cache = ProgramCache::new(
            1,
            Arc::new(AtomicBool::new(false)),
            Budget::new(1 << 30).unwrap(),
        );
        for i in 0..200 {
            drop(cache.request(artifact(&i.to_string(), 1)).unwrap());
        }
        assert!(cache.stats().pending_jobs <= 1);
        let keep = cache.request(artifact("shared", 1)).unwrap();
        for _ in 0..200 {
            drop(cache.request(artifact("shared", 1)).unwrap());
        }
        cache.prune_requests();
        assert_eq!(
            cache.waiting.iter().map(|p| p.waiters.len()).sum::<usize>(),
            1
        );
        drop(keep);
    }
    #[test]
    fn artifact_capacity_is_not_content_identity() {
        let mut cache = ProgramCache::new(
            1,
            Arc::new(AtomicBool::new(false)),
            Budget::new(1 << 30).unwrap(),
        );
        let _a = cache.request(artifact("same", 1)).unwrap();
        let _b = cache.request(artifact("same", 100)).unwrap();
        assert_eq!(cache.stats().pending_jobs, 1);
    }
    #[test]
    #[ignore = "authorized own Xwayland worker-disconnection and typed loss injection"]
    fn worker_disconnect_and_render_loss_recover_without_stale_lease() -> Result<()> {
        let mut host = crate::X11Output::open_smoke_window(crate::Extent::new(16, 16)?)?;
        let gpu = Budget::new(1 << 20)?;
        host.set_program_gpu_budget(gpu.clone())?;
        let request = host.request_program(artifact("disconnect", 1))?;
        let cache = host.cache.as_mut().unwrap();
        let pending = cache.waiting.pop_front().unwrap();
        let (tx, result) = mpsc::channel();
        drop(tx);
        let join = thread::spawn(|| {});
        cache.active = Some(Active {
            pending,
            stop: Arc::new(AtomicBool::new(false)),
            join,
            result,
        });
        host.poll_program_cache()?;
        assert!(matches!(request.poll(),Some(Err(ref e)) if e=="GPU preparation worker failed"));
        assert!(request.is_acknowledged());
        assert_eq!(gpu.used(), 0);
        let pending = host.request_program(artifact("pending-loss", 1))?;
        assert!(gpu.used() > 0);
        host.check_cache_egl::<()>(Err(crate::egl::Error::ContextLost))
            .unwrap_err();
        assert!(host.request_program(artifact("after-loss", 1)).is_err());
        assert!(host.cache.as_ref().unwrap().is_lost());
        assert!(host.poll_program_cache().is_err());
        assert!(pending.is_acknowledged());
        assert_eq!(gpu.used(), 0);
        Ok(())
    }
    #[test]
    fn shared_gpu_budget_keeps_admitted_work_after_limit_reduction() {
        let gpu = Budget::new(28).unwrap();
        let mut first = ProgramCache::new(
            1,
            Arc::new(AtomicBool::new(false)),
            Budget::new(1 << 30).unwrap(),
        );
        let mut second = ProgramCache::new(
            2,
            Arc::new(AtomicBool::new(false)),
            Budget::new(1 << 30).unwrap(),
        );
        first.set_gpu_budget(gpu.clone()).unwrap();
        second.set_gpu_budget(gpu.clone()).unwrap();
        let input = artifact("shared", 1);
        let request = first.request(input.clone()).unwrap();
        let clone = first.request(input.clone()).unwrap();
        assert_eq!(gpu.used(), 14);
        let other = gpu.reserve(14).unwrap();
        assert!(second.request(input.clone()).is_err());
        gpu.set_limit(1).unwrap();
        first
            .configure(CacheLimits {
                in_use_bytes: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(gpu.used(), 28);
        drop(other);
        request.cancel();
        first.prune_requests();
        assert_eq!(gpu.used(), 14);
        clone.cancel();
        first.prune_requests();
        assert_eq!(gpu.used(), 0);
        assert!(second.request(input).is_err());
    }
    #[test]
    fn large_error_fanout_is_bounded_utf8() {
        let mut cache = ProgramCache::new(
            1,
            Arc::new(AtomicBool::new(false)),
            Budget::new(1 << 30).unwrap(),
        );
        let artifact = artifact("error", 1);
        let requests: Vec<_> = (0..64)
            .map(|_| cache.request(artifact.clone()).unwrap())
            .collect();
        let pending = cache.waiting.pop_front().unwrap();
        let error = "失敗".repeat(1024 * 1024);
        ProgramCache::finish_waiters(&pending, Err(&error));
        assert!(cache.stats().completion_error_bytes <= 64 * 64 * 1024);
        for request in requests {
            let Some(Err(error)) = request.poll() else {
                panic!("expected bounded failure")
            };
            assert!(error.len() <= 64 * 1024);
            assert!(error.ends_with('失') || error.ends_with('敗'));
        }
    }
}
