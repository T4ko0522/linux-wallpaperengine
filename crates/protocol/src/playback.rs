//! Per-wallpaper options. Omitted options use the legacy CLI defaults, never
//! the unrelated runtime settings (budgets, fade duration or autostart).
use crate::{Error, MAX_BODY_BYTES};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct FrameRate(u32);
impl FrameRate {
    pub fn new(value: u32) -> Result<Self, Error> {
        if value == 0 || value > i32::MAX as u32 {
            return Err(Error::Invalid("fps must be between 1 and 2147483647"));
        }
        Ok(Self(value))
    }
    pub fn get(self) -> u32 {
        self.0
    }
}
impl TryFrom<u32> for FrameRate {
    type Error = Error;
    fn try_from(value: u32) -> Result<Self, Error> {
        Self::new(value)
    }
}
impl From<FrameRate> for u32 {
    fn from(value: FrameRate) -> Self {
        value.0
    }
}

/// Web rendering resolution as a percentage of the output pixel dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct WebRenderScale(u32);
impl WebRenderScale {
    pub fn new(value: u32) -> Result<Self, Error> {
        if !(1..=100).contains(&value) {
            return Err(Error::Invalid("web render scale must be between 1 and 100"));
        }
        Ok(Self(value))
    }
    pub fn get(self) -> u32 {
        self.0
    }
    /// Scale a positive output pixel dimension, rounding upward.
    pub fn scale_dimension(self, dimension: u32) -> u32 {
        (u64::from(dimension) * u64::from(self.0))
            .div_ceil(100)
            .max(1) as u32
    }
}
impl TryFrom<u32> for WebRenderScale {
    type Error = Error;
    fn try_from(value: u32) -> Result<Self, Error> {
        Self::new(value)
    }
}
impl From<WebRenderScale> for u32 {
    fn from(value: WebRenderScale) -> Self {
        value.0
    }
}

/// Legacy sound volume, 0..=128; not a percentage or a session fade gain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct Volume(u8);
impl Volume {
    pub fn new(value: u8) -> Result<Self, Error> {
        if value > 128 {
            return Err(Error::Invalid("volume must be between 0 and 128"));
        }
        Ok(Self(value))
    }
    pub fn get(self) -> u8 {
        self.0
    }
}
impl TryFrom<u8> for Volume {
    type Error = Error;
    fn try_from(value: u8) -> Result<Self, Error> {
        Self::new(value)
    }
}
impl From<Volume> for u8 {
    fn from(value: Volume) -> Self {
        value.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HardwareDecoder {
    Auto,
    NvdecCopy,
    No,
}
/// Resolution policy for standalone Video wallpapers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoDecodeSize {
    #[default]
    Original,
    Output,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    Background,
    Bottom,
    Top,
    Overlay,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scaling {
    Default,
    Stretch,
    Fit,
    #[default]
    Fill,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Clamp {
    #[default]
    Clamp,
    Border,
    Repeat,
}
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PresentationOptions {
    pub scaling: Scaling,
    pub clamp: Clamp,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RenderDebug {
    BaseOnly {},
    NoSolidFinal {},
    PassLog {},
    Object { id: i32 },
    SkipObject { id: i32 },
    SkipEffect { id: i32 },
}

/// Free VRAM thresholds and continuous dwell times for desktop playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LowVramPolicy {
    pub enabled: bool,
    pub suspend_below_mib: u32,
    pub suspend_after_secs: u32,
    pub resume_at_mib: u32,
    pub resume_after_secs: u32,
}

impl Default for LowVramPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            suspend_below_mib: 2048,
            suspend_after_secs: 5,
            resume_at_mib: 5120,
            resume_after_secs: 30,
        }
    }
}

impl LowVramPolicy {
    pub fn validate(self) -> Result<(), Error> {
        if self.suspend_below_mib == 0 || self.resume_at_mib <= self.suspend_below_mib {
            return Err(Error::Invalid(
                "VRAM thresholds must be positive and the resume threshold must exceed the suspend threshold",
            ));
        }
        if self.suspend_after_secs == 0 || self.resume_after_secs == 0 {
            return Err(Error::Invalid(
                "VRAM suspend and resume delays must be positive",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlaybackOptions {
    pub idle_fps_limit: bool,
    pub fps: FrameRate,
    pub web_render_scale: WebRenderScale,
    pub hwdec: HardwareDecoder,
    pub video_decode_size: VideoDecodeSize,
    pub layer: Layer,
    pub pause_on_fullscreen: bool,
    pub fullscreen_pause_only_active: bool,
    pub fullscreen_pause_per_output: bool,
    pub fullscreen_release_resources: bool,
    pub low_vram: LowVramPolicy,
    /// Case-insensitive substring matches against Wayland app_id; empty patterns have no effect.
    pub fullscreen_pause_ignore_app_ids: Vec<String>,
    pub audio_enabled: bool,
    pub volume: Volume,
    pub automute: bool,
    pub audio_processing: bool,
    pub mouse_enabled: bool,
    pub parallax_enabled: bool,
    pub particles_enabled: bool,
    pub limit_scene_buffers: bool,
    pub mouse_trails_enabled: bool,
    pub dump_structure: bool,
    pub render_debug: Vec<RenderDebug>,
}
impl Default for PlaybackOptions {
    fn default() -> Self {
        Self {
            idle_fps_limit: false,
            fps: FrameRate(30),
            web_render_scale: WebRenderScale(100),
            hwdec: HardwareDecoder::Auto,
            video_decode_size: VideoDecodeSize::Original,
            layer: Layer::Bottom,
            pause_on_fullscreen: true,
            fullscreen_pause_only_active: false,
            fullscreen_pause_per_output: false,
            fullscreen_release_resources: false,
            low_vram: LowVramPolicy::default(),
            fullscreen_pause_ignore_app_ids: vec![],
            audio_enabled: true,
            volume: Volume(15),
            automute: true,
            audio_processing: true,
            mouse_enabled: true,
            parallax_enabled: true,
            particles_enabled: true,
            limit_scene_buffers: false,
            mouse_trails_enabled: true,
            dump_structure: false,
            render_debug: vec![],
        }
    }
}
impl PlaybackOptions {
    pub fn validate(&self) -> Result<(), Error> {
        self.low_vram.validate()?;
        // A wire body cannot contain more entries than bytes. Use the existing
        // protocol budget rather than inventing a smaller product-specific cap.
        if self.fullscreen_pause_ignore_app_ids.len() > MAX_BODY_BYTES
            || self.render_debug.len() > MAX_BODY_BYTES
        {
            return Err(Error::Invalid("too many playback options"));
        }
        for pattern in &self.fullscreen_pause_ignore_app_ids {
            if pattern.contains('\0') || pattern.len() > MAX_BODY_BYTES {
                return Err(Error::Invalid("invalid fullscreen app_id pattern"));
            }
        }
        validate_option_size(self)
    }
}

/// Bound serialized option bytes without allocating an intermediate JSON buffer.
pub(crate) fn validate_option_size(value: &impl Serialize) -> Result<(), Error> {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > MAX_BODY_BYTES - self.0 {
                return Err(std::io::Error::other("options exceed protocol byte limit"));
            }
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Counter(0), value).map_err(Error::Json)
}
