use super::*;
use wallpaperengine_protocol::{
    Clamp, FrameRate, HardwareDecoder, Layer, LowVramPolicy, PlaybackOptions, PresentationOptions,
    RenderDebug, Scaling, VideoDecodeSize, Volume, WebRenderScale,
};

// Absence and an explicit value equal to the default have different precedence.
fn specified<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
macro_rules! playback_patch {
    ($($key:ident: $ty:ty),* $(,)?) => {
        #[derive(Default, Clone, Debug, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        struct PlaybackPatch {
            $(
                #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "specified")]
                $key: Option<$ty>,
            )*
        }

        impl PlaybackPatch {
            fn resolve(
                &self,
                local: Option<&Self>,
                temporary: Option<&Wallpaper>,
                read_only: bool,
            ) -> PlaybackOptions {
                let mut options = PlaybackOptions::default();
                $(
                    let saved = local.and_then(|patch| patch.$key.as_ref()).or(self.$key.as_ref());
                    if let Some(w) = temporary.filter(|w| {
                        w.overrides.explicit_options.contains(stringify!($key))
                            && (!read_only || saved.is_none())
                    }) {
                        options.$key = w.playback.$key.clone();
                    } else if let Some(value) = saved {
                        options.$key = value.clone();
                    }
                )*
                options
            }

            fn from_options(options: &PlaybackOptions) -> Self {
                Self { $($key: Some(options.$key.clone()),)* }
            }
        }
    }
}

playback_patch! {
    idle_fps_limit: bool,
    fps: FrameRate,
    web_render_scale: WebRenderScale,
    hwdec: HardwareDecoder,
    video_decode_size: VideoDecodeSize,
    layer: Layer,
    pause_on_fullscreen: bool,
    fullscreen_pause_only_active: bool,
    fullscreen_pause_per_output: bool,
    fullscreen_release_resources: bool,
    low_vram: LowVramPolicy,
    fullscreen_pause_ignore_app_ids: Vec<String>,
    audio_enabled: bool,
    volume: Volume,
    automute: bool,
    audio_processing: bool,
    mouse_enabled: bool,
    parallax_enabled: bool,
    particles_enabled: bool,
    limit_scene_buffers: bool,
    mouse_trails_enabled: bool,
    dump_structure: bool,
    render_debug: Vec<RenderDebug>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Presentation {
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "specified"
    )]
    scaling: Option<Scaling>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "specified"
    )]
    clamp: Option<Clamp>,
}

fn version() -> u32 {
    1
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Output {
    playback: PlaybackPatch,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "specified"
    )]
    scaling: Option<Scaling>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "specified"
    )]
    clamp: Option<Clamp>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "version")]
    version: u32,
    #[serde(default)]
    pub general: GeneralSettings,
    #[serde(default)]
    playback: PlaybackPatch,
    #[serde(default)]
    presentation: Presentation,
    #[serde(default, deserialize_with = "unique_map")]
    outputs: BTreeMap<OutputId, Output>,
    #[serde(skip)]
    pub read_only: bool,
}

fn invalid(e: impl std::fmt::Display) -> StoreError {
    StoreError::Invalid(e.to_string())
}

impl Config {
    pub fn read(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
            .open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(invalid("config must be a regular file"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_DOCUMENT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(StoreError::CapacityExceeded);
        }
        let mut config: Self = serde_json::from_slice(&bytes).map_err(invalid)?;
        config.read_only =
            meta.mode() & 0o222 == 0 || OpenOptions::new().write(true).open(path).is_err();
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(invalid("unsupported config version"));
        }
        self.general.validate()?;
        self.options(None, None)?;
        for key in self.outputs.keys() {
            self.options(Some(key), None)
                .map_err(|e| invalid(format!("outputs.{}: {e}", key.as_str())))?;
        }
        Ok(())
    }
    fn options(
        &self,
        output: Option<&OutputId>,
        temporary: Option<&Wallpaper>,
    ) -> Result<(PlaybackOptions, PresentationOptions)> {
        let local = output.and_then(|id| self.outputs.get(id));
        let options = self
            .playback
            .resolve(local.map(|o| &o.playback), temporary, self.read_only);
        let mut scaling = local.and_then(|o| o.scaling).or(self.presentation.scaling);
        let mut clamp = local.and_then(|o| o.clamp).or(self.presentation.clamp);
        if let Some(w) = temporary {
            if w.overrides.explicit_options.contains("scaling")
                && (!self.read_only || scaling.is_none())
            {
                scaling = Some(w.presentation.scaling);
            }
            if w.overrides.explicit_options.contains("clamp")
                && (!self.read_only || clamp.is_none())
            {
                clamp = Some(w.presentation.clamp);
            }
        }
        if options.fps.get() > 60 {
            return Err(invalid("playback.fps must be between 1 and 60"));
        }
        options.validate().map_err(invalid)?;
        Ok((
            options,
            PresentationOptions {
                scaling: scaling.unwrap_or_default(),
                clamp: clamp.unwrap_or_default(),
            },
        ))
    }

    pub fn resolve(&self, output: Option<&OutputId>) -> (PlaybackOptions, PresentationOptions) {
        self.options(output, None).expect("validated configuration")
    }
}

impl SettingsStore {
    pub(super) fn active_config(&self) -> Result<Config> {
        match self.config() {
            Ok(config) => {
                *self.last_valid.lock().unwrap() = Some(config.clone());
                Ok(config)
            }
            Err(error) => self.last_valid.lock().unwrap().clone().ok_or(error),
        }
    }
    pub fn config(&self) -> Result<Config> {
        match Config::read(&self.config_path) {
            Err(StoreError::Io(e))
                if e.kind() == std::io::ErrorKind::NotFound && !self.config_path.is_symlink() =>
            {
                serde_json::from_str("{}").map_err(invalid)
            }
            result => result,
        }
    }
    pub(super) fn write_config(&self, config: &Config) -> Result<()> {
        config.validate()?;
        if config.read_only || self.config()?.read_only {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "config is read-only",
            )
            .into());
        }
        let path = if self.config_path.is_symlink() {
            self.config_path.canonicalize()?
        } else {
            self.config_path.clone()
        };
        let bytes = serde_json::to_vec_pretty(config).map_err(invalid)?;
        self.write_json(&path, &bytes)?;
        *self.last_valid.lock().unwrap() = Some(config.clone());
        Ok(())
    }
    pub(super) fn write_json(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(StoreError::CapacityExceeded);
        }
        let parent = path.parent().ok_or_else(|| invalid("missing parent"))?;
        fs::create_dir_all(parent)?;
        let staging = parent.join(format!(
            ".lwe-{}-{}.pending",
            std::process::id(),
            path.file_name().unwrap().to_string_lossy()
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staging)?;
        let result = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            fs::rename(&staging, path)?;
            File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(staging);
        }
        result
    }
    pub fn save_playback(
        &self,
        playback: &PlaybackOptions,
        presentation: &PresentationOptions,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let mut config = self.config()?;
        config.playback = PlaybackPatch::from_options(playback);
        config.presentation.scaling = Some(presentation.scaling);
        config.presentation.clamp = Some(presentation.clamp);
        self.notify_config(Some(&config))
    }

    pub fn reload(&self) -> Result<()> {
        let _lock = self.lock()?;
        self.config()?;
        self.notify_config(None)
    }

    fn notify_config(&self, config: Option<&Config>) -> Result<()> {
        let mut doc = self.load()?;
        doc.saved.generation.0 = doc
            .saved
            .generation
            .0
            .checked_add(1)
            .ok_or_else(|| invalid("generation exhausted"))?;
        self.commit(&doc, None, config)
    }

    pub fn resolve_selection(&self, w: &mut Wallpaper, output: Option<&OutputId>) -> Result<()> {
        let _lock = self.lock()?;
        let config = self.active_config()?;
        (w.playback, w.presentation) = config.options(output, Some(w))?;
        self.merged(w)?.apply(w);
        validate_wallpaper(w)
    }
}
impl Config {
    pub(super) fn import_playback(
        &mut self,
        playback: Option<serde_json::Value>,
        presentation: Option<serde_json::Value>,
        audio: Option<serde_json::Value>,
    ) -> Result<()> {
        if let Some(values) = playback {
            self.playback = serde_json::from_value(values).map_err(invalid)?;
        }
        if let Some(value) = audio.filter(|a| !a.is_null()) {
            self.playback.audio_processing = Some(serde_json::from_value(value).map_err(invalid)?);
        }
        if let Some(values) = presentation {
            self.presentation = serde_json::from_value(values).map_err(invalid)?;
        }
        self.validate()
    }

    pub fn effective(&self) -> serde_json::Value {
        let (playback, presentation) = self.resolve(None);
        let outputs = self
            .outputs
            .keys()
            .map(|id| {
                let (playback, presentation) = self.resolve(Some(id));
                (
                    id.as_str(),
                    serde_json::json!({
                        "playback": playback,
                        "scaling": presentation.scaling,
                        "clamp": presentation.clamp
                    }),
                )
            })
            .collect::<BTreeMap<_, _>>();
        serde_json::json!({
            "version": self.version,
            "general": self.general,
            "playback": playback,
            "presentation": presentation,
            "outputs": outputs
        })
    }
}
impl SettingsStore {
    pub fn patch_config(&self, input: &str) -> Result<()> {
        fn merge(base: &mut serde_json::Value, patch: serde_json::Value) {
            if let (Some(map), serde_json::Value::Object(items)) = (base.as_object_mut(), &patch) {
                for (name, value) in items {
                    merge(
                        map.entry(name).or_insert(serde_json::Value::Null),
                        value.clone(),
                    );
                }
            } else {
                *base = patch;
            }
        }
        let _lock = self.lock()?;
        let mut value = serde_json::to_value(self.config()?).map_err(invalid)?;
        merge(&mut value, serde_json::from_str(input).map_err(invalid)?);
        let config: Config = serde_json::from_value(value).map_err(invalid)?;
        config.validate()?;
        self.notify_config(Some(&config))
    }
}
