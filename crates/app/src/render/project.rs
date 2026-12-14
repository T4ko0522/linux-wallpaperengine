//! Classifies directory projects before the render thread chooses a backend.
use super::{
    rust_scene::PreparedRustScene,
    scene_evaluation::{PreparedEvaluation, PreparedSceneInput, SceneLoadInput},
};
use std::{
    io,
    os::unix::ffi::OsStrExt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};
use wallpaperengine_media::VideoAsset;
use wallpaperengine_protocol::{Property, PropertyValue, RawProperty, WorkshopId};
use wallpaperengine_scene::{
    Budget, Reservation,
    input::{
        AssetName, DirectoryAssets, ErrorKind, InputLimits, ParseError, ProjectKind,
        ProjectMetadata, PropertyDefinition, PropertyKind, ReadBudget,
    },
};

pub(super) struct PropertyOverrides {
    pub raw: Vec<RawProperty>,
    pub typed: Vec<Property>,
}

impl From<Vec<RawProperty>> for PropertyOverrides {
    fn from(raw: Vec<RawProperty>) -> Self {
        Self {
            raw,
            typed: Vec::new(),
        }
    }
}

pub(super) fn typed_overrides(
    properties: Vec<Property>,
    definitions: &[PropertyDefinition],
) -> io::Result<Vec<RawProperty>> {
    let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
    properties
        .into_iter()
        .map(|Property { name, value }| {
            let definition = definitions
                .iter()
                .find(|definition| definition.name == name.as_str())
                .ok_or_else(|| invalid("unknown typed property"))?;
            let value = match (&definition.kind, value) {
                (PropertyKind::Boolean(_), PropertyValue::Bool { value }) => value.to_string(),
                (PropertyKind::Slider { .. }, PropertyValue::Number { value })
                    if (i32::MIN as f64..=i32::MAX as f64)
                        .contains(&f64::from(value.get() as f32)) =>
                {
                    (value.get() as f32).to_string()
                }
                (PropertyKind::Color(_), PropertyValue::Color { rgba })
                    if rgba.iter().all(|value| (0.0..=1.0).contains(&value.get())) =>
                {
                    rgba.map(|value| format!("{:.9e}", value.get() as f32))
                        .join(" ")
                }
                (PropertyKind::Combo { options, .. }, PropertyValue::Text { value })
                    if options.iter().any(|option| option.key == value) =>
                {
                    value
                }
                (
                    PropertyKind::TextInput(_)
                    | PropertyKind::File(_)
                    | PropertyKind::Directory(_)
                    | PropertyKind::UserShortcut(_)
                    | PropertyKind::SceneTexture(_),
                    PropertyValue::Text { value },
                ) => value,
                _ => {
                    return Err(invalid(
                        "typed property value does not match its definition",
                    ));
                }
            };
            if value.len() > wallpaperengine_protocol::MAX_BODY_BYTES || value.contains('\0') {
                return Err(invalid("invalid typed property value"));
            }
            Ok(RawProperty { name, value })
        })
        .collect()
}

const MAX_JOBS: usize = 2;
const MAX_PATH_BYTES: usize = 4095;
const MAX_ENTRY_BYTES: usize = 4096;
const MAX_DOCUMENT_BYTES: u64 = 1024 * 1024;
const MAX_PARSED_BYTES: u64 = 4 * MAX_DOCUMENT_BYTES;
const LIMITS: InputLimits = InputLimits {
    max_entries: 16_384,
    max_string_bytes: 262_144,
    max_table_bytes: MAX_DOCUMENT_BYTES,
    max_index_bytes: MAX_PARSED_BYTES,
    max_asset_bytes: MAX_DOCUMENT_BYTES,
};
// Charge the full parser envelope and both bounded file reads before allocation.
// This tracks payload, as in RawProject's limits, rather than allocator RSS.
const PARSE_RESERVATION: usize = (MAX_PARSED_BYTES + 2 * MAX_DOCUMENT_BYTES) as usize;

#[derive(Debug)]
pub struct LoadedProject {
    pub root: PathBuf,
    pub kind: LoadedKind,
    pub scene_properties: Vec<PropertyDefinition>,
}

#[derive(Debug)]
pub enum LoadedKind {
    RustScene(Box<PreparedRustScene>),
    Scene {
        evaluation: Box<PreparedEvaluation>,
        properties: Vec<RawProperty>,
        supports_audio_processing: bool,
    },
    Video(VideoAsset),
    Web {
        /// URL path relative to the host's wallpaper root, with reserved bytes escaped.
        entry: String,
        host: PathBuf,
        properties: super::web_session::WebProperties,
        supports_audio_processing: bool,
    },
}

#[derive(Debug)]
struct ClassifiedProject {
    root: PathBuf,
    kind: ClassifiedKind,
}

#[derive(Debug)]
enum ClassifiedKind {
    Scene {
        name: AssetName,
        properties: Vec<RawProperty>,
        metadata: ProjectMetadata,
        reservation: Reservation,
    },
    Video(AssetName),
    Web {
        entry: String,
        host: PathBuf,
        properties: super::web_session::WebProperties,
        supports_audio_processing: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectCleanup {
    Pending,
    Complete,
    Unverified,
}

struct Job {
    cancel: Arc<AtomicBool>,
    worker: Mutex<Worker>,
    returned: Arc<AtomicBool>,
}

enum Worker {
    Running(JoinHandle<()>),
    Exited(ProjectCleanup),
}

impl Job {
    fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    fn cleanup(&self) -> ProjectCleanup {
        let Ok(worker) = self.worker.try_lock() else {
            // Only owner teardown may hold this lock while joining.
            return ProjectCleanup::Pending;
        };
        match &*worker {
            Worker::Running(thread) if thread.is_finished() => self.outcome(),
            Worker::Running(_) => ProjectCleanup::Pending,
            Worker::Exited(cleanup) => *cleanup,
        }
    }

    fn outcome(&self) -> ProjectCleanup {
        if self.returned.load(Ordering::Acquire) {
            ProjectCleanup::Complete
        } else {
            ProjectCleanup::Unverified
        }
    }

    fn join(&self) -> ProjectCleanup {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        let thread =
            match std::mem::replace(&mut *worker, Worker::Exited(ProjectCleanup::Unverified)) {
                Worker::Running(thread) => thread,
                Worker::Exited(cleanup) => {
                    *worker = Worker::Exited(cleanup);
                    return cleanup;
                }
            };
        let result = thread.join();
        let cleanup = if result.is_ok() {
            self.outcome()
        } else {
            ProjectCleanup::Unverified
        };
        *worker = Worker::Exited(cleanup);
        drop(worker);
        if let Err(payload) = result {
            dispose_panic(payload);
        }
        cleanup
    }
}

/// Observes this request's worker exit after cancellation.
#[derive(Clone)]
pub struct ProjectReceipt(Arc<Job>);

impl ProjectReceipt {
    pub fn poll(&self) -> ProjectCleanup {
        self.0.cleanup()
    }
}

pub struct ProjectTicket {
    job: Arc<Job>,
    result: mpsc::Receiver<io::Result<LoadedProject>>,
    delivered: bool,
    identity: Arc<OnceLock<WorkshopId>>,
}

impl ProjectTicket {
    pub fn workshop_id(&self) -> Option<WorkshopId> {
        self.identity.get().cloned()
    }
    /// Returns the completed result once, after the worker has exited.
    pub fn poll(&mut self) -> Option<io::Result<LoadedProject>> {
        if self.delivered {
            return None;
        }
        let result = match self.job.cleanup() {
            ProjectCleanup::Pending => return None,
            ProjectCleanup::Complete => self
                .result
                .try_recv()
                .unwrap_or_else(|_| Err(io::Error::other("project worker result missing"))),
            ProjectCleanup::Unverified => {
                Err(io::Error::other("project worker exited unexpectedly"))
            }
        };
        self.delivered = true;
        Some(result)
    }

    pub fn cancel(self) -> ProjectReceipt {
        self.job.cancel();
        ProjectReceipt(self.job.clone())
    }
}

impl Drop for ProjectTicket {
    fn drop(&mut self) {
        self.job.cancel();
    }
}

/// Holds at most two preparation workers. Drop only after the render loop
/// stops, because owner teardown cancels and joins outstanding work.
pub struct ProjectPreparer {
    budget: Budget,
    jobs: Vec<Arc<Job>>,
    stopped: bool,
    verified: bool,
}

impl ProjectPreparer {
    pub fn new(budget: Budget) -> Self {
        Self {
            budget,
            jobs: Vec::with_capacity(MAX_JOBS),
            stopped: false,
            verified: true,
        }
    }

    pub fn submit(
        &mut self,
        root: PathBuf,
        common: PathBuf,
        generation: u64,
        properties: impl Into<PropertyOverrides>,
        allow_direct_rendering: bool,
        defer_video: bool,
    ) -> io::Result<ProjectTicket> {
        validate_root(&root)?;
        let properties = properties.into();
        self.submit_job(move |budget, cancel, identity| {
            classify_with_host_observed(
                root,
                properties,
                budget,
                cancel,
                option_env!("LWE_WEB_HOST"),
                &mut |id| {
                    let _ = identity.set(id);
                },
            )?
            .prepare(
                &common,
                generation,
                budget,
                cancel,
                allow_direct_rendering,
                defer_video,
            )
        })
    }

    fn submit_job(
        &mut self,
        classify: impl FnOnce(&Budget, &AtomicBool, &OnceLock<WorkshopId>) -> io::Result<LoadedProject>
        + Send
        + 'static,
    ) -> io::Result<ProjectTicket> {
        if self.stopped {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "project preparer stopped",
            ));
        }
        self.jobs.retain(|job| match job.cleanup() {
            ProjectCleanup::Pending => true,
            ProjectCleanup::Complete => false,
            ProjectCleanup::Unverified => {
                self.verified = false;
                false
            }
        });
        if self.jobs.len() >= MAX_JOBS {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "project worker capacity exhausted",
            ));
        }
        let budget = self.budget.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let returned = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker_returned = returned.clone();
        let identity = Arc::new(OnceLock::new());
        let worker_identity = identity.clone();
        let (send, result) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("project-prepare".into())
            .spawn(move || {
                match catch_unwind(AssertUnwindSafe(|| {
                    classify(&budget, &worker_cancel, &worker_identity)
                })) {
                    Ok(outcome) => {
                        let _ = send.try_send(outcome);
                        worker_returned.store(true, Ordering::Release);
                    }
                    Err(payload) => dispose_panic(payload),
                }
            })?;
        let job = Arc::new(Job {
            cancel,
            worker: Mutex::new(Worker::Running(worker)),
            returned,
        });
        self.jobs.push(job.clone());
        Ok(ProjectTicket {
            job,
            result,
            delivered: false,
            identity,
        })
    }
    /// Cancels and joins outstanding workers. Call only during owner teardown.
    /// Returns false if any worker exited without a verified cleanup result.
    pub fn shutdown(&mut self) -> bool {
        self.stopped = true;
        for job in &self.jobs {
            job.cancel();
        }
        for job in self.jobs.drain(..) {
            self.verified &= job.join() == ProjectCleanup::Complete;
        }
        self.verified
    }
}

impl ClassifiedProject {
    fn prepare(
        self,
        common: &Path,
        generation: u64,
        budget: &Budget,
        cancel: &AtomicBool,
        allow_direct_rendering: bool,
        defer_video: bool,
    ) -> io::Result<LoadedProject> {
        let mut scene_properties = Vec::new();
        let kind = match self.kind {
            ClassifiedKind::Scene {
                name,
                properties,
                metadata,
                reservation,
            } => {
                let name_display = String::from_utf8_lossy(name.as_bytes());
                let evaluation = PreparedEvaluation::load(
                    SceneLoadInput {
                        root: &self.root,
                        common,
                        name: name.clone(),
                        project: &metadata,
                        properties: &properties,
                        allow_direct_rendering,
                        defer_video,
                    },
                    generation,
                    budget,
                    cancel,
                )
                .map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!("Scene asset {name_display:?}: {error}"),
                    )
                })?;
                let supports_audio_processing = metadata.supports_audio_processing;
                scene_properties = metadata.properties;
                drop(reservation);
                match evaluation {
                    PreparedSceneInput::Rust(image) => LoadedKind::RustScene(image),
                    PreparedSceneInput::Evaluation(evaluation) => LoadedKind::Scene {
                        evaluation,
                        properties,
                        supports_audio_processing,
                    },
                }
            }
            ClassifiedKind::Web {
                entry,
                host,
                properties,
                supports_audio_processing,
            } => LoadedKind::Web {
                entry,
                host,
                properties,
                supports_audio_processing,
            },
            ClassifiedKind::Video(name) => {
                let reads = ReadBudget::new(u64::MAX, cancel);
                let assets = DirectoryAssets::open(&self.root, LIMITS).map_err(project_error)?;
                let asset = assets
                    .open_asset(&name, &reads)
                    .map_err(project_error)
                    .and_then(VideoAsset::from_file)
                    .map_err(|error| {
                        let name = String::from_utf8_lossy(name.as_bytes());
                        io::Error::new(error.kind(), format!("Video asset {name:?}: {error}"))
                    })?;
                reads.checkpoint(0).map_err(project_error)?;
                LoadedKind::Video(asset)
            }
        };
        Ok(LoadedProject {
            root: self.root,
            kind,
            scene_properties,
        })
    }
}

impl Drop for ProjectPreparer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn validate_root(root: &Path) -> io::Result<()> {
    let bytes = root.as_os_str().as_bytes();
    if !root.is_absolute() || bytes.len() > MAX_PATH_BYTES || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "project root must be an absolute directory path of at most 4095 bytes",
        ));
    }
    Ok(())
}

#[cfg(test)]
fn classify(
    root: PathBuf,
    properties: impl Into<PropertyOverrides>,
    budget: &Budget,
    cancel: &AtomicBool,
) -> io::Result<ClassifiedProject> {
    classify_with_host(
        root,
        properties,
        budget,
        cancel,
        option_env!("LWE_WEB_HOST"),
    )
}

#[cfg(test)]
fn classify_with_host(
    root: PathBuf,
    properties: impl Into<PropertyOverrides>,
    budget: &Budget,
    cancel: &AtomicBool,
    host: Option<&str>,
) -> io::Result<ClassifiedProject> {
    classify_with_host_observed(root, properties, budget, cancel, host, &mut |_| {})
}

fn classify_with_host_observed(
    root: PathBuf,
    properties: impl Into<PropertyOverrides>,
    budget: &Budget,
    cancel: &AtomicBool,
    host: Option<&str>,
    observe: &mut dyn FnMut(WorkshopId),
) -> io::Result<ClassifiedProject> {
    let discovery = match crate::discovery::SteamDiscovery::from_environment() {
        Ok(discovery) => Some(discovery),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    classify_with_discovery_observed(
        root,
        properties,
        budget,
        cancel,
        host,
        discovery.as_ref(),
        observe,
    )
}

#[cfg(test)]
fn classify_with_discovery(
    root: PathBuf,
    properties: impl Into<PropertyOverrides>,
    budget: &Budget,
    cancel: &AtomicBool,
    host: Option<&str>,
    discovery: Option<&crate::discovery::SteamDiscovery>,
) -> io::Result<ClassifiedProject> {
    classify_with_discovery_observed(
        root,
        properties,
        budget,
        cancel,
        host,
        discovery,
        &mut |_| {},
    )
}

fn classify_with_discovery_observed(
    root: PathBuf,
    properties: impl Into<PropertyOverrides>,
    budget: &Budget,
    cancel: &AtomicBool,
    host: Option<&str>,
    discovery: Option<&crate::discovery::SteamDiscovery>,
    observe: &mut dyn FnMut(WorkshopId),
) -> io::Result<ClassifiedProject> {
    let resolved =
        crate::project_source::resolve_observed(&root, discovery, budget, cancel, observe)?;
    let root = resolved.root;
    let project = resolved.metadata;
    let property_roots = resolved.property_roots;
    let mut reads = ReadBudget::new(3 * MAX_DOCUMENT_BYTES, cancel);
    let reservation = budget
        .reserve(PARSE_RESERVATION)
        .map_err(io::Error::other)?;
    validate_root(&root)?;
    if root.to_str().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "resolved project root must be UTF-8",
        ));
    }
    let assets = DirectoryAssets::open(&root, LIMITS).map_err(project_error)?;
    let PropertyOverrides {
        raw: mut properties,
        typed,
    } = properties.into();
    if project.kind == ProjectKind::Video && (!properties.is_empty() || !typed.is_empty()) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "property overrides are unsupported for Video playback",
        ));
    }
    properties.extend(typed_overrides(typed, &project.properties)?);
    let kind = match project.kind {
        ProjectKind::Scene => {
            let known: std::collections::BTreeSet<_> = project
                .properties
                .iter()
                .map(|property| property.name.as_str())
                .collect();
            properties.retain(|property| known.contains(property.name.as_str()));
            let name = checked_asset_name(project.file.clone())?;
            ClassifiedKind::Scene {
                name,
                properties,
                metadata: project,
                reservation,
            }
        }
        ProjectKind::Web => {
            let host = trusted_host(host)?;
            let asset_name = checked_asset_name(project.file)?;
            let entry = encode_entry(asset_name.as_bytes())?;
            // DirectoryAssets resolves below its pinned root and checks for a
            // regular file before opening it for I/O.
            drop(
                assets
                    .read(&asset_name, &mut reads)
                    .map_err(project_error)?,
            );
            let properties = super::web_session::WebProperties::new(
                project.properties,
                &properties,
                property_roots,
            )?;
            ClassifiedKind::Web {
                entry,
                host,
                properties,
                supports_audio_processing: project.supports_audio_processing,
            }
        }
        ProjectKind::Video => ClassifiedKind::Video(checked_asset_name(project.file)?),
    };
    reads.checkpoint(0).map_err(project_error)?;
    Ok(ClassifiedProject { root, kind })
}

fn checked_asset_name(file: String) -> io::Result<AssetName> {
    if file.len() > MAX_PATH_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "project file path is too long",
        ));
    }
    AssetName::new(file.into_bytes()).map_err(project_error)
}

fn trusted_host(host: Option<&str>) -> io::Result<PathBuf> {
    let host = host.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "Web playback requires a build with LWE_WEB_HOST",
        )
    })?;
    let path = Path::new(host);
    if !path.is_absolute() || host.as_bytes().contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "build-time LWE_WEB_HOST must be an absolute path",
        ));
    }
    Ok(path.to_owned())
}

fn encode_entry(path: &[u8]) -> io::Result<String> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let plain =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~');
    let len = path
        .iter()
        .map(|&byte| if plain(byte) { 1 } else { 3 })
        .sum();
    if len > MAX_ENTRY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "encoded Web entry exceeds 4096 bytes",
        ));
    }
    let mut entry = String::with_capacity(len);
    for &byte in path {
        if plain(byte) {
            entry.push(char::from(byte));
        } else {
            entry.push('%');
            entry.push(char::from(HEX[(byte >> 4) as usize]));
            entry.push(char::from(HEX[(byte & 15) as usize]));
        }
    }
    Ok(entry)
}

fn dispose_panic(payload: Box<dyn std::any::Any + Send>) {
    // A panic payload can run destructors. Keep those outside the receipt
    // lock, and contain a destructor panic so other workers can still join.
    if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
        std::mem::forget(secondary);
    }
}

pub(super) fn project_error(error: ParseError) -> io::Error {
    let kind = match error.kind {
        ErrorKind::Cancelled => io::ErrorKind::Interrupted,
        ErrorKind::Io(kind) => kind,
        ErrorKind::NotFound => io::ErrorKind::NotFound,
        _ => io::ErrorKind::InvalidData,
    };
    io::Error::new(kind, error)
}

#[cfg(test)]
mod tests;
