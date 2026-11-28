//! Bounded metadata work, independent of sockets and rendering/settings execution.
use super::{Clock, Execution};
use crate::{discovery::SteamDiscovery, project_source};
use std::{
    collections::BTreeSet,
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::{CancelStatus, CompletionToken, Dispatch, Ledger, Phase, StateHub};
use wallpaperengine_scene::input::{
    self, AssetName, DirectoryAssets, InputLimits, ProjectMetadata, RawProject, ReadBudget,
};
const CAPACITY: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(30);
const LIMITS: InputLimits = InputLimits {
    max_entries: 16384,
    max_string_bytes: 262144,
    max_table_bytes: MAX_BODY_BYTES as u64,
    max_index_bytes: 4 * MAX_BODY_BYTES as u64,
    max_asset_bytes: MAX_BODY_BYTES as u64,
};
struct Job {
    key: RequestKey,
    query: ProjectQuery,
    cancel: Arc<AtomicBool>,
    structure: bool,
}
struct Work {
    key: RequestKey,
    token: Option<CompletionToken>,
    cancel: Arc<AtomicBool>,
    started: Instant,
    timed_out: bool,
}
/// Wrap an execution owner without taking ownership of its mutations or settings.
pub struct PropertyQueries<E> {
    inner: E,
    inner_error: Option<ProtocolError>,
    jobs: Option<mpsc::SyncSender<Job>>,
    replies: Option<mpsc::Receiver<(RequestKey, TerminalOutcome)>>,
    worker: Option<std::thread::JoinHandle<()>>,
    work: Vec<Work>,
    cancellations: Vec<Dispatch>,
    own_cancels: Vec<RequestKey>,
    failed: Vec<(RequestKey, TerminalOutcome)>,
}
impl<E: Execution> PropertyQueries<E> {
    pub fn new(inner: E, discovery: impl Into<Option<SteamDiscovery>>) -> io::Result<Self> {
        let discovery = discovery.into();
        let executable = std::env::current_exe()?;
        let (jobs, receive) = mpsc::sync_channel::<Job>(CAPACITY);
        let (send, replies) = mpsc::sync_channel(CAPACITY);
        let worker = std::thread::Builder::new()
            .name("property-query".into())
            .spawn(move || {
                while let Ok(Job {
                    key,
                    query,
                    cancel,
                    structure,
                }) = receive.recv()
                {
                    let result = if structure {
                        read_structure(&query, discovery.as_ref(), &executable, &cancel)
                            .map(|structure| SuccessResult::Structure { structure })
                    } else {
                        read_properties(&query, discovery.as_ref(), &executable, &cancel)
                            .map(|properties| SuccessResult::Properties { properties })
                    };
                    let outcome = match result {
                        Ok(result) => TerminalOutcome::Success { result },
                        Err(error) => TerminalOutcome::Failed {
                            error,
                            effect: FailureEffect::Unchanged,
                        },
                    };
                    drop(query);
                    drop(cancel);
                    if send.send((key, outcome)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            inner,
            inner_error: None,
            jobs: Some(jobs),
            replies: Some(replies),
            worker: Some(worker),
            work: vec![],
            cancellations: vec![],
            own_cancels: vec![],
            failed: vec![],
        })
    }

    fn owns_cancel(&self, operation: &Operation, target: &RequestKey) -> bool {
        self.work.iter().any(|work| work.key == *target) || !self.inner.supports(operation)
    }
}
impl<E> PropertyQueries<E> {
    fn stop_worker(&mut self) -> Option<std::thread::JoinHandle<()>> {
        for work in &self.work {
            work.cancel.store(true, Ordering::Relaxed);
        }
        // Close both channels before joining, including a worker waiting to
        // send a reply that the control loop will no longer receive.
        self.jobs.take();
        self.replies.take();
        self.worker.take()
    }

    fn join_worker(worker: Option<std::thread::JoinHandle<()>>) -> io::Result<()> {
        worker.map_or(Ok(()), |worker| {
            worker
                .join()
                .map_err(|_| io::Error::other("property worker panicked"))
        })
    }
}
impl<E> Drop for PropertyQueries<E> {
    fn drop(&mut self) {
        let worker = self.stop_worker();
        if let Err(error) = Self::join_worker(worker) {
            eprintln!("{error}");
        }
    }
}
fn failure(code: ErrorCode, message: impl Into<String>) -> TerminalOutcome {
    TerminalOutcome::Failed {
        error: ProtocolError {
            code,
            message: message.into(),
        },
        effect: FailureEffect::Unchanged,
    }
}
impl<E: Execution> Execution for PropertyQueries<E> {
    fn control_message_limit(&self) -> usize {
        self.inner.control_message_limit()
    }
    fn authorize_connection(
        &self,
        connection: u64,
        operation: &Operation,
    ) -> Result<(), ErrorCode> {
        self.inner.authorize_connection(connection, operation)
    }

    fn admitted_on_connection(&mut self, connection: u64, key: RequestKey, operation: Operation) {
        let owned = match &operation {
            Operation::ListProperties { .. } | Operation::DumpStructure { .. } => true,
            Operation::Cancel { target } => self.owns_cancel(&operation, target),
            _ => false,
        };
        if owned {
            self.admitted(key, operation);
        } else {
            self.inner
                .admitted_on_connection(connection, key, operation);
        }
    }

    fn connection_closed(&mut self, connection: u64) {
        self.inner.connection_closed(connection);
    }

    fn query_connection(
        &mut self,
        connection: u64,
        operation: &Operation,
    ) -> Option<Result<QueryResult, ErrorCode>> {
        self.inner.query_connection(connection, operation)
    }

    fn shutdown(&mut self) -> io::Result<()> {
        let worker = self.stop_worker();
        self.inner.shutdown().and(Self::join_worker(worker))
    }
    fn restart_required(&self) -> bool {
        self.inner.restart_required()
    }
    fn supports(&self, operation: &Operation) -> bool {
        matches!(
            operation,
            Operation::ListProperties { .. }
                | Operation::DumpStructure { .. }
                | Operation::Cancel { .. }
        ) || self.inner.supports(operation)
    }
    fn admission(&self, operation: &Operation) -> Result<(), ErrorCode> {
        match operation {
            Operation::ListProperties { .. } | Operation::DumpStructure { .. }
                if self.work.len() < CAPACITY =>
            {
                Ok(())
            }
            Operation::ListProperties { .. } | Operation::DumpStructure { .. } => {
                Err(ErrorCode::CapacityExceeded)
            }
            Operation::Cancel { target } if self.owns_cancel(operation, target) => {
                if self.own_cancels.len() < CAPACITY {
                    Ok(())
                } else {
                    Err(ErrorCode::CapacityExceeded)
                }
            }
            _ => self.inner.admission(operation),
        }
    }
    fn state_error(&self) -> Option<ProtocolError> {
        self.inner_error
            .clone()
            .or_else(|| self.inner.state_error())
    }
    fn admitted(&mut self, key: RequestKey, operation: Operation) {
        match operation {
            Operation::ListProperties { .. } | Operation::DumpStructure { .. } => {
                self.work.push(Work {
                    key,
                    token: None,
                    cancel: Arc::new(AtomicBool::new(false)),
                    started: Instant::now(),
                    timed_out: false,
                })
            }
            Operation::Cancel { ref target } if self.owns_cancel(&operation, target) => {
                self.own_cancels.push(key)
            }
            _ => self.inner.admitted(key, operation),
        }
    }
    fn start(&mut self, dispatch: Dispatch) {
        let structure = matches!(dispatch.operation, Operation::DumpStructure { .. });
        match dispatch.operation {
            Operation::ListProperties { query } | Operation::DumpStructure { query } => {
                let work = self
                    .work
                    .iter_mut()
                    .find(|w| w.key == dispatch.key)
                    .expect("admitted query");
                work.token = Some(dispatch.token);
                let job = Job {
                    key: dispatch.key,
                    query,
                    cancel: work.cancel.clone(),
                    structure,
                };
                let key = job.key.clone();
                if self
                    .jobs
                    .as_ref()
                    .is_none_or(|jobs| jobs.try_send(job).is_err())
                {
                    self.failed.push((
                        key,
                        failure(ErrorCode::ResourceExhausted, "property worker unavailable"),
                    ));
                }
            }
            Operation::Cancel { .. } if self.own_cancels.contains(&dispatch.key) => {
                self.cancellations.push(dispatch)
            }
            _ => self.inner.start(dispatch),
        }
    }
    fn tick(
        &mut self,
        ledger: &mut Ledger<Clock>,
        hub: &mut StateHub,
    ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
        let mut completions = match self.inner.tick(ledger, hub) {
            Ok(done) => {
                self.inner_error = None;
                done
            }
            Err(code) => {
                self.inner_error = Some(ProtocolError {
                    code,
                    message:
                        "execution state publication failed; Status and Resync are unavailable"
                            .into(),
                });
                vec![]
            }
        };
        for dispatch in self.cancellations.drain(..) {
            self.own_cancels.retain(|key| key != &dispatch.key);
            if ledger.phase(&dispatch.token) == Some(Phase::Cancelling) {
                if let Some(done) = ledger.complete(
                    &dispatch.token,
                    TerminalOutcome::Cancelled {
                        reason: CancellationReason::Requested,
                    },
                ) {
                    completions.push(done);
                }
                continue;
            }
            let Operation::Cancel { target } = dispatch.operation else {
                unreachable!()
            };
            let owned = target == dispatch.key
                || self.work.iter().any(|w| w.key == target)
                || self.own_cancels.contains(&target);
            let decision = if !owned && matches!(ledger.result(&target), ResultState::Pending {}) {
                Err(ErrorCode::UnsupportedOperation)
            } else {
                ledger.request_cancel(&target)
            };
            let outcome = match decision {
                Ok(decision) => {
                    if let Some(done) = decision.completion {
                        completions.push(done);
                    }
                    if target == dispatch.key {
                        TerminalOutcome::Cancelled {
                            reason: CancellationReason::Requested,
                        }
                    } else {
                        TerminalOutcome::Success {
                            result: match decision.status {
                                CancelStatus::Requested => {
                                    SuccessResult::CancelRequested { target }
                                }
                                CancelStatus::AlreadyCompleted => {
                                    SuccessResult::AlreadyCompleted { target }
                                }
                            },
                        }
                    }
                }
                Err(code) => failure(code, "cancel target unavailable"),
            };
            if let Some(done) = ledger.complete(&dispatch.token, outcome) {
                completions.push(done);
            }
        }
        self.own_cancels
            .retain(|key| matches!(ledger.result(key), ResultState::Pending {}));
        // Undispatched cancelled queries never acquired a worker resource.
        self.work.retain(|w| {
            w.token.is_some() || matches!(ledger.result(&w.key), ResultState::Pending {})
        });
        for work in &mut self.work {
            work.timed_out |= work.started.elapsed() >= TIMEOUT;
            if work.timed_out
                || work
                    .token
                    .as_ref()
                    .is_some_and(|t| ledger.phase(t) == Some(Phase::Cancelling))
            {
                work.cancel.store(true, Ordering::Relaxed);
            }
        }
        while let Some(replies) = &self.replies {
            match replies.try_recv() {
                Ok(reply) => self.failed.push(reply),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    for work in &self.work {
                        if work.token.is_some() {
                            self.failed.push((
                                work.key.clone(),
                                failure(ErrorCode::Internal, "property worker exited"),
                            ));
                        }
                    }
                    break;
                }
            }
        }
        for (key, mut outcome) in self.failed.drain(..) {
            let Some(index) = self.work.iter().position(|w| w.key == key) else {
                continue;
            };
            let work = self.work.remove(index);
            let token = work.token.expect("dispatched worker reply");
            if ledger.phase(&token) == Some(Phase::Cancelling) {
                outcome = TerminalOutcome::Cancelled {
                    reason: CancellationReason::Requested,
                };
            } else if work.timed_out {
                outcome = failure(ErrorCode::LoadFailed, "property query timed out");
            }
            if let Some(done) = ledger.complete(&token, outcome) {
                completions.push(done);
            }
        }
        Ok(completions)
    }
}
fn input_error(error: input::ParseError) -> ProtocolError {
    ProtocolError {
        code: match error.kind {
            input::ErrorKind::LimitExceeded | input::ErrorKind::Allocation => {
                ErrorCode::CapacityExceeded
            }
            input::ErrorKind::Io(_) => ErrorCode::Io,
            _ => ErrorCode::LoadFailed,
        },
        message: error.to_string(),
    }
}
fn query_paths(
    query: &ProjectQuery,
    discovery: Option<&SteamDiscovery>,
    executable: &std::path::Path,
) -> Result<(std::path::PathBuf, std::path::PathBuf), ProtocolError> {
    let root = match &query.source {
        ProjectSource::Path { path } => std::path::PathBuf::from(path.as_str()),
        ProjectSource::Workshop { id } => discovery
            .ok_or_else(|| ProtocolError {
                code: ErrorCode::NotFound,
                message: "HOME is required for workshop discovery".into(),
            })?
            .workshop_directory(id.as_str())
            .map_err(|e| ProtocolError {
                code: ErrorCode::NotFound,
                message: e.to_string(),
            })?,
    };
    if !root.is_absolute() {
        return Err(ProtocolError {
            code: ErrorCode::InvalidArgument,
            message: "project path must be absolute".into(),
        });
    }
    let common_path = match &query.assets_override {
        Some(path) => std::path::PathBuf::from(path.as_str()),
        None => discovery.map_or_else(
            || {
                executable
                    .parent()
                    .expect("executable parent")
                    .join("assets")
            },
            |d| d.assets_directory(None),
        ),
    };
    Ok((root, common_path))
}

struct QueryProject {
    root: PathBuf,
    assets: PathBuf,
    metadata: ProjectMetadata,
    preset_properties: BTreeSet<String>,
}

fn query_project(
    query: &ProjectQuery,
    discovery: Option<&SteamDiscovery>,
    executable: &std::path::Path,
    cancel: &AtomicBool,
) -> Result<QueryProject, ProtocolError> {
    let mut budget = ReadBudget::new(4 * MAX_BODY_BYTES as u64, cancel);
    budget.checkpoint(0).map_err(input_error)?;
    let (root, assets) = query_paths(query, discovery, executable)?;
    let mut project_mount = Mount::open(&root, &mut budget).map_err(input_error)?;
    let mut common = Mount::open(&assets, &mut budget).map_err(input_error)?;
    let name = AssetName::new(b"project.json".to_vec()).expect("constant asset");
    let bytes = project_bytes(
        &mut project_mount,
        &mut common,
        query,
        &name,
        &mut budget,
        cancel,
    )
    .map_err(input_error)?;
    let project = RawProject::parse(&bytes, LIMITS, &mut budget).map_err(input_error)?;
    if project.dependency().map_err(input_error)?.is_some() {
        let resolved = project_source::inspect(&root, discovery, cancel).map_err(|error| {
            if let Some(parse) = error
                .get_ref()
                .and_then(|cause| cause.downcast_ref::<input::ParseError>())
            {
                return input_error(parse.clone());
            }
            ProtocolError {
                code: if error.kind() == io::ErrorKind::NotFound {
                    ErrorCode::NotFound
                } else {
                    ErrorCode::LoadFailed
                },
                message: error.to_string(),
            }
        })?;
        let preset_properties = resolved.property_roots.into_keys().collect();
        return Ok(QueryProject {
            root: resolved.root,
            assets,
            metadata: resolved.metadata,
            preset_properties,
        });
    }
    Ok(QueryProject {
        root,
        assets,
        metadata: project.validate().map_err(input_error)?,
        preset_properties: BTreeSet::new(),
    })
}

fn read_properties(
    query: &ProjectQuery,
    discovery: Option<&SteamDiscovery>,
    executable: &std::path::Path,
    cancel: &AtomicBool,
) -> Result<Vec<PropertyDefinition>, ProtocolError> {
    let project = query_project(query, discovery, executable, cancel)?;
    query_properties(project.metadata, query, cancel)
}

fn query_properties(
    project: ProjectMetadata,
    query: &ProjectQuery,
    cancel: &AtomicBool,
) -> Result<Vec<PropertyDefinition>, ProtocolError> {
    let budget = ReadBudget::new(0, cancel);
    let raw: std::collections::BTreeMap<_, _> = query
        .raw_properties
        .iter()
        .map(|p| (p.name.as_str(), p.value.as_str()))
        .collect();
    let properties = project
        .properties
        .into_iter()
        .map(|property| {
            budget.checkpoint(0).map_err(input_error)?;
            let value = raw.get(property.name.as_str()).copied();
            property_definition(property, value)
        })
        .collect::<Result<Vec<_>, _>>()?;
    // Leave room for the largest key/envelopes in live and Result responses.
    // Avoid Ledger's success DetailsOmitted fallback: a list must be complete.
    let mut bounded = SizeLimit(MAX_BODY_BYTES - 4096);
    if serde_json::to_writer(&mut bounded, &properties).is_err() {
        return Err(ProtocolError {
            code: ErrorCode::CapacityExceeded,
            message: "property result exceeds wire budget".into(),
        });
    }
    Ok(properties)
}

fn read_structure(
    query: &ProjectQuery,
    discovery: Option<&SteamDiscovery>,
    executable: &std::path::Path,
    cancel: &AtomicBool,
) -> Result<String, ProtocolError> {
    use scene_ffi::{Plan, PlanOptions, RenderDebug, Text};
    let failure = |message: String| ProtocolError {
        code: ErrorCode::LoadFailed,
        message,
    };
    let QueryProject {
        root,
        assets,
        metadata,
        preset_properties,
    } = query_project(query, discovery, executable, cancel)?;
    let properties = query_properties(metadata, query, cancel)?;
    let overrides: Vec<_> = properties
        .iter()
        .filter(|property| {
            preset_properties.contains(property.name.as_str())
                || query
                    .raw_properties
                    .iter()
                    .any(|raw| raw.name == property.name)
        })
        .filter_map(|property| {
            let value = match property.current.as_ref()? {
                PropertyValue::Bool { value } => value.to_string(),
                PropertyValue::Number { value } => value.get().to_string(),
                PropertyValue::Text { value } => value.clone(),
                PropertyValue::Color { rgba } => rgba[..3]
                    .iter()
                    .map(|value| value.get().to_string())
                    .collect::<Vec<_>>()
                    .join(" "),
            };
            Some((property.name.as_str(), value))
        })
        .collect();
    let text = |value| Text::new(value).map_err(|error| failure(error.to_string()));
    let snapshot: Vec<_> = overrides
        .iter()
        .map(|(name, value)| Ok((text(name)?, text(value)?)))
        .collect::<Result<_, ProtocolError>>()?;
    ReadBudget::new(0, cancel)
        .checkpoint(0)
        .map_err(input_error)?;
    let plan = Plan::project_structure(&PlanOptions {
        generation: 0,
        project_directory: text(
            root.to_str()
                .ok_or_else(|| failure("non UTF-8 project path".into()))?,
        )?,
        assets_directory: text(
            assets
                .to_str()
                .ok_or_else(|| failure("non UTF-8 assets path".into()))?,
        )?,
        properties: &snapshot,
        debug: &RenderDebug::default(),
    })
    .map_err(|error| failure(error.to_string()))?;
    let limit = MAX_BODY_BYTES - 4096;
    if plan
        .structure_size()
        .map_err(|error| failure(error.to_string()))?
        > limit
    {
        return Err(ProtocolError {
            code: ErrorCode::CapacityExceeded,
            message: "structure exceeds wire budget".into(),
        });
    }
    let structure = plan
        .structure()
        .map_err(|error| failure(error.to_string()))?;
    ReadBudget::new(0, cancel)
        .checkpoint(0)
        .map_err(input_error)?;
    serde_json::to_writer(SizeLimit(limit), &structure).map_err(|_| ProtocolError {
        code: ErrorCode::CapacityExceeded,
        message: "structure exceeds wire budget".into(),
    })?;
    Ok(structure)
}
struct SizeLimit(usize);
impl io::Write for SizeLimit {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("result too large"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn property_definition(
    property: input::PropertyDefinition,
    raw: Option<&str>,
) -> Result<PropertyDefinition, ProtocolError> {
    use input::PropertyKind as K;
    let value = |kind: &K| -> Option<PropertyValue> {
        Some(match kind {
            K::Boolean(value) => PropertyValue::Bool { value: *value },
            K::Slider { value, .. } => PropertyValue::Number {
                value: finite(*value),
            },
            K::Color(rgba) => PropertyValue::Color {
                rgba: rgba.map(finite),
            },
            K::Combo {
                options, selected, ..
            } => PropertyValue::Text {
                value: options.get((*selected)?)?.key.clone(),
            },
            K::Text => return None,
            K::TextInput(value)
            | K::UserShortcut(value)
            | K::File(value)
            | K::Directory(value)
            | K::SceneTexture(value) => PropertyValue::Text {
                value: value.clone(),
            },
        })
    };
    let default = match &property.kind {
        K::Combo { initial, .. } => Some(PropertyValue::Text {
            value: initial.key(),
        }),
        other => value(other),
    };
    let updated = raw
        .map(|r| property.kind.with_raw_override(r))
        .transpose()
        .map_err(input_error)?
        .flatten();
    let current = if matches!(property.kind, K::Text) {
        raw.map(|r| PropertyValue::Text { value: r.into() })
    } else {
        value(updated.as_ref().unwrap_or(&property.kind))
    };
    let constraints = match property.kind {
        K::Boolean(_) => PropertyConstraints::Bool {},
        K::Slider { min, max, step, .. } => PropertyConstraints::Slider {
            min: finite(min),
            max: finite(max),
            step: finite(step),
        },
        K::Color(_) => PropertyConstraints::Color {},
        K::Combo { options, .. } => PropertyConstraints::Combo {
            options: options
                .into_iter()
                .map(|o| ComboOption {
                    key: o.key,
                    label: o.label,
                })
                .collect(),
        },
        K::Text => PropertyConstraints::Label {},
        K::TextInput(_) => PropertyConstraints::TextInput {},
        K::UserShortcut(_) => PropertyConstraints::UserShortcut {},
        K::File(_) => PropertyConstraints::File {},
        K::Directory(_) => PropertyConstraints::Directory {},
        K::SceneTexture(_) => PropertyConstraints::SceneTexture {},
    };
    Ok(PropertyDefinition {
        name: PropertyName::new(property.name).map_err(|e| ProtocolError {
            code: ErrorCode::LoadFailed,
            message: e.to_string(),
        })?,
        label: property.text,
        default,
        current,
        constraints,
    })
}
fn finite(n: f32) -> FiniteNumber {
    FiniteNumber::new(f64::from(n)).expect("validated property number")
}

/// Preserve the legacy CLI's listing format, including the empty derived string
/// dump fields. Machine-readable results retain their actual typed values.
pub fn format_properties(properties: &[PropertyDefinition]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for property in properties {
        let kind = match property.constraints {
            PropertyConstraints::Bool {} => "boolean",
            PropertyConstraints::Slider { .. } => "slider",
            PropertyConstraints::Color {} => "color",
            PropertyConstraints::Combo { .. } => "combo",
            PropertyConstraints::Label {} | PropertyConstraints::Text {} => "text",
            PropertyConstraints::TextInput {} | PropertyConstraints::UserShortcut {} => "textinput",
            PropertyConstraints::File {} | PropertyConstraints::Directory {} => "file",
            PropertyConstraints::SceneTexture {} => "scene texture",
        };
        writeln!(
            out,
            "{} - {kind}\n\tText: {}",
            property.name.as_str(),
            property.label
        )
        .unwrap();
        if let PropertyConstraints::Slider { min, max, step } = property.constraints {
            writeln!(
                out,
                "\tMin: {}\n\tMax: {}\n\tStep: {}",
                general_number(min.get()),
                general_number(max.get()),
                general_number(step.get())
            )
            .unwrap();
        }
        let value = match property.constraints {
            PropertyConstraints::Label {} | PropertyConstraints::Text {} => property.label.clone(),
            PropertyConstraints::TextInput {}
            | PropertyConstraints::UserShortcut {}
            | PropertyConstraints::File {}
            | PropertyConstraints::Directory {}
            | PropertyConstraints::SceneTexture {} => String::new(),
            _ => match &property.current {
                Some(PropertyValue::Bool { value }) => u8::from(*value).to_string(),
                Some(PropertyValue::Number { value }) => format!("{:.6}", value.get()),
                Some(PropertyValue::Color { rgba }) => rgba
                    .iter()
                    .map(|n| format!("{:.6}", n.get()))
                    .collect::<Vec<_>>()
                    .join(", "),
                Some(PropertyValue::Text { value }) => value.clone(),
                None => "Unknown conversion for dynamic value of type: 0".into(),
            },
        };
        writeln!(out, "\tValue: {value}").unwrap();
        if let PropertyConstraints::Combo { options } = &property.constraints {
            writeln!(out, "Values: ").unwrap();
            for option in options {
                writeln!(out, "\t\t{} = {}", option.key, option.label).unwrap();
            }
        }
        out.push('\n');
    }
    out
}
fn general_number(value: f64) -> String {
    let mut bytes = [0u8; 64];
    // Fixed format, bounded writable buffer, f64 matches C's variadic double.
    // The CLI never changes the process's initial C numeric locale.
    unsafe {
        libc::snprintf(
            bytes.as_mut_ptr().cast(),
            bytes.len(),
            c"%.6g".as_ptr(),
            value,
        );
    }
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn missing(error: &input::ParseError) -> bool {
    matches!(
        error.kind,
        input::ErrorKind::NotFound | input::ErrorKind::Io(io::ErrorKind::NotFound)
    )
}
/// A legacy mount is either a directory or a .pkg regular file. Package
/// indices may describe large assets, but metadata reads always have 1 MiB.
enum Mount {
    Directory(DirectoryAssets),
    Package(input::PackageAssets<std::fs::File>),
}
impl Mount {
    fn open(
        path: &std::path::Path,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Self, input::ParseError> {
        use std::os::unix::ffi::OsStrExt;
        budget.checkpoint(0)?;
        // Mount paths are caller-selected roots. Match the legacy factory's
        // canonical extension check before anchoring contained asset reads.
        let path = std::fs::canonicalize(path).map_err(|e| input::ParseError {
            offset: 0,
            kind: input::ErrorKind::Io(e.kind()),
        })?;
        budget.checkpoint(0)?;
        let limits = InputLimits {
            max_asset_bytes: u64::from(u32::MAX),
            ..LIMITS
        };
        match DirectoryAssets::open(&path, limits) {
            Ok(directory) => Ok(Self::Directory(directory)),
            Err(error)
                if error.kind == input::ErrorKind::NotRegularFile
                    && path.extension().is_some_and(|ext| ext == "pkg") =>
            {
                let parent = path.parent().ok_or(error.clone())?;
                let name = path.file_name().ok_or(error)?;
                let directory = DirectoryAssets::open(parent, limits)?;
                directory
                    .package(&AssetName::new(name.as_bytes())?, budget)
                    .map(Self::Package)
            }
            Err(error) => Err(error),
        }
    }
    fn read(
        &mut self,
        name: &AssetName,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, input::ParseError> {
        let mut budget = ReadBudget::new(MAX_BODY_BYTES as u64, cancel);
        match self {
            Self::Directory(directory) => directory.read(name, &mut budget),
            Self::Package(package) => package.read(name, &mut budget),
        }
    }
}
fn project_bytes(
    root: &mut Mount,
    common: &mut Mount,
    query: &ProjectQuery,
    name: &AssetName,
    budget: &mut ReadBudget<'_>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, input::ParseError> {
    match root.read(name, cancel) {
        Ok(bytes) => return Ok(bytes),
        Err(error) if missing(&error) => {}
        Err(error) => return Err(error),
    }
    if let Mount::Directory(root) = root {
        for filename in ["scene.pkg", "gifscene.pkg"] {
            let package = root.package(&AssetName::new(filename).expect("constant asset"), budget);
            match package {
                Ok(mut package) => {
                    match package.read(name, &mut ReadBudget::new(MAX_BODY_BYTES as u64, cancel)) {
                        Ok(bytes) => return Ok(bytes),
                        Err(error) if missing(&error) => {}
                        Err(error) => return Err(error),
                    }
                }
                // Legacy optional mounts catch malformed package exceptions.
                // Resource/cancellation/I/O failures must not bypass bounds.
                Err(error)
                    if missing(&error)
                        || matches!(
                            error.kind,
                            input::ErrorKind::InvalidHeader
                                | input::ErrorKind::OutOfBounds
                                | input::ErrorKind::InvalidName
                                | input::ErrorKind::InvalidUtf8
                        ) => {}
                Err(error) => return Err(error),
            }
        }
    }
    match common.read(name, cancel) {
        Ok(bytes) => return Ok(bytes),
        Err(error) if missing(&error) => {}
        Err(error) => return Err(error),
    }
    DirectoryAssets::open(query.caller_directory.as_str(), LIMITS)?
        .read(name, &mut ReadBudget::new(MAX_BODY_BYTES as u64, cancel))
}

#[cfg(test)]
mod tests {
    use super::super::Unavailable;
    use super::*;
    #[test]
    fn shutdown_reports_a_failed_property_worker() {
        let mut execution = PropertyQueries::new(Unavailable, None).unwrap();
        let worker = execution.stop_worker().unwrap();
        worker.join().unwrap();
        execution.worker = Some(std::thread::spawn(|| panic!("property worker failed")));
        assert!(execution.shutdown().is_err());
    }
    #[test]
    fn timeout_waits_for_worker_release_before_one_terminal_failure() {
        // A held worker reply models a filesystem call that has not returned.
        // Expiring the control clock cannot claim that its resources are free.
        let (jobs, receive) = mpsc::sync_channel(CAPACITY);
        let (send, replies) = mpsc::sync_channel(CAPACITY);
        let mut execution = PropertyQueries {
            inner: Unavailable,
            inner_error: None,
            jobs: Some(jobs),
            replies: Some(replies),
            worker: None,
            work: vec![],
            cancellations: vec![],
            own_cancels: vec![],
            failed: vec![],
        };
        let boot = BootId::new("timeout").unwrap();
        let mut ledger = Ledger::new(boot.clone(), Clock(Instant::now()));
        let mut hub = StateHub::new(boot, wallpaperengine_runtime::Limits::default());
        let scope = ledger.acquire_client().unwrap().scope;
        let operation = Operation::ListProperties {
            query: ProjectQuery {
                caller_directory: FilePath::new("/caller").unwrap(),
                source: ProjectSource::Path {
                    path: FilePath::new("/project").unwrap(),
                },
                assets_override: None,
                raw_properties: vec![],
            },
        };
        let key = ledger
            .submit(
                validate(Message::Request {
                    id: RequestId::new("q").unwrap(),
                    scope: Some(scope),
                    operation: operation.clone(),
                })
                .unwrap(),
            )
            .unwrap();
        execution.admitted(key.clone(), operation);
        execution.start(ledger.next_dispatch().unwrap());
        let job = receive.recv().unwrap();
        execution.work[0].started = Instant::now() - TIMEOUT;
        assert!(execution.tick(&mut ledger, &mut hub).unwrap().is_empty());
        assert!(job.cancel.load(Ordering::Relaxed));
        assert_eq!(ledger.result(&key), ResultState::Pending {});
        drop(job);
        send.send((
            key.clone(),
            TerminalOutcome::Success {
                result: SuccessResult::Properties { properties: vec![] },
            },
        ))
        .unwrap();
        let done = execution.tick(&mut ledger, &mut hub).unwrap();
        assert_eq!(done.len(), 1);
        assert!(matches!(
            done[0].message(),
            Message::Completed {
                outcome: TerminalOutcome::Failed {
                    error: ProtocolError {
                        code: ErrorCode::LoadFailed,
                        ..
                    },
                    effect: FailureEffect::Unchanged
                },
                ..
            }
        ));
        assert!(execution.tick(&mut ledger, &mut hub).unwrap().is_empty());
        assert!(execution.work.is_empty());
    }
    #[test]
    fn unrelated_cancel_is_delegated_through_inner_admission_and_dispatch() {
        struct Inner {
            admitted: Vec<RequestKey>,
            started: Vec<RequestKey>,
        }
        impl Execution for Inner {
            fn supports(&self, op: &Operation) -> bool {
                matches!(op, Operation::Cancel { .. })
            }
            fn admission(&self, _: &Operation) -> Result<(), ErrorCode> {
                Ok(())
            }
            fn state_error(&self) -> Option<ProtocolError> {
                None
            }
            fn admitted(&mut self, key: RequestKey, _: Operation) {
                self.admitted.push(key);
            }
            fn start(&mut self, d: Dispatch) {
                assert!(self.admitted.contains(&d.key));
                self.started.push(d.key);
            }
            fn tick(
                &mut self,
                _: &mut Ledger<Clock>,
                _: &mut StateHub,
            ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
                Ok(vec![])
            }
        }
        let discovery =
            SteamDiscovery::new(std::env::temp_dir(), std::env::current_exe().unwrap()).unwrap();
        let mut execution = PropertyQueries::new(
            Inner {
                admitted: vec![],
                started: vec![],
            },
            discovery,
        )
        .unwrap();
        let mut ledger = Ledger::new(BootId::new("b").unwrap(), Clock(Instant::now()));
        let scope = ledger.acquire_client().unwrap().scope;
        let operation = Operation::Cancel {
            target: RequestKey {
                scope: scope.clone(),
                request_id: RequestId::new("inner-request").unwrap(),
            },
        };
        execution.admission(&operation).unwrap();
        let key = ledger
            .submit(
                validate(Message::Request {
                    id: RequestId::new("cancel").unwrap(),
                    scope: Some(scope),
                    operation: operation.clone(),
                })
                .unwrap(),
            )
            .unwrap();
        execution.admitted(key.clone(), operation);
        execution.start(ledger.next_dispatch().unwrap());
        assert_eq!(execution.inner.admitted, vec![key.clone()]);
        assert_eq!(execution.inner.started, vec![key]);
        assert!(execution.cancellations.is_empty());
    }
    #[test]
    fn cancelling_a_cancel_finishes_it_without_cancelling_its_target() {
        let discovery =
            SteamDiscovery::new(std::env::temp_dir(), std::env::current_exe().unwrap()).unwrap();
        let mut execution = PropertyQueries::new(Unavailable, discovery).unwrap();
        let boot = BootId::new("cancel-chain").unwrap();
        let mut ledger = Ledger::new(boot.clone(), Clock(Instant::now()));
        let mut hub = StateHub::new(boot, wallpaperengine_runtime::Limits::default());
        let scope = ledger.acquire_client().unwrap().scope;
        let key = |id| RequestKey {
            scope: scope.clone(),
            request_id: RequestId::new(id).unwrap(),
        };
        for (id, target) in [("first", "second"), ("second", "unrelated")] {
            let operation = Operation::Cancel {
                target: key(target),
            };
            let request = key(id);
            ledger
                .submit(
                    validate(Message::Request {
                        id: request.request_id.clone(),
                        scope: Some(scope.clone()),
                        operation: operation.clone(),
                    })
                    .unwrap(),
                )
                .unwrap();
            execution.admitted(request, operation);
        }
        while let Some(dispatch) = ledger.next_dispatch() {
            execution.start(dispatch);
        }
        let done = execution.tick(&mut ledger, &mut hub).unwrap();
        assert_eq!(done.len(), 2);
        assert!(matches!(
            ledger.result(&key("second")),
            ResultState::Terminal {
                outcome: TerminalOutcome::Cancelled {
                    reason: CancellationReason::Requested
                }
            }
        ));
        assert!(execution.tick(&mut ledger, &mut hub).unwrap().is_empty());
    }

    #[test]
    fn wrapper_cannot_cancel_foreign_work_if_inner_has_no_cancel_support() {
        struct NoCancel(Option<CompletionToken>);
        impl Execution for NoCancel {
            fn supports(&self, op: &Operation) -> bool {
                matches!(op, Operation::Stop { .. })
            }
            fn admission(&self, _: &Operation) -> Result<(), ErrorCode> {
                Ok(())
            }
            fn state_error(&self) -> Option<ProtocolError> {
                None
            }
            fn admitted(&mut self, _: RequestKey, _: Operation) {}
            fn start(&mut self, d: Dispatch) {
                self.0 = Some(d.token);
            }
            fn tick(
                &mut self,
                _: &mut Ledger<Clock>,
                _: &mut StateHub,
            ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
                Ok(vec![])
            }
        }
        let mut execution = PropertyQueries::new(NoCancel(None), None).unwrap();
        let boot = BootId::new("foreign").unwrap();
        let mut ledger = Ledger::new(boot.clone(), Clock(Instant::now()));
        let mut hub = StateHub::new(boot, wallpaperengine_runtime::Limits::default());
        let scope = ledger.acquire_client().unwrap().scope;
        let target = RequestKey {
            scope: scope.clone(),
            request_id: RequestId::new("foreign").unwrap(),
        };
        let cancel = RequestKey {
            scope: scope.clone(),
            request_id: RequestId::new("cancel").unwrap(),
        };
        for (key, operation) in [
            (
                target.clone(),
                Operation::Stop {
                    targets: Targets::All {},
                },
            ),
            (cancel.clone(), Operation::Cancel { target }),
        ] {
            ledger
                .submit(
                    validate(Message::Request {
                        id: key.request_id.clone(),
                        scope: Some(scope.clone()),
                        operation: operation.clone(),
                    })
                    .unwrap(),
                )
                .unwrap();
            execution.admitted(key, operation);
        }
        while let Some(d) = ledger.next_dispatch() {
            execution.start(d);
        }
        execution.tick(&mut ledger, &mut hub).unwrap();
        assert_eq!(
            ledger.phase(execution.inner.0.as_ref().unwrap()),
            Some(Phase::Preparing)
        );
        assert!(matches!(
            ledger.result(&cancel),
            ResultState::Terminal {
                outcome: TerminalOutcome::Failed {
                    error: ProtocolError {
                        code: ErrorCode::UnsupportedOperation,
                        ..
                    },
                    ..
                }
            }
        ));
    }
    #[test]
    fn inner_publication_failure_and_exhausted_history_do_not_lose_live_query_completion() {
        struct Broken;
        impl Execution for Broken {
            fn supports(&self, _: &Operation) -> bool {
                false
            }
            fn admission(&self, _: &Operation) -> Result<(), ErrorCode> {
                Err(ErrorCode::UnsupportedOperation)
            }
            fn state_error(&self) -> Option<ProtocolError> {
                None
            }
            fn admitted(&mut self, _: RequestKey, _: Operation) {
                unreachable!()
            }
            fn start(&mut self, _: Dispatch) {
                unreachable!()
            }
            fn tick(
                &mut self,
                _: &mut Ledger<Clock>,
                _: &mut StateHub,
            ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
                Err(ErrorCode::Io)
            }
        }
        let (jobs, receive) = mpsc::sync_channel(CAPACITY);
        let (send, replies) = mpsc::sync_channel(CAPACITY);
        let mut execution = PropertyQueries {
            inner: Broken,
            inner_error: None,
            jobs: Some(jobs),
            replies: Some(replies),
            worker: None,
            work: vec![],
            cancellations: vec![],
            own_cancels: vec![],
            failed: vec![],
        };
        let boot = BootId::new("history").unwrap();
        let mut ledger = Ledger::with_limits(
            boot.clone(),
            Clock(Instant::now()),
            wallpaperengine_runtime::Limits {
                result_bytes: 0,
                ..Default::default()
            },
        );
        let mut hub = StateHub::new(boot, wallpaperengine_runtime::Limits::default());
        let scope = ledger.acquire_client().unwrap().scope;
        let operation = Operation::ListProperties {
            query: ProjectQuery {
                caller_directory: FilePath::new("/caller").unwrap(),
                source: ProjectSource::Path {
                    path: FilePath::new("/project").unwrap(),
                },
                assets_override: None,
                raw_properties: vec![],
            },
        };
        let key = ledger
            .submit(
                validate(Message::Request {
                    id: RequestId::new("q").unwrap(),
                    scope: Some(scope),
                    operation: operation.clone(),
                })
                .unwrap(),
            )
            .unwrap();
        execution.admitted(key.clone(), operation);
        execution.start(ledger.next_dispatch().unwrap());
        drop(receive.recv().unwrap());
        send.send((
            key.clone(),
            TerminalOutcome::Success {
                result: SuccessResult::Properties { properties: vec![] },
            },
        ))
        .unwrap();
        let done = execution.tick(&mut ledger, &mut hub).unwrap();
        assert_eq!(done.len(), 1);
        assert!(matches!(
            done[0].message(),
            Message::Completed {
                outcome: TerminalOutcome::Success {
                    result: SuccessResult::Properties { .. }
                },
                ..
            }
        ));
        assert_eq!(
            ledger.result(&key),
            ResultState::Unknown {
                reason: UnknownReason::NotRetained
            }
        );
        assert_eq!(execution.state_error().unwrap().code, ErrorCode::Io);
        assert!(execution.tick(&mut ledger, &mut hub).unwrap().is_empty());
    }
}
