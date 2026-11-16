pub mod playback;

use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TimeUnit {
    Seconds,
    #[default]
    Minutes,
    Hours,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaylistDelay {
    pub value: u32,
    pub unit: TimeUnit,
}
impl PlaylistDelay {
    pub fn duration(self) -> Duration {
        Duration::from_secs(
            u64::from(self.value)
                * match self.unit {
                    TimeUnit::Seconds => 1,
                    TimeUnit::Minutes => 60,
                    TimeUnit::Hours => 3600,
                },
        )
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PlaylistOrder {
    #[default]
    Sequential,
    Random,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistSettings {
    pub delay: PlaylistDelay,
    /// Kept verbatim: scheduling policies other than timer are for the runtime to validate.
    pub mode: String,
    pub order: PlaylistOrder,
    pub update_on_pause: bool,
    pub video_sequence: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaylistOrigin {
    General,
    SelectedWallpaper(String),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistDefinition {
    pub name: String,
    pub items: Vec<PathBuf>,
    pub settings: PlaylistSettings,
    pub origin: PlaylistOrigin,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistDiagnostic {
    pub location: String,
    pub message: String,
}
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PlaylistCatalog {
    pub playlists: BTreeMap<String, PlaylistDefinition>,
    /// Malformed definitions and missing items are skipped with diagnostics, never silently.
    pub diagnostics: Vec<PlaylistDiagnostic>,
}
#[derive(Deserialize)]
#[serde(default)]
struct SettingsInput {
    delay: u32,
    timeunit: TimeUnit,
    mode: String,
    order: PlaylistOrder,
    updateonpause: bool,
    videosequence: bool,
}
impl Default for SettingsInput {
    fn default() -> Self {
        Self {
            delay: 60,
            timeunit: TimeUnit::Minutes,
            mode: "timer".into(),
            order: PlaylistOrder::Sequential,
            updateonpause: false,
            videosequence: false,
        }
    }
}
impl From<SettingsInput> for PlaylistSettings {
    fn from(s: SettingsInput) -> Self {
        Self {
            delay: PlaylistDelay {
                value: s.delay,
                unit: s.timeunit,
            },
            mode: s.mode,
            order: s.order,
            update_on_pause: s.updateonpause,
            video_sequence: s.videosequence,
        }
    }
}

/// Normalize official Windows-style item paths to absolute Linux paths.
/// A regular file names its containing wallpaper directory. Missing paths stay missing.
pub fn normalize_item_path(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() {
        return None;
    }
    let raw = raw
        .strip_prefix("\\\\?\\")
        .unwrap_or(raw)
        .replace('\\', "/");
    let raw = if raw.as_bytes().get(1) == Some(&b':') {
        &raw[2..]
    } else {
        &raw
    };
    if raw.is_empty() {
        return None;
    }
    let mut path = PathBuf::from("/");
    for part in Path::new(raw).components() {
        match part {
            Component::Normal(p) => path.push(p),
            Component::ParentDir => {
                path.pop();
            }
            _ => {}
        }
    }
    if path.is_file() {
        path.pop();
    }
    Some(path)
}
impl PlaylistCatalog {
    pub fn load(path: &Path) -> io::Result<Self> {
        Self::parse(&fs::read_to_string(path)?)
    }
    pub fn parse(json: &str) -> io::Result<Self> {
        let root: serde_json::Value = serde_json::from_str(json)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let user = root
            .get("steamuser")
            .and_then(|v| v.as_object())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "missing or invalid steamuser object",
                )
            })?;
        let mut result = Self::default();
        if let Some(general) = user.get("general") {
            if !general.is_object() {
                result.warn("general", "expected object");
            }
            if let Some(playlists) = general.get("playlists") {
                match playlists {
                    serde_json::Value::Array(entries) => {
                        for (i, entry) in entries.iter().enumerate() {
                            result.add(
                                entry,
                                "",
                                PlaylistOrigin::General,
                                &format!("general.playlists[{i}]"),
                            );
                        }
                    }
                    serde_json::Value::Object(entries) => {
                        for (key, entry) in entries {
                            result.add(
                                entry,
                                "",
                                PlaylistOrigin::General,
                                &format!("general.playlists.{key}"),
                            );
                        }
                    }
                    _ => result.warn("general.playlists", "expected array or object"),
                }
            }
        }
        if let Some(config) = user.get("wallpaperconfig") {
            if !config.is_object() {
                result.warn("wallpaperconfig", "expected object");
            }
            if let Some(selected) = config.get("selectedwallpapers") {
                if let Some(entries) = selected.as_object() {
                    for (key, entry) in entries {
                        let location = format!("wallpaperconfig.selectedwallpapers.{key}");
                        if !entry.is_object() {
                            result.warn(&location, "expected object");
                        }
                        if let Some(playlist) = entry.get("playlist") {
                            result.add(
                                playlist,
                                key,
                                PlaylistOrigin::SelectedWallpaper(key.clone()),
                                &location,
                            );
                        }
                    }
                } else {
                    result.warn("wallpaperconfig.selectedwallpapers", "expected object");
                }
            }
        }
        Ok(result)
    }
    fn warn(&mut self, location: &str, message: impl Into<String>) {
        self.diagnostics.push(PlaylistDiagnostic {
            location: location.into(),
            message: message.into(),
        });
    }
    fn add(
        &mut self,
        value: &serde_json::Value,
        fallback: &str,
        origin: PlaylistOrigin,
        location: &str,
    ) {
        let Some(object) = value.as_object() else {
            self.warn(location, "playlist must be an object");
            return;
        };
        let name = match object.get("name") {
            None => fallback,
            Some(serde_json::Value::String(name)) => {
                if name.is_empty() {
                    fallback
                } else {
                    name
                }
            }
            _ => {
                self.warn(location, "playlist name must be a string");
                return;
            }
        };
        if name.is_empty() {
            self.warn(location, "playlist name missing");
            return;
        }
        let settings = match object.get("settings") {
            None => SettingsInput::default(),
            Some(settings) if !settings.is_object() => {
                self.warn(location, "playlist settings must be an object");
                return;
            }
            Some(settings) => match serde_json::from_value::<SettingsInput>(settings.clone()) {
                Ok(settings) => settings,
                Err(e) => {
                    self.warn(location, format!("invalid playlist settings: {e}"));
                    return;
                }
            },
        };
        let Some(items) = object.get("items").and_then(|v| v.as_array()) else {
            self.warn(location, "missing items array");
            return;
        };
        let mut resolved = vec![];
        for (index, item) in items.iter().enumerate() {
            let item_location = format!("{location}.items[{index}]");
            let Some(raw) = item.as_str() else {
                self.warn(&item_location, "item must be a string");
                continue;
            };
            let Some(path) = normalize_item_path(raw) else {
                self.warn(&item_location, "empty path");
                continue;
            };
            if !path.is_dir() {
                self.warn(
                    &item_location,
                    format!("item not found or not a directory: {}", path.display()),
                );
                continue;
            }
            resolved.push(path);
        }
        if resolved.is_empty() {
            self.warn(location, "no usable playlist items");
            return;
        }
        self.playlists.insert(
            name.into(),
            PlaylistDefinition {
                name: name.into(),
                items: resolved,
                settings: settings.into(),
                origin,
            },
        );
    }
}
