use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read},
    num::NonZeroU32,
    path::Path,
};
use wallpaperengine_app::render::scene_backend::SceneCatalog;
use wallpaperengine_protocol::{
    Dimensions, FilePath, Layer, MAX_BODY_BYTES, Operation, OutputId, PlaybackOptions,
    PlaylistName, PresentationOptions, RawProperty, SelectionTarget, Targets, Wallpaper,
    WallpaperSource, WindowGeometry,
};

const FILE_NAME: &str = "gui.json";
const MAX_SPAN_OUTPUTS: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DisplayMode {
    #[default]
    Single,
    Span,
    Window,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct PlaybackPreferences {
    #[serde(skip_serializing)]
    pub(crate) playback: PlaybackOptions,
    #[serde(skip_serializing)]
    pub(crate) presentation: PresentationOptions,
    pub(crate) assets_override: Option<FilePath>,
    #[serde(skip_serializing)]
    pub(crate) audio_processing: Option<bool>,
    pub(crate) mode: DisplayMode,
    pub(crate) output: Option<OutputId>,
    pub(crate) span_outputs: Vec<OutputId>,
    pub(crate) window: WindowGeometry,
    pub(crate) playlist: Option<PlaylistName>,
}

impl Default for PlaybackPreferences {
    fn default() -> Self {
        Self {
            playback: PlaybackOptions {
                layer: Layer::Background,
                pause_on_fullscreen: false,
                automute: false,
                mouse_enabled: false,
                ..Default::default()
            },
            presentation: PresentationOptions::default(),
            assets_override: None,
            audio_processing: None,
            mode: DisplayMode::Single,
            output: None,
            span_outputs: vec![],
            window: WindowGeometry {
                position: None,
                size: Dimensions {
                    width: NonZeroU32::new(1280).unwrap(),
                    height: NonZeroU32::new(720).unwrap(),
                },
            },
            playlist: None,
        }
    }
}

impl PlaybackPreferences {
    pub(crate) fn load_from(directory: &Path) -> io::Result<Self> {
        let file = match File::open(directory.join(FILE_NAME)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take((MAX_BODY_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_BODY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Playback settings are too large.",
            ));
        }
        let preferences: Self = serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        preferences
            .validate()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(preferences)
    }

    pub(crate) fn save_to(
        &self,
        directory: &Path,
    ) -> io::Result<crate::preferences_file::SavedValue<()>> {
        self.validate()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        if bytes.len() > MAX_BODY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Playback settings are too large.",
            ));
        }
        Self::load_from(directory).map_err(|error| {
            io::Error::new(error.kind(), format!("Cannot overwrite unreadable {FILE_NAME}. Repair or remove the file before saving. {error}"))
        })?;
        crate::preferences_file::save(directory, FILE_NAME, &bytes)
    }

    fn validate(&self) -> Result<(), String> {
        if self.playback.fps.get() > SceneCatalog::MAX_PRODUCT_FPS {
            return Err(format!(
                "Frame rate limit must be between 1 and {} FPS.",
                SceneCatalog::MAX_PRODUCT_FPS
            ));
        }
        match self.mode {
            DisplayMode::Single => {}
            DisplayMode::Span => self.validate_span()?,
            DisplayMode::Window => self.validate_window()?,
        }
        if self
            .assets_override
            .as_ref()
            .is_some_and(|path| !Path::new(path.as_str()).is_absolute())
        {
            return Err("The assets folder path must be absolute.".into());
        }
        Ok(())
    }

    pub(crate) fn wallpaper(
        &self,
        source: WallpaperSource,
        web: bool,
        properties: Vec<RawProperty>,
    ) -> Wallpaper {
        let mut wallpaper = Wallpaper::new(source);
        wallpaper.raw_properties = properties;
        wallpaper.playback = self.playback.clone();
        wallpaper.playback.audio_processing = self.audio_processing.unwrap_or(!web);
        wallpaper.presentation = self.presentation.clone();
        wallpaper.assets_override = self.assets_override.clone();
        wallpaper
    }

    pub(crate) fn operation(
        &self,
        wallpaper: Wallpaper,
        fallback_output: Option<&OutputId>,
    ) -> Result<Operation, String> {
        wallpaper.validate().map_err(|error| error.to_string())?;
        if self.mode == DisplayMode::Window {
            self.validate_window()?;
            Ok(Operation::Window {
                wallpaper,
                geometry: self.window,
            })
        } else {
            Ok(Operation::Select {
                target: self.selection_target(fallback_output)?,
                wallpaper,
            })
        }
    }

    pub(crate) fn desktop_targets(
        &self,
        fallback_output: Option<&OutputId>,
    ) -> Result<Targets, String> {
        let outputs = match self.selection_target(fallback_output)? {
            SelectionTarget::Independent { outputs } | SelectionTarget::Span { outputs } => outputs,
        };
        Ok(Targets::Outputs { outputs })
    }

    fn selection_target(
        &self,
        fallback_output: Option<&OutputId>,
    ) -> Result<SelectionTarget, String> {
        match self.mode {
            DisplayMode::Single => {
                let output = self
                    .output
                    .as_ref()
                    .or(fallback_output)
                    .ok_or("Choose an output for single-output playback.")?;
                Ok(SelectionTarget::Independent {
                    outputs: vec![output.clone()],
                })
            }
            DisplayMode::Span => {
                self.validate_span()?;
                Ok(SelectionTarget::Span {
                    outputs: self.span_outputs.clone(),
                })
            }
            DisplayMode::Window => Err("This action requires a desktop output.".into()),
        }
    }

    fn validate_span(&self) -> Result<(), String> {
        if self.span_outputs.len() < 2 {
            return Err("Choose at least two outputs for spanning playback.".into());
        }
        if self.span_outputs.len() > MAX_SPAN_OUTPUTS {
            return Err(format!(
                "Choose up to {MAX_SPAN_OUTPUTS} outputs for spanning playback."
            ));
        }
        let unique: BTreeSet<_> = self.span_outputs.iter().collect();
        if unique.len() != self.span_outputs.len() {
            return Err("Each output may be selected only once.".into());
        }
        Ok(())
    }

    fn validate_window(&self) -> Result<(), String> {
        let size = self.window.size;
        if u16::try_from(size.width.get()).is_err() || u16::try_from(size.height.get()).is_err() {
            return Err("Window width and height must be between 1 and 65,535 pixels.".into());
        }
        if self.window.position.is_some_and(|position| {
            i16::try_from(position.x).is_err() || i16::try_from(position.y).is_err()
        }) {
            return Err(
                "Window X and Y positions must be between -32,768 and 32,767 pixels.".into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wallpaperengine_protocol::Scaling;

    #[test]
    fn gui_state_does_not_persist_engine_playback_settings() {
        let directory = tempfile::tempdir().unwrap();
        let mut preferences = PlaybackPreferences::default();
        preferences.playback.fps = wallpaperengine_protocol::FrameRate::new(48).unwrap();
        preferences.save_to(directory.path()).unwrap();
        let state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(directory.path().join("gui.json")).unwrap())
                .unwrap();
        assert!(state.get("playback").is_none());
        assert!(state.get("presentation").is_none());
        assert!(state.get("audio_processing").is_none());
        assert_eq!(state["mode"], "single");
    }

    #[test]
    fn rejects_frame_rates_the_playback_engine_cannot_apply() {
        let directory = tempfile::tempdir().unwrap();
        let mut preferences = PlaybackPreferences::default();
        let maximum = SceneCatalog::MAX_PRODUCT_FPS;
        preferences.playback.fps = wallpaperengine_protocol::FrameRate::new(maximum).unwrap();
        preferences.save_to(directory.path()).unwrap();

        preferences.playback.fps = wallpaperengine_protocol::FrameRate::new(maximum + 1).unwrap();
        assert!(preferences.save_to(directory.path()).is_err());
        assert_eq!(
            PlaybackPreferences::load_from(directory.path())
                .unwrap()
                .playback
                .fps
                .get(),
            PlaybackPreferences::default().playback.fps.get()
        );
    }

    #[test]
    fn defaults_preserve_gui_playback_and_auto_position_the_window() {
        let preferences = PlaybackPreferences::default();
        assert_eq!(preferences.playback.layer, Layer::Background);
        assert_eq!(preferences.presentation.scaling, Scaling::Fill);
        assert!(!preferences.playback.pause_on_fullscreen);
        assert!(!preferences.playback.automute);
        assert!(!preferences.playback.mouse_enabled);
        assert!(preferences.playback.mouse_trails_enabled);
        assert_eq!(preferences.mode, DisplayMode::Single);
        assert_eq!(preferences.window.position, None);
        assert_eq!(preferences.window.size.width.get(), 1280);
        assert_eq!(preferences.window.size.height.get(), 720);
    }

    fn project_wallpaper() -> Wallpaper {
        Wallpaper::new(WallpaperSource::Path {
            path: FilePath::new("/wallpapers/waves").unwrap(),
        })
    }

    #[test]
    fn selects_the_configured_target_for_single_span_and_window() {
        let first = OutputId::new("DP-1").unwrap();
        let second = OutputId::new("HDMI-A-1").unwrap();
        let wallpaper = project_wallpaper();
        let mut preferences = PlaybackPreferences::default();
        assert!(matches!(
            preferences.operation(wallpaper.clone(), Some(&first)),
            Ok(Operation::Select { target: SelectionTarget::Independent { outputs }, .. })
                if outputs == vec![first.clone()]
        ));
        preferences.output = Some(second.clone());
        assert!(matches!(
            preferences.operation(wallpaper.clone(), Some(&first)),
            Ok(Operation::Select { target: SelectionTarget::Independent { outputs }, .. })
                if outputs == vec![second.clone()]
        ));
        preferences.mode = DisplayMode::Span;
        preferences.span_outputs = vec![first.clone(), second.clone()];
        assert!(matches!(
            preferences.operation(wallpaper.clone(), None),
            Ok(Operation::Select { target: SelectionTarget::Span { outputs }, .. })
                if outputs == vec![first, second]
        ));
        preferences.mode = DisplayMode::Window;
        preferences.window.position = Some(wallpaperengine_protocol::Position { x: -800, y: 30 });
        assert_eq!(
            preferences.operation(wallpaper.clone(), None),
            Ok(Operation::Window {
                wallpaper,
                geometry: preferences.window,
            }),
        );
    }

    #[test]
    fn desktop_actions_share_the_selected_outputs_and_reject_incomplete_targets() {
        let first = OutputId::new("DP-1").unwrap();
        let second = OutputId::new("HDMI-A-1").unwrap();
        let mut preferences = PlaybackPreferences::default();
        assert!(preferences.desktop_targets(None).is_err());
        assert_eq!(
            preferences.desktop_targets(Some(&first)).unwrap(),
            Targets::Outputs {
                outputs: vec![first.clone()]
            }
        );

        preferences.mode = DisplayMode::Span;
        preferences.span_outputs = vec![first.clone()];
        assert!(preferences.desktop_targets(None).is_err());
        preferences.span_outputs.push(first.clone());
        assert!(preferences.operation(project_wallpaper(), None).is_err());
        preferences.span_outputs[1] = second.clone();
        assert_eq!(
            preferences.desktop_targets(None).unwrap(),
            Targets::Outputs {
                outputs: vec![first, second]
            }
        );

        preferences.mode = DisplayMode::Window;
        assert!(preferences.desktop_targets(None).is_err());
    }

    #[test]
    fn spanning_respects_the_daemons_sixteen_output_limit() {
        let directory = tempfile::tempdir().unwrap();
        let mut preferences = PlaybackPreferences {
            mode: DisplayMode::Span,
            span_outputs: (1..=16)
                .map(|number| OutputId::new(format!("DP-{number}")).unwrap())
                .collect(),
            ..PlaybackPreferences::default()
        };
        preferences.save_to(directory.path()).unwrap();
        assert!(preferences.operation(project_wallpaper(), None).is_ok());
        assert!(preferences.desktop_targets(None).is_ok());

        preferences
            .span_outputs
            .push(OutputId::new("DP-17").unwrap());
        assert!(preferences.save_to(directory.path()).is_err());
        assert!(preferences.operation(project_wallpaper(), None).is_err());
        assert!(preferences.desktop_targets(None).is_err());
    }

    #[test]
    fn window_geometry_respects_xwayland_limits() {
        use wallpaperengine_protocol::Position;

        let directory = tempfile::tempdir().unwrap();
        let preferences = PlaybackPreferences {
            mode: DisplayMode::Window,
            window: WindowGeometry {
                size: Dimensions {
                    width: NonZeroU32::new(65_535).unwrap(),
                    height: NonZeroU32::new(65_535).unwrap(),
                },
                position: Some(Position {
                    x: -32_768,
                    y: 32_767,
                }),
            },
            ..PlaybackPreferences::default()
        };
        preferences.save_to(directory.path()).unwrap();
        assert!(preferences.operation(project_wallpaper(), None).is_ok());

        let mut too_wide = preferences.clone();
        too_wide.window.size.width = NonZeroU32::new(65_536).unwrap();
        let mut too_tall = preferences.clone();
        too_tall.window.size.height = NonZeroU32::new(65_536).unwrap();
        let mut too_far_left = preferences.clone();
        too_far_left.window.position.as_mut().unwrap().x = -32_769;
        let mut too_far_down = preferences;
        too_far_down.window.position.as_mut().unwrap().y = 32_768;
        for invalid in [too_wide, too_tall, too_far_left, too_far_down] {
            assert!(invalid.save_to(directory.path()).is_err());
            assert!(invalid.operation(project_wallpaper(), None).is_err());
        }
    }

    #[test]
    fn configures_playback_while_preserving_project_source_and_properties() {
        use wallpaperengine_protocol::{Clamp, FrameRate, PropertyName, Volume};

        let mut preferences = PlaybackPreferences::default();
        preferences.playback.fps = FrameRate::new(48).unwrap();
        preferences.playback.volume = Volume::new(64).unwrap();
        preferences.presentation.clamp = Clamp::Repeat;
        preferences.assets_override = Some(FilePath::new("/usr/share/wallpapers/assets").unwrap());
        let source = project_wallpaper().source;
        let properties = vec![RawProperty {
            name: PropertyName::new("speed").unwrap(),
            value: "1.2".into(),
        }];

        let scene = preferences.wallpaper(source.clone(), false, properties.clone());
        let web = preferences.wallpaper(source.clone(), true, vec![]);
        assert_eq!(scene.source, source);
        assert_eq!(scene.raw_properties, properties);
        assert_eq!(scene.playback.fps.get(), 48);
        assert_eq!(scene.playback.volume.get(), 64);
        assert_eq!(scene.presentation.clamp, Clamp::Repeat);
        assert_eq!(scene.assets_override, preferences.assets_override);
        assert!(scene.playback.audio_processing);
        assert!(!web.playback.audio_processing);

        preferences.audio_processing = Some(true);
        assert!(
            preferences
                .wallpaper(source.clone(), true, vec![])
                .playback
                .audio_processing
        );
        preferences.audio_processing = Some(false);
        assert!(
            !preferences
                .wallpaper(source, false, vec![])
                .playback
                .audio_processing
        );
    }

    #[test]
    fn saved_mouse_trails_setting_applies_to_each_wallpaper_selection() {
        let directory = tempfile::tempdir().unwrap();
        let mut preferences = PlaybackPreferences::default();
        preferences.playback.mouse_trails_enabled = false;
        let store = wallpaperengine_runtime::settings::SettingsStore::open(
            directory.path().join("settings"),
        )
        .unwrap();
        crate::Library::default()
            .save_playback_preferences(preferences, directory.path(), &store)
            .unwrap();
        let mut library = crate::Library::default();
        library.load_preferences(directory.path(), &store);
        let restored = library.playback_preferences;
        for path in ["/wallpapers/first", "/wallpapers/second"] {
            let wallpaper = restored.wallpaper(
                WallpaperSource::Path {
                    path: FilePath::new(path).unwrap(),
                },
                false,
                vec![],
            );
            assert!(!wallpaper.playback.mouse_trails_enabled);
            assert!(wallpaper.playback.particles_enabled);
            assert!(wallpaper.playback.parallax_enabled);
            assert!(!wallpaper.playback.mouse_enabled);
        }
    }

    #[test]
    fn saves_playback_preferences_separately_from_theme_and_assignments() {
        use wallpaperengine_protocol::{FrameRate, HardwareDecoder, Position, VideoDecodeSize};

        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            PlaybackPreferences::load_from(directory.path()).unwrap(),
            PlaybackPreferences::default()
        );
        std::fs::write(directory.path().join("settings.json"), b"assignments").unwrap();
        std::fs::write(directory.path().join("gui-theme.json"), b"theme").unwrap();

        let defaults = PlaybackPreferences::default();
        let preferences = PlaybackPreferences {
            mode: DisplayMode::Window,
            window: WindowGeometry {
                position: Some(Position { x: -600, y: 12 }),
                ..defaults.window
            },
            playback: PlaybackOptions {
                hwdec: HardwareDecoder::NvdecCopy,
                video_decode_size: VideoDecodeSize::Output,
                fps: FrameRate::new(60).unwrap(),
                ..defaults.playback
            },
            playlist: Some(PlaylistName::new("Rain").unwrap()),
            audio_processing: Some(true),
            ..defaults
        };
        preferences.save_to(directory.path()).unwrap();

        let restored = PlaybackPreferences::load_from(directory.path()).unwrap();
        assert_eq!(restored.mode, preferences.mode);
        assert_eq!(restored.window, preferences.window);
        assert_eq!(restored.playlist, preferences.playlist);
        assert_eq!(restored.assets_override, preferences.assets_override);
        assert_eq!(restored.playback, PlaybackPreferences::default().playback);
        assert_eq!(
            std::fs::read(directory.path().join("settings.json")).unwrap(),
            b"assignments"
        );
        assert_eq!(
            std::fs::read(directory.path().join("gui-theme.json")).unwrap(),
            b"theme"
        );
    }

    #[test]
    fn invalid_settings_do_not_replace_saved_preferences() {
        let directory = tempfile::tempdir().unwrap();
        let preferences = PlaybackPreferences::default();
        preferences.save_to(directory.path()).unwrap();
        let invalid = PlaybackPreferences {
            assets_override: Some(FilePath::new("relative-assets").unwrap()),
            ..preferences.clone()
        };
        assert_eq!(
            invalid.save_to(directory.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            PlaybackPreferences::load_from(directory.path()).unwrap(),
            preferences
        );
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use std::fs;

    #[test]
    fn unreadable_playback_settings_are_preserved_until_repaired() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE_NAME);
        fs::write(&path, b"{broken").unwrap();
        assert!(
            PlaybackPreferences::default()
                .save_to(directory.path())
                .is_err()
        );
        assert_eq!(fs::read(path).unwrap(), b"{broken");
    }
}
