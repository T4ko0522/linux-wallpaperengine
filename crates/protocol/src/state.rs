use crate::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateCursor {
    pub boot_id: BootId,
    pub revision: Revision,
}
impl StateCursor {
    /// False means the consumer must resync, never guess or replay a mutation.
    pub fn follows(&self, previous: &Self) -> bool {
        self.boot_id == previous.boot_id
            && previous.revision.0.checked_add(1) == Some(self.revision.0)
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub cursor: StateCursor,
    pub config_generation: ConfigGeneration,
    pub outputs: Vec<OutputState>,
    pub sessions: Vec<SessionState>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputState {
    pub output_id: OutputId,
    pub connected: bool,
    pub saved: Option<Assignment>,
    pub displayed: Option<Assignment>,
    pub saved_intent: PlaybackIntent,
    pub current_intent: PlaybackIntent,
    pub request_generation: RequestGeneration,
    pub error: Option<ProtocolError>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionState {
    pub session_id: SessionId,
    pub purpose: SessionPurpose,
    pub outputs: Vec<OutputId>,
    pub lifecycle: Lifecycle,
    pub error: Option<ProtocolError>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackIntent {
    Playing,
    Stopped,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionPurpose {
    Production,
    Window,
    Screenshot,
    Preview,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    Loading,
    Ready,
    Running,
    Paused,
    Stopping,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum TerminalOutcome {
    Success {
        result: SuccessResult,
    },
    Failed {
        error: ProtocolError,
        effect: FailureEffect,
    },
    Cancelled {
        reason: CancellationReason,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SuccessResult {
    Structure {
        structure: String,
    },
    Properties {
        properties: Vec<PropertyDefinition>,
    },
    /// The operation succeeded, but its details exceed the wire message budget.
    DetailsOmitted {},
    Applied {
        generation: ConfigGeneration,
    },
    PropertyUpdated {
        session_id: SessionId,
    },
    SessionOpened {
        session_id: SessionId,
    },
    SessionClosed {},
    PreviewResized {
        session_id: SessionId,
    },
    ScreenshotSaved {
        path: FilePath,
    },
    /// This completes the cancel operation, not the target operation.
    CancelRequested {
        target: RequestKey,
    },
    AlreadyCompleted {
        target: RequestKey,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureEffect {
    Unchanged,
    AppliedNotSaved,
    /// Playback changed and the settings file was replaced, but the directory
    /// could not be synced to confirm the replacement is durable.
    AppliedDurabilityUnknown,
    /// The screenshot file was written before renderer cleanup failed.
    ScreenshotWritten,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancellationReason {
    Requested,
    Superseded,
    Stopped,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum ResultState {
    Pending {},
    Terminal { outcome: TerminalOutcome },
    Unknown { reason: UnknownReason },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownReason {
    BootChanged,
    LeaseExpired,
    NotRetained,
    NotFound,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QueryResult {
    PreviewFrame {
        frame: Option<PreviewFrame>,
    },
    Client {
        lease: ClientLease,
        server_time: BootTimeMs,
    },
    Status {
        snapshot: Snapshot,
    },
    /// Subscription starts after this snapshot; next event must follow its cursor.
    Resynced {
        snapshot: Snapshot,
    },
    Result {
        target: RequestKey,
        result: ResultState,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PropertyDefinition {
    pub name: PropertyName,
    pub label: String,
    pub default: Option<PropertyValue>,
    pub current: Option<PropertyValue>,
    pub constraints: PropertyConstraints,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PropertyConstraints {
    Label {},
    TextInput {},
    UserShortcut {},
    File {},
    Directory {},
    SceneTexture {},
    Bool {},
    Text {},
    Color {},
    Slider {
        min: FiniteNumber,
        max: FiniteNumber,
        step: FiniteNumber,
    },
    Combo {
        options: Vec<ComboOption>,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComboOption {
    pub key: String,
    pub label: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolError {
    pub code: ErrorCode,
    pub message: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    UnsupportedVersion,
    InvalidMessage,
    InvalidArgument,
    UnsupportedOperation,
    Unauthorized,
    InvalidClient,
    ClientExpired,
    BootChanged,
    RequestConflict,
    CapacityExceeded,
    ResourceExhausted,
    NotFound,
    ApplyStarted,
    StaleGeneration,
    LoadFailed,
    SaveFailed,
    /// A settings file replacement is visible, but its durability is unknown.
    DurabilityUnknown,
    Io,
    Internal,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResyncReason {
    RevisionGap,
    NotificationOverflow,
    BootChanged,
}
