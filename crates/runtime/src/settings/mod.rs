//! Shared durable intent only; renderer state and operation results live elsewhere.
mod config;
mod migration;
mod properties;
pub use config::Config;
pub use properties::{installed_workshop_id, same_project};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};
use wallpaperengine_protocol::{
    ConfigGeneration, OutputId, RequestGeneration, SelectionTarget, Wallpaper,
};

#[derive(Debug)]
pub enum StoreError {
    Io(std::io::Error),
    Invalid(String),
    Stale,
    CapacityExceeded,
    UnsupportedTargets,
    /// Rename completed but directory fsync failed. Durability is unknown.
    /// A subsequent read can already include a newer writer's changes.
    DurabilityUnknown(std::io::Error),
}
impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for StoreError {}

#[derive(Debug)]
pub struct PersistFailure {
    pub error: StoreError,
    /// Snapshot established by rename even though directory sync failed. A
    /// sync-only retry can include newer changes to unrelated targets.
    pub committed: Option<Box<Snapshot>>,
}
impl From<StoreError> for PersistFailure {
    fn from(error: StoreError) -> Self {
        Self {
            error,
            committed: None,
        }
    }
}

/// Implementation limits, independent of renderer budgets and offline assignment
/// retention. At capacity new output IDs are rejected; existing IDs remain usable.
/// No live/retry generation is evicted merely to admit a new request.
pub const MAX_REQUEST_OUTPUTS: usize = 4096;
/// Bounds the combined disk envelope on both read and serialization. This does
/// not change the protocol's separate 1 MiB message ceiling.
pub const MAX_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;

type Result<T> = std::result::Result<T, StoreError>;
macro_rules! settings {
    ($($(#[$attribute:meta])* $name:ident: $ty:ty = $default:expr),* $(,)?) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct GeneralSettings { $($(#[$attribute])* pub $name: $ty),* }
        impl Default for GeneralSettings { fn default() -> Self { Self { $($name: $default),* } } }
        #[derive(Debug, Clone, Default)]
        pub struct GeneralPatch { $(pub $name: Option<$ty>),* }
        impl GeneralPatch { fn apply(self, to: &mut GeneralSettings) { $(if let Some(v) = self.$name { to.$name = v; })* } }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanScale {
    #[default]
    Highest,
    Lowest,
}

pub const DEFAULT_FADE_MS: u64 = 300;

settings! {
    autostart: bool = false,
    fade_ms: u64 = DEFAULT_FADE_MS,
    cpu_active_bytes: u64 = 2 * 1024 * 1024 * 1024,
    cpu_cache_bytes: u64 = 256 * 1024 * 1024,
    /// A value of zero disables the active GPU memory cap.
    gpu_active_bytes: u64 = 0,
    gpu_cache_bytes: u64 = 256 * 1024 * 1024,
    gpu_cache_programs: u64 = 256,
    disk_cache_bytes: u64 = 1024 * 1024 * 1024,
    image_buffers_per_path: u64 = 3,
    image_buffer_bytes: u64 = 256 * 1024 * 1024,
    operation_queue: u64 = 64,
    cpu_queue: u64 = 64,
    cpu_queue_bytes: u64 = 128 * 1024 * 1024,
    control_message_bytes: u64 = 1024 * 1024,
    result_history: u64 = 4096,
    client_lease_ms: u64 = 600_000,
    cef_shutdown_ms: u64 = 5000,
    #[serde(default)]
    span_scale: SpanScale = SpanScale::Highest,
}
impl GeneralSettings {
    fn validate(&self) -> Result<()> {
        if [
            self.cpu_active_bytes,
            self.image_buffers_per_path,
            self.image_buffer_bytes,
            self.operation_queue,
            self.cpu_queue,
            self.cpu_queue_bytes,
            self.control_message_bytes,
            self.result_history,
            self.client_lease_ms,
            self.cef_shutdown_ms,
        ]
        .contains(&0)
        {
            return Err(StoreError::Invalid(
                "active budgets, queues and deadlines must be positive".into(),
            ));
        }
        if self.control_message_bytes > wallpaperengine_protocol::MAX_BODY_BYTES as u64 {
            return Err(StoreError::Invalid(
                "control message exceeds protocol limit".into(),
            ));
        }
        if usize::try_from(self.gpu_active_bytes).is_err() {
            return Err(StoreError::Invalid(
                "active GPU memory limit exceeds the platform size range".into(),
            ));
        }
        if u32::try_from(self.cef_shutdown_ms).is_err() {
            return Err(StoreError::Invalid(
                "CEF shutdown deadline exceeds protocol limit".into(),
            ));
        }
        if u32::try_from(self.image_buffers_per_path).is_err() {
            return Err(StoreError::Invalid(
                "image buffer count exceeds shared image protocol limit".into(),
            ));
        }
        if self.image_buffer_bytes > self.cpu_active_bytes
            || self.cpu_queue_bytes > self.cpu_active_bytes
        {
            return Err(StoreError::Invalid(
                "CPU sub-budgets exceed active CPU budget".into(),
            ));
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub generation: ConfigGeneration,
    #[serde(default, skip_serializing)]
    pub general: GeneralSettings,
    #[serde(deserialize_with = "unique_map")]
    pub assignments: BTreeMap<OutputId, SavedAssignment>,
    #[serde(deserialize_with = "unique_map")]
    pub intents: BTreeMap<OutputId, PlaybackIntent>,
    /// Last request actually saved for each output. Reservation alone never changes it.
    #[serde(deserialize_with = "unique_map")]
    pub saved_requests: BTreeMap<OutputId, RequestGeneration>,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            generation: ConfigGeneration(0),
            general: GeneralSettings::default(),
            assignments: BTreeMap::new(),
            intents: BTreeMap::new(),
            saved_requests: BTreeMap::new(),
        }
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FormatVersion {
    V2,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: FormatVersion,
    saved: Snapshot,
    next_request: RequestGeneration,
    #[serde(deserialize_with = "unique_map")]
    requests: BTreeMap<OutputId, RequestGeneration>,
}
impl Default for Document {
    fn default() -> Self {
        Self {
            version: FormatVersion::V2,
            saved: Snapshot::default(),
            next_request: RequestGeneration(0),
            requests: BTreeMap::new(),
        }
    }
}

/// All cooperating processes must use the same private directory. The lock inode
/// is permanent: never unlink it, including on shutdown. flock releases on crash.
#[derive(Clone)]
pub struct SettingsStore {
    directory: PathBuf,
    config_path: PathBuf,
    last_valid: Arc<std::sync::Mutex<Option<Config>>>,
    owner: Arc<()>,
}
impl SettingsStore {
    pub fn open(directory: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_config(&directory, directory.as_ref().join("config.json"))
    }
    pub fn open_with_config(directory: impl AsRef<Path>, path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        Self::open_at(directory, path, path.parent().unwrap_or(Path::new(".")))
    }
    pub fn open_at(
        directory: impl AsRef<Path>,
        path: impl AsRef<Path>,
        legacy: &Path,
    ) -> Result<Self> {
        let directory = directory.as_ref();
        match fs::DirBuilder::new().mode(0o700).create(directory) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let metadata = fs::symlink_metadata(directory)?;
        if !metadata.is_dir()
            || metadata.uid() != rustix::process::getuid().as_raw()
            || metadata.mode() & 0o077 != 0
        {
            return Err(StoreError::Invalid(
                "settings directory must be owned by the user and mode 0700".into(),
            ));
        }
        let parent = directory
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        File::open(parent)?.sync_all()?;
        let store = Self {
            directory: fs::canonicalize(directory)?,
            config_path: path.as_ref().to_owned(),
            last_valid: Default::default(),
            owner: Arc::new(()),
        };
        if legacy != directory {
            store.migrate(legacy)?;
        }
        store.read()?;
        Ok(store)
    }
    fn lock(&self) -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(self.directory.join("settings.lock"))?;
        let m = file.metadata()?;
        if !m.is_file()
            || m.uid() != rustix::process::getuid().as_raw()
            || m.mode() & 0o077 != 0
            || m.nlink() != 1
        {
            return Err(StoreError::Invalid("unsafe settings lock".into()));
        }
        rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive)
            .map_err(std::io::Error::from)?;
        Ok(file)
    }
    fn load(&self) -> Result<Document> {
        let mut doc = self.load_document(&self.directory.join("state.json"))?;
        let config = self.active_config()?;
        let mut spans = BTreeMap::new();
        for (id, a) in &mut doc.saved.assignments {
            let options = match a.ownership {
                Ownership::Independent => config.resolve(Some(id)),
                Ownership::Span { id: span } => spans
                    .entry(span)
                    .or_insert_with(|| config.resolve(Some(id)))
                    .clone(),
            };
            (a.wallpaper.playback, a.wallpaper.presentation) = options;
        }
        doc.saved.general = config.general;
        Ok(doc)
    }
    fn load_document(&self, path: &Path) -> Result<Document> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(path);
        let mut file = match file {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Document::default()),
            Err(e) => return Err(e.into()),
        };
        let m = file.metadata()?;
        if !m.is_file()
            || m.uid() != rustix::process::getuid().as_raw()
            || m.mode() & 0o077 != 0
            || m.nlink() != 1
        {
            return Err(StoreError::Invalid("unsafe settings file".into()));
        }
        if m.len() > MAX_DOCUMENT_BYTES as u64 {
            return Err(StoreError::CapacityExceeded);
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(MAX_DOCUMENT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(StoreError::CapacityExceeded);
        }
        let doc: Document =
            serde_json::from_slice(&bytes).map_err(|e| StoreError::Invalid(e.to_string()))?;
        doc.validate()?;
        Ok(doc)
    }
    fn save(&self, doc: &Document) -> Result<()> {
        self.commit(doc, None, None)
    }
    fn commit(
        &self,
        doc: &Document,
        edits: Option<(&Wallpaper, &properties::Edits)>,
        config: Option<&Config>,
    ) -> Result<()> {
        doc.validate()?;
        let directory = File::open(&self.directory)?;
        let mut buffer = BoundedBuffer(Vec::new());
        serde_json::to_writer(&mut buffer, doc).map_err(|e| {
            if e.is_io() {
                StoreError::CapacityExceeded
            } else {
                StoreError::Invalid(e.to_string())
            }
        })?;
        let bytes = buffer.0;
        // Under the permanent lock, a prior crash's staging file is never live.
        let staging = self.directory.join("settings.pending");
        match fs::remove_file(&staging) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&staging)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            if let Some(config) = config {
                self.write_config(config)?;
            }
            if let Some((w, edits)) = edits {
                self.save_edits(w, edits)?;
            }
            fs::rename(&staging, self.directory.join("state.json"))?;
            directory
                .sync_all()
                .map_err(StoreError::DurabilityUnknown)?;
            Ok(())
        })();
        let _ = fs::remove_file(staging);
        result
    }
    pub fn read(&self) -> Result<Snapshot> {
        let _lock = self.lock()?;
        Ok(self.load()?.saved)
    }
    pub fn update_general(&self, patch: GeneralPatch) -> Result<Snapshot> {
        let _lock = self.lock()?;
        let mut doc = self.load()?;
        let mut config = self.config()?;
        patch.apply(&mut doc.saved.general);
        doc.saved.general.validate()?;
        doc.saved.generation.0 = doc
            .saved
            .generation
            .0
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("generation exhausted".into()))?;
        config.general = doc.saved.general.clone();
        self.commit(&doc, None, Some(&config))?;
        Ok(doc.saved)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackIntent {
    Playing,
    Stopped,
}

/// Equal Span IDs share one session. Independent entries each own a session,
/// even when their wallpaper is identical. IDs are assigned by this store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Ownership {
    Independent,
    Span { id: RequestGeneration },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedAssignment {
    #[serde(serialize_with = "save_assignment_source")]
    pub wallpaper: Wallpaper,
    pub ownership: Ownership,
}
// Playback and presentation are resolved from the current config on every restore.
// Keep a copy of applied edits for atomic cross-output snapshot notifications.
fn save_assignment_source<S: serde::Serializer>(
    w: &Wallpaper,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    use serde::ser::SerializeStruct;
    let mut record = serializer.serialize_struct("Wallpaper", 5)?;
    record.serialize_field("source", &w.source)?;
    record.serialize_field("workshop_id", &w.workshop_id)?;
    record.serialize_field("properties", &w.properties)?;
    record.serialize_field("raw_properties", &w.raw_properties)?;
    record.serialize_field("assets_override", &w.assets_override)?;
    record.end()
}

#[derive(Debug, Clone)]
pub enum Change {
    /// Resolve all saved and pending outputs atomically at acceptance.
    StopAll,
    ResumeAll,
    Switch {
        target: SelectionTarget,
        wallpaper: Box<Wallpaper>,
    },
    Stop {
        outputs: Vec<OutputId>,
    },
    Resume {
        outputs: Vec<OutputId>,
    },
}
impl Change {
    fn outputs(&self) -> &[OutputId] {
        match self {
            Self::StopAll | Self::ResumeAll => &[],
            Self::Switch { target, .. } => target.outputs(),
            Self::Stop { outputs } | Self::Resume { outputs } => outputs,
        }
    }
    fn validate(&self) -> Result<()> {
        if matches!(self, Self::StopAll | Self::ResumeAll) {
            return Ok(());
        }
        let outputs = self.outputs();
        if outputs.len() > MAX_REQUEST_OUTPUTS {
            return Err(StoreError::CapacityExceeded);
        }
        if outputs.is_empty() || outputs.iter().collect::<BTreeSet<_>>().len() != outputs.len() {
            return Err(StoreError::Invalid(
                "outputs must be nonempty and unique".into(),
            ));
        }
        if let Self::Switch { wallpaper, .. } = self {
            validate_wallpaper(wallpaper)?;
        }
        Ok(())
    }
}
fn validate_wallpaper(w: &Wallpaper) -> Result<()> {
    w.validate()
        .map_err(|error| StoreError::Invalid(error.to_string()))
}

/// Process-local, opaque capability. Cannot be serialized or recovered by a new
/// store after a crash. Only durable generations survive, never executable work.
#[derive(Debug)]
pub struct AcceptedChange {
    committed: AtomicU8,
    owner: Arc<()>,
    pid: u32,
    generation: RequestGeneration,
    outputs: BTreeSet<OutputId>,
    change: Change,
}
impl AcceptedChange {
    pub fn generation(&self) -> RequestGeneration {
        self.generation
    }
    pub fn outputs(&self) -> &BTreeSet<OutputId> {
        &self.outputs
    }
}
impl Document {
    fn validate(&self) -> Result<()> {
        self.saved.general.validate()?;
        if self.requests.len() > MAX_REQUEST_OUTPUTS {
            return Err(StoreError::CapacityExceeded);
        }
        if self
            .requests
            .values()
            .any(|g| g.0 == 0 || g.0 > self.next_request.0)
        {
            return Err(StoreError::Invalid("invalid request generation".into()));
        }
        if !self
            .saved
            .intents
            .keys()
            .eq(self.saved.saved_requests.keys())
            || self.saved.saved_requests.iter().any(|(output, saved)| {
                saved.0 == 0
                    || self
                        .requests
                        .get(output)
                        .is_none_or(|latest| saved > latest)
            })
        {
            return Err(StoreError::Invalid(
                "invalid saved request generation".into(),
            ));
        }
        // Reserve worst-case counters and Stop intents before admitting a
        // document. Counter digit growth must never consume the Stop lane.
        let mut reserve = 20 - self.next_request.0.to_string().len() + 20
            - self.saved.generation.0.to_string().len();
        for (output, generation) in &self.requests {
            reserve += 20 - generation.0.to_string().len();
            if !self.saved.intents.contains_key(output) {
                reserve += serialized_size(output)? + 12; // key, colon, value, comma
            }
            reserve += match self.saved.saved_requests.get(output) {
                Some(saved) => 20 - saved.0.to_string().len(),
                None => serialized_size(output)? + 22, // key, colon, 20 digits, comma
            };
        }
        if serialized_size(self)?.saturating_add(reserve) > MAX_DOCUMENT_BYTES {
            return Err(StoreError::CapacityExceeded);
        }
        let mut spans = BTreeMap::new();
        for (output, assignment) in &self.saved.assignments {
            validate_wallpaper(&assignment.wallpaper)?;
            if !self.saved.intents.contains_key(output) {
                return Err(StoreError::Invalid(
                    "assignment has no playback intent".into(),
                ));
            }
            if let Ownership::Span { id } = assignment.ownership {
                let saved_request = self.saved.saved_requests[output];
                if id.0 == 0 || id > saved_request {
                    return Err(StoreError::Invalid("invalid span identity".into()));
                }
                let value = (
                    &assignment.wallpaper,
                    self.saved.intents[output],
                    saved_request,
                );
                if spans.insert(id, value).is_some_and(|old| old != value) {
                    return Err(StoreError::Invalid("inconsistent span ownership".into()));
                }
            }
        }
        Ok(())
    }
}
impl SettingsStore {
    /// Acceptance persists ordering only; it does not modify saved assignments.
    /// Existing span siblings join the touched set because they share a session.
    pub fn accept(&self, change: Change) -> Result<AcceptedChange> {
        self.accept_impl(change, None)
    }
    /// Accept only if all touched outputs are allowed, including saved span
    /// siblings. Check the effective set under the same lock as generation allocation.
    pub fn accept_within(
        &self,
        change: Change,
        allowed_outputs: &BTreeSet<OutputId>,
    ) -> Result<AcceptedChange> {
        self.accept_impl(change, Some(allowed_outputs))
    }
    fn accept_impl(
        &self,
        change: Change,
        allowed_outputs: Option<&BTreeSet<OutputId>>,
    ) -> Result<AcceptedChange> {
        change.validate()?;
        let _lock = self.lock()?;
        let mut doc = self.load()?;
        let mut outputs: BTreeSet<_> = change.outputs().iter().cloned().collect();
        if matches!(change, Change::StopAll | Change::ResumeAll) {
            outputs.extend(doc.requests.keys().cloned());
            outputs.extend(doc.saved.assignments.keys().cloned());
            outputs.extend(doc.saved.intents.keys().cloned());
        }
        let spans: BTreeSet<_> = outputs
            .iter()
            .filter_map(|o| match doc.saved.assignments.get(o)?.ownership {
                Ownership::Span { id } => Some(id),
                Ownership::Independent => None,
            })
            .collect();
        outputs.extend(
            doc.saved
                .assignments
                .iter()
                .filter_map(|(o, a)| match a.ownership {
                    Ownership::Span { id } if spans.contains(&id) => Some(o.clone()),
                    _ => None,
                }),
        );
        if allowed_outputs.is_some_and(|allowed| !outputs.is_subset(allowed)) {
            return Err(StoreError::UnsupportedTargets);
        }
        doc.next_request.0 = doc
            .next_request
            .0
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("request generation exhausted".into()))?;
        for output in &outputs {
            doc.requests.insert(output.clone(), doc.next_request);
        }
        self.save(&doc)?;
        Ok(AcceptedChange {
            committed: AtomicU8::new(0),
            owner: self.owner.clone(),
            pid: std::process::id(),
            generation: doc.next_request,
            outputs,
            change,
        })
    }
    fn current(&self, token: &AcceptedChange, doc: &Document) -> bool {
        Arc::ptr_eq(&self.owner, &token.owner)
            && token.pid == std::process::id()
            && token
                .outputs
                .iter()
                .all(|o| doc.requests.get(o) == Some(&token.generation))
    }
    /// Check after preparation. This is a snapshot, not a lock held over rendering;
    /// the caller must serialize local apply/stop and recheck before applying.
    pub fn is_current(&self, token: &AcceptedChange) -> Result<bool> {
        let _lock = self.lock()?;
        Ok(self.current(token, &self.load()?))
    }
    /// Read the general settings from the same snapshot as the apply check.
    pub fn general_if_current(&self, token: &AcceptedChange) -> Result<Option<GeneralSettings>> {
        let _lock = self.lock()?;
        let doc = self.load()?;
        Ok(self.current(token, &doc).then_some(doc.saved.general))
    }
    /// Called only after real application succeeds. Also used for save-only retry.
    /// This function never changes or rolls back actual playback.
    pub fn persist(&self, token: &AcceptedChange) -> Result<Snapshot> {
        self.persist_with_receipt(token)
            .map_err(|failure| failure.error)
    }
    /// Preserve the snapshot committed by rename on a directory sync failure.
    /// The receipt is obtained under the same lock as the write and identifies
    /// the committed request even when another writer saves the same content.
    pub fn persist_with_receipt(
        &self,
        token: &AcceptedChange,
    ) -> std::result::Result<Snapshot, PersistFailure> {
        let _lock = self.lock()?;
        let mut doc = self.load()?;
        if !self.current(token, &doc) {
            return Err(StoreError::Stale.into());
        }
        let committed = token.committed.load(Ordering::Relaxed);
        if committed != 0 {
            let matches_request =
                |output: &OutputId| doc.saved.saved_requests.get(output) == Some(&token.generation);
            let same_commit = match &token.change {
                Change::Switch { target, .. } => target.outputs().iter().all(matches_request),
                _ => token.outputs.iter().all(matches_request),
            };
            if !same_commit {
                return Err(
                    StoreError::Invalid("saved request receipt no longer matches".into()).into(),
                );
            }
            if committed == 1 {
                if let Err(error) = File::open(&self.directory).and_then(|f| f.sync_all()) {
                    return Err(PersistFailure {
                        error: StoreError::DurabilityUnknown(error),
                        committed: Some(Box::new(doc.saved)),
                    });
                }
                token.committed.store(2, Ordering::Relaxed);
            }
            return Ok(doc.saved);
        }
        let mut property_update = None;
        match &token.change {
            Change::Switch { target, wallpaper } => {
                // Bound fan-out before cloning a large wallpaper per output.
                if serialized_size(wallpaper)?
                    .checked_mul(target.outputs().len())
                    .is_none_or(|n| n > MAX_DOCUMENT_BYTES)
                {
                    return Err(StoreError::CapacityExceeded.into());
                }
                let edits = self.merged(wallpaper)?;
                let mut saved = wallpaper.as_ref().clone();
                edits.apply(&mut saved);
                saved.overrides.explicit_options.clear();
                if !wallpaper.properties.is_empty()
                    || !wallpaper.raw_properties.is_empty()
                    || !wallpaper.overrides.reset_properties.is_empty()
                {
                    for a in doc
                        .saved
                        .assignments
                        .values_mut()
                        .filter(|a| same_project(&a.wallpaper, wallpaper))
                    {
                        edits.apply(&mut a.wallpaper);
                    }
                    property_update = Some((wallpaper.as_ref(), edits));
                }
                let config = self.active_config()?;
                // Replaced members leave an existing span; untouched siblings retain
                // their shared ownership and saved assignment, including offline ones.
                for output in target.outputs() {
                    let ownership = match target {
                        SelectionTarget::Independent { .. } => Ownership::Independent,
                        SelectionTarget::Span { .. } => Ownership::Span {
                            id: token.generation,
                        },
                    };
                    let id = match ownership {
                        Ownership::Span { .. } => target.outputs().iter().min(),
                        Ownership::Independent => Some(output),
                    };
                    (saved.playback, saved.presentation) = config.resolve(id);
                    doc.saved.assignments.insert(
                        output.clone(),
                        SavedAssignment {
                            wallpaper: saved.clone(),
                            ownership,
                        },
                    );
                    doc.saved
                        .intents
                        .insert(output.clone(), PlaybackIntent::Playing);
                    doc.saved
                        .saved_requests
                        .insert(output.clone(), token.generation);
                }
            }
            Change::Stop { .. } | Change::Resume { .. } | Change::StopAll | Change::ResumeAll => {
                let intent = if matches!(token.change, Change::Stop { .. } | Change::StopAll) {
                    PlaybackIntent::Stopped
                } else {
                    PlaybackIntent::Playing
                };
                for output in &token.outputs {
                    doc.saved.intents.insert(output.clone(), intent);
                    doc.saved
                        .saved_requests
                        .insert(output.clone(), token.generation);
                }
            }
        }
        doc.saved.generation.0 = doc
            .saved
            .generation
            .0
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("config generation exhausted".into()))?;
        match self.commit(&doc, property_update.as_ref().map(|(w, e)| (*w, e)), None) {
            Ok(()) => {
                token.committed.store(2, Ordering::Relaxed);
                Ok(doc.saved)
            }
            Err(error @ StoreError::DurabilityUnknown(_)) => {
                token.committed.store(1, Ordering::Relaxed);
                Err(PersistFailure {
                    error,
                    committed: Some(Box::new(doc.saved)),
                })
            }
            Err(error) => Err(error.into()),
        }
    }
}

// serde's default maps silently accept duplicate keys; persisted settings must not.
fn unique_map<'de, D, K, V>(deserializer: D) -> std::result::Result<BTreeMap<K, V>, D::Error>
where
    D: serde::Deserializer<'de>,
    K: Deserialize<'de> + Ord,
    V: Deserialize<'de>,
{
    struct Visitor<K, V>(std::marker::PhantomData<(K, V)>);
    impl<'de, K: Deserialize<'de> + Ord, V: Deserialize<'de>> serde::de::Visitor<'de>
        for Visitor<K, V>
    {
        type Value = BTreeMap<K, V>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map without duplicate keys")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut access: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut map = BTreeMap::new();
            while let Some((k, v)) = access.next_entry()? {
                if map.insert(k, v).is_some() {
                    return Err(serde::de::Error::custom("duplicate map key"));
                }
            }
            Ok(map)
        }
    }
    deserializer.deserialize_map(Visitor(std::marker::PhantomData))
}

/// Per-process following cursor: claiming an attempt suppresses automatic retries
/// even after failure. Explicit retry/reconnect must read the latest snapshot first.
#[derive(Debug, Default)]
pub struct FollowCursor {
    attempted: Option<ConfigGeneration>,
}
impl FollowCursor {
    pub fn claim(&mut self, snapshot: &Snapshot, explicit_retry_or_reconnect: bool) -> bool {
        if self.attempted.is_some_and(|g| {
            snapshot.generation < g || (snapshot.generation == g && !explicit_retry_or_reconnect)
        }) {
            return false;
        }
        self.attempted = Some(snapshot.generation);
        true
    }
}

// Serialization itself is bounded; do not allocate an unlimited JSON Vec and
// only then compare its length. The real staging write starts after validation.
struct BoundedBuffer(Vec<u8>);
impl Write for BoundedBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_DOCUMENT_BYTES - self.0.len() {
            return Err(std::io::Error::other(
                "settings document exceeds byte limit",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct SizeCounter(usize);
impl Write for SizeCounter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_DOCUMENT_BYTES - self.0 {
            return Err(std::io::Error::other("settings size limit"));
        }
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn serialized_size<T: Serialize>(value: &T) -> Result<usize> {
    let mut counter = SizeCounter(0);
    serde_json::to_writer(&mut counter, value).map_err(|e| {
        if e.is_io() {
            StoreError::CapacityExceeded
        } else {
            StoreError::Invalid(e.to_string())
        }
    })?;
    Ok(counter.0)
}
