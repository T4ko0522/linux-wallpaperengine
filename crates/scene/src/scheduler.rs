use crate::{
    Budget, Error, Lease,
    budget::Reservation,
    cache::Cache,
    disk::{DiskCache, DiskLoadError, validate_conversion},
    input::SceneAssetSources,
    native::{self, NativePlan, PreparedPackages},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
};

#[derive(Clone, Debug)]
pub struct Config {
    pub workers: usize,
    /// Outstanding tickets, including unread completions and live prepared plans.
    pub queue_capacity: usize,
    pub queue_bytes: usize,
    pub unused_cache_bytes: usize,
    pub disk_bytes: u64,
    pub disk_directory: Option<PathBuf>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            workers: 2,
            queue_capacity: 64,
            queue_bytes: 128 << 20,
            unused_cache_bytes: 256 << 20,
            disk_bytes: 1 << 30,
            disk_directory: None,
        }
    }
}
impl Config {
    fn validate(&self) -> Result<(), Error> {
        if self.workers == 0
            || self.workers > 64
            || self.queue_capacity == 0
            || self.queue_capacity > 65536
            || self.queue_bytes == 0
        {
            Err(Error::InvalidConfig)
        } else {
            Ok(())
        }
    }
}

#[derive(Clone)]
pub struct Generation(Arc<AtomicU64>);
impl Generation {
    pub fn new(value: u64) -> Self {
        Self(Arc::new(AtomicU64::new(value)))
    }
    pub fn current(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
    fn check(&self, expected: u64) -> Result<(), Error> {
        if self.current() != expected {
            return Err(Error::StaleGeneration);
        }
        Ok(())
    }
    /// Monotonic invalidation; no queue capacity is required.
    pub fn advance(&self, value: u64) -> Result<(), Error> {
        self.0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                (value > old).then_some(value)
            })
            .map(|_| ())
            .map_err(|_| Error::StaleGeneration)
    }
}
pub struct Request<'a> {
    pub project: &'a str,
    pub assets: &'a str,
    pub properties: &'a [(&'a str, &'a str)],
    pub generation: &'a Generation,
}
/// A validated packet and the charges for both its bytes and the native mesh
/// storage. The native charge moves with the plan at preparation time.
#[derive(Debug)]
pub struct MeshPlanInput {
    packet: Vec<u8>,
    packet_storage: Reservation,
    native_storage: Reservation,
    sources: Option<PlanSources>,
    debug: scene_ffi::RenderDebug,
}

pub type PrepareEmbeddedVideo =
    fn(&[u8], (i32, i32), u32, &AtomicBool) -> std::io::Result<Option<std::fs::File>>;

#[derive(Debug)]
pub struct VideoTransform {
    pub pixels: (i32, i32),
    pub fps: u32,
    pub prepare: PrepareEmbeddedVideo,
}

#[derive(Debug)]
struct PlanSources {
    video: Option<VideoTransform>,
    assets: SceneAssetSources,
    packages: PreparedPackages,
    deferred_textures: BTreeMap<String, bool>,
    storage: Reservation,
}
impl MeshPlanInput {
    pub fn encode(
        plan: crate::evaluation::MeshPacketPlan<'_>,
        budget: &Budget,
        cancel: &AtomicBool,
    ) -> Result<Self, Error> {
        let packet_storage = budget.reserve(plan.encoded_bytes())?;
        let native_storage = budget.reserve(plan.native_mesh_bytes())?;
        let packet = plan
            .encode(cancel)
            .map_err(|error| Error::Native(error.to_string()))?;
        Ok(Self {
            packet,
            packet_storage,
            native_storage,
            sources: None,
            debug: scene_ffi::RenderDebug::default(),
        })
    }

    pub fn with_video_transform(mut self, transform: VideoTransform) -> Self {
        if let Some(sources) = &mut self.sources {
            sources.video = Some(transform);
        }
        self
    }

    pub fn with_render_debug(mut self, debug: scene_ffi::RenderDebug) -> Result<Self, Error> {
        let bytes = debug
            .skip_objects
            .len()
            .checked_add(debug.skip_effects.len())
            .and_then(|count| count.checked_mul(size_of::<i32>()))
            .filter(|bytes| *bytes <= 8 << 20)
            .ok_or(Error::InvalidConfig)?;
        self.packet_storage.resize(
            self.packet_storage
                .bytes()
                .checked_add(bytes)
                .ok_or(Error::QueueFull)?,
        )?;
        self.debug = debug;
        Ok(self)
    }

    /// Reuse the asset mounts from validation for native package lookup and
    /// for the later shader-default TEX pass.
    pub fn with_asset_sources(
        mut self,
        sources: SceneAssetSources,
        deferred_textures: BTreeMap<String, bool>,
        preparation: &mut Reservation,
    ) -> Result<Self, Error> {
        let packages = sources
            .share_packages()
            .map_err(|error| Error::Native(error.to_string()))?;
        let package_storage = preparation.split_off(packages.retained_bytes())?;
        let deferred_bytes = deferred_textures
            .keys()
            .map(|name| name.len() + 128)
            .sum::<usize>();
        let storage = preparation.split_off(sources.preparation_bytes() + deferred_bytes)?;
        self.sources = Some(PlanSources {
            video: None,
            assets: sources,
            packages: PreparedPackages {
                packages,
                storage: package_storage,
            },
            deferred_textures,
            storage,
        });
        Ok(self)
    }
}
struct Input {
    project: String,
    assets: String,
    properties: Vec<(String, String)>,
    meshes: Option<MeshPlanInput>,
    _reservation: Reservation,
}
#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub conversions: u64,
    pub cpu_hits: u64,
    pub disk_hits: u64,
    pub disk_failures: u64,
    pub outstanding: usize,
    pub queued_bytes: usize,
    pub unused_cache_bytes: usize,
}
#[derive(Default)]
struct Counters {
    conversions: AtomicU64,
    cpu_hits: AtomicU64,
    disk_hits: AtomicU64,
    disk_failures: AtomicU64,
    outstanding: AtomicUsize,
}
// Every request-owned payload keeps this permit until after its destruction.
// Keep permit fields last in owners so completion follows resource release.
struct Permit {
    stats: Arc<Counters>,
    cleanup: Arc<AtomicBool>,
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.stats.outstanding.fetch_sub(1, Ordering::AcqRel);
        self.cleanup.store(true, Ordering::Release);
    }
}
struct Slot {
    result: Mutex<Option<Result<PreparedScene, Error>>>,
    done: Condvar,
    cancel: AtomicBool,
    alive: AtomicBool,
    received: AtomicBool,
    core: Weak<Core>,
    generation: Generation,
    expected: u64,
    _permit: Arc<Permit>,
}
pub struct Ticket {
    slot: Arc<Slot>,
}
impl Ticket {
    /// Cancel and relinquish this ticket without waiting. Completion includes
    /// this request's CPU work, retained plan, and admission permit. If a result
    /// was already received, its owners must also be released before completion.
    pub fn discard(self) -> CleanupReceipt {
        let receipt = CleanupReceipt(self.slot._permit.cleanup.clone());
        drop(self);
        receipt
    }
    pub fn cancel(&self) {
        self.slot.cancel.store(true, Ordering::Release);
        self.slot.wake();
    }
    /// Nonblocking mailbox read. None also means its short mutex was busy.
    pub fn poll(&self) -> Option<Result<PreparedScene, Error>> {
        if self.slot.received.load(Ordering::Acquire) {
            return Some(Err(Error::AlreadyReceived));
        }
        let mut result = self.slot.result.try_lock().ok()?;
        if matches!(result.as_ref(), Some(Ok(_))) && self.slot.obsolete().is_some() {
            self.slot.wake();
            return None;
        }
        let result = result.take()?;
        self.slot.received.store(true, Ordering::Release);
        self.slot.wake();
        Some(result)
    }
    /// Control/test-side convenience; never call on a rendering thread.
    pub fn wait(self) -> Result<PreparedScene, Error> {
        let mut result = self.slot.result.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if self.slot.received.load(Ordering::Acquire) {
                return Err(Error::AlreadyReceived);
            }
            if result.is_some()
                && !(matches!(result.as_ref(), Some(Ok(_))) && self.slot.obsolete().is_some())
            {
                self.slot.received.store(true, Ordering::Release);
                self.slot.wake();
                return result.take().unwrap();
            }
            self.slot.wake();
            result = self
                .slot
                .done
                .wait(result)
                .unwrap_or_else(|p| p.into_inner());
        }
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.slot.alive.store(false, Ordering::Release);
        self.cancel();
    }
}

impl Slot {
    fn wake(&self) {
        if let Some(core) = self.core.upgrade() {
            core.wake.notify_all();
        }
    }
    fn obsolete(&self) -> Option<Error> {
        if self
            .core
            .upgrade()
            .is_some_and(|c| c.stopping.load(Ordering::Acquire))
        {
            return Some(Error::Stopped);
        }
        if self.cancel.load(Ordering::Acquire) {
            Some(Error::Cancelled)
        } else if self.generation.current() != self.expected {
            Some(Error::StaleGeneration)
        } else {
            None
        }
    }
}
pub struct PreparedShader {
    pub pass_id: String,
    pub variant_id: String,
    pub conversion: Lease,
    _metadata: Reservation,
}
/// CPU artifacts and an opaque retained plan token. GPU/attach continuation is
/// intentionally separate; shutdown invalidates retained native plan tokens.
pub struct PreparedScene {
    data: Arc<PreparedData>,
    plan: Arc<PlanToken>,
}
struct PreparedData {
    generation: u64,
    shaders: Vec<PreparedShader>,
    _storage: Reservation,
}

impl PreparedScene {
    /// Relinquish CPU artifacts and let workers reclaim the retained plan.
    /// Until service shutdown starts joining workers (including after stop),
    /// destruction is queued on its workers. During/after service Drop this
    /// belongs on the control side: remaining artifacts are destroyed locally.
    /// The receipt waits for all owners of this request's admission permit.
    /// Shared cache artifacts, independently cloned leases, and program sets
    /// exported through an explicit PlanHandoff are outside that ownership.
    pub fn discard(self) -> CleanupReceipt {
        let receipt = CleanupReceipt(self.plan._permit.cleanup.clone());
        if let Some(core) = self.plan.core.upgrade() {
            let mut state = core.state.lock().unwrap_or_else(|p| p.into_inner());
            if !state.joining {
                state.followups.push_back(Box::new(move |_core| {
                    #[cfg(test)]
                    run_test_action(&_core.before_reclaim);
                    drop(self);
                }));
                drop(state);
                core.wake.notify_all();
                return receipt;
            }
        }
        drop(self);
        receipt
    }
    pub fn generation(&self) -> u64 {
        self.data.generation
    }
    pub fn shaders(&self) -> &[PreparedShader] {
        &self.data.shaders
    }
    pub fn plan_id(&self) -> u64 {
        self.plan.id
    }
}
struct PlanToken {
    id: u64,
    core: Weak<Core>,
    generation: Generation,
    expected: u64,
    _permit: Arc<Permit>,
}
impl Drop for PlanToken {
    fn drop(&mut self) {
        if let Some(core) = self.core.upgrade() {
            core.wake.notify_all();
        }
    }
}
struct Retained {
    token: Weak<PlanToken>,
    _plan: Option<NativePlan>,
    slot: Weak<Slot>,
    _data: Arc<PreparedData>,
    _permit: Arc<Permit>,
}
struct Job {
    input: Input,
    bytes: usize,
    slot: Arc<Slot>,
}
struct State {
    queue: VecDeque<Job>,
    followups: VecDeque<Followup>,
    queue_bytes: usize,
    queue_capacity_limit: usize,
    queue_bytes_limit: usize,
    retained: Vec<Retained>,
    completions: Vec<Arc<Slot>>,
    continuation_completions: Vec<Box<dyn ReapContinuation>>,
    stopping: bool,
    joining: bool,
    disk_limit: Option<(u64, u64)>,
}
type Followup = Box<dyn FnOnce(&Core) + Send>;
struct Pipeline {
    revision: u64,
    disk: Option<DiskCache>,
}
type Flight = Mutex<Option<Result<Lease, Error>>>;
struct Core {
    state: Mutex<State>,
    wake: Condvar,
    config: Config,
    budget: Budget,
    cache: Cache,
    pipeline: Mutex<Pipeline>,
    reaper: Mutex<()>,
    stats: Arc<Counters>,
    next_plan: AtomicU64,
    disk_revision: AtomicU64,
    stopping: AtomicBool,
    worker_count: AtomicUsize,
    flights: Mutex<HashMap<String, Weak<Flight>>>,
    #[cfg(test)]
    actions: Mutex<VecDeque<TestAction>>,
    #[cfg(test)]
    after_convert: Mutex<VecDeque<TestAction>>,
    #[cfg(test)]
    before_reclaim: Mutex<VecDeque<TestAction>>,
}
pub struct Preparation {
    core: Arc<Core>,
    workers: Vec<JoinHandle<()>>,
}
impl Preparation {
    pub fn new(config: Config, budget: Budget) -> Result<Self, Error> {
        config.validate()?;
        let disk = config
            .disk_directory
            .clone()
            .map(|path| DiskCache::new(path, config.disk_bytes));
        let core = Arc::new(Core {
            state: Mutex::new(State {
                queue: VecDeque::new(),
                followups: VecDeque::new(),
                queue_bytes: 0,
                queue_capacity_limit: config.queue_capacity,
                queue_bytes_limit: config.queue_bytes,
                retained: Vec::new(),
                completions: Vec::new(),
                continuation_completions: Vec::new(),
                stopping: false,
                joining: false,
                disk_limit: None,
            }),
            wake: Condvar::new(),
            cache: Cache::new(budget.clone(), config.unused_cache_bytes),
            pipeline: Mutex::new(Pipeline { disk, revision: 0 }),
            reaper: Mutex::new(()),
            budget,
            config,
            stats: Arc::default(),
            next_plan: AtomicU64::new(1),
            disk_revision: AtomicU64::new(1),
            stopping: AtomicBool::new(false),
            worker_count: AtomicUsize::new(0),
            flights: Mutex::new(HashMap::new()),
            #[cfg(test)]
            actions: Mutex::new(VecDeque::new()),
            #[cfg(test)]
            after_convert: Mutex::new(VecDeque::new()),
            #[cfg(test)]
            before_reclaim: Mutex::new(VecDeque::new()),
        });
        let mut result = Self {
            core,
            workers: Vec::new(),
        };
        for i in 0..result.core.config.workers {
            let core = result.core.clone();
            core.worker_count.fetch_add(1, Ordering::AcqRel);
            match thread::Builder::new()
                .name(format!("scene-cpu-{i}"))
                .spawn(move || worker(core))
            {
                Ok(handle) => result.workers.push(handle),
                Err(error) => {
                    result.core.worker_count.fetch_sub(1, Ordering::AcqRel);
                    return Err(Error::WorkerStart(format!("scene-cpu-{i}: {error}")));
                }
            }
        }
        Ok(result)
    }
    /// Checks queue bytes and shared budget before copying any request payload.
    pub fn submit(&self, request: Request<'_>) -> Result<Ticket, Error> {
        self.submit_inner(request, None)
    }
    pub fn submit_with_meshes(
        &self,
        request: Request<'_>,
        meshes: MeshPlanInput,
    ) -> Result<Ticket, Error> {
        self.submit_inner(request, Some(meshes))
    }
    fn submit_inner(
        &self,
        request: Request<'_>,
        meshes: Option<MeshPlanInput>,
    ) -> Result<Ticket, Error> {
        if let Some(meshes) = &meshes {
            if !meshes.packet_storage.belongs_to(&self.core.budget)
                || !meshes.native_storage.belongs_to(&self.core.budget)
                || meshes.sources.as_ref().is_some_and(|sources| {
                    !sources.storage.belongs_to(&self.core.budget)
                        || !sources.packages.storage.belongs_to(&self.core.budget)
                })
            {
                return Err(Error::InvalidConfig);
            }
        }
        if request.properties.len() > 4096 {
            return Err(Error::InvalidConfig);
        }
        let mut bytes = request
            .project
            .len()
            .checked_add(request.assets.len())
            .ok_or(Error::QueueFull)?;
        for (k, v) in request.properties {
            bytes = bytes
                .checked_add(k.len())
                .and_then(|n| n.checked_add(v.len()))
                .ok_or(Error::QueueFull)?;
        }
        if [request.project, request.assets]
            .into_iter()
            .chain(request.properties.iter().flat_map(|(k, v)| [*k, *v]))
            .any(|s| s.len() > 1 << 20)
            || bytes > 8 << 20
        {
            return Err(Error::InvalidConfig);
        }
        let bytes = bytes
            .checked_add(
                request
                    .properties
                    .len()
                    .checked_mul(size_of::<(String, String)>())
                    .ok_or(Error::QueueFull)?,
            )
            .ok_or(Error::QueueFull)?;
        let queue_bytes = bytes
            .checked_add(meshes.as_ref().map_or(0, |m| {
                m.packet.len()
                    + (m.debug.skip_objects.len() + m.debug.skip_effects.len()) * size_of::<i32>()
            }))
            .and_then(|b| {
                b.checked_add(
                    meshes
                        .as_ref()
                        .and_then(|m| m.sources.as_ref())
                        .map_or(0, |sources| {
                            sources.storage.bytes() + sources.packages.storage.bytes()
                        }),
                )
            })
            .ok_or(Error::QueueFull)?;
        let mut state = self.core.state.try_lock().map_err(|_| Error::Busy)?;
        if state.stopping {
            return Err(Error::Stopped);
        }
        if self.core.stats.outstanding.load(Ordering::Acquire) >= state.queue_capacity_limit
            || queue_bytes > state.queue_bytes_limit.saturating_sub(state.queue_bytes)
        {
            return Err(Error::QueueFull);
        }
        let reservation = self.core.budget.reserve(bytes)?;
        self.core.stats.outstanding.fetch_add(1, Ordering::AcqRel);
        let permit = Arc::new(Permit {
            stats: self.core.stats.clone(),
            cleanup: Arc::new(AtomicBool::new(false)),
        });
        let slot = Arc::new(Slot {
            result: Mutex::new(None),
            done: Condvar::new(),
            cancel: AtomicBool::new(false),
            alive: AtomicBool::new(true),
            received: AtomicBool::new(false),
            core: Arc::downgrade(&self.core),
            generation: request.generation.clone(),
            expected: request.generation.current(),
            _permit: permit,
        });
        state.queue_bytes += queue_bytes;
        drop(state);
        let input = Input {
            project: request.project.to_owned(),
            assets: request.assets.to_owned(),
            properties: request
                .properties
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            meshes,
            _reservation: reservation,
        };
        let mut state = self.core.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.stopping {
            state.queue_bytes -= queue_bytes;
            drop(state);
            drop(input);
            return Err(Error::Stopped);
        }
        state.queue.push_back(Job {
            input,
            bytes: queue_bytes,
            slot: slot.clone(),
        });
        drop(state);
        self.core.wake.notify_one();
        Ok(Ticket { slot })
    }
    pub fn stats(&self) -> Stats {
        let s = &self.core.stats;
        Stats {
            conversions: s.conversions.load(Ordering::Relaxed),
            cpu_hits: s.cpu_hits.load(Ordering::Relaxed),
            disk_hits: s.disk_hits.load(Ordering::Relaxed),
            disk_failures: s.disk_failures.load(Ordering::Relaxed),
            outstanding: s.outstanding.load(Ordering::Acquire),
            unused_cache_bytes: self.core.cache.unused_bytes(),
            queued_bytes: self
                .core
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .queue_bytes,
        }
    }
    /// Stop admitting work and invalidate unclaimed results. Workers remain
    /// available to reclaim handed-off plans until the service is dropped.
    /// Does not wait for in-flight native conversion.
    pub fn stop(&self) {
        self.core.stopping.store(true, Ordering::Release);
        let mut state = self.core.state.lock().unwrap_or_else(|p| p.into_inner());
        state.stopping = true;
        for job in &state.queue {
            job.slot.cancel.store(true, Ordering::Release);
        }
        drop(state);
        self.core.wake.notify_all();
    }
    /// Detach the unique CPU plan for an explicit host CPU/GPU handoff.
    /// This performs no native work and never waits on conversion. The returned
    /// owner must remain on a CPU/control worker until raw attach consumption.
    pub fn take_plan(&self, prepared: &PreparedScene) -> Result<PlanHandoff, Error> {
        self.check_plan_owner(prepared)?;
        let mut state = self.core.state.try_lock().map_err(|_| Error::Busy)?;
        let index = self.plan_index(&state, prepared)?;
        let plan = state.retained[index]
            ._plan
            .take()
            .ok_or(Error::InvalidMetadata)?;
        Ok(PlanHandoff::new(prepared, plan))
    }
    fn check_plan_owner(&self, prepared: &PreparedScene) -> Result<(), Error> {
        if prepared.plan.generation.current() != prepared.plan.expected {
            return Err(Error::StaleGeneration);
        }
        if !Weak::ptr_eq(&prepared.plan.core, &Arc::downgrade(&self.core)) {
            return Err(Error::InvalidMetadata);
        }
        Ok(())
    }
    fn plan_index(&self, state: &State, prepared: &PreparedScene) -> Result<usize, Error> {
        if state.stopping {
            return Err(Error::Stopped);
        }
        state
            .retained
            .iter()
            .position(|p| p.token.upgrade().is_some_and(|t| t.id == prepared.plan.id))
            .ok_or(Error::InvalidMetadata)
    }
    /// Continue one admitted scene on a CPU worker, retaining its existing
    /// permit. Each prepared plan admits only one continuation. The caller
    /// accounts for any payload it captures or produces in the shared budget.
    pub fn continue_plan<T: Send + 'static>(
        &self,
        prepared: &PreparedScene,
        operation: impl FnOnce(&PreparedScene, &PlanHandoff) -> Result<T, Error> + Send + 'static,
    ) -> Result<Continuation<'_, T>, Error> {
        self.check_plan_owner(prepared)?;
        let mut state = self.core.state.try_lock().map_err(|_| Error::Busy)?;
        let index = self.plan_index(&state, prepared)?;
        let plan = state.retained[index]
            ._plan
            .take()
            .ok_or(Error::InvalidMetadata)?;
        let plan = PlanHandoff::new(prepared, plan);
        let prepared = PreparedScene {
            data: prepared.data.clone(),
            plan: prepared.plan.clone(),
        };
        // The job now owns a copy of both Arc references. Removing the
        // registry record cannot destroy the CPU data on this thread.
        state.retained.swap_remove(index);
        let (ticket, job) = Continuation::job(self, plan, move |plan| operation(&prepared, plan));
        state.followups.push_back(job);
        drop(state);
        self.core.wake.notify_one();
        Ok(ticket)
    }
    fn push_followup(&self, job: Followup) {
        self.core
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .followups
            .push_back(job);
        self.core.wake.notify_one();
    }
    fn reclaim(&self, payload: impl Send + 'static, permit: Arc<Permit>) -> CleanupReceipt {
        let done = Arc::new(AtomicBool::new(false));
        let receipt = CleanupReceipt(done.clone());
        self.push_followup(Box::new(move |_| {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload)));
            drop(permit);
            done.store(true, Ordering::Release);
        }));
        receipt
    }
    /// Queue a disk budget change; eviction I/O runs on a CPU worker.
    pub fn set_disk_limit(&self, bytes: u64) -> Result<(), Error> {
        let mut state = self.core.state.try_lock().map_err(|_| Error::Busy)?;
        if state.stopping {
            return Err(Error::Stopped);
        }
        state.disk_limit = Some((
            self.core.disk_revision.fetch_add(1, Ordering::Relaxed),
            bytes,
        ));
        drop(state);
        self.core.wake.notify_one();
        Ok(())
    }
    pub fn set_unused_cache_limit(&self, bytes: usize) {
        self.core.cache.set_limit(bytes);
    }
    /// Change admission limits without cancelling queued work or live plans.
    pub fn set_queue_limits(&self, capacity: usize, bytes: usize) -> Result<(), Error> {
        if capacity == 0 || capacity > 65536 || bytes == 0 {
            return Err(Error::InvalidConfig);
        }
        let mut state = self.core.state.try_lock().map_err(|_| Error::Busy)?;
        if state.stopping {
            return Err(Error::Stopped);
        }
        state.queue_capacity_limit = capacity;
        state.queue_bytes_limit = bytes;
        Ok(())
    }
}
impl Drop for Preparation {
    fn drop(&mut self) {
        self.stop();
        self.core
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .joining = true;
        self.core.wake.notify_all();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
        self.core.cache.set_limit(0);
    }
}
fn worker(core: Arc<Core>) {
    loop {
        reap_completions(&core);
        reap_continuations(&core);
        let (job, followup, retired, joining, disk_limit) = {
            let mut state = core.state.lock().unwrap_or_else(|p| p.into_inner());
            'select: {
                let stopping = state.stopping;
                let joining = state.joining;
                let disk_limit = state.disk_limit.take();
                let mut retired = Vec::new();
                let mut i = 0;
                while i < state.retained.len() {
                    if (stopping
                        && state.retained[i]
                            .slot
                            .upgrade()
                            .is_none_or(|slot| slot.received.load(Ordering::Acquire)))
                        || state.retained[i].token.strong_count() == 0
                    {
                        retired.push(state.retained.swap_remove(i));
                    } else {
                        i += 1;
                    }
                }
                if let Some(followup) = state.followups.pop_front() {
                    break 'select (None, Some(followup), retired, joining, disk_limit);
                }
                if let Some(job) = state.queue.pop_front() {
                    state.queue_bytes -= job.bytes;
                    break 'select (Some(job), None, retired, joining, disk_limit);
                }
                if joining || !retired.is_empty() || disk_limit.is_some() {
                    break 'select (None, None, retired, joining, disk_limit);
                }
                // Timeout also covers a final token drop racing the wait.
                let _wait = core
                    .wake
                    .wait_timeout(state, std::time::Duration::from_millis(20))
                    .unwrap_or_else(|p| p.into_inner());
                break 'select (None, None, retired, joining, disk_limit);
            }
        };
        if let Some((revision, limit)) = disk_limit {
            let mut pipeline = core.pipeline.lock().unwrap_or_else(|p| p.into_inner());
            if revision > pipeline.revision {
                pipeline.revision = revision;
                if let Some(disk) = pipeline.disk.as_mut() {
                    if disk.set_limit(limit).is_err() {
                        core.stats.disk_failures.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
        drop(retired); // Native destruction on worker, never under queue lock.
        if let Some(followup) = followup {
            followup(&core);
            continue;
        }
        let Some(mut job) = job else {
            if joining {
                reap_completions(&core);
                break;
            } else {
                continue;
            }
        };
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| prepare(&core, &mut job)))
                .unwrap_or(Err(Error::WorkerPanic));
        // Inputs/native temporaries are reclaimed before acknowledgement.
        let Job { input, slot, .. } = job;
        drop(input);
        let result = match slot.obsolete() {
            Some(error) => {
                if let Ok(prepared) = result {
                    discard_prepared(&core, prepared);
                }
                Err(error)
            }
            None => result,
        };
        *slot.result.lock().unwrap_or_else(|p| p.into_inner()) = Some(result);
        core.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .completions
            .push(slot.clone());
        slot.done.notify_all();
    }
    if core.worker_count.fetch_sub(1, Ordering::AcqRel) == 1 {
        reap_completions(&core);
        reap_continuations(&core);
        let retired = std::mem::take(
            &mut core
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .retained,
        );
        drop(retired);
    }
}
/// Explicit CPU-side ownership. Dropping this handle destroys the native plan
/// on the calling CPU worker. Do not move an unconsumed handle to a render loop.
/// The host uses the staged ABI to prepare a program set before render attach.
pub struct PlanHandoff {
    plan: scene_ffi::Plan,
    generation: Generation,
    expected: u64,
    _permit: Arc<Permit>,
}
impl PlanHandoff {
    fn new(prepared: &PreparedScene, plan: NativePlan) -> Self {
        Self {
            plan: plan.into_plan(),
            generation: prepared.plan.generation.clone(),
            expected: prepared.plan.expected,
            _permit: prepared.plan._permit.clone(),
        }
    }
    pub fn check_current(&self) -> Result<(), Error> {
        self.generation.check(self.expected)
    }
    /// CPU-worker operation: validates GPU metadata against this exact plan.
    pub fn prepare_programs<'lease>(
        &self,
        share_group: u64,
        programs: &[scene_ffi::CompletedProgram<'lease, '_>],
    ) -> Result<scene_ffi::ProgramSet<'lease>, Error> {
        self.check_current()?;
        self.plan
            .prepare_programs(share_group, programs)
            .map_err(native_error)
    }
    /// CPU-worker operation. Metadata alone does not attest GL ownership.
    pub fn validate_programs(
        &self,
        share_group: u64,
        programs: &[scene_ffi::ProgramDescriptor<'_>],
    ) -> Result<scene_ffi::ValidatedProgramSet, Error> {
        self.check_current()?;
        self.plan
            .validate_programs(share_group, programs)
            .map_err(native_error)
    }
    /// Render-side consumption after CPU program-set preparation. The permit
    /// remains owned until native consumption or failed-attach cleanup. Return
    /// a failed, unconsumed plan to a CPU worker before dropping/retrying it.
    pub fn attach<'context, 'host>(
        self,
        context: &'context scene_ffi::CurrentContext<'host>,
        options: &scene_ffi::Options<'_>,
        programs: scene_ffi::ProgramSet<'context>,
    ) -> Result<scene_ffi::Scene<'context, 'host>, Box<HandoffAttachError<'context>>> {
        if self.generation.current() != self.expected {
            return Err(Box::new(HandoffAttachError {
                error: Error::StaleGeneration,
                plan: Some(self),
                programs,
            }));
        }
        let Self {
            plan,
            generation,
            expected,
            _permit,
        } = self;
        match plan.attach(context, options, programs) {
            Ok(scene) => Ok(scene),
            Err(error) => Err(Box::new(HandoffAttachError {
                error: native_error(error.error),
                plan: error.plan.map(|plan| Self {
                    plan,
                    generation,
                    expected,
                    _permit,
                }),
                programs: error.programs,
            })),
        }
    }
}
pub struct HandoffAttachError<'lease> {
    pub error: Error,
    pub plan: Option<PlanHandoff>,
    pub programs: scene_ffi::ProgramSet<'lease>,
}

type ContinuationResult<T> = Result<PlanOutput<T>, Error>;
struct PlanOutput<T> {
    data: T,
    plan: PlanHandoff,
}
struct ContinuationMailbox<T> {
    result: Option<ContinuationResult<T>>,
    // Present until the completion is received. A successful result also
    // carries the same permit in its plan for the next stage.
    permit: Option<Arc<Permit>>,
}
struct ContinuationSlot<T> {
    mailbox: Mutex<ContinuationMailbox<T>>,
    generation: Generation,
    expected: u64,
    cancel: AtomicBool,
    alive: AtomicBool,
}
impl<T> ContinuationSlot<T> {
    fn obsolete(&self, core: &Core) -> Option<Error> {
        if core.stopping.load(Ordering::Acquire) {
            Some(Error::Stopped)
        } else if self.cancel.load(Ordering::Acquire) {
            Some(Error::Cancelled)
        } else if self.generation.current() != self.expected {
            Some(Error::StaleGeneration)
        } else {
            None
        }
    }
}
trait ReapContinuation: Send {
    /// Return true while an unclaimed CPU payload needs worker-side ownership.
    fn reap(&self, core: &Core) -> bool;
}
impl<T: Send> ReapContinuation for Arc<ContinuationSlot<T>> {
    fn reap(&self, core: &Core) -> bool {
        let mut mailbox = self.mailbox.lock().unwrap_or_else(|p| p.into_inner());
        if mailbox.permit.is_none() {
            return false;
        }
        let error = self.obsolete(core);
        let alive = self.alive.load(Ordering::Acquire);
        if alive && error.is_none() {
            return true;
        }
        let payload = mailbox.result.take();
        drop(mailbox);
        let reclaimed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload)));
        if let Some(error) = error.filter(|_| alive) {
            let error = if reclaimed.is_ok() {
                error
            } else {
                Error::WorkerPanic
            };
            self.mailbox
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .result = Some(Err(error));
        }
        false
    }
}

/// Mailbox for one continuation of an admitted plan. Drop cancels the
/// operation and arranges worker-side reclamation of unreceived payloads.
pub struct Continuation<'prep, T: Send + 'static> {
    service: &'prep Preparation,
    slot: Arc<ContinuationSlot<T>>,
}
impl<'prep, T: Send + 'static> Continuation<'prep, T> {
    fn job(
        service: &'prep Preparation,
        plan: PlanHandoff,
        operation: impl FnOnce(&PlanHandoff) -> Result<T, Error> + Send + 'static,
    ) -> (Self, Followup) {
        let slot = Arc::new(ContinuationSlot {
            mailbox: Mutex::new(ContinuationMailbox {
                result: None,
                permit: Some(plan._permit.clone()),
            }),
            generation: plan.generation.clone(),
            expected: plan.expected,
            cancel: AtomicBool::new(false),
            alive: AtomicBool::new(true),
        });
        let worker_slot = slot.clone();
        let job = Box::new(move |core: &Core| {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Some(error) = worker_slot.obsolete(core) {
                    drop(operation);
                    Err(error)
                } else {
                    operation(&plan)
                }
            }))
            .unwrap_or(Err(Error::WorkerPanic));
            let result = if let Some(error) = worker_slot.obsolete(core) {
                let reclaimed =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(result)));
                drop(plan);
                Err(if reclaimed.is_ok() {
                    error
                } else {
                    Error::WorkerPanic
                })
            } else {
                result.map(|data| PlanOutput { data, plan })
            };
            let retain = result.is_ok();
            worker_slot
                .mailbox
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .result = Some(result);
            if retain {
                core.state
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .continuation_completions
                    .push(Box::new(worker_slot));
            }
        });
        (Self { service, slot }, job)
    }
    pub fn cancel(&self) {
        self.slot.cancel.store(true, Ordering::Release);
        self.service.core.wake.notify_all();
    }
    /// Poll without waiting on CPU validation or reclamation. Cancellation of
    /// an unread success is acknowledged after its CPU payload is destroyed.
    pub fn poll(&self) -> Option<Result<ReadyPlan<'prep, T>, Error>> {
        let mut mailbox = self.slot.mailbox.try_lock().ok()?;
        if mailbox.permit.is_none() {
            return Some(Err(Error::AlreadyReceived));
        }
        if mailbox.result.as_ref().is_some_and(Result::is_ok)
            && self.slot.obsolete(&self.service.core).is_some()
        {
            self.service.core.wake.notify_all();
            return None;
        }
        let result = mailbox.result.take()?;
        drop(mailbox.permit.take());
        drop(mailbox);
        self.service.core.wake.notify_all();
        Some(result.map(|output| ReadyPlan {
            service: self.service,
            output: Some(output),
        }))
    }
}
impl<T: Send + 'static> Drop for Continuation<'_, T> {
    fn drop(&mut self) {
        self.slot.alive.store(false, Ordering::Release);
        self.cancel();
    }
}

/// Identity and cancellation state for a request after its plan is consumed.
pub struct RequestValidity {
    generation: Generation,
    expected: u64,
    core: Weak<Core>,
}
impl RequestValidity {
    /// Recheck after all members of a batch have finished native construction.
    /// This owns no plan, admission permit, or GL usage right.
    pub fn check_current(&self) -> Result<(), Error> {
        let core = self.core.upgrade().ok_or(Error::Stopped)?;
        if core.stopping.load(Ordering::Acquire) {
            return Err(Error::Stopped);
        }
        self.generation.check(self.expected)
    }
}

/// One admitted CPU result and its plan. If the caller does not attach, Drop
/// sends both back to the worker. The service outlives the handoff so cleanup
/// can still be queued after stop has closed admissions.
///
/// ```compile_fail
/// use wallpaperengine_scene::{Preparation, ReadyPlan};
/// fn drop_service_first(service: Preparation, prepared: &wallpaperengine_scene::PreparedScene) {
///     let task = service.continue_plan(prepared, |_, _| Ok(())).unwrap();
///     let ready: ReadyPlan<'_, ()> = task.poll().unwrap().unwrap();
///     drop(task);
///     drop(service);
///     ready.discard();
/// }
/// ```
pub struct ReadyPlan<'prep, T: Send + 'static> {
    service: &'prep Preparation,
    output: Option<PlanOutput<T>>,
}
impl<'prep, T: Send + 'static> ReadyPlan<'prep, T> {
    /// Preserve the identity of this request across native plan consumption.
    /// Equal generation numbers from independent requests remain distinct.
    pub fn request_validity(&self) -> RequestValidity {
        let plan = &self.output.as_ref().unwrap().plan;
        RequestValidity {
            generation: plan.generation.clone(),
            expected: plan.expected,
            core: Arc::downgrade(&self.service.core),
        }
    }
    pub fn data(&self) -> &T {
        &self.output.as_ref().unwrap().data
    }
    pub fn check_current(&self) -> Result<(), Error> {
        let plan = &self.output.as_ref().unwrap().plan;
        self.check_request_current(&plan.generation, plan.expected)
    }
    fn check_request_current(&self, generation: &Generation, expected: u64) -> Result<(), Error> {
        if self.service.core.stopping.load(Ordering::Acquire) {
            return Err(Error::Stopped);
        }
        generation.check(expected)
    }
    /// Run a second CPU step with the same plan and admission permit.
    pub fn continue_with<U: Send + 'static>(
        mut self,
        operation: impl FnOnce(T, &PlanHandoff) -> Result<U, Error> + Send + 'static,
    ) -> Continuation<'prep, U> {
        let PlanOutput { data, plan } = self.output.take().unwrap();
        let (ticket, job) =
            Continuation::job(self.service, plan, move |plan| operation(data, plan));
        self.service.push_followup(job);
        ticket
    }
    /// Discard on a CPU worker and report when destruction has finished.
    pub fn discard(mut self) -> CleanupReceipt {
        self.reclaim_output().unwrap()
    }
    fn reclaim_output(&mut self) -> Option<CleanupReceipt> {
        let output = self.output.take()?;
        let permit = output.plan._permit.clone();
        Some(self.service.reclaim(output, permit))
    }
}
impl<T: Send + 'static> Drop for ReadyPlan<'_, T> {
    fn drop(&mut self) {
        self.reclaim_output();
    }
}
impl ReadyPlan<'_, scene_ffi::ValidatedProgramSet> {
    /// Attach using the CPU-validated set. Failed attachment hands all
    /// remaining CPU resources back to the scheduler before returning.
    /// If invalidated during native construction, destroy on the current
    /// render context before returning a cleanup receipt.
    ///
    /// # Safety
    /// The caller must uphold the current-context, loader, program provenance
    /// and lifetime requirements of `scene_ffi::Plan::attach_owned`.
    pub unsafe fn attach_owned(
        self,
        options: &scene_ffi::Options<'_>,
        resolver: impl FnMut(&std::ffi::CStr) -> *mut std::ffi::c_void + 'static,
    ) -> Result<scene_ffi::OwnedScene, OwnedHandoffAttachError> {
        unsafe { self.attach_owned_inner(options, resolver, None) }
    }
    /// Attach through a retained host audio bridge, preserving scheduler cleanup.
    ///
    /// # Safety
    /// All requirements of `scene_ffi::Plan::attach_owned_managed_audio`
    /// apply, including main-thread pumping until callback quiescence.
    pub unsafe fn attach_owned_managed_audio(
        self,
        options: &scene_ffi::Options<'_>,
        resolver: impl FnMut(&std::ffi::CStr) -> *mut std::ffi::c_void + 'static,
        bridge: &scene_ffi::raw::AudioBridge,
    ) -> Result<scene_ffi::OwnedScene, OwnedHandoffAttachError> {
        unsafe { self.attach_owned_inner(options, resolver, Some(bridge)) }
    }
    unsafe fn attach_owned_inner(
        mut self,
        options: &scene_ffi::Options<'_>,
        resolver: impl FnMut(&std::ffi::CStr) -> *mut std::ffi::c_void + 'static,
        bridge: Option<&scene_ffi::raw::AudioBridge>,
    ) -> Result<scene_ffi::OwnedScene, OwnedHandoffAttachError> {
        if let Err(error) = self.check_current() {
            let cleanup = self.discard();
            return Err(OwnedHandoffAttachError { error, cleanup });
        }
        let PlanOutput { data, plan } = self.output.take().unwrap();
        let PlanHandoff {
            plan,
            generation,
            expected,
            _permit,
        } = plan;
        // SAFETY: The caller attests the GL requirements of this call.
        let attached = unsafe {
            match bridge {
                Some(bridge) => plan.attach_owned_managed_audio(options, data, resolver, bridge),
                None => plan.attach_owned(options, data, resolver),
            }
        };
        match attached {
            Ok(mut scene) => {
                if let Err(error) = self.check_request_current(&generation, expected) {
                    // Native construction consumed the plan. Tear down the
                    // scene while the caller still holds the current context
                    // and GL leases, then return only the CPU admission permit.
                    if let Err(native) = unsafe { scene.destroy() } {
                        use std::io::Write;
                        let _ = writeln!(
                            std::io::stderr(),
                            "fatal: failed to destroy invalidated native Scene: {native}"
                        );
                        std::process::abort();
                    }
                    drop(scene);
                    let cleanup = self.service.reclaim((), _permit);
                    return Err(OwnedHandoffAttachError { error, cleanup });
                }
                Ok(scene)
            }
            Err(error) => {
                let cleanup = self.service.reclaim((error.programs, error.plan), _permit);
                Err(OwnedHandoffAttachError {
                    error: native_error(error.error),
                    cleanup,
                })
            }
        }
    }
}
#[derive(Debug)]
pub struct OwnedHandoffAttachError {
    pub error: Error,
    pub cleanup: CleanupReceipt,
}
impl std::fmt::Display for OwnedHandoffAttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for OwnedHandoffAttachError {}

fn native_error(error: scene_ffi::Error) -> Error {
    Error::Native(String::from_utf8_lossy(&error.message).into_owned())
}

/// Acknowledgment of CPU reclamation; consult the producer for ownership scope
/// and shutdown restrictions. Polling is an atomic read and never waits.
#[derive(Debug)]
pub struct CleanupReceipt(Arc<AtomicBool>);
impl CleanupReceipt {
    pub fn is_done(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

fn discard_prepared(core: &Core, prepared: PreparedScene) {
    let id = prepared.plan_id();
    let retired = {
        let mut state = core.state.lock().unwrap_or_else(|p| p.into_inner());
        state
            .retained
            .iter()
            .position(|p| p.token.upgrade().is_some_and(|t| t.id == id))
            .map(|i| state.retained.swap_remove(i))
    };
    drop(prepared);
    #[cfg(test)]
    run_test_action(&core.before_reclaim);
    drop(retired);
}
fn reap_completions(core: &Core) {
    let _reaper = core.reaper.lock().unwrap_or_else(|p| p.into_inner());
    let slots = std::mem::take(
        &mut core
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .completions,
    );
    let mut keep = Vec::new();
    for slot in slots {
        let mut result = slot.result.lock().unwrap_or_else(|p| p.into_inner());
        let error = slot.obsolete().or_else(|| {
            core.stopping
                .load(Ordering::Acquire)
                .then_some(Error::Stopped)
        });
        if !slot.alive.load(Ordering::Acquire) {
            let discarded = result.take();
            drop(result);
            if let Some(Ok(prepared)) = discarded {
                discard_prepared(core, prepared);
            }
            continue;
        }
        if slot.received.load(Ordering::Acquire) {
            continue;
        }
        if let (Some(Ok(_)), Some(error)) = (result.as_ref(), error) {
            let discarded = result.take();
            drop(result);
            if let Some(Ok(prepared)) = discarded {
                discard_prepared(core, prepared);
            }
            result = slot.result.lock().unwrap_or_else(|p| p.into_inner());
            *result = Some(Err(error));
            slot.done.notify_all();
        }
        let terminal_error = matches!(result.as_ref(), Some(Err(_)));
        drop(result);
        if !(terminal_error && core.stopping.load(Ordering::Acquire)) {
            keep.push(slot);
        }
    }
    core.state
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .completions
        .extend(keep);
}

fn reap_continuations(core: &Core) {
    let mut completions = std::mem::take(
        &mut core
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .continuation_completions,
    );
    completions.retain(|slot| slot.reap(core));
    if !completions.is_empty() {
        core.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .continuation_completions
            .extend(completions);
    }
}
fn prepare(core: &Arc<Core>, job: &mut Job) -> Result<PreparedScene, Error> {
    if let Some(error) = job.slot.obsolete() {
        return Err(error);
    }
    if core
        .state
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .stopping
    {
        return Err(Error::Stopped);
    }
    #[cfg(test)]
    run_test_action(&core.actions);
    if let Some(error) = job.slot.obsolete() {
        return Err(error);
    }
    let mut meshes = job.input.meshes.take();
    let debug = meshes
        .as_mut()
        .map(|meshes| std::mem::take(&mut meshes.debug))
        .unwrap_or_default();
    let mut asset_storage = None;
    let mut video_transform = None;
    let mut asset_sources = None;
    let mut deferred_textures = BTreeMap::new();
    let input = meshes.as_mut().map(|meshes| {
        let packages = meshes.sources.take().map(
            |PlanSources {
                 video,
                 assets,
                 packages,
                 deferred_textures: textures,
                 storage,
             }| {
                asset_storage = Some(storage);
                asset_sources = Some(assets);
                video_transform = video;
                deferred_textures = textures;
                packages
            },
        );
        (meshes.packet.as_slice(), packages)
    });
    let mut plan = NativePlan::create(
        &job.input.project,
        &job.input.assets,
        &job.input.properties,
        job.slot.expected,
        &core.budget,
        input,
        &debug,
    )?;
    if let Some(MeshPlanInput {
        packet,
        packet_storage,
        native_storage,
        sources: _,
        debug: _,
    }) = meshes
    {
        plan.retain_mesh_storage(native_storage);
        drop(packet);
        drop(packet_storage);
    }
    let (compiler, _compiler_bytes) = native::identity(&core.budget)?;
    let count = plan.count()? as usize;
    let storage = core.budget.reserve(
        count
            .checked_mul(size_of::<PreparedShader>())
            .ok_or(Error::InvalidMetadata)?,
    )?;
    let mut shaders = Vec::with_capacity(count);
    let mut default_names = core.budget.reserve(0)?;
    for index in 0..count as u32 {
        if core
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .stopping
        {
            return Err(Error::Stopped);
        }
        if let Some(error) = job.slot.obsolete() {
            return Err(error);
        }
        let (variant, _variant_bytes) = plan.variant(index, &core.budget)?;
        #[derive(serde::Deserialize)]
        struct VariantIds<'a> {
            #[serde(borrow)]
            variant_id: &'a str,
            #[serde(borrow)]
            pass_id: &'a str,
            #[serde(default)]
            default_texture_files: Vec<String>,
        }
        let metadata: VariantIds<'_> =
            serde_json::from_str(&variant).map_err(|_| Error::InvalidMetadata)?;
        let variant_id = metadata.variant_id;
        let pass_id = metadata.pass_id;
        for name in metadata.default_texture_files {
            if let std::collections::btree_map::Entry::Vacant(entry) = deferred_textures.entry(name)
            {
                default_names.resize(default_names.bytes() + entry.key().len() + 128)?;
                entry.insert(false);
            }
        }
        let key = content_key(&compiler, variant_id);
        // Serializes lookup + fill: all waiters share one conversion, including
        // requests with different plans but the same content variant.
        let flight = {
            let mut flights = core.flights.lock().unwrap_or_else(|p| p.into_inner());
            flights.retain(|_, v| v.strong_count() > 0);
            match flights.get(&key).and_then(Weak::upgrade) {
                Some(f) => f,
                None => {
                    let f = Arc::new(Mutex::new(None));
                    flights.insert(key.clone(), Arc::downgrade(&f));
                    f
                }
            }
        };
        let mut flight_guard = flight.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(error) = job.slot.obsolete() {
            return Err(error);
        }
        let conversion = if let Some(result) = flight_guard.as_ref() {
            core.stats.cpu_hits.fetch_add(1, Ordering::Relaxed);
            result.clone()?
        } else {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || -> Result<Lease, Error> {
                    let conversion = if let Some(hit) = core.cache.get(&key)? {
                        core.stats.cpu_hits.fetch_add(1, Ordering::Relaxed);
                        hit
                    } else {
                        let disk_result = {
                            let mut pipeline =
                                core.pipeline.lock().unwrap_or_else(|p| p.into_inner());
                            if let Some(disk) = pipeline.disk.as_mut() {
                                match disk.load_reserved(&key, &compiler, variant_id, &core.budget)
                                {
                                    Ok(value) => value,
                                    Err(DiskLoadError::Budget(error)) => return Err(error.into()),
                                    Err(DiskLoadError::Io(error)) => {
                                        let _kind = error.kind();
                                        core.stats.disk_failures.fetch_add(1, Ordering::Relaxed);
                                        None
                                    }
                                }
                            } else {
                                None
                            }
                        };
                        let (json, reservation) = match disk_result {
                            Some(pair) => {
                                core.stats.disk_hits.fetch_add(1, Ordering::Relaxed);
                                pair
                            }
                            None => {
                                if core.stopping.load(Ordering::Acquire) {
                                    return Err(Error::Stopped);
                                }
                                core.stats.conversions.fetch_add(1, Ordering::Relaxed);
                                let pair = plan.convert(index, &core.budget)?;
                                #[cfg(test)]
                                run_test_action(&core.after_convert);
                                if !validate_conversion(&pair.0, &compiler, variant_id) {
                                    return Err(Error::InvalidMetadata);
                                }
                                let mut pipeline =
                                    core.pipeline.lock().unwrap_or_else(|p| p.into_inner());
                                if let Some(disk) = pipeline.disk.as_mut() {
                                    if disk.store(&key, &pair.0).is_err() {
                                        core.stats.disk_failures.fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                                pair
                            }
                        };
                        core.cache.insert_reserved(key, json, reservation)?
                    };
                    Ok(conversion)
                },
            ))
            .unwrap_or(Err(Error::WorkerPanic));
            *flight_guard = Some(result.clone());
            result?
        };
        drop(flight_guard);
        let metadata_bytes = core.budget.reserve(pass_id.len() + variant_id.len())?;
        shaders.push(PreparedShader {
            pass_id: pass_id.to_owned(),
            variant_id: variant_id.to_owned(),
            conversion,
            _metadata: metadata_bytes,
        });
    }
    if !deferred_textures.is_empty() {
        prepare_deferred_textures(
            core,
            job,
            &mut plan,
            deferred_textures,
            asset_sources.take(),
            video_transform,
        )?;
    }
    drop(asset_sources);
    drop(asset_storage);
    if let Some(error) = job.slot.obsolete() {
        return Err(error);
    }
    let mut state = core.state.lock().unwrap_or_else(|p| p.into_inner());
    if state.stopping {
        return Err(Error::Stopped);
    }
    let token = Arc::new(PlanToken {
        id: core.next_plan.fetch_add(1, Ordering::Relaxed),
        core: Arc::downgrade(core),
        generation: job.slot.generation.clone(),
        expected: job.slot.expected,
        _permit: job.slot._permit.clone(),
    });
    let data = Arc::new(PreparedData {
        generation: job.slot.expected,
        shaders,
        _storage: storage,
    });
    state.retained.push(Retained {
        token: Arc::downgrade(&token),
        _plan: Some(plan),
        slot: Arc::downgrade(&job.slot),
        _data: data.clone(),
        _permit: job.slot._permit.clone(),
    });
    Ok(PreparedScene { data, plan: token })
}
fn prepare_deferred_textures(
    core: &Core,
    job: &Job,
    plan: &mut NativePlan,
    names: BTreeMap<String, bool>,
    sources: Option<SceneAssetSources>,
    transform: Option<VideoTransform>,
) -> Result<(), Error> {
    use crate::{
        evaluation::{encode_texture_metadata, measure_textures},
        input::{ErrorKind, InputLimits, ReadBudget, TexLimits, load_deferred_texture},
    };

    const MIB: usize = 1 << 20;
    const INDEX_BYTES: usize = 16 * MIB;
    const METADATA_BYTES: usize = 8 * MIB;
    const LEGACY_DECODE_LIMIT: usize = 256 * MIB;
    let cancel = &job.slot.cancel;
    let _index_storage = if sources.is_none() {
        Some(core.budget.reserve(3 * INDEX_BYTES)?)
    } else {
        None
    };
    let mut sources = match sources {
        Some(sources) => sources,
        None => {
            let limits = InputLimits {
                max_entries: 128 * 1024,
                max_string_bytes: MIB as u32,
                max_table_bytes: 8 * MIB as u64,
                max_index_bytes: INDEX_BYTES as u64,
                max_asset_bytes: u64::MAX,
            };
            let mut read = ReadBudget::new((3 * INDEX_BYTES) as u64, cancel);
            let caller = std::env::current_dir().ok();
            SceneAssetSources::open(
                Path::new(&job.input.project),
                Path::new(&job.input.assets),
                caller.as_deref(),
                limits,
                &mut read,
            )
            .map_err(|error| {
                job.slot
                    .obsolete()
                    .unwrap_or_else(|| Error::Native(error.to_string()))
            })?
        }
    };
    for (name, required) in names {
        if let Some(error) = job.slot.obsolete() {
            return Err(error);
        }
        let mut working = core.budget.reserve(METADATA_BYTES)?;
        let available = core.budget.limit().saturating_sub(core.budget.used());
        // Preserve the eager decoding envelope for formats using the legacy image decoder.
        let eager_bytes = LEGACY_DECODE_LIMIT.min(available / 6);
        let mut read = ReadBudget::new(TexLimits::MAX_UPLOAD_INPUT_BYTES + MIB as u64, cancel);
        let loaded = load_deferred_texture(
            &mut sources,
            &name,
            TexLimits {
                max_input_bytes: TexLimits::MAX_UPLOAD_INPUT_BYTES,
                max_stored_bytes: TexLimits::MAX_UPLOAD_BYTES as u64,
                max_expanded_bytes: TexLimits::MAX_UPLOAD_BYTES as u64,
                ..TexLimits::default()
            },
            eager_bytes as u64,
            &mut read,
            &mut working,
        );
        if let Some(error) = job.slot.obsolete() {
            return Err(error);
        }
        let mut texture = match loaded {
            Ok(Some(texture)) => texture,
            // Shader defaults can be absent, and the uploader still handles
            // encodings outside the Rust upload parser's supported set.
            Ok(None) => continue,
            Err(error)
                if !required
                    && matches!(
                        error.cause.kind,
                        ErrorKind::NotFound | ErrorKind::InvalidHeader
                    ) =>
            {
                continue;
            }
            Err(error) => return Err(Error::Native(error.to_string())),
        };
        if texture.is_video()
            && let Some(transform) = &transform
            && let Some(mip) = texture
                .images
                .first_mut()
                .and_then(|image| image.first_mut())
        {
            use std::io::Read;
            // Keep the logical TEX dimensions and animation metadata. Only the
            // first mip carries the encoded movie, including for animated TEX.
            match (transform.prepare)(&mip.data, transform.pixels, transform.fps, cancel) {
                Ok(Some(mut file)) => {
                    let bytes = file
                        .metadata()
                        .map_err(|e| Error::Native(e.to_string()))?
                        .len();
                    if (1..=TexLimits::MAX_UPLOAD_BYTES as u64).contains(&bytes)
                        && working.resize(working.bytes() + bytes as usize).is_ok()
                    {
                        let mut encoded = vec![0; bytes as usize];
                        if file.read_exact(&mut encoded).is_ok() {
                            mip.data = encoded;
                        }
                    }
                }
                Err(error) => eprintln!("Scene video {name}: {error}"),
                Ok(None) => {}
            }
            if let Some(error) = job.slot.obsolete() {
                return Err(error);
            }
        }
        let textures = BTreeMap::from([(name, texture)]);
        let packet_error = |error: crate::evaluation::MeshPacketError| {
            job.slot
                .obsolete()
                .unwrap_or_else(|| Error::Native(error.to_string()))
        };
        let (table_bytes, native_bytes) =
            measure_textures(&textures, cancel).map_err(packet_error)?;
        // The work charge now covers the loaded texture, metadata and FFI slice descriptors.
        working.resize(table_bytes + METADATA_BYTES)?;
        let native_storage = core.budget.reserve(native_bytes)?;
        let mipmaps: Vec<_> = textures
            .values()
            .flat_map(|tex| tex.images.iter().flatten())
            .map(|mip| mip.data.as_slice())
            .collect();
        let payload_bytes = mipmaps.iter().map(|mip| mip.len()).sum();
        let packet = encode_texture_metadata(
            &textures,
            job.slot.expected,
            table_bytes,
            payload_bytes,
            cancel,
        )
        .map_err(packet_error)?;
        plan.add_texture_segments(&packet, &mipmaps, native_storage)?;
    }
    Ok(())
}

/// Versioned, length-delimited identity. The native variant already digests
/// expanded sources, COMBO/constants/layout and GLSL output conditions.
pub fn content_key(compiler: &str, variant: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"lwe-cpu-v1\0");
    for s in [compiler, variant] {
        h.update((s.len() as u64).to_le_bytes());
        h.update(s.as_bytes());
    }
    format!("{:x}", h.finalize())
}

#[cfg(test)]
enum TestAction {
    Hold {
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    },
    Panic,
}
#[cfg(test)]
fn run_test_action(actions: &Mutex<VecDeque<TestAction>>) {
    let action = actions.lock().unwrap().pop_front();
    match action {
        Some(TestAction::Hold { entered, release }) => {
            entered.send(()).unwrap();
            release.recv().unwrap();
        }
        Some(TestAction::Panic) => panic!("injected native worker panic"),
        None => (),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };
    fn fixture() -> String {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size")
            .to_str()
            .unwrap()
            .to_owned()
    }
    #[test]
    fn mesh_input_releases_packet_and_native_storage_on_rejection_and_cancel() {
        let budget = Budget::default();
        let service = Preparation::new(
            Config {
                workers: 1,
                queue_bytes: 128,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let request = |generation| Request {
            project: "scene",
            assets: "scene",
            properties: &[],
            generation,
        };
        let generation = Generation::new(1);
        let mesh_input = |bytes| MeshPlanInput {
            packet: vec![0; bytes],
            packet_storage: budget.reserve(bytes).unwrap(),
            native_storage: budget.reserve(500).unwrap(),
            sources: None,
            debug: Default::default(),
        };
        let too_large = service.submit_with_meshes(request(&generation), mesh_input(129));
        assert!(matches!(too_large, Err(Error::QueueFull)));
        assert_eq!(budget.used(), 0);
        let (entered, release) = hold(&service.core.actions);
        let ticket = service
            .submit_with_meshes(request(&generation), mesh_input(64))
            .unwrap();
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(budget.used(), 574);
        let receipt = ticket.discard();
        assert!(!receipt.is_done());
        release.send(()).unwrap();
        wait_cleanup(&receipt);
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn mesh_packet_charge_is_gone_during_shader_conversion() {
        fn during_conversion(with_meshes: bool) -> usize {
            let budget = Budget::default();
            let service = Preparation::new(
                Config {
                    workers: 1,
                    unused_cache_bytes: 0,
                    ..Config::default()
                },
                budget.clone(),
            )
            .unwrap();
            let path = fixture();
            let generation = Generation::new(1);
            let request = Request {
                project: &path,
                assets: &path,
                properties: &[],
                generation: &generation,
            };
            let (entered, release) = hold(&service.core.after_convert);
            let ticket = if with_meshes {
                let packet = [
                    b"LWMP".as_slice(),
                    &[1, 0, 0, 0],
                    &32u64.to_le_bytes(),
                    &1u64.to_le_bytes(),
                    &[0; 8],
                ]
                .concat();
                let meshes = MeshPlanInput {
                    packet_storage: budget.reserve(packet.len()).unwrap(),
                    native_storage: budget.reserve(500).unwrap(),
                    packet,
                    sources: None,
                    debug: Default::default(),
                };
                service.submit_with_meshes(request, meshes).unwrap()
            } else {
                service.submit(request).unwrap()
            };
            entered.recv_timeout(Duration::from_secs(5)).unwrap();
            let charged = budget.used();
            let receipt = ticket.discard();
            release.send(()).unwrap();
            wait_cleanup(&receipt);
            assert_eq!(budget.used(), 0);
            charged
        }
        let baseline = during_conversion(false);
        assert_eq!(during_conversion(true), baseline + 500);
    }
    fn submit(service: &Preparation, generation: &Generation) -> Ticket {
        let path = fixture();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match service.submit(Request {
                project: &path,
                assets: &path,
                properties: &[],
                generation,
            }) {
                Ok(t) => return t,
                Err(Error::Busy) if Instant::now() < deadline => thread::yield_now(),
                Err(e) => panic!("{e}"),
            }
        }
    }
    fn hold(actions: &Mutex<VecDeque<TestAction>>) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        actions.lock().unwrap().push_back(TestAction::Hold {
            entered,
            release: wait,
        });
        (ready, release)
    }
    fn done(ticket: Ticket) -> Result<PreparedScene, Error> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(result) = ticket.poll() {
                return result;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
    }
    #[test]
    fn lowered_queue_limits_keep_existing_plans_and_reject_new_admission() {
        let service = Preparation::new(Config::default(), Budget::default()).unwrap();
        let generation = Generation::new(1);
        let existing = done(submit(&service, &generation)).unwrap();
        let path = fixture();
        let request = || Request {
            project: &path,
            assets: &path,
            properties: &[],
            generation: &generation,
        };
        let configure = |capacity, bytes| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match service.set_queue_limits(capacity, bytes) {
                    Err(Error::Busy) => {
                        assert!(Instant::now() < deadline);
                        thread::yield_now();
                    }
                    result => break result.unwrap(),
                }
            }
        };
        let rejected = || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match service.submit(request()) {
                    Err(Error::Busy) => {
                        assert!(Instant::now() < deadline);
                        thread::yield_now();
                    }
                    result => break assert!(matches!(result, Err(Error::QueueFull))),
                }
            }
        };
        configure(1, 128 << 20);
        rejected();
        assert_eq!(existing.generation(), 1);
        configure(64, 1);
        rejected();
        assert_eq!(existing.generation(), 1);
        configure(64, 128 << 20);
        let next = done(submit(&service, &generation)).unwrap();
        assert_eq!(next.generation(), 1);
    }

    #[test]
    fn two_workers_progress_while_poll_and_cancel_do_not_wait() {
        let service = Preparation::new(Config::default(), Budget::new(2 << 30).unwrap()).unwrap();
        let generation = Generation::new(1);
        let (entered1, release1) = hold(&service.core.actions);
        let (entered2, release2) = hold(&service.core.actions);
        let a = submit(&service, &generation);
        let b = submit(&service, &generation);
        entered1.recv_timeout(Duration::from_secs(5)).unwrap();
        entered2.recv_timeout(Duration::from_secs(5)).unwrap();
        let start = Instant::now();
        a.cancel();
        assert!(a.poll().is_none());
        assert!(b.poll().is_none());
        assert!(start.elapsed() < Duration::from_millis(100));
        release1.send(()).unwrap();
        release2.send(()).unwrap();
        assert!(matches!(done(a), Err(Error::Cancelled)));
        assert!(done(b).is_ok());
    }
    #[test]
    fn cancellation_after_real_conversion_is_acknowledged_only_after_recovery() {
        let budget = Budget::new(2 << 30).unwrap();
        let service = Preparation::new(
            Config {
                unused_cache_bytes: 0,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let (entered, release) = hold(&service.core.after_convert);
        let ticket = submit(&service, &generation);
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(service.stats().conversions, 1);
        ticket.cancel();
        assert!(ticket.poll().is_none());
        assert!(budget.used() > 0);
        release.send(()).unwrap();
        assert!(matches!(done(ticket), Err(Error::Cancelled)));
        drop(service);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn singleflight_keeps_result_for_waiter_when_owner_is_cancelled_without_cache() {
        let service = Preparation::new(
            Config {
                unused_cache_bytes: 0,
                ..Config::default()
            },
            Budget::new(2 << 30).unwrap(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let (entered, release) = hold(&service.core.after_convert);
        let a = submit(&service, &generation);
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        let b = submit(&service, &generation);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let count = service
                .core
                .flights
                .lock()
                .unwrap()
                .values()
                .filter_map(Weak::upgrade)
                .map(|f| Arc::strong_count(&f))
                .max()
                .unwrap_or(0);
            if count >= 3 {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        a.cancel();
        assert!(a.poll().is_none());
        release.send(()).unwrap();
        assert!(matches!(done(a), Err(Error::Cancelled)));
        let result = done(b).unwrap();
        assert_eq!(
            service.stats().conversions,
            result
                .shaders()
                .iter()
                .map(|s| &s.variant_id)
                .collect::<std::collections::HashSet<_>>()
                .len() as u64
        );
    }
    #[test]
    fn worker_panic_completes_ticket_and_worker_accepts_next_request() {
        let service = Preparation::new(Config::default(), Budget::new(2 << 30).unwrap()).unwrap();
        service
            .core
            .actions
            .lock()
            .unwrap()
            .push_back(TestAction::Panic);
        let generation = Generation::new(1);
        assert!(matches!(
            done(submit(&service, &generation)),
            Err(Error::WorkerPanic)
        ));
        assert!(done(submit(&service, &generation)).is_ok());
    }
    #[test]
    fn drop_joins_inflight_workers_and_recovers_unread_completions() {
        let budget = Budget::new(2 << 30).unwrap();
        let service = Preparation::new(Config::default(), budget.clone()).unwrap();
        let generation = Generation::new(1);
        let (entered, release) = hold(&service.core.after_convert);
        let ticket = submit(&service, &generation);
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        let receipt = ticket.discard();
        assert!(!receipt.is_done());
        let (joined, wait) = mpsc::channel();
        let thread = thread::spawn(move || {
            drop(service);
            joined.send(()).unwrap();
        });
        assert!(wait.recv_timeout(Duration::from_millis(30)).is_err());
        release.send(()).unwrap();
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        thread.join().unwrap();
        assert!(receipt.is_done());
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn oversized_payload_rejected_before_copy_and_does_not_charge_budget() {
        let budget = Budget::new(2 << 30).unwrap();
        let service = Preparation::new(
            Config {
                queue_bytes: 4,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let result = service.submit(Request {
            project: "12345",
            assets: "",
            properties: &[],
            generation: &generation,
        });
        assert!(matches!(result, Err(Error::QueueFull) | Err(Error::Busy)));
        assert_eq!(budget.used(), 0);
        assert_eq!(service.stats().outstanding, 0);
    }
    #[test]
    fn invalid_configs_rejected() {
        for config in [
            Config {
                workers: 0,
                ..Config::default()
            },
            Config {
                queue_capacity: 0,
                ..Config::default()
            },
            Config {
                queue_bytes: 0,
                ..Config::default()
            },
        ] {
            assert!(matches!(
                Preparation::new(config, Budget::new(1024).unwrap()),
                Err(Error::InvalidConfig)
            ));
        }
    }
    #[test]
    fn publication_validity_keeps_independent_tokens_and_observes_shutdown() {
        let service = Preparation::new(Config::default(), Budget::default()).unwrap();
        let a = Generation::new(7);
        let b = Generation::new(7);
        let prepared_a = done(submit(&service, &a)).unwrap();
        let prepared_b = done(submit(&service, &b)).unwrap();
        let task_a = continue_test(&service, &prepared_a, |_, _| Ok(()));
        let task_b = continue_test(&service, &prepared_b, |_, _| Ok(()));
        let ready_a = ready(&task_a).unwrap();
        let ready_b = ready(&task_b).unwrap();
        let validity_a = ready_a.request_validity();
        let validity_b = ready_b.request_validity();
        a.advance(8).unwrap();
        assert_eq!(validity_a.check_current(), Err(Error::StaleGeneration));
        assert!(validity_b.check_current().is_ok());
        drop((ready_a, ready_b, task_a, task_b, prepared_a, prepared_b));
        service.stop();
        assert_eq!(validity_b.check_current(), Err(Error::Stopped));
        drop(service);
        assert_eq!(validity_b.check_current(), Err(Error::Stopped));
    }
    #[test]
    fn continuation_cancel_waits_until_worker_reclaims_plan_payload() {
        struct Probe(mpsc::Sender<String>);
        impl Drop for Probe {
            fn drop(&mut self) {
                self.0
                    .send(thread::current().name().unwrap_or("").to_owned())
                    .unwrap();
            }
        }
        let service = Preparation::new(
            Config {
                queue_capacity: 1,
                ..Config::default()
            },
            Budget::default(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let prepared = done(submit(&service, &generation)).unwrap();
        let (entered, wait_entered) = mpsc::channel();
        let (release, wait_release) = mpsc::channel();
        let (dropped, wait_dropped) = mpsc::channel();
        let operation = move |_: &PreparedScene, _: &PlanHandoff| {
            entered.send(()).unwrap();
            wait_release.recv().unwrap();
            Ok(Probe(dropped))
        };
        let task = continue_test(&service, &prepared, operation);
        drop(prepared);
        wait_entered.recv_timeout(Duration::from_secs(5)).unwrap();
        task.cancel();
        assert!(task.poll().is_none());
        assert_eq!(service.stats().outstanding, 1);
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match task.poll() {
                Some(Err(Error::Cancelled)) => break,
                None => {
                    assert!(Instant::now() < deadline);
                    thread::yield_now();
                }
                _ => panic!("unexpected continuation result"),
            }
        }
        assert!(wait_dropped.try_recv().unwrap().starts_with("scene-cpu-"));
        drop(task);
        let deadline = Instant::now() + Duration::from_secs(5);
        while service.stats().outstanding != 0 {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
    }
    fn continue_test<'a, T: Send + 'static>(
        service: &'a Preparation,
        prepared: &PreparedScene,
        operation: impl FnOnce(&PreparedScene, &PlanHandoff) -> Result<T, Error> + Send + 'static,
    ) -> Continuation<'a, T> {
        let deadline = Instant::now() + Duration::from_secs(5);
        // Tests can keep the operation out of the try-lock call until admission
        // succeeds, without putting a retry requirement on the worker.
        let operation = Arc::new(Mutex::new(Some(operation)));
        loop {
            let call = operation.clone();
            match service.continue_plan(prepared, move |scene, plan| {
                call.lock().unwrap().take().unwrap()(scene, plan)
            }) {
                Ok(ticket) => return ticket,
                Err(Error::Busy) if Instant::now() < deadline => thread::yield_now(),
                Err(e) => panic!("{e}"),
            }
        }
    }
    fn ready<'a, T: Send + 'static>(task: &Continuation<'a, T>) -> Result<ReadyPlan<'a, T>, Error> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(result) = task.poll() {
                return result;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
    }
    #[test]
    fn same_permit_carries_two_stages_and_returns_plan_after_stop() {
        let budget = Budget::default();
        let service = Preparation::new(
            Config {
                queue_capacity: 1,
                unused_cache_bytes: 0,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let prepared = done(submit(&service, &generation)).unwrap();
        let task = continue_test(&service, &prepared, |prepared, plan| {
            plan.check_current()?;
            Ok(prepared.shaders().len())
        });
        drop(prepared);
        let stage = ready(&task).unwrap();
        drop(task);
        assert!(*stage.data() > 0);
        assert_eq!(service.stats().outstanding, 1);
        let task = stage.continue_with(|count, _| {
            assert!(thread::current().name().unwrap().starts_with("scene-cpu-"));
            Ok(count + 1)
        });
        let stage = ready(&task).unwrap();
        assert!(*stage.data() > 1);
        assert_eq!(service.stats().outstanding, 1);
        service.stop();
        assert!(matches!(stage.check_current(), Err(Error::Stopped)));
        let receipt = stage.discard();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !receipt.is_done() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert_eq!(service.stats().outstanding, 0);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn unread_success_becomes_stale_only_after_cpu_destruction() {
        struct BlockDrop(mpsc::Sender<String>, mpsc::Receiver<()>);
        impl Drop for BlockDrop {
            fn drop(&mut self) {
                self.0
                    .send(thread::current().name().unwrap_or("").to_owned())
                    .unwrap();
                self.1.recv().unwrap();
            }
        }
        let service = Preparation::new(Config::default(), Budget::default()).unwrap();
        let generation = Generation::new(1);
        let prepared = done(submit(&service, &generation)).unwrap();
        let (entered, wait_entered) = mpsc::channel();
        let (release, wait_release) = mpsc::channel();
        let task = continue_test(&service, &prepared, move |_, _| {
            Ok(BlockDrop(entered, wait_release))
        });
        drop(prepared);
        let deadline = Instant::now() + Duration::from_secs(5);
        while task.slot.mailbox.lock().unwrap().result.is_none() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        generation.advance(2).unwrap();
        assert!(task.poll().is_none());
        let thread = wait_entered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(thread.starts_with("scene-cpu-"));
        assert!(task.poll().is_none());
        assert_eq!(service.stats().outstanding, 1);
        release.send(()).unwrap();
        assert!(matches!(ready(&task), Err(Error::StaleGeneration)));
    }
    #[test]
    fn native_program_set_failure_releases_plan_and_capacity_before_receipt() {
        let budget = Budget::default();
        let service = Preparation::new(
            Config {
                queue_capacity: 1,
                unused_cache_bytes: 0,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let prepared = done(submit(&service, &generation)).unwrap();
        let task = continue_test(&service, &prepared, |prepared, _| {
            assert!(!prepared.shaders().is_empty());
            Ok(())
        });
        drop(prepared);
        let stage = ready(&task).unwrap();
        let validation = stage.continue_with(|_, plan| plan.validate_programs(1, &[]));
        assert!(matches!(
            ready(&validation),
            Err(Error::Native(message)) if message.contains("incomplete program set")
        ));
        assert_eq!(service.stats().outstanding, 0);
        assert_eq!(budget.used(), 0);
    }
    fn wait_cleanup(receipt: &CleanupReceipt) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !receipt.is_done() {
            assert!(Instant::now() < deadline, "CPU cleanup did not complete");
            thread::yield_now();
        }
    }
    #[test]
    fn ticket_discard_receipt_waits_for_native_cleanup_and_capacity() {
        let budget = Budget::default();
        let service = Preparation::new(
            Config {
                unused_cache_bytes: 0,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let ticket = submit(&service, &generation);
        let deadline = Instant::now() + Duration::from_secs(5);
        while ticket.slot.result.lock().unwrap().is_none() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        let (entered, release) = hold(&service.core.before_reclaim);
        let receipt = ticket.discard();
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!receipt.is_done());
        assert_eq!(service.stats().outstanding, 1);
        assert!(budget.used() > 0);
        release.send(()).unwrap();
        wait_cleanup(&receipt);
        assert_eq!(service.stats().outstanding, 0);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn prepared_discard_after_busy_completes_independently_of_cache_hit_peer() {
        let budget = Budget::default();
        let unrelated = budget.reserve(123).unwrap();
        let service = Preparation::new(Config::default(), budget.clone()).unwrap();
        let generation = Generation::new(1);
        let a = done(submit(&service, &generation)).unwrap();
        let conversions = service.stats().conversions;
        let b = done(submit(&service, &generation)).unwrap();
        assert_eq!(service.stats().conversions, conversions);
        assert!(service.stats().cpu_hits > 0);
        let state = service.core.state.lock().unwrap();
        assert!(matches!(
            service.continue_plan(&a, |_, _| Ok(())),
            Err(Error::Busy)
        ));
        drop(state);
        let (entered, release) = hold(&service.core.before_reclaim);
        let receipt = a.discard();
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!receipt.is_done());
        release.send(()).unwrap();
        wait_cleanup(&receipt);
        assert_eq!(service.stats().outstanding, 1);
        assert!(!b.shaders().is_empty());
        assert!(budget.used() > 123);
        let receipt = b.discard();
        wait_cleanup(&receipt);
        assert_eq!(service.stats().outstanding, 0);
        assert_eq!(budget.used(), 123);
        assert!(service.stats().unused_cache_bytes > 0);
        drop(unrelated);
    }
    #[test]
    fn ticket_discard_during_conversion_waits_and_queue_full_does_not_affect_receipt() {
        let budget = Budget::default();
        let service = Preparation::new(
            Config {
                queue_capacity: 1,
                unused_cache_bytes: 0,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let (entered, release) = hold(&service.core.after_convert);
        let ticket = submit(&service, &generation);
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        ticket.cancel();
        let receipt = ticket.discard();
        assert!(!receipt.is_done());
        let path = fixture();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match service.submit(Request {
                project: &path,
                assets: &path,
                properties: &[],
                generation: &generation,
            }) {
                Err(Error::Busy) => assert!(Instant::now() < deadline),
                Err(Error::QueueFull) => break,
                _ => panic!("occupied request must retain capacity"),
            }
        }
        release.send(()).unwrap();
        wait_cleanup(&receipt);
        assert_eq!(service.stats().outstanding, 0);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn ticket_error_receipt_and_worker_shutdown_preserve_received_owner() {
        let budget = Budget::default();
        let service = Preparation::new(
            Config {
                unused_cache_bytes: 0,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let generation = Generation::new(1);
        service
            .core
            .actions
            .lock()
            .unwrap()
            .push_back(TestAction::Panic);
        let ticket = submit(&service, &generation);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match ticket.poll() {
                Some(Err(Error::WorkerPanic)) => break,
                None => assert!(Instant::now() < deadline),
                _ => panic!("expected worker failure"),
            }
        }
        let receipt = ticket.discard();
        wait_cleanup(&receipt);
        assert_eq!(service.stats().outstanding, 0);
        let ticket = submit(&service, &generation);
        let prepared = loop {
            if let Some(result) = ticket.poll() {
                break result.unwrap();
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        };
        let receipt = ticket.discard();
        assert!(!receipt.is_done());
        drop(service);
        assert!(!receipt.is_done());
        assert!(budget.used() > 0);
        let prepared_receipt = prepared.discard();
        assert!(prepared_receipt.is_done());
        assert!(receipt.is_done());
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn prepared_receipt_waits_for_continuation_payload_and_permit() {
        let service = Preparation::new(Config::default(), Budget::default()).unwrap();
        let generation = Generation::new(1);
        let prepared = done(submit(&service, &generation)).unwrap();
        let (entered, wait_entered) = mpsc::channel();
        let (release, wait_release) = mpsc::channel();
        let task = continue_test(&service, &prepared, move |_, _| {
            entered.send(()).unwrap();
            wait_release.recv().unwrap();
            Ok(())
        });
        wait_entered.recv_timeout(Duration::from_secs(5)).unwrap();
        let receipt = prepared.discard();
        task.cancel();
        assert!(!receipt.is_done());
        release.send(()).unwrap();
        assert!(matches!(ready(&task), Err(Error::Cancelled)));
        drop(task);
        wait_cleanup(&receipt);
        assert_eq!(service.stats().outstanding, 0);
    }
    #[test]
    fn prepared_discard_after_stop_keeps_last_artifact_destruction_on_worker() {
        let budget = Budget::default();
        let service = Preparation::new(
            Config {
                unused_cache_bytes: 0,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let prepared = done(submit(&service, &generation)).unwrap();
        service.stop();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !service.core.state.lock().unwrap().retained.is_empty() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        let (entered, release) = hold(&service.core.before_reclaim);
        let receipt = prepared.discard();
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!receipt.is_done());
        assert!(budget.used() > 0);
        release.send(()).unwrap();
        wait_cleanup(&receipt);
        assert_eq!(budget.used(), 0);
        assert_eq!(service.stats().outstanding, 0);
    }
    #[test]
    fn queued_discard_receipt_waits_until_worker_releases_input() {
        let service = Preparation::new(
            Config {
                workers: 1,
                ..Config::default()
            },
            Budget::default(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let (entered, release) = hold(&service.core.actions);
        let running = submit(&service, &generation);
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        let queued = submit(&service, &generation).discard();
        assert!(!queued.is_done());
        assert_eq!(service.stats().outstanding, 2);
        release.send(()).unwrap();
        wait_cleanup(&queued);
        assert_eq!(service.stats().outstanding, 1);
        wait_cleanup(&running.discard());
        assert_eq!(service.stats().outstanding, 0);
    }
    #[test]
    fn repeated_receive_returns_error_instead_of_waiting() {
        let service = Preparation::new(Config::default(), Budget::default()).unwrap();
        let generation = Generation::new(1);
        let ticket = submit(&service, &generation);
        let deadline = Instant::now() + Duration::from_secs(5);
        let prepared = loop {
            if let Some(result) = ticket.poll() {
                break result.unwrap();
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        };
        assert!(matches!(ticket.wait(), Err(Error::AlreadyReceived)));
        drop(prepared);
    }
    #[test]
    fn handoff_rechecks_generation_and_keeps_capacity_until_plan_destroy() {
        let service = Preparation::new(
            Config {
                queue_capacity: 1,
                ..Config::default()
            },
            Budget::default(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let prepared = done(submit(&service, &generation)).unwrap();
        generation.advance(2).unwrap();
        assert!(matches!(
            service.take_plan(&prepared),
            Err(Error::StaleGeneration)
        ));
        drop(prepared);
        let deadline = Instant::now() + Duration::from_secs(5);
        while service.stats().outstanding != 0 {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        let prepared = done(submit(&service, &generation)).unwrap();
        let plan = loop {
            match service.take_plan(&prepared) {
                Ok(p) => break p,
                Err(Error::Busy) => thread::yield_now(),
                Err(e) => panic!("{e}"),
            }
        };
        assert!(plan.prepare_programs(1, &[]).is_err());
        drop(prepared);
        assert_eq!(service.stats().outstanding, 1);
        drop(plan);
        let deadline = Instant::now() + Duration::from_secs(5);
        while service.stats().outstanding != 0 {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
    }
    #[test]
    fn empty_properties_charge_the_owned_vector_before_admission() {
        let budget = Budget::new(100).unwrap();
        let service = Preparation::new(Config::default(), budget.clone()).unwrap();
        let generation = Generation::new(1);
        let properties = [("", ""); 4096];
        let error = loop {
            match service.submit(Request {
                project: "x",
                assets: "x",
                properties: &properties,
                generation: &generation,
            }) {
                Err(Error::Busy) => thread::yield_now(),
                result => break result,
            }
        };
        assert!(matches!(
            error,
            Err(Error::Budget(crate::BudgetError::Capacity))
        ));
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn stopping_reclaims_ready_mailbox_before_acknowledgement() {
        let budget = Budget::default();
        let service = Preparation::new(
            Config {
                unused_cache_bytes: 0,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let ticket = submit(&service, &generation);
        let deadline = Instant::now() + Duration::from_secs(5);
        while ticket.slot.result.lock().unwrap().is_none() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        service.stop();
        assert!(matches!(done(ticket), Err(Error::Stopped)));
        drop(service);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn both_waiters_cancel_after_conversion_and_all_active_bytes_are_reclaimed() {
        let budget = Budget::default();
        let service = Preparation::new(
            Config {
                unused_cache_bytes: 0,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let (entered, release) = hold(&service.core.after_convert);
        let a = submit(&service, &generation);
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        let b = submit(&service, &generation);
        a.cancel();
        b.cancel();
        assert!(a.poll().is_none());
        release.send(()).unwrap();
        assert!(matches!(done(a), Err(Error::Cancelled)));
        assert!(matches!(done(b), Err(Error::Cancelled)));
        drop(service);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn stopped_completion_waits_for_worker_native_cleanup_before_ack() {
        let budget = Budget::default();
        let service = Preparation::new(
            Config {
                unused_cache_bytes: 0,
                ..Config::default()
            },
            budget.clone(),
        )
        .unwrap();
        let generation = Generation::new(1);
        let ticket = submit(&service, &generation);
        let deadline = Instant::now() + Duration::from_secs(5);
        while ticket.slot.result.lock().unwrap().is_none() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        let (entered, release) = hold(&service.core.before_reclaim);
        service.stop();
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(ticket.poll().is_none());
        assert!(budget.used() > 0);
        assert_eq!(service.stats().outstanding, 1);
        release.send(()).unwrap();
        assert!(matches!(done(ticket), Err(Error::Stopped)));
        assert_eq!(budget.used(), 0);
    }
}
