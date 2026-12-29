use crate::Error;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

pub const MAX_OPAQUE_ID_BYTES: usize = 128;

macro_rules! text_id {
    ($limit:expr; $($name:ident),+ $(,)?) => {$ (
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);
        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, Error> { Self::try_from(value.into()) }
            pub fn as_str(&self) -> &str { &self.0 }
        }
        impl TryFrom<String> for $name {
            type Error = Error;
            fn try_from(value: String) -> Result<Self, Error> {
                if value.is_empty() || value.contains('\0') { return Err(Error::Invalid(concat!(stringify!($name), " must be nonempty and NUL-free"))); }
                if value.len() > $limit { return Err(Error::Invalid(concat!(stringify!($name), " exceeds its byte limit"))); }
                Ok(Self(value))
            }
        }
        impl From<$name> for String { fn from(value: $name) -> Self { value.0 } }
    )+};
}
text_id!(MAX_OPAQUE_ID_BYTES; RequestId, BootId, ClientId, SessionId);
text_id!(crate::MAX_BODY_BYTES; OutputId, PropertyName, FilePath, WorkshopId, PlaylistName);

macro_rules! counter {
    ($($name:ident),+ $(,)?) => {$ (
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub u64);
    )+};
}
counter!(
    Revision,
    ConfigGeneration,
    RequestGeneration,
    BootTimeMs,
    Milliseconds
);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "f64", into = "f64")]
pub struct FiniteNumber(f64);
impl FiniteNumber {
    pub fn new(value: f64) -> Result<Self, Error> {
        Self::try_from(value)
    }
    pub fn get(self) -> f64 {
        self.0
    }
}
impl TryFrom<f64> for FiniteNumber {
    type Error = Error;
    fn try_from(value: f64) -> Result<Self, Error> {
        if !value.is_finite() {
            return Err(Error::Invalid("number must be finite"));
        }
        Ok(Self(value))
    }
}
impl From<FiniteNumber> for f64 {
    fn from(value: FiniteNumber) -> Self {
        value.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientScope {
    pub boot_id: BootId,
    pub client_id: ClientId,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestKey {
    pub scope: ClientScope,
    pub request_id: RequestId,
}
/// The server issues and validates this lease. Time is monotonic milliseconds
/// since this boot; clients must not use a wall clock to validate it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientLease {
    pub scope: ClientScope,
    pub expires_at: BootTimeMs,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dimensions {
    pub width: NonZeroU32,
    pub height: NonZeroU32,
}
/// One project, without a recursive playlist selection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectSource {
    Path { path: FilePath },
    Workshop { id: WorkshopId },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WallpaperSource {
    Path {
        path: FilePath,
    },
    Workshop {
        id: WorkshopId,
    },
    /// Select by name from this official config.json catalog. Resolve each item
    /// separately; this is not a reference to the playlist's first wallpaper.
    Playlist {
        name: PlaylistName,
        catalog_path: FilePath,
        /// An explicitly selected starting project; the named playlist continues
        /// afterwards. None starts from the catalog selection. This is not a
        /// cached first item and must not be filled by resolving the playlist.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initial_project: Option<ProjectSource>,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PropertyValue {
    Bool { value: bool },
    Number { value: FiniteNumber },
    Text { value: String },
    Color { rgba: [FiniteNumber; 4] },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Property {
    pub name: PropertyName,
    pub value: PropertyValue,
}
/// CLI strings interpreted using each project's property definitions. Only
/// existing keys apply; unknown keys are ignored, including on playlist advance.
/// These values must never be reclassified as typed Text without interpretation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawProperty {
    pub name: PropertyName,
    pub value: String,
}

/// A GL-free metadata query. Raw CLI values are interpreted by project definitions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectQuery {
    pub caller_directory: FilePath,
    pub source: ProjectSource,
    pub assets_override: Option<FilePath>,
    pub raw_properties: Vec<RawProperty>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SelectionOverrides {
    /// Names of playback and presentation options explicitly supplied for this selection.
    pub explicit_options: std::collections::BTreeSet<String>,
    /// Remove saved overrides for these properties and use the author's defaults.
    pub reset_properties: Vec<PropertyName>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "WallpaperInput")]
pub struct Wallpaper {
    pub source: WallpaperSource,
    /// Catalog identity for a resolved path or the initial project in a playlist.
    pub workshop_id: Option<WorkshopId>,
    pub properties: Vec<Property>,
    pub raw_properties: Vec<RawProperty>,
    pub overrides: Box<SelectionOverrides>,
    pub playback: crate::PlaybackOptions,
    pub presentation: crate::PresentationOptions,
    pub assets_override: Option<FilePath>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WallpaperInput {
    source: WallpaperSource,
    #[serde(default)]
    workshop_id: Option<WorkshopId>,
    properties: Vec<Property>,
    #[serde(default)]
    raw_properties: Vec<RawProperty>,
    #[serde(default)]
    playback: crate::PlaybackOptions,
    #[serde(default)]
    explicit_options: std::collections::BTreeSet<String>,
    #[serde(default)]
    reset_properties: Vec<PropertyName>,
    #[serde(default)]
    presentation: crate::PresentationOptions,
    #[serde(default)]
    assets_override: Option<FilePath>,
}
impl TryFrom<WallpaperInput> for Wallpaper {
    type Error = Error;
    fn try_from(input: WallpaperInput) -> Result<Self, Error> {
        let value = Self {
            source: input.source,
            workshop_id: input.workshop_id,
            properties: input.properties,
            raw_properties: input.raw_properties,
            overrides: Box::new(SelectionOverrides {
                explicit_options: input.explicit_options,
                reset_properties: input.reset_properties,
            }),
            playback: input.playback,
            presentation: input.presentation,
            assets_override: input.assets_override,
        };
        validate_wallpaper(&value)?;
        Ok(value)
    }
}
impl Wallpaper {
    /// Validate locally constructed settings before reserving a request generation.
    pub fn validate(&self) -> Result<(), Error> {
        validate_wallpaper(self)
    }
    /// A source with no overrides and the legacy CLI playback/presentation defaults.
    pub fn new(source: WallpaperSource) -> Self {
        Self {
            source,
            workshop_id: None,
            properties: vec![],
            raw_properties: vec![],
            overrides: Default::default(),
            playback: Default::default(),
            presentation: Default::default(),
            assets_override: None,
        }
    }
}
impl Serialize for Wallpaper {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{Error as _, SerializeStruct};
        validate_wallpaper(self).map_err(S::Error::custom)?;
        let mut state = serializer.serialize_struct(
            "Wallpaper",
            6 + usize::from(self.workshop_id.is_some())
                + usize::from(!self.overrides.explicit_options.is_empty())
                + usize::from(!self.overrides.reset_properties.is_empty()),
        )?;
        state.serialize_field("source", &self.source)?;
        if let Some(id) = &self.workshop_id {
            state.serialize_field("workshop_id", id)?;
        }
        state.serialize_field("properties", &self.properties)?;
        state.serialize_field("raw_properties", &self.raw_properties)?;
        if !self.overrides.explicit_options.is_empty() {
            state.serialize_field("explicit_options", &self.overrides.explicit_options)?;
        }
        if !self.overrides.reset_properties.is_empty() {
            state.serialize_field("reset_properties", &self.overrides.reset_properties)?;
        }
        state.serialize_field("playback", &self.playback)?;
        state.serialize_field("presentation", &self.presentation)?;
        state.serialize_field("assets_override", &self.assets_override)?;
        state.end()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    AcquireClient {},
    Status {},
    Result {
        target: RequestKey,
    },
    /// Atomically obtain a snapshot and subscribe to subsequent revisions.
    Resync {},
    Select {
        target: SelectionTarget,
        wallpaper: Wallpaper,
    },
    Stop {
        targets: Targets,
    },
    Resume {
        targets: Targets,
    },
    Cancel {
        target: RequestKey,
    },
    /// Apply the latest saved configuration to these outputs.
    Retry {
        targets: Targets,
    },
    /// Retry saving an already applied request, only if its generation is current.
    RetrySave {
        target: RequestKey,
        generation: RequestGeneration,
    },
    Window {
        wallpaper: Wallpaper,
        geometry: WindowGeometry,
    },
    Screenshot {
        wallpaper: Wallpaper,
        at_ms: Milliseconds,
        output_path: FilePath,
        size: Dimensions,
    },
    ListProperties {
        query: ProjectQuery,
    },
    DumpStructure {
        query: ProjectQuery,
    },
    SetProperties {
        targets: Targets,
        properties: Vec<Property>,
    },
    SetProperty {
        targets: Targets,
        property: RawProperty,
    },
    /// This connection owns the preview; disconnect must reclaim it.
    OpenPreview {
        wallpaper: Wallpaper,
        size: Dimensions,
        #[serde(default = "default_muted")]
        muted: bool,
    },
    ClosePreview {
        session_id: SessionId,
    },
    ResizePreview {
        session_id: SessionId,
        size: Dimensions,
    },
    /// Return an image lease, then obtain the newest unread image if available.
    PreviewFrame {
        session_id: SessionId,
        release: Option<PreviewFrameId>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewFrameId {
    pub generation: u64,
    pub sequence: u64,
}

/// Read-only RGBA8 image storage. Open the path while this lease is held and
/// release the lease only after the image is no longer being read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewFrame {
    pub id: PreviewFrameId,
    pub path: FilePath,
    pub size: Dimensions,
    pub stride: u32,
    pub top_left: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Targets {
    All {},
    Outputs { outputs: Vec<OutputId> },
}

impl Operation {
    pub fn requires_scope(&self) -> bool {
        !matches!(
            self,
            Self::AcquireClient {} | Self::Status {} | Self::Result { .. } | Self::Resync {}
        )
    }
    pub(crate) fn validate(&self) -> Result<(), Error> {
        match self {
            Self::Select { target, wallpaper } => {
                validate_outputs(target.outputs())?;
                validate_wallpaper(wallpaper)?;
            }
            Self::Stop { targets } | Self::Resume { targets } | Self::Retry { targets } => {
                validate_targets(targets)?
            }
            Self::Screenshot { wallpaper, .. } => {
                validate_project_source(&wallpaper.source)?;
                validate_wallpaper(wallpaper)?;
            }
            Self::ListProperties { query } | Self::DumpStructure { query } => {
                let absolute = |path: &FilePath| path.as_str().starts_with('/');
                if !absolute(&query.caller_directory)
                    || query.assets_override.as_ref().is_some_and(|p| !absolute(p))
                    || matches!(&query.source, ProjectSource::Path { path } if !absolute(path))
                {
                    return Err(Error::Invalid("query paths must be absolute"));
                }
                validate_raw_properties(&query.raw_properties, std::collections::BTreeSet::new())?;
            }
            Self::Window { wallpaper, .. } | Self::OpenPreview { wallpaper, .. } => {
                validate_wallpaper(wallpaper)?
            }
            Self::SetProperties {
                targets,
                properties,
            } => {
                validate_targets(targets)?;
                validate_properties(properties)?;
            }
            Self::SetProperty { targets, property } => {
                validate_targets(targets)?;
                validate_raw_properties(std::slice::from_ref(property), Default::default())?;
            }
            _ => {}
        }
        Ok(())
    }
}
fn validate_outputs(outputs: &[OutputId]) -> Result<(), Error> {
    if outputs.is_empty() {
        return Err(Error::Invalid("output set must be nonempty"));
    }
    let unique: std::collections::BTreeSet<_> = outputs.iter().collect();
    if unique.len() != outputs.len() {
        return Err(Error::Invalid("duplicate output"));
    }
    Ok(())
}
fn validate_targets(targets: &Targets) -> Result<(), Error> {
    if let Targets::Outputs { outputs } = targets {
        validate_outputs(outputs)?;
    }
    Ok(())
}
fn validate_properties(properties: &[Property]) -> Result<(), Error> {
    let unique: std::collections::BTreeSet<_> = properties.iter().map(|p| &p.name).collect();
    if unique.len() != properties.len() {
        return Err(Error::Invalid("duplicate property"));
    }
    Ok(())
}
fn validate_wallpaper(wallpaper: &Wallpaper) -> Result<(), Error> {
    if let Some(id) = &wallpaper.workshop_id
        && (!id.as_str().bytes().all(|byte| byte.is_ascii_digit())
            || id.as_str().parse::<std::num::NonZeroU64>().is_err())
    {
        return Err(Error::Invalid(
            "workshop_id must be a positive Steam Workshop ID",
        ));
    }
    if wallpaper.overrides.explicit_options.iter().any(|name| {
        !matches!(
            name.as_str(),
            "fps"
                | "idle_fps_limit"
                | "web_render_scale"
                | "hwdec"
                | "video_decode_size"
                | "layer"
                | "pause_on_fullscreen"
                | "fullscreen_pause_only_active"
                | "fullscreen_pause_per_output"
                | "fullscreen_release_resources"
                | "low_vram"
                | "fullscreen_pause_ignore_app_ids"
                | "audio_enabled"
                | "volume"
                | "automute"
                | "audio_processing"
                | "mouse_enabled"
                | "parallax_enabled"
                | "particles_enabled"
                | "limit_scene_buffers"
                | "mouse_trails_enabled"
                | "dump_structure"
                | "render_debug"
                | "scaling"
                | "clamp"
        )
    }) {
        return Err(Error::Invalid(
            "unknown explicit playback or presentation option",
        ));
    }
    let mut reset_names = std::collections::BTreeSet::new();
    for name in &wallpaper.overrides.reset_properties {
        if !reset_names.insert(name)
            || wallpaper.properties.iter().any(|p| &p.name == name)
            || wallpaper.raw_properties.iter().any(|p| &p.name == name)
        {
            return Err(Error::Invalid("duplicate reset or changed property"));
        }
    }
    validate_properties(&wallpaper.properties)?;
    wallpaper.playback.validate()?;
    validate_raw_properties(
        &wallpaper.raw_properties,
        wallpaper.properties.iter().map(|p| &p.name).collect(),
    )
}
fn validate_raw_properties<'a>(
    raw: &'a [RawProperty],
    mut names: std::collections::BTreeSet<&'a PropertyName>,
) -> Result<(), Error> {
    if raw.len() > crate::MAX_BODY_BYTES {
        return Err(Error::Invalid("too many raw properties"));
    }
    for property in raw {
        if !names.insert(&property.name) {
            return Err(Error::Invalid("duplicate typed or raw property"));
        }
        if property.value.contains('\0') || property.value.len() > crate::MAX_BODY_BYTES {
            return Err(Error::Invalid("invalid raw property value"));
        }
    }
    crate::playback::validate_option_size(&raw)
}

fn validate_project_source(source: &WallpaperSource) -> Result<(), Error> {
    if matches!(source, WallpaperSource::Playlist { .. }) {
        return Err(Error::Invalid(
            "operation requires one wallpaper, not a playlist",
        ));
    }
    Ok(())
}

fn default_muted() -> bool {
    true
}

/// Pixel position in the output coordinate system; negative coordinates are valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowGeometry {
    pub position: Option<Position>,
    pub size: Dimensions,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SelectionTarget {
    /// One independent session per output, even with the same wallpaper.
    Independent { outputs: Vec<OutputId> },
    /// One session updating and emitting audio once across all listed outputs.
    Span { outputs: Vec<OutputId> },
}
impl SelectionTarget {
    pub fn outputs(&self) -> &[OutputId] {
        match self {
            Self::Independent { outputs } | Self::Span { outputs } => outputs,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub target: SelectionTarget,
    pub wallpaper: Wallpaper,
}
