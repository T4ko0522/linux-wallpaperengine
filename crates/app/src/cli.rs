use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::PathBuf,
};
pub use wallpaperengine_protocol::Scaling;
use wallpaperengine_protocol::{LowVramPolicy, VideoDecodeSize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputError(pub String);
impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for InputError {}
fn invalid(message: impl Into<String>) -> InputError {
    InputError(message.into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wallpaper {
    WorkshopId(String),
    Path(PathBuf),
    PlaylistFirst(String),
}
impl Wallpaper {
    fn parse(value: &str) -> Result<Self, InputError> {
        if value.is_empty() {
            return Err(invalid("wallpaper must not be empty"));
        }
        Ok(if value.contains('/') {
            Self::Path(value.into())
        } else {
            Self::WorkshopId(value.into())
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Clamp {
    #[default]
    Clamp,
    Border,
    Repeat,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Background,
    Bottom,
    Top,
    Overlay,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardwareDecoder {
    Auto,
    NvdecCopy,
    No,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderDebug {
    BaseOnly,
    NoSolidFinal,
    PassLog,
    Object(i32),
    SkipObject(i32),
    SkipEffect(i32),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screenshot {
    /// Capture geometry from --window; does not start a separate window session.
    pub geometry: Option<Geometry>,
    pub elapsed_ms: u64,
    pub output: PathBuf,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation {
    Window(Option<Geometry>),
    Desktop,
    Screenshot(Screenshot),
    ListProperties,
    SetProperty,
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Selection {
    pub wallpaper: Option<Wallpaper>,
    pub playlist: Option<String>,
    pub scaling: Scaling,
    pub clamp: Clamp,
    pub video_decode_size: VideoDecodeSize,
    pub explicit_options: BTreeSet<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub screens: Vec<String>,
    pub selection: Selection,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackOptions {
    pub idle_fps_limit: bool,
    pub fps: u32,
    pub web_render_scale: u32,
    pub hwdec: HardwareDecoder,
    pub layer: Layer,
    pub pause_on_fullscreen: bool,
    pub fullscreen_pause_only_active: bool,
    pub fullscreen_pause_per_output: bool,
    pub fullscreen_release_resources: bool,
    pub low_vram: LowVramPolicy,
    pub fullscreen_pause_ignore_app_ids: Vec<String>,
    pub audio_enabled: bool,
    pub volume: u8,
    pub automute: bool,
    pub audio_processing: bool,
    pub mouse_enabled: bool,
    pub parallax_enabled: bool,
    pub particles_enabled: bool,
    pub limit_scene_buffers: bool,
    pub mouse_trails_enabled: bool,
    pub dump_structure: bool,
    pub render_debug: Vec<RenderDebug>,
    pub properties: BTreeMap<String, String>,
    pub reset_properties: BTreeSet<String>,
    pub explicit_options: BTreeSet<String>,
}
impl Default for PlaybackOptions {
    fn default() -> Self {
        Self {
            idle_fps_limit: false,
            fps: 30,
            web_render_scale: 100,
            hwdec: HardwareDecoder::Auto,
            layer: Layer::Bottom,
            pause_on_fullscreen: true,
            fullscreen_pause_only_active: false,
            fullscreen_pause_per_output: false,
            fullscreen_release_resources: false,
            low_vram: LowVramPolicy::default(),
            fullscreen_pause_ignore_app_ids: vec![],
            audio_enabled: true,
            volume: 15,
            automute: true,
            audio_processing: true,
            mouse_enabled: true,
            parallax_enabled: true,
            particles_enabled: true,
            limit_scene_buffers: false,
            mouse_trails_enabled: true,
            dump_structure: false,
            render_debug: vec![],
            properties: BTreeMap::new(),
            reset_properties: BTreeSet::new(),
            explicit_options: BTreeSet::new(),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOptions {
    pub operation: Operation,
    pub default: Selection,
    pub targets: Vec<Target>,
    pub assets_dir: Option<PathBuf>,
    pub playback: PlaybackOptions,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Run(Box<CliOptions>),
}

fn unsigned<T: std::str::FromStr>(value: &str, option: &str) -> Result<T, InputError> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid(format!("{option} requires a non-negative integer")));
    }
    value
        .parse()
        .map_err(|_| invalid(format!("{option} is out of range")))
}
fn geometry(value: &str) -> Result<Geometry, InputError> {
    let parts: Vec<_> = value.split('x').collect();
    if parts.len() != 4 {
        return Err(invalid("--window requires XxYxWxH"));
    }
    let result = Geometry {
        x: parts[0].parse().map_err(|_| invalid("invalid window X"))?,
        y: parts[1].parse().map_err(|_| invalid("invalid window Y"))?,
        width: unsigned(parts[2], "window width")?,
        height: unsigned(parts[3], "window height")?,
    };
    if result.width == 0
        || result.height == 0
        || result.width > i32::MAX as u32
        || result.height > i32::MAX as u32
    {
        return Err(invalid(
            "window dimensions must be between 1 and 2147483647",
        ));
    }
    Ok(result)
}

fn low_vram_policy(inline: Option<&str>) -> Result<LowVramPolicy, InputError> {
    let Some(values) = inline else {
        return Ok(LowVramPolicy {
            enabled: true,
            ..Default::default()
        });
    };
    let parts: Vec<_> = values.split(',').collect();
    let [low, suspend, high, resume] = parts.as_slice() else {
        return Err(invalid(
            "use --suspend-on-low-vram[=LOW_MIB,LOW_SECS,HIGH_MIB,HIGH_SECS]",
        ));
    };
    let policy = LowVramPolicy {
        enabled: true,
        suspend_below_mib: unsigned(low, "VRAM suspend threshold")?,
        suspend_after_secs: unsigned(suspend, "VRAM suspend delay")?,
        resume_at_mib: unsigned(high, "VRAM resume threshold")?,
        resume_after_secs: unsigned(resume, "VRAM resume delay")?,
    };
    policy
        .validate()
        .map_err(|error| invalid(error.to_string()))?;
    Ok(policy)
}

/// Parses arguments excluding argv[0]. Does not inspect the filesystem or start playback.
/// Long options accept `--name=value`. Short options may cluster, consuming
/// required values from following arguments in order. `--` ends option parsing.
pub fn parse_args(args: impl IntoIterator<Item = impl AsRef<str>>) -> Result<Command, InputError> {
    let args: Vec<String> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    let screenshot_requested = args.iter().take_while(|a| a.as_str() != "--").any(|arg| {
        matches!(
            arg.split('=').next(),
            Some("--screenshot" | "--screenshot-output" | "--screenshot-delay")
        )
    });
    parse(&args).map_err(|mut error| {
        const SYNTAX: &str = "--screenshot <ms> --screenshot-output <path>";
        if screenshot_requested && !error.0.contains(SYNTAX) {
            error.0.push_str("; use ");
            error.0.push_str(SYNTAX);
        }
        error
    })
}

// Legacy argparse clusters consume each required value from following arguments,
// even when another option follows within the cluster (-fs 60 => -f 60 -s).
// Validate every letter before consuming anything: unknown suffixes are errors,
// not attached values or partially applied options.
fn expand_short(token: &str, following: &[String]) -> Result<(Vec<String>, usize), InputError> {
    let letters: Vec<char> = token.chars().skip(1).collect();
    for option in &letters {
        if !matches!(option, 'h' | 's' | 'l' | 'z' | 'w' | 'r' | 'b' | 'f' | 'v') {
            return Err(invalid(format!(
                "unknown short option: -{option} in {token}; pass short-option values as separate arguments"
            )));
        }
    }
    let mut expanded = Vec::new();
    let mut consumed = 0;
    for option in letters {
        expanded.push(format!("-{option}"));
        if matches!(option, 'w' | 'r' | 'b' | 'f' | 'v') {
            let value = following
                .get(consumed)
                .ok_or_else(|| invalid(format!("missing value for -{option} in {token}")))?;
            expanded.push(value.clone());
            consumed += 1;
        }
    }
    Ok((expanded, consumed))
}

fn parse(input: &[String]) -> Result<Command, InputError> {
    let mut args = input.to_vec();
    let mut cli = CliOptions {
        operation: Operation::Window(None),
        default: Selection::default(),
        targets: vec![],
        assets_dir: None,
        playback: PlaybackOptions::default(),
    };
    let mut window = None;
    let mut screenshot_ms = None;
    let mut screenshot_output = None;
    let mut list = false;
    let mut volume_set = false;
    let mut silent_set = false;
    let mut positional = false;
    let mut property_count = 0;
    let mut only_property_target_options = true;
    let mut options = true;
    let mut index = 0;
    let mut seen = BTreeSet::new();
    while index < args.len() {
        let token = &args[index];
        if options
            && token.starts_with('-')
            && !token.starts_with("--")
            && token.len() > 2
            && token.as_bytes().get(2) != Some(&b'=')
        {
            let (expanded, consumed) = expand_short(token, &args[index + 1..])?;
            args.splice(index..index + 1 + consumed, expanded);
        }
        let raw = &args[index];
        index += 1;
        if options && raw == "--" {
            options = false;
            continue;
        }
        if !options || !raw.starts_with('-') {
            if positional {
                return Err(invalid("only one positional wallpaper is allowed"));
            }
            cli.default.wallpaper = Some(Wallpaper::parse(raw)?);
            positional = true;
            continue;
        }
        let (key, inline) = raw
            .split_once('=')
            .map_or((raw.as_str(), None), |(k, v)| (k, Some(v)));
        only_property_target_options &= matches!(
            key,
            "-r" | "--screen-root" | "--screen-span" | "--set-property" | "--property"
        );
        let canonical = match key {
            "-h" => "--help",
            "-f" => "--fps",
            "-v" => "--volume",
            "-s" => "--silent",
            "-l" => "--list-properties",
            "-z" => "--dump-structure",
            _ => key,
        };
        let option_name = match canonical {
            "--idle-fps-limit" => Some("idle_fps_limit"),
            "--fps" => Some("fps"),
            "--web-render-scale" => Some("web_render_scale"),
            "--hwdec" => Some("hwdec"),
            "--layer" => Some("layer"),
            "--fullscreen-pause-per-output" => Some("fullscreen_pause_per_output"),
            "--fullscreen-release-resources" => Some("fullscreen_release_resources"),
            "--suspend-on-low-vram" => Some("low_vram"),
            "--no-fullscreen-pause" => Some("pause_on_fullscreen"),
            "--fullscreen-pause-only-active" => Some("fullscreen_pause_only_active"),
            "--fullscreen-pause-ignore-appid" => Some("fullscreen_pause_ignore_app_ids"),
            "--volume" => Some("volume"),
            "--silent" => Some("audio_enabled"),
            "--noautomute" => Some("automute"),
            "--no-audio-processing" => Some("audio_processing"),
            "--disable-particles" => Some("particles_enabled"),
            "--limit-scene-buffers" => Some("limit_scene_buffers"),
            "--disable-mouse-trails" => Some("mouse_trails_enabled"),
            "--disable-mouse" => Some("mouse_enabled"),
            "--disable-parallax" => Some("parallax_enabled"),
            "--dump-structure" => Some("dump_structure"),
            "--render-debug" => Some("render_debug"),
            _ => None,
        };
        if let Some(name) = option_name {
            cli.playback.explicit_options.insert(name.into());
        }
        if let Some(name) = match canonical {
            "--scaling" => Some("scaling"),
            "--clamp" => Some("clamp"),
            "--video-decode-size" => Some("video_decode_size"),
            _ => None,
        } {
            let selection = match cli.targets.last_mut() {
                Some(target) => &mut target.selection,
                None => &mut cli.default,
            };
            selection.explicit_options.insert(name.into());
        }
        let repeatable = matches!(
            key,
            "-w" | "--window"
                | "-r"
                | "--screen-root"
                | "--screen-span"
                | "-b"
                | "--bg"
                | "--playlist"
                | "--scaling"
                | "--clamp"
                | "--fullscreen-pause-ignore-appid"
                | "--set-property"
                | "--reset-property"
                | "--property"
                | "--render-debug"
        );
        if !repeatable && !seen.insert(canonical.to_owned()) {
            return Err(invalid(format!("duplicate argument: {canonical}")));
        }
        let flag = matches!(
            key,
            "-h" | "--help"
                | "--fullscreen-pause-per-output"
                | "--fullscreen-release-resources"
                | "--no-fullscreen-pause"
                | "--fullscreen-pause-only-active"
                | "-s"
                | "--silent"
                | "--noautomute"
                | "--no-audio-processing"
                | "--disable-particles"
                | "--limit-scene-buffers"
                | "--disable-mouse-trails"
                | "--disable-mouse"
                | "--disable-parallax"
                | "--idle-fps-limit"
                | "-l"
                | "--list-properties"
                | "-z"
                | "--dump-structure"
        );
        if flag && inline.is_some() {
            return Err(invalid(format!("{key} takes no value")));
        }
        if key == "--screenshot-delay" {
            return Err(invalid(
                "--screenshot-delay was removed; use --screenshot <ms> --screenshot-output <path>",
            ));
        }
        let mut value = || -> Result<&str, InputError> {
            let value = match inline {
                Some(v) => v,
                None => {
                    let v = args
                        .get(index)
                        .ok_or_else(|| invalid(format!("missing value for {key}")))?;
                    index += 1;
                    v.as_str()
                }
            };
            if value.is_empty()
                || (inline.is_none()
                    && value.starts_with('-')
                    && !value.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
            {
                return Err(invalid(format!("missing value for {key}")));
            }
            Ok(value)
        };
        match key {
            "-h" | "--help" => return Ok(Command::Help),
            "-w" | "--window" => {
                if window.is_some() || !cli.targets.is_empty() {
                    return Err(invalid(
                        "--window cannot repeat or combine with desktop targets",
                    ));
                }
                window = Some(geometry(value()?)?);
            }
            "-r" | "--screen-root" | "--screen-span" => {
                if window.is_some() {
                    return Err(invalid("desktop targets cannot combine with --window"));
                }
                let v = value()?;
                let screens: Vec<String> = if key == "--screen-span" {
                    v.split(',').map(str::to_owned).collect()
                } else {
                    vec![v.into()]
                };
                if (key == "--screen-span" && screens.len() < 2)
                    || screens.iter().any(|s| s.trim().is_empty())
                {
                    return Err(invalid(
                        "screen-span requires at least two non-empty screens",
                    ));
                }
                for (i, screen) in screens.iter().enumerate() {
                    if screens[..i].contains(screen)
                        || cli.targets.iter().any(|t| t.screens.contains(screen))
                    {
                        return Err(invalid(format!(
                            "screen specified more than once: {screen}"
                        )));
                    }
                }
                cli.targets.push(Target {
                    screens,
                    selection: Selection {
                        scaling: cli.default.scaling,
                        clamp: cli.default.clamp,
                        video_decode_size: cli.default.video_decode_size,
                        explicit_options: cli.default.explicit_options.clone(),
                        ..Selection::default()
                    },
                });
            }
            "-b" | "--bg" => {
                let wallpaper = Wallpaper::parse(value()?)?;
                if let Some(target) = cli.targets.last_mut() {
                    target.selection.wallpaper = Some(wallpaper.clone());
                }
                cli.default.wallpaper = Some(wallpaper);
            }
            "--playlist" => {
                let name = value()?.to_owned();
                if cli.default.wallpaper.is_none() {
                    cli.default.wallpaper = Some(Wallpaper::PlaylistFirst(name.clone()));
                }
                match cli.targets.last_mut() {
                    Some(t) => {
                        // Legacy span loading uses its explicit background or the final default,
                        // not the synthetic screen's playlist-first background.
                        if t.screens.len() == 1 {
                            t.selection.wallpaper = Some(Wallpaper::PlaylistFirst(name.clone()));
                        }
                        t.selection.playlist = Some(name);
                    }
                    None => cli.default.playlist = Some(name),
                }
            }
            "--scaling" => {
                let scaling = match value()? {
                    "default" => Scaling::Default,
                    "stretch" => Scaling::Stretch,
                    "fit" => Scaling::Fit,
                    "fill" => Scaling::Fill,
                    _ => return Err(invalid("invalid scaling")),
                };
                match cli.targets.last_mut() {
                    Some(t) => t.selection.scaling = scaling,
                    None => cli.default.scaling = scaling,
                }
            }
            "--clamp" => {
                let clamp = match value()? {
                    "clamp" => Clamp::Clamp,
                    "border" => Clamp::Border,
                    "repeat" => Clamp::Repeat,
                    _ => return Err(invalid("invalid clamp")),
                };
                match cli.targets.last_mut() {
                    Some(t) => t.selection.clamp = clamp,
                    None => cli.default.clamp = clamp,
                }
            }
            "--layer" => {
                cli.playback.layer = match value()? {
                    "background" => Layer::Background,
                    "bottom" => Layer::Bottom,
                    "top" => Layer::Top,
                    "overlay" => Layer::Overlay,
                    _ => return Err(invalid("invalid layer")),
                }
            }
            "--idle-fps-limit" => cli.playback.idle_fps_limit = true,
            "-f" | "--fps" => {
                cli.playback.fps = unsigned(value()?, key)?;
                if cli.playback.fps == 0 || cli.playback.fps > i32::MAX as u32 {
                    return Err(invalid("fps must be between 1 and 2147483647"));
                }
            }
            "--web-render-scale" => {
                let scale = unsigned(value()?, key)?;
                if !(1..=100).contains(&scale) {
                    return Err(invalid("web render scale must be between 1 and 100"));
                }
                cli.playback.web_render_scale = scale;
            }
            "--hwdec" => {
                cli.playback.hwdec = match value()? {
                    "auto" => HardwareDecoder::Auto,
                    "nvdec-copy" => HardwareDecoder::NvdecCopy,
                    "no" => HardwareDecoder::No,
                    _ => return Err(invalid("invalid hardware decoder")),
                }
            }
            "--video-decode-size" => {
                let size = match value()? {
                    "original" => VideoDecodeSize::Original,
                    "output" => VideoDecodeSize::Output,
                    _ => return Err(invalid("video decode size must be original or output")),
                };
                match cli.targets.last_mut() {
                    Some(target) => target.selection.video_decode_size = size,
                    None => cli.default.video_decode_size = size,
                }
            }
            "--fullscreen-pause-per-output" => cli.playback.fullscreen_pause_per_output = true,
            "--fullscreen-release-resources" => cli.playback.fullscreen_release_resources = true,
            "--suspend-on-low-vram" => cli.playback.low_vram = low_vram_policy(inline)?,
            "--no-fullscreen-pause" => cli.playback.pause_on_fullscreen = false,
            "--fullscreen-pause-only-active" => cli.playback.fullscreen_pause_only_active = true,
            "--fullscreen-pause-ignore-appid" => cli
                .playback
                .fullscreen_pause_ignore_app_ids
                .push(value()?.into()),
            "-v" | "--volume" => {
                let volume: i32 = value()?
                    .parse()
                    .map_err(|_| invalid("volume requires an integer"))?;
                cli.playback.volume = volume.clamp(0, 128) as u8;
                volume_set = true;
            }
            "-s" | "--silent" => {
                cli.playback.audio_enabled = false;
                silent_set = true;
            }
            "--noautomute" => cli.playback.automute = false,
            "--no-audio-processing" => cli.playback.audio_processing = false,
            "--disable-particles" => cli.playback.particles_enabled = false,
            "--limit-scene-buffers" => cli.playback.limit_scene_buffers = true,
            "--disable-mouse-trails" => cli.playback.mouse_trails_enabled = false,
            "--disable-mouse" => cli.playback.mouse_enabled = false,
            "--disable-parallax" => cli.playback.parallax_enabled = false,
            "-z" | "--dump-structure" => cli.playback.dump_structure = true,
            "-l" | "--list-properties" => {
                if list {
                    return Err(invalid("--list-properties repeated"));
                }
                list = true;
            }
            "--reset-property" => {
                let name = value()?;
                wallpaperengine_protocol::PropertyName::new(name.to_owned())
                    .map_err(|error| invalid(error.to_string()))?;
                if !cli.playback.reset_properties.insert(name.to_owned()) {
                    return Err(invalid("duplicate reset property"));
                }
            }
            "--assets-dir" => cli.assets_dir = Some(value()?.into()),
            "--screenshot" => {
                if screenshot_ms.is_some() {
                    return Err(invalid("--screenshot repeated"));
                }
                screenshot_ms = Some(unsigned(
                    value()?,
                    "--screenshot <ms> --screenshot-output <path>",
                )?);
            }
            "--screenshot-output" => {
                if screenshot_output.is_some() {
                    return Err(invalid("--screenshot-output repeated"));
                }
                screenshot_output = Some(PathBuf::from(value()?));
            }
            "--set-property" | "--property" => {
                let property = value()?;
                let (name, value) = property.split_once('=').unwrap_or((property, "1"));
                if name.is_empty() {
                    return Err(invalid("property name must not be empty"));
                }
                cli.playback.properties.insert(name.into(), value.into());
                property_count += 1;
            }
            "--render-debug" => {
                let v = value()?;
                let debug = match v {
                    "base-only" => RenderDebug::BaseOnly,
                    "no-solid-final" => RenderDebug::NoSolidFinal,
                    "pass-log" => RenderDebug::PassLog,
                    _ => {
                        let (name, id) = v
                            .split_once('=')
                            .ok_or_else(|| invalid("invalid render debug mode"))?;
                        let id = id
                            .parse()
                            .map_err(|_| invalid("render debug ID requires an integer"))?;
                        match name {
                            "object" => RenderDebug::Object(id),
                            "skip-object" => RenderDebug::SkipObject(id),
                            "skip-effect" => RenderDebug::SkipEffect(id),
                            _ => return Err(invalid("invalid render debug mode")),
                        }
                    }
                };
                cli.playback.render_debug.push(debug);
            }
            _ => return Err(invalid(format!("unknown option: {key}"))),
        }
    }
    if cli
        .playback
        .reset_properties
        .iter()
        .any(|name| cli.playback.properties.contains_key(name))
    {
        return Err(invalid("a property cannot be changed and reset together"));
    }
    if volume_set && silent_set {
        return Err(invalid("--volume and --silent are mutually exclusive"));
    }
    if screenshot_ms.is_some() != screenshot_output.is_some() {
        return Err(invalid(
            "use --screenshot <ms> with --screenshot-output <path>",
        ));
    }
    if (screenshot_ms.is_some() || list) && !cli.targets.is_empty()
        || list && window.is_some()
        || screenshot_ms.is_some() && list
    {
        return Err(invalid(
            "list-properties cannot combine with window, screenshot or desktop targets; screenshot cannot combine with desktop targets; use --screenshot <ms> --screenshot-output <path> for a standalone capture",
        ));
    }
    if cli.default.wallpaper.is_none() && !cli.targets.is_empty() && property_count != 0 {
        if cli.targets.len() != 1 || property_count != 1 {
            return Err(invalid(
                "live property changes require one output or span and one property",
            ));
        }
        if !only_property_target_options {
            return Err(invalid(
                "live property changes accept only the target and property",
            ));
        }
        cli.operation = Operation::SetProperty;
        return Ok(Command::Run(Box::new(cli)));
    }
    cli.operation = if let (Some(elapsed_ms), Some(output)) = (screenshot_ms, screenshot_output) {
        if !matches!(
            output.extension().and_then(|v| v.to_str()),
            Some("png" | "bmp" | "jpg" | "jpeg")
        ) {
            return Err(invalid(
                "screenshot output must have .png, .bmp, .jpg or .jpeg extension",
            ));
        }
        cli.playback.audio_enabled = false;
        Operation::Screenshot(Screenshot {
            elapsed_ms,
            output,
            geometry: window,
        })
    } else if list {
        Operation::ListProperties
    } else if !cli.targets.is_empty() {
        Operation::Desktop
    } else {
        Operation::Window(window)
    };
    if cli.default.wallpaper.is_none()
        && cli.default.playlist.is_none()
        && !cli.targets.iter().any(|t| t.selection.playlist.is_some())
    {
        return Err(invalid(
            "at least one wallpaper or named playlist is required",
        ));
    }
    if matches!(cli.operation, Operation::Screenshot(_)) && cli.default.playlist.is_some() {
        return Err(invalid(
            "special operations require one wallpaper, not a playlist",
        ));
    }
    if matches!(
        cli.operation,
        Operation::Window(_) | Operation::ListProperties
    ) {
        if let Some(name) = &cli.default.playlist {
            cli.default.wallpaper = Some(Wallpaper::PlaylistFirst(name.clone()));
        }
    }
    Ok(Command::Run(Box::new(cli)))
}

pub fn live_property_operation(
    options: &CliOptions,
) -> Result<wallpaperengine_protocol::Operation, Box<dyn std::error::Error>> {
    use wallpaperengine_protocol as p;
    let [target] = options.targets.as_slice() else {
        return Err(invalid("expected one live property target").into());
    };
    let mut properties = options.playback.properties.iter();
    let Some((name, value)) = properties.next() else {
        return Err(invalid("expected one live property").into());
    };
    if options.operation != Operation::SetProperty || properties.next().is_some() {
        return Err(invalid("expected one live property").into());
    }
    Ok(p::Operation::SetProperty {
        targets: p::Targets::Outputs {
            outputs: target
                .screens
                .iter()
                .map(p::OutputId::new)
                .collect::<Result<_, _>>()?,
        },
        property: p::RawProperty {
            name: p::PropertyName::new(name)?,
            value: value.clone(),
        },
    })
}

/// Resolve CLI paths in the caller's cwd before crossing the daemon boundary.
/// Playlist lookup is needed only when the CLI selected its first item.
pub fn property_query(
    options: &CliOptions,
    cwd: &std::path::Path,
    discovery: Option<&crate::discovery::SteamDiscovery>,
) -> Result<wallpaperengine_protocol::ProjectQuery, Box<dyn std::error::Error>> {
    use std::io::Read;
    use wallpaperengine_protocol::{
        FilePath, ProjectQuery, ProjectSource, PropertyName, RawProperty, WorkshopId,
    };
    let absolute = |path: &std::path::Path| -> Result<FilePath, InputError> {
        let path = if path.is_absolute() {
            path.to_owned()
        } else {
            cwd.join(path)
        };
        FilePath::new(path.to_str().ok_or_else(|| invalid("path must be UTF-8"))?)
            .map_err(|e| invalid(e.to_string()))
    };
    let source = match options
        .default
        .wallpaper
        .as_ref()
        .ok_or_else(|| invalid("missing project"))?
    {
        Wallpaper::Path(path) => ProjectSource::Path {
            path: absolute(path)?,
        },
        Wallpaper::WorkshopId(id) => ProjectSource::Workshop {
            id: WorkshopId::new(id.clone())?,
        },
        Wallpaper::PlaylistFirst(name) => {
            let name = options.default.playlist.as_ref().unwrap_or(name);
            let discovery =
                discovery.ok_or_else(|| invalid("HOME is required for playlist discovery"))?;
            // Catalog loading precedes IPC and cannot block the daemon loop.
            let mut bytes = Vec::new();
            std::fs::File::open(discovery.config_path()?)?
                .take((wallpaperengine_protocol::MAX_BODY_BYTES + 1) as u64)
                .read_to_end(&mut bytes)?;
            if bytes.len() > wallpaperengine_protocol::MAX_BODY_BYTES {
                return Err(invalid("playlist catalog exceeds 1 MiB").into());
            }
            let catalog = crate::playlist::PlaylistCatalog::parse(std::str::from_utf8(&bytes)?)?;
            let path =
                discovery.wallpaper_path(&Wallpaper::PlaylistFirst(name.clone()), &catalog)?;
            ProjectSource::Path {
                path: absolute(&path)?,
            }
        }
    };
    Ok(ProjectQuery {
        caller_directory: absolute(cwd)?,
        source,
        assets_override: options.assets_dir.as_deref().map(absolute).transpose()?,
        raw_properties: options
            .playback
            .properties
            .iter()
            .map(|(name, value)| {
                Ok(RawProperty {
                    name: PropertyName::new(name.clone())?,
                    value: value.clone(),
                })
            })
            .collect::<Result<_, wallpaperengine_protocol::Error>>()?,
    })
}

/// Map a desktop command that selects exactly one independent output or span.
pub fn desktop_operation(
    options: &CliOptions,
    cwd: &std::path::Path,
    discovery: Option<&crate::discovery::SteamDiscovery>,
) -> Result<wallpaperengine_protocol::Operation, Box<dyn std::error::Error>> {
    if options.targets.len() != 1 {
        return Err(invalid("expected one desktop selection").into());
    }
    desktop_operations(options, cwd, discovery)?
        .pop()
        .ok_or_else(|| invalid("expected one desktop selection").into())
}

/// Resolve all desktop selections in argument order before opening an IPC connection.
/// A span is one request. Independent outputs may select different wallpapers.
pub fn desktop_operations(
    options: &CliOptions,
    cwd: &std::path::Path,
    discovery: Option<&crate::discovery::SteamDiscovery>,
) -> Result<Vec<wallpaperengine_protocol::Operation>, Box<dyn std::error::Error>> {
    use wallpaperengine_protocol as p;
    if options.operation != Operation::Desktop || options.targets.is_empty() {
        return Err(
            invalid("unsupported_operation: --screen-root or --screen-span is required").into(),
        );
    }
    let mut outputs_seen = BTreeSet::new();
    options
        .targets
        .iter()
        .map(|target| {
            let outputs = target
                .screens
                .iter()
                .map(|name| {
                    let output = p::OutputId::new(name.clone())?;
                    if !outputs_seen.insert(name) {
                        return Err(
                            invalid(format!("screen specified more than once: {name}")).into()
                        );
                    }
                    Ok(output)
                })
                .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
            let destination = match outputs.len() {
                0 => return Err(invalid("desktop selection requires an output").into()),
                1 => p::SelectionTarget::Independent { outputs },
                _ => p::SelectionTarget::Span { outputs },
            };
            let selected = target
                .selection
                .wallpaper
                .as_ref()
                .or(options.default.wallpaper.as_ref())
                .ok_or_else(|| invalid("missing wallpaper"))?;
            let wallpaper =
                playback_wallpaper(options, &target.selection, selected, cwd, discovery)?;
            Ok(p::Operation::Select {
                target: destination,
                wallpaper,
            })
        })
        .collect()
}

/// Build an independent capture request in the caller's directory.
pub fn screenshot_operation(
    options: &CliOptions,
    cwd: &std::path::Path,
    discovery: Option<&crate::discovery::SteamDiscovery>,
) -> Result<wallpaperengine_protocol::Operation, Box<dyn std::error::Error>> {
    use wallpaperengine_protocol as p;
    let Operation::Screenshot(capture) = &options.operation else {
        return Err(invalid("expected a screenshot operation").into());
    };
    let selected = options
        .default
        .wallpaper
        .as_ref()
        .ok_or_else(|| invalid("missing wallpaper"))?;
    let mut wallpaper = playback_wallpaper(options, &options.default, selected, cwd, discovery)?;
    wallpaper.playback.audio_enabled = false;
    let (width, height) = capture
        .geometry
        .as_ref()
        .map_or((1920, 1080), |size| (size.width, size.height));
    Ok(p::Operation::Screenshot {
        wallpaper,
        at_ms: p::Milliseconds(capture.elapsed_ms),
        output_path: absolute_path(cwd, &capture.output)?,
        size: p::Dimensions {
            width: width.try_into()?,
            height: height.try_into()?,
        },
    })
}

/// Resolve an independent Xwayland window request in the caller's directory.
pub fn window_operation(
    options: &CliOptions,
    cwd: &std::path::Path,
    discovery: Option<&crate::discovery::SteamDiscovery>,
) -> Result<wallpaperengine_protocol::Operation, Box<dyn std::error::Error>> {
    use wallpaperengine_protocol as p;
    let Operation::Window(geometry) = &options.operation else {
        return Err(invalid("expected a window operation").into());
    };
    let selected = options
        .default
        .wallpaper
        .as_ref()
        .ok_or_else(|| invalid("missing wallpaper"))?;
    let wallpaper = playback_wallpaper(options, &options.default, selected, cwd, discovery)?;
    let (width, height) = geometry
        .as_ref()
        .map_or((1280, 720), |size| (size.width, size.height));
    Ok(p::Operation::Window {
        wallpaper,
        geometry: p::WindowGeometry {
            position: geometry.as_ref().map(|size| p::Position {
                x: size.x,
                y: size.y,
            }),
            size: p::Dimensions {
                width: width.try_into()?,
                height: height.try_into()?,
            },
        },
    })
}

fn absolute_path(
    cwd: &std::path::Path,
    path: &std::path::Path,
) -> Result<wallpaperengine_protocol::FilePath, InputError> {
    use wallpaperengine_protocol as p;
    if !cwd.is_absolute() {
        return Err(invalid("caller directory must be absolute"));
    }
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        cwd.join(path)
    };
    p::FilePath::new(path.to_str().ok_or_else(|| invalid("path must be UTF-8"))?)
        .map_err(|e| invalid(e.to_string()))
}

fn playback_wallpaper(
    options: &CliOptions,
    selection: &Selection,
    selected: &Wallpaper,
    cwd: &std::path::Path,
    discovery: Option<&crate::discovery::SteamDiscovery>,
) -> Result<wallpaperengine_protocol::Wallpaper, Box<dyn std::error::Error>> {
    use wallpaperengine_protocol as p;
    let assets = match options.assets_dir.as_deref() {
        Some(path) => absolute_path(cwd, path)?,
        None => absolute_path(
            cwd,
            &discovery
                .ok_or_else(|| invalid("--assets-dir is required without Steam discovery"))?
                .assets_directory(None),
        )?,
    };
    let properties: Vec<_> = options
        .playback
        .properties
        .iter()
        .map(|(name, value)| {
            Ok(p::RawProperty {
                name: p::PropertyName::new(name.clone())?,
                value: value.clone(),
            })
        })
        .collect::<Result<_, p::Error>>()?;
    let b = &options.playback;
    let playback = p::PlaybackOptions {
        idle_fps_limit: b.idle_fps_limit,
        fps: p::FrameRate::new(b.fps)?,
        web_render_scale: p::WebRenderScale::new(b.web_render_scale)?,
        volume: p::Volume::new(b.volume)?,
        layer: match b.layer {
            Layer::Background => p::Layer::Background,
            Layer::Bottom => p::Layer::Bottom,
            Layer::Top => p::Layer::Top,
            Layer::Overlay => p::Layer::Overlay,
        },
        hwdec: match b.hwdec {
            HardwareDecoder::Auto => p::HardwareDecoder::Auto,
            HardwareDecoder::NvdecCopy => p::HardwareDecoder::NvdecCopy,
            HardwareDecoder::No => p::HardwareDecoder::No,
        },
        video_decode_size: selection.video_decode_size,
        pause_on_fullscreen: b.pause_on_fullscreen,
        fullscreen_pause_only_active: b.fullscreen_pause_only_active,
        fullscreen_pause_per_output: b.fullscreen_pause_per_output,
        fullscreen_release_resources: b.fullscreen_release_resources,
        low_vram: b.low_vram,
        fullscreen_pause_ignore_app_ids: b.fullscreen_pause_ignore_app_ids.clone(),
        audio_enabled: b.audio_enabled,
        automute: b.automute,
        audio_processing: b.audio_processing,
        mouse_enabled: b.mouse_enabled,
        parallax_enabled: b.parallax_enabled,
        particles_enabled: b.particles_enabled,
        limit_scene_buffers: b.limit_scene_buffers,
        mouse_trails_enabled: b.mouse_trails_enabled,
        dump_structure: b.dump_structure,
        render_debug: b
            .render_debug
            .iter()
            .map(|d| match *d {
                RenderDebug::BaseOnly => p::RenderDebug::BaseOnly {},
                RenderDebug::NoSolidFinal => p::RenderDebug::NoSolidFinal {},
                RenderDebug::PassLog => p::RenderDebug::PassLog {},
                RenderDebug::Object(id) => p::RenderDebug::Object { id },
                RenderDebug::SkipObject(id) => p::RenderDebug::SkipObject { id },
                RenderDebug::SkipEffect(id) => p::RenderDebug::SkipEffect { id },
            })
            .collect(),
    };

    let source = if let Some(name) = &selection.playlist {
        if !matches!(options.operation, Operation::Desktop | Operation::Window(_)) {
            return Err(invalid("special operations require one wallpaper, not a playlist").into());
        }
        let catalog = discovery
            .ok_or_else(|| invalid("HOME is required for playlist discovery"))?
            .config_path()?;
        let initial_project = match selected {
            Wallpaper::Path(path) => Some(p::ProjectSource::Path {
                path: absolute_path(cwd, path)?,
            }),
            Wallpaper::WorkshopId(id) => Some(p::ProjectSource::Workshop {
                id: p::WorkshopId::new(id.clone())?,
            }),
            Wallpaper::PlaylistFirst(_) => None,
        };
        p::WallpaperSource::Playlist {
            name: p::PlaylistName::new(name.clone())?,
            catalog_path: absolute_path(cwd, &catalog)?,
            initial_project,
        }
    } else {
        let path = match selected {
            Wallpaper::Path(path) => path.clone(),
            Wallpaper::WorkshopId(id) => discovery
                .ok_or_else(|| invalid("HOME is required for Steam discovery"))?
                .workshop_directory(id)?,
            Wallpaper::PlaylistFirst(_) => {
                return Err(invalid(
                    "unsupported_operation: desktop playlists must follow a target",
                )
                .into());
            }
        };
        p::WallpaperSource::Path {
            path: absolute_path(cwd, &path)?,
        }
    };
    let mut wallpaper = p::Wallpaper::new(source);
    if let Wallpaper::WorkshopId(id) = selected {
        wallpaper.workshop_id = Some(p::WorkshopId::new(id.clone())?);
    }
    wallpaper.assets_override = Some(assets);
    wallpaper.raw_properties = properties.clone();
    wallpaper.overrides.explicit_options = options
        .playback
        .explicit_options
        .union(&selection.explicit_options)
        .cloned()
        .collect();
    wallpaper.overrides.reset_properties = options
        .playback
        .reset_properties
        .iter()
        .map(|name| p::PropertyName::new(name.clone()))
        .collect::<Result<_, _>>()?;
    wallpaper.playback = playback;
    wallpaper.presentation = p::PresentationOptions {
        scaling: selection.scaling,
        clamp: match selection.clamp {
            Clamp::Clamp => p::Clamp::Clamp,
            Clamp::Border => p::Clamp::Border,
            Clamp::Repeat => p::Clamp::Repeat,
        },
    };
    wallpaper.validate()?;
    Ok(wallpaper)
}
