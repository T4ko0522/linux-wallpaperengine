use crate::preferences_file::SavedValue;
use crate::property_presentation::{PropertyPresentation, Translations, application_translations};
use gpui_kit::{App, Asset, ImageCacheError, ImageSource, RenderImage};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Cursor, Read},
    num::NonZeroU64,
    path::{Component, Path, PathBuf},
    sync::{Arc, OnceLock, atomic::AtomicBool},
    time::{Duration, Instant},
};
use wallpaperengine_app::{
    cli_client,
    daemon::{Endpoint, playback::settings_store},
    discovery::{SteamDiscovery, installed_workshop_id},
    playlist::PlaylistCatalog,
    project_source,
};
use wallpaperengine_platform::wayland::WaylandHost;
use wallpaperengine_protocol::{client::Client, *};
use wallpaperengine_runtime::settings::{GeneralPatch, SettingsStore, Snapshot, StoreError};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Show a few installed Scene and Video wallpapers at the top for the demo.
const EXAMPLE_WORKSHOP_IDS: [&str; 3] = ["1132505365", "1406075299", "1212260969"];

const MAX_THUMBNAIL_FILE_BYTES: u64 = 12 * 1024 * 1024;
const MAX_THUMBNAIL_SOURCE_EDGE: u32 = 4096;
const THUMBNAIL_SIZE: (u32, u32) = (480, 270);
pub(crate) const WALLPAPER_IMAGE_CORNER_RATIO: f32 = 22. / THUMBNAIL_SIZE.0 as f32;

#[derive(Eq, Hash, PartialEq)]
struct Thumbnail {
    root: PathBuf,
    path: PathBuf,
}

impl Thumbnail {
    fn resolve(root: &Path, preferred: Option<&str>) -> Option<Arc<Self>> {
        let preferred = preferred.map(|name| name.replace('\\', "/"));
        preferred
            .as_deref()
            .into_iter()
            .chain([
                "preview.jpg",
                "preview.png",
                "preview.gif",
                "preview.webp",
                "preview.jpeg",
            ])
            .filter_map(|name| {
                let path = Path::new(name);
                if !path
                    .components()
                    .all(|component| matches!(component, Component::CurDir | Component::Normal(_)))
                {
                    return None;
                }
                root.join(path).canonicalize().ok()
            })
            .find(|path| path.starts_with(root) && path.is_file())
            .map(|path| {
                Arc::new(Self {
                    root: root.into(),
                    path,
                })
            })
    }

    fn decode(&self) -> Result<Arc<RenderImage>> {
        let path = self.path.canonicalize()?;
        if !path.starts_with(&self.root) || !path.is_file() {
            return Err(
                io::Error::other("Wallpaper preview must be a file inside the project").into(),
            );
        }
        let file = File::open(path)?;
        if file.metadata()?.len() > MAX_THUMBNAIL_FILE_BYTES {
            return Err(io::Error::other("Wallpaper preview exceeds the file size limit").into());
        }
        let mut bytes = Vec::new();
        file.take(MAX_THUMBNAIL_FILE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_THUMBNAIL_FILE_BYTES {
            return Err(io::Error::other("Wallpaper preview exceeds the file size limit").into());
        }
        let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        if !matches!(
            reader.format(),
            Some(
                image::ImageFormat::Jpeg
                    | image::ImageFormat::Png
                    | image::ImageFormat::Gif
                    | image::ImageFormat::WebP
            )
        ) {
            return Err(io::Error::other("Unsupported wallpaper preview format").into());
        }
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_THUMBNAIL_SOURCE_EDGE);
        limits.max_image_height = Some(MAX_THUMBNAIL_SOURCE_EDGE);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        // ImageReader decodes just the first frame of an animated image.
        let source = reader.decode()?.into_rgba8();
        let (width, height) = source.dimensions();
        let (target_width, target_height) = THUMBNAIL_SIZE;
        let crop_width = width.min((height * target_width).div_ceil(target_height));
        let crop_height = height.min((width * target_height).div_ceil(target_width));
        let cropped = image::imageops::crop_imm(
            &source,
            (width - crop_width) / 2,
            (height - crop_height) / 2,
            crop_width,
            crop_height,
        );
        let mut rgba = image::imageops::resize(
            &*cropped,
            target_width,
            target_height,
            image::imageops::FilterType::Triangle,
        );
        round_image_corners(&mut rgba);
        for pixel in rgba.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Ok(Arc::new(RenderImage::new([image::Frame::new(rgba)])))
    }
}

fn round_image_corners(image: &mut image::RgbaImage) {
    let (width, height) = image.dimensions();
    let shortest = width.min(height);
    let radius = (width as f32 * WALLPAPER_IMAGE_CORNER_RATIO).min(shortest as f32 / 2.);
    let corner_extent = (radius.ceil() as u32).min(shortest / 2);
    if corner_extent == 0 {
        return;
    }
    let right = width - 1;
    let bottom = height - 1;
    for y in 0..corner_extent {
        for x in 0..corner_extent {
            let distance = (radius - x as f32 - 0.5).hypot(radius - y as f32 - 0.5);
            let coverage = (radius + 0.5 - distance).clamp(0., 1.);
            if coverage == 1. {
                continue;
            }
            for (x, y) in [
                (x, y),
                (right - x, y),
                (x, bottom - y),
                (right - x, bottom - y),
            ] {
                let alpha = &mut image.get_pixel_mut(x, y).0[3];
                *alpha = (*alpha as f32 * coverage).round() as u8;
            }
        }
    }
}

impl Asset for Thumbnail {
    type Source = Arc<Self>;
    type Output = std::result::Result<Arc<RenderImage>, ImageCacheError>;

    #[expect(
        clippy::manual_async_fn,
        reason = "Asset::load must return a 'static future without capturing the App borrow"
    )]
    fn load(
        source: Self::Source,
        _: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            source
                .decode()
                .map_err(|error| ImageCacheError::Asset(error.to_string().into()))
        }
    }
}

#[derive(Clone)]
pub struct Project {
    pub title: String,
    pub path: FilePath,
    pub web: bool,
    pub outputs: Vec<OutputId>,
    example: bool,
    thumbnail: Option<Arc<Thumbnail>>,
    workshop_id: Option<NonZeroU64>,
    property_presentation: Arc<PropertyPresentation>,
}

fn parse_workshop_id(id: &str) -> Option<NonZeroU64> {
    if !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    id.parse().ok()
}

impl Project {
    pub(crate) fn open_source(input: &str) -> Result<Self> {
        let id = input.trim();
        if id.is_empty() {
            return Err(io::Error::other("Enter a Workshop ID or a wallpaper folder").into());
        }
        if id.bytes().all(|byte| byte.is_ascii_digit()) {
            if parse_workshop_id(id).is_none() {
                return Err(io::Error::other("Workshop ID must be a positive integer").into());
            }
            let discovery = steam_discovery()?;
            let path = discovery.workshop_directory(id).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("Could not find Workshop item {id}. {error}"),
                )
            })?;
            return Self::open_with_discovery(&path, Some(&discovery));
        }
        Self::open(Path::new(input)).map_err(|error| {
            io::Error::other(format!("Could not open wallpaper folder {input}. {error}")).into()
        })
    }

    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_discovery(path, None)
    }

    fn open_with_discovery(path: &Path, discovery: Option<&SteamDiscovery>) -> Result<Self> {
        let workshop_id = installed_workshop_id(path);
        let path = path.canonicalize()?;
        let project = path.join("project.json");
        if !project.metadata()?.is_file() {
            return Err(io::Error::other("Wallpaper project requires a project.json file").into());
        }
        let mut json = Vec::new();
        File::open(project)?
            .take(MAX_BODY_BYTES as u64 + 1)
            .read_to_end(&mut json)?;
        if json.len() > MAX_BODY_BYTES {
            return Err(io::Error::other("Project metadata exceeds 1 MiB").into());
        }
        let metadata: serde_json::Value = serde_json::from_slice(&json)?;
        let resolved = if !metadata["dependency"].is_null() {
            let configured;
            let discovery = match discovery {
                Some(discovery) => discovery,
                None => {
                    configured = steam_discovery()?;
                    &configured
                }
            };
            Some(project_source::inspect(
                &path,
                Some(discovery),
                &AtomicBool::new(false),
            )?)
        } else {
            None
        };
        let document = resolved
            .as_ref()
            .map_or(&metadata, |preset| &preset.document);
        let kind = document["type"].as_str().unwrap_or_default();
        let web = kind.eq_ignore_ascii_case("web");
        if !(web || kind.eq_ignore_ascii_case("scene") || kind.eq_ignore_ascii_case("video")) {
            return Err(io::Error::other("Unsupported wallpaper type").into());
        }
        let metadata_id = &metadata["workshopid"];
        let workshop_id = workshop_id
            .or_else(|| installed_workshop_id(&path))
            .or_else(|| metadata_id.as_u64().and_then(NonZeroU64::new))
            .or_else(|| metadata_id.as_str().and_then(parse_workshop_id));
        Ok(Self {
            title: metadata["title"]
                .as_str()
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("Wallpaper")
                })
                .into(),
            path: FilePath::new(
                path.to_str()
                    .ok_or_else(|| io::Error::other("Wallpaper path is not UTF-8"))?,
            )?,
            web,
            example: false,
            outputs: Vec::new(),
            thumbnail: Thumbnail::resolve(&path, metadata["preview"].as_str()),
            workshop_id,
            property_presentation: Arc::new(PropertyPresentation::from_project(document)),
        })
    }

    pub fn workshop_url(&self) -> Option<String> {
        let id = self.workshop_id?;
        Some(format!(
            "https://steamcommunity.com/sharedfiles/filedetails/?id={id}"
        ))
    }

    pub(crate) fn workshop_id(&self) -> Option<NonZeroU64> {
        self.workshop_id
    }

    pub fn thumbnail_source(&self) -> Option<ImageSource> {
        let thumbnail = self.thumbnail.clone()?;
        Some(ImageSource::Custom(Arc::new(move |window, cx| {
            window.use_asset::<Thumbnail>(&thumbnail, cx)
        })))
    }

    pub(crate) fn properties_with_assets(
        &self,
        raw_properties: Vec<RawProperty>,
        assets_override: Option<FilePath>,
    ) -> Result<Vec<PropertyDefinition>> {
        let Message::Completed {
            outcome:
                TerminalOutcome::Success {
                    result: SuccessResult::Properties { mut properties },
                },
            ..
        } = run(Operation::ListProperties {
            query: ProjectQuery {
                source: ProjectSource::Path {
                    path: self.path.clone(),
                },
                caller_directory: self.path.clone(),
                assets_override,
                raw_properties,
            },
        })?
        else {
            return Err(io::Error::other("Expected the wallpaper property list").into());
        };
        self.property_presentation
            .apply(&mut properties, steam_property_translations());
        Ok(properties)
    }
}

pub fn sort_projects(projects: &mut [Project]) {
    projects.sort_by(|a, b| {
        a.outputs
            .is_empty()
            .cmp(&b.outputs.is_empty())
            .then_with(|| b.example.cmp(&a.example))
            .then_with(|| a.title.cmp(&b.title))
    });
}

fn discover_projects(
    discovery: Option<&SteamDiscovery>,
    mut saved: BTreeMap<PathBuf, Vec<OutputId>>,
) -> (Vec<Project>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut paths: BTreeSet<_> = saved.keys().cloned().collect();
    let mut examples = BTreeSet::new();
    if let Some(discovery) = discovery {
        for project in discovery.workshop_projects() {
            match project {
                Ok(path) => {
                    paths.insert(path);
                }
                Err(error) => warnings.push(error.to_string()),
            }
        }
        examples.extend(
            EXAMPLE_WORKSHOP_IDS
                .into_iter()
                .filter_map(|id| discovery.workshop_directory(id).ok()?.canonicalize().ok()),
        );
        paths.extend(examples.iter().cloned());
    }
    let mut seen = BTreeSet::new();
    let mut projects: Vec<_> = paths
        .iter()
        .filter_map(|path| match Project::open_with_discovery(path, discovery) {
            Ok(project) => Some(project),
            Err(error) => {
                warnings.push(format!("Could not read {}. {error}", path.display()));
                None
            }
        })
        .filter(|project| seen.insert(project.path.clone()))
        .map(|mut project| {
            project.outputs = saved
                .remove(Path::new(project.path.as_str()))
                .unwrap_or_default();
            project.example = examples.contains(Path::new(project.path.as_str()));
            project
        })
        .collect();
    sort_projects(&mut projects);
    (projects, warnings)
}

pub struct Catalog {
    pub projects: Vec<Project>,
    pub outputs: Vec<OutputId>,
    pub playlist_outputs: Vec<OutputId>,
    pub warnings: Vec<String>,
}

fn store() -> Result<SettingsStore> {
    Ok(settings_store()?)
}

pub(crate) fn config() -> std::result::Result<wallpaperengine_runtime::settings::Config, String> {
    store()
        .and_then(|store| Ok(store.config()?))
        .map_err(|error| error.to_string())
}

pub(crate) fn restore_properties(wallpaper: &mut Wallpaper) -> std::result::Result<(), String> {
    store()
        .and_then(|store| Ok(store.restore_properties(wallpaper)?))
        .map_err(|error| error.to_string())
}

fn steam_discovery() -> Result<SteamDiscovery> {
    Ok(SteamDiscovery::from_environment()?)
}

fn read_playlist_catalog(path: &Path) -> io::Result<PlaylistCatalog> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_BODY_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Playlist catalog exceeds 1 MiB",
        ));
    }
    let json = std::str::from_utf8(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    PlaylistCatalog::parse(json)
}

fn playlist_choices_from(path: &Path) -> io::Result<(Vec<PlaylistName>, Vec<String>)> {
    let catalog = read_playlist_catalog(path)?;
    let mut warnings: Vec<_> = catalog
        .diagnostics
        .into_iter()
        .map(|diagnostic| format!("{} — {}", diagnostic.location, diagnostic.message))
        .collect();
    let mut names = Vec::new();
    for name in catalog.playlists.into_keys() {
        match PlaylistName::new(name.clone()) {
            Ok(name) => names.push(name),
            Err(error) => warnings.push(format!("Could not use playlist {name:?}. {error}")),
        }
    }
    Ok((names, warnings))
}

pub(crate) fn list_playlists() -> std::result::Result<(Vec<PlaylistName>, Vec<String>), String> {
    let discovery = steam_discovery().map_err(|error| error.to_string())?;
    match discovery
        .config_path()
        .and_then(|path| playlist_choices_from(&path))
    {
        Ok(choices) => Ok(choices),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((Vec::new(), Vec::new())),
        Err(error) => Err(format!("Could not read Steam playlists. {error}")),
    }
}

fn playlist_preview_from(catalog_path: &Path, name: &PlaylistName) -> Result<Project> {
    let catalog = read_playlist_catalog(catalog_path)?;
    let mut failures: Vec<_> = catalog
        .diagnostics
        .iter()
        .map(|diagnostic| format!("{} — {}", diagnostic.location, diagnostic.message))
        .collect();
    let items = &catalog
        .playlists
        .get(name.as_str())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "Playlist not found or has no usable items. {}. {}",
                    name.as_str(),
                    failures.join("; ")
                ),
            )
        })?
        .items;
    for path in items {
        match Project::open(path) {
            Ok(project) => return Ok(project),
            Err(error) => failures.push(format!("Could not read {}. {error}", path.display())),
        }
    }
    Err(io::Error::other(format!(
        "Playlist has no valid wallpaper: {}. {}",
        name.as_str(),
        failures.join("; ")
    ))
    .into())
}

pub(crate) fn playlist_preview(name: &PlaylistName) -> std::result::Result<Project, String> {
    (|| -> Result<Project> {
        let path = steam_discovery()?.config_path()?;
        playlist_preview_from(&path, name)
    })()
    .map_err(|error| format!("Could not open playlist. {error}"))
}

pub(crate) fn playlist_wallpaper(
    mut wallpaper: Wallpaper,
    name: PlaylistName,
    initial_project: Option<ProjectSource>,
) -> std::result::Result<Wallpaper, String> {
    let catalog_path = (|| -> Result<FilePath> {
        let path = steam_discovery()?.config_path()?;
        let path = path
            .to_str()
            .ok_or_else(|| io::Error::other("Steam playlist catalog path is not UTF-8"))?;
        Ok(FilePath::new(path)?)
    })()
    .map_err(|error| format!("Could not locate Steam playlists. {error}"))?;
    wallpaper.source = WallpaperSource::Playlist {
        name,
        catalog_path,
        initial_project,
    };
    Ok(wallpaper)
}

fn steam_property_translations() -> &'static Translations {
    static TRANSLATIONS: OnceLock<Translations> = OnceLock::new();
    TRANSLATIONS.get_or_init(|| {
        steam_discovery()
            .ok()
            .and_then(|discovery| discovery.app_directory().ok())
            .map(|directory| application_translations(&directory))
            .unwrap_or_default()
    })
}

fn playback_wallpaper(
    mut wallpaper: Wallpaper,
    discover: impl FnOnce() -> Result<SteamDiscovery>,
) -> Result<Wallpaper> {
    if wallpaper.assets_override.is_none() {
        let assets = discover()?.assets_directory(None);
        let assets = assets
            .to_str()
            .ok_or_else(|| io::Error::other("Wallpaper assets path is not UTF-8"))?;
        wallpaper.assets_override = Some(FilePath::new(assets)?);
    }
    Ok(wallpaper)
}

pub fn autostart() -> std::result::Result<bool, String> {
    store()
        .and_then(|store| Ok(store.read()?.general.autostart))
        .map_err(|error| error.to_string())
}

pub fn set_autostart(value: bool) -> std::result::Result<SavedValue<bool>, String> {
    let store = store().map_err(|error| error.to_string())?;
    let saved = read_updated_settings(
        store.update_general(GeneralPatch {
            autostart: Some(value),
            ..Default::default()
        }),
        || store.read(),
    )?;
    Ok(SavedValue {
        value: saved.value.general.autostart,
        warning: saved.warning,
    })
}

pub(crate) fn crossfade_ms() -> std::result::Result<u64, String> {
    store()
        .and_then(|store| Ok(store.read()?.general.fade_ms))
        .map_err(|error| error.to_string())
}

pub(crate) fn set_crossfade_ms(value: u64) -> std::result::Result<SavedValue<u64>, String> {
    let store = store().map_err(|error| error.to_string())?;
    let saved = read_updated_settings(
        store.update_general(GeneralPatch {
            fade_ms: Some(value),
            ..Default::default()
        }),
        || store.read(),
    )?;
    Ok(SavedValue {
        value: saved.value.general.fade_ms,
        warning: saved.warning,
    })
}

pub(crate) fn gpu_active_bytes() -> std::result::Result<u64, String> {
    store()
        .and_then(|store| Ok(store.read()?.general.gpu_active_bytes))
        .map_err(|error| error.to_string())
}

pub(crate) fn set_gpu_active_bytes(value: u64) -> std::result::Result<SavedValue<u64>, String> {
    let store = store().map_err(|error| error.to_string())?;
    let saved = read_updated_settings(
        store.update_general(GeneralPatch {
            gpu_active_bytes: Some(value),
            ..Default::default()
        }),
        || store.read(),
    )?;
    Ok(SavedValue {
        value: saved.value.general.gpu_active_bytes,
        warning: saved.warning,
    })
}

fn read_updated_settings(
    result: std::result::Result<Snapshot, StoreError>,
    read: impl FnOnce() -> std::result::Result<Snapshot, StoreError>,
) -> std::result::Result<SavedValue<Snapshot>, String> {
    match result {
        Ok(snapshot) => Ok(SavedValue::durable(snapshot)),
        Err(StoreError::DurabilityUnknown(error)) => {
            let value = read().map_err(|read_error| format!("Settings were replaced, but their current value and durability are unknown. Directory synchronization failed. {error}. Readback failed. {read_error}"))?;
            Ok(SavedValue {
                value,
                warning: Some(format!(
                    "Settings were replaced and read back, but their durability could not be confirmed. {error}"
                )),
            })
        }
        Err(error) => Err(error.to_string()),
    }
}

pub fn discover() -> std::result::Result<Catalog, String> {
    (|| -> Result<Catalog> {
        let snapshot = store()?.read()?;
        let mut warnings = Vec::new();
        let discovery = match steam_discovery() {
            Ok(discovery) => Some(discovery),
            Err(error) => {
                warnings.push(format!("Could not discover Steam. {error}"));
                None
            }
        };
        let mut playlist_outputs = Vec::new();
        let mut saved = BTreeMap::<PathBuf, Vec<OutputId>>::new();
        for (output, assignment) in &snapshot.assignments {
            let path = match &assignment.wallpaper.source {
                WallpaperSource::Path { path } => PathBuf::from(path.as_str()),
                WallpaperSource::Workshop { id } => {
                    let Some(discovery) = &discovery else {
                        continue;
                    };
                    match discovery.workshop_directory(id.as_str()) {
                        Ok(path) => path,
                        Err(error) => {
                            warnings.push(format!(
                                "Could not find Workshop item {}. {error}",
                                id.as_str()
                            ));
                            continue;
                        }
                    }
                }
                WallpaperSource::Playlist { .. } => {
                    playlist_outputs.push(output.clone());
                    continue;
                }
            };
            saved
                .entry(path.canonicalize().unwrap_or(path))
                .or_default()
                .push(output.clone());
        }
        let (projects, project_warnings) = discover_projects(discovery.as_ref(), saved);
        warnings.extend(project_warnings);
        let mut outputs: BTreeSet<_> = snapshot.assignments.keys().cloned().collect();
        match WaylandHost::<()>::connect(30) {
            Ok(host) => {
                outputs.extend(
                    host.outputs()
                        .into_iter()
                        .filter_map(|info| OutputId::new(info.name?).ok()),
                );
            }
            Err(error) => warnings.push(format!("Could not discover display outputs. {error}")),
        }
        Ok(Catalog {
            projects,
            outputs: outputs.into_iter().collect(),
            playlist_outputs,
            warnings,
        })
    })()
    .map_err(|error| error.to_string())
}

pub(crate) fn playlist_paths(outputs: &[OutputId]) -> Result<BTreeMap<OutputId, FilePath>> {
    let endpoint = Endpoint::from_environment()?;
    let mut client = endpoint.connect()?;
    let Message::Reply {
        result: QueryResult::Status { snapshot },
        ..
    } = cli_client::execute(&mut client, Operation::Status {}, || endpoint.connect())?
    else {
        return Err(io::Error::other("Expected wallpaper status").into());
    };
    Ok(snapshot
        .outputs
        .into_iter()
        .filter_map(|state| {
            if !outputs.contains(&state.output_id) {
                return None;
            }
            let WallpaperSource::Path { path } = state.displayed?.wallpaper.source else {
                return None;
            };
            Some((state.output_id, path))
        })
        .collect())
}

fn endpoint() -> Result<(Endpoint, PathBuf)> {
    let daemon = std::env::current_exe()?.with_file_name("wallpaperengine-app");
    Ok((Endpoint::from_environment()?, daemon))
}

fn run(operation: Operation) -> Result<Message> {
    let (endpoint, daemon) = endpoint()?;
    let mut client = endpoint.connect_or_start(&daemon)?;
    cli_client::execute(&mut client, operation, || endpoint.connect())
        .map_err(|error| error as Box<dyn std::error::Error>)
}

pub(crate) fn execute_wallpaper(operation: Operation) -> std::result::Result<(), String> {
    let prepare = |wallpaper| -> std::result::Result<Wallpaper, String> {
        let wallpaper =
            playback_wallpaper(wallpaper, steam_discovery).map_err(|error| error.to_string())?;
        wallpaper.validate().map_err(|error| error.to_string())?;
        Ok(wallpaper)
    };
    let operation = match operation {
        Operation::Select { target, wallpaper } => Operation::Select {
            target,
            wallpaper: prepare(wallpaper)?,
        },
        Operation::Window {
            wallpaper,
            geometry,
        } => Operation::Window {
            wallpaper: prepare(wallpaper)?,
            geometry,
        },
        _ => return Err("Expected wallpaper playback or a separate wallpaper window".into()),
    };
    run(operation)
        .map(|_| ())
        .map_err(|error| wallpaper_application_error(error.as_ref()))
}

fn wallpaper_application_error(error: &(dyn std::error::Error + 'static)) -> String {
    use cli_client::FailureReason;

    let Some(failure) = error.downcast_ref::<cli_client::Failure>() else {
        return format!("Wallpaper request was not sent. {error}");
    };
    let message = match &failure.reason {
        FailureReason::Rejected(_) => "Wallpaper request was rejected.",
        FailureReason::Terminal(_) => "Wallpaper application did not complete successfully.",
        _ if failure.key.is_none() => "Wallpaper request was not sent.",
        FailureReason::Transport(_) => {
            "The wallpaper application result is unconfirmed because the connection to the wallpaper daemon failed. Check the displays before applying again."
        }
        FailureReason::Unknown(UnknownReason::BootChanged) => {
            "The wallpaper daemon restarted. The wallpaper application result is unknown. Check the displays before applying again."
        }
        FailureReason::Unknown(_) | FailureReason::Protocol(_) => {
            "The wallpaper application result is unconfirmed. Check the displays before applying again."
        }
        FailureReason::Pending => "Wallpaper application is still pending.",
    };
    let detail = match &failure.reason {
        FailureReason::Transport(error) => Some(error.to_string()),
        FailureReason::Protocol(reason) => Some((*reason).to_owned()),
        FailureReason::Rejected(error) => {
            Some(serde_json::to_string(error).expect("protocol error serializes"))
        }
        FailureReason::Terminal(outcome) => {
            Some(serde_json::to_string(outcome).expect("outcome serializes"))
        }
        FailureReason::Unknown(UnknownReason::BootChanged) | FailureReason::Pending => None,
        FailureReason::Unknown(reason) => {
            Some(serde_json::to_string(reason).expect("unknown reason serializes"))
        }
    };
    let mut message = message.to_owned();
    if let Some(detail) = detail {
        message.push('\n');
        message.push_str(&detail);
    }
    if let Some(key) = &failure.key {
        message.push_str("\nrequest_key=");
        message.push_str(&serde_json::to_string(key).expect("key serializes"));
    }
    message
}

pub(crate) fn stop_targets(targets: Targets) -> std::result::Result<(), String> {
    run(Operation::Stop { targets })
        .map(|_| ())
        .map_err(|error| error.to_string())
}

pub(crate) fn set_property(
    targets: Targets,
    property: RawProperty,
) -> std::result::Result<(), String> {
    (|| -> Result<()> {
        let endpoint = Endpoint::from_environment()?;
        let mut client = endpoint.connect()?;
        cli_client::execute(
            &mut client,
            Operation::SetProperty { targets, property },
            || endpoint.connect(),
        )?;
        Ok(())
    })()
    .map_err(|error| error.to_string())
}

pub struct Preview {
    client: Client,
    scope: ClientScope,
    scope_expires: Instant,
    session: SessionId,
    release: Option<PreviewFrameId>,
    size: Dimensions,
    next_id: u64,
}

impl Preview {
    pub fn open(wallpaper: Wallpaper, size: Dimensions) -> Result<Self> {
        let wallpaper = playback_wallpaper(wallpaper, steam_discovery)?;
        let (endpoint, daemon) = endpoint()?;
        let mut client = endpoint.connect_or_start(&daemon)?;
        let mut next_id = 0;
        let (scope, scope_expires) = acquire(&mut client, &mut next_id)?;
        let outcome = mutate(
            &mut client,
            &scope,
            &mut next_id,
            Operation::OpenPreview {
                wallpaper,
                size,
                muted: true,
            },
        )?;
        let SuccessResult::SessionOpened {
            session_id: session,
        } = outcome
        else {
            return Err(io::Error::other("Unexpected preview completion").into());
        };
        Ok(Self {
            client,
            scope,
            scope_expires,
            session,
            release: None,
            size,
            next_id,
        })
    }

    pub fn resize(&mut self, size: Dimensions) -> Result<()> {
        if size != self.size {
            if Instant::now() >= self.scope_expires {
                (self.scope, self.scope_expires) = acquire(&mut self.client, &mut self.next_id)?;
            }
            let outcome = mutate(
                &mut self.client,
                &self.scope,
                &mut self.next_id,
                Operation::ResizePreview {
                    session_id: self.session.clone(),
                    size,
                },
            )?;
            if !matches!(outcome, SuccessResult::PreviewResized { .. }) {
                return Err(io::Error::other("Unexpected preview resize completion").into());
            }
            self.size = size;
        }
        Ok(())
    }

    pub fn frame(&mut self) -> Result<Option<Arc<RenderImage>>> {
        let release = self.release.take();
        let Some(frame) = self.frame_reply(release)? else {
            return Ok(None);
        };
        self.release = Some(frame.id);
        read_image(frame, self.size).map(Some)
    }

    fn frame_reply(&mut self, release: Option<PreviewFrameId>) -> Result<Option<PreviewFrame>> {
        let id = next_request(&mut self.next_id)?;
        self.client.send(
            id.clone(),
            Some(self.scope.clone()),
            Operation::PreviewFrame {
                session_id: self.session.clone(),
                release,
            },
        )?;
        match self.client.receive()? {
            Message::Reply {
                id: reply,
                result: QueryResult::PreviewFrame { frame },
            } if reply == id => Ok(frame),
            Message::Rejected { error, .. } => Err(io::Error::other(error.message).into()),
            _ => Err(io::Error::other("Unexpected preview image response").into()),
        }
    }
}

fn next_request(next: &mut u64) -> Result<RequestId> {
    *next = next
        .checked_add(1)
        .ok_or_else(|| io::Error::other("Preview requests exhausted"))?;
    Ok(RequestId::new(format!("preview-{next}"))?)
}

fn acquire(client: &mut Client, next: &mut u64) -> Result<(ClientScope, Instant)> {
    let sent = Instant::now();
    let request = next_request(next)?;
    client.send(request.clone(), None, Operation::AcquireClient {})?;
    match client.receive()? {
        Message::Reply {
            id,
            result: QueryResult::Client { lease, server_time },
        } if id == request => {
            let remaining = lease.expires_at.0.saturating_sub(server_time.0);
            let renew = Duration::from_millis(remaining.saturating_sub(5_000));
            Ok((lease.scope, sent.checked_add(renew).unwrap_or(sent)))
        }
        Message::Rejected { error, .. } => Err(io::Error::other(error.message).into()),
        _ => Err(io::Error::other("Unexpected preview client response").into()),
    }
}

fn mutate(
    client: &mut Client,
    scope: &ClientScope,
    next: &mut u64,
    operation: Operation,
) -> Result<SuccessResult> {
    let id = next_request(next)?;
    client.send(id.clone(), Some(scope.clone()), operation)?;
    let key = RequestKey {
        scope: scope.clone(),
        request_id: id,
    };
    match client.receive()? {
        Message::Accepted { key: reply } if reply == key => {}
        Message::Rejected { error, .. } => return Err(io::Error::other(error.message).into()),
        _ => return Err(io::Error::other("Unexpected preview acceptance").into()),
    }
    match client.receive_blocking()? {
        Message::Completed {
            key: reply,
            outcome,
        } if reply == key => match outcome {
            TerminalOutcome::Success { result } => Ok(result),
            TerminalOutcome::Failed { error, .. } => Err(io::Error::other(error.message).into()),
            _ => Err(io::Error::other("Preview operation cancelled").into()),
        },
        _ => Err(io::Error::other("Unexpected preview completion").into()),
    }
}

fn read_image(frame: PreviewFrame, expected: Dimensions) -> Result<Arc<RenderImage>> {
    let width = frame.size.width.get();
    let height = frame.size.height.get();
    if frame.size != expected || frame.stride != width * 4 {
        return Err(io::Error::other("Unexpected preview image dimensions").into());
    }
    let mut rgba = vec![0; (frame.stride * height) as usize];
    File::open(frame.path.as_str())?.read_exact(&mut rgba)?;
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    if !frame.top_left {
        let stride = frame.stride as usize;
        for row in 0..height as usize / 2 {
            let opposite = (height as usize - 1 - row) * stride;
            let (first, second) = rgba.split_at_mut(opposite);
            first[row * stride..][..stride].swap_with_slice(&mut second[..stride]);
        }
    }
    let mut buffer =
        image::RgbaImage::from_raw(width, height, rgba).expect("validated frame dimensions");
    round_image_corners(&mut buffer);
    Ok(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU32;

    #[test]
    fn wallpaper_application_distinguishes_unsent_and_unconfirmed_requests() {
        let connection = io::Error::from(io::ErrorKind::ConnectionRefused);
        let unsent = wallpaper_application_error(&connection);
        assert!(
            unsent.starts_with("Wallpaper request was not sent."),
            "{unsent}"
        );

        let key = RequestKey {
            scope: ClientScope {
                boot_id: BootId::new("old-daemon").unwrap(),
                client_id: ClientId::new("client").unwrap(),
            },
            request_id: RequestId::new("apply-wallpaper").unwrap(),
        };
        let disconnected = cli_client::Failure {
            key: Some(key.clone()),
            reason: cli_client::FailureReason::Transport(connection.into()),
        };
        let unconfirmed = wallpaper_application_error(&disconnected);
        assert!(
            unconfirmed.contains("application result is unconfirmed"),
            "{unconfirmed}"
        );
        assert!(
            unconfirmed.contains("connection to the wallpaper daemon failed"),
            "{unconfirmed}"
        );
        assert!(unconfirmed.contains("apply-wallpaper"), "{unconfirmed}");
        assert!(unconfirmed.contains("old-daemon"), "{unconfirmed}");
        assert_eq!(unconfirmed.matches("unconfirmed").count(), 1);
        assert!(unconfirmed.contains("connection refused"), "{unconfirmed}");

        let restarted = cli_client::Failure {
            key: Some(key),
            reason: cli_client::FailureReason::Unknown(UnknownReason::BootChanged),
        };
        let unknown = wallpaper_application_error(&restarted);
        assert!(unknown.contains("wallpaper daemon restarted"), "{unknown}");
        assert!(
            unknown.contains("application result is unknown"),
            "{unknown}"
        );
    }

    #[test]
    fn wallpaper_application_reports_rejection_failure_and_pending_separately() {
        let error = ProtocolError {
            code: ErrorCode::ResourceExhausted,
            message: "GPU budget exceeded".into(),
        };
        let key = RequestKey {
            scope: ClientScope {
                boot_id: BootId::new("daemon").unwrap(),
                client_id: ClientId::new("client").unwrap(),
            },
            request_id: RequestId::new("apply-wallpaper").unwrap(),
        };
        for (reason, expected) in [
            (
                cli_client::FailureReason::Rejected(error.clone()),
                "Wallpaper request was rejected.",
            ),
            (
                cli_client::FailureReason::Terminal(TerminalOutcome::Failed {
                    error,
                    effect: FailureEffect::Unchanged,
                }),
                "Wallpaper application did not complete successfully.",
            ),
            (
                cli_client::FailureReason::Pending,
                "Wallpaper application is still pending.",
            ),
        ] {
            let failure = cli_client::Failure {
                key: Some(key.clone()),
                reason,
            };
            let failure: Box<dyn std::error::Error> = Box::new(failure);
            let message = wallpaper_application_error(failure.as_ref());
            assert!(message.starts_with(expected), "{message}");
            assert!(message.contains("apply-wallpaper"), "{message}");
        }
    }

    #[test]
    fn live_preview_frames_keep_all_four_corners_transparent() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("frame.rgba");
        let size = Dimensions {
            width: NonZeroU32::new(320).unwrap(),
            height: NonZeroU32::new(180).unwrap(),
        };
        let (width, height) = (size.width.get() as usize, size.height.get() as usize);
        std::fs::write(&path, [32, 48, 64, 255].repeat(width * height)).unwrap();
        let image = read_image(
            PreviewFrame {
                id: PreviewFrameId {
                    generation: 1,
                    sequence: 1,
                },
                path: FilePath::new(path.to_str().unwrap()).unwrap(),
                size,
                stride: size.width.get() * 4,
                top_left: true,
            },
            size,
        )
        .unwrap();
        let pixels = image.as_bytes(0).unwrap();
        let pixel = |x, y| &pixels[(y * width + x) * 4..(y * width + x) * 4 + 4];
        for (x, y) in [
            (0, 0),
            (width - 1, 0),
            (0, height - 1),
            (width - 1, height - 1),
        ] {
            assert_eq!(pixel(x, y)[3], 0, "preview corner at {x},{y}");
        }
        assert_eq!(pixel(width / 2, height / 2), &[64, 48, 32, 255]);
    }

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("lwe-gui-{name}-{}", std::process::id()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn wallpaper_source_accepts_local_project_folders() {
        let root = Fixture::new("source-folder");
        std::fs::write(
            root.0.join("project.json"),
            r#"{"type":"scene","title":"Local wallpaper"}"#,
        )
        .unwrap();

        let project = Project::open_source(root.0.to_str().unwrap()).unwrap();
        assert_eq!(project.title, "Local wallpaper");
        assert_eq!(
            project.path.as_str(),
            root.0.canonicalize().unwrap().to_str().unwrap()
        );
    }

    #[test]
    fn playlist_preview_skips_folders_without_valid_project_metadata() {
        let root = Fixture::new("playlist-preview");
        let broken = root.0.join("broken");
        let ready = root.0.join("ready");
        std::fs::create_dir(&broken).unwrap();
        std::fs::create_dir(&ready).unwrap();
        std::fs::write(
            ready.join("project.json"),
            r#"{"type":"web","title":"Playable wallpaper"}"#,
        )
        .unwrap();
        let catalog = root.0.join("config.json");
        std::fs::write(
            &catalog,
            serde_json::json!({"steamuser": {"general": {"playlists": [{
                "name": "Favorites", "items": [broken, ready]
            }]}}})
            .to_string(),
        )
        .unwrap();

        let name = PlaylistName::new("Favorites").unwrap();
        let project = playlist_preview_from(&catalog, &name).unwrap();
        assert_eq!(project.title, "Playable wallpaper");
        assert!(project.web);
    }

    #[test]
    fn wallpaper_uses_its_declared_thumbnail_before_the_default_name() {
        let root = Fixture::new("preview-priority");
        std::fs::write(
            root.0.join("project.json"),
            r#"{"type":"scene","preview":"cover.png"}"#,
        )
        .unwrap();
        for (name, color) in [
            ("cover.png", [255, 32, 16, 255]),
            ("preview.png", [0, 0, 0, 255]),
        ] {
            image::RgbaImage::from_pixel(640, 360, image::Rgba(color))
                .save(root.0.join(name))
                .unwrap();
        }
        let project = Project::open(&root.0).unwrap();
        let image = project.thumbnail.unwrap().decode().unwrap();
        assert_eq!(image.size(0), gpui_kit::size(480.into(), 270.into()));
        assert_eq!(image.frame_count(), 1);
        let pixel = |x: usize, y: usize| {
            let index = (y * THUMBNAIL_SIZE.0 as usize + x) * 4;
            &image.as_bytes(0).unwrap()[index..index + 4]
        };
        for (x, y) in [(0, 0), (479, 0), (0, 269), (479, 269)] {
            assert_eq!(pixel(x, y)[3], 0);
        }
        assert_eq!(pixel(240, 135), &[16, 32, 255, 255]);
    }

    #[test]
    fn wallpaper_ignores_previews_outside_its_project() {
        let outside = Fixture::new("preview-outside");
        let root = outside.0.join("project");
        std::fs::create_dir(&root).unwrap();
        let secret = outside.0.join("outside.png");
        std::fs::write(&secret, "outside").unwrap();
        std::os::unix::fs::symlink(&secret, root.join("preview.jpg")).unwrap();
        std::fs::write(
            root.join("project.json"),
            r#"{"type":"scene","preview":"../outside.png"}"#,
        )
        .unwrap();
        assert!(Project::open(&root).unwrap().thumbnail_source().is_none());
        std::fs::write(root.join("preview.png"), "inside").unwrap();
        let project = Project::open(&root).unwrap();
        assert_eq!(project.thumbnail.unwrap().path, root.join("preview.png"));
    }

    #[test]
    fn animated_wallpaper_thumbnail_displays_only_its_first_frame() {
        let root = Fixture::new("preview-animated");
        std::fs::write(root.0.join("project.json"), r#"{"type":"scene"}"#).unwrap();
        {
            let file = File::create(root.0.join("preview.gif")).unwrap();
            let mut encoder = image::codecs::gif::GifEncoder::new(file);
            for rgba in [[255, 0, 0, 255], [0, 0, 255, 255]] {
                encoder
                    .encode_frame(image::Frame::new(image::RgbaImage::from_pixel(
                        2,
                        2,
                        image::Rgba(rgba),
                    )))
                    .unwrap();
            }
        }
        let project = Project::open(&root.0).unwrap();
        let image = project.thumbnail.unwrap().decode().unwrap();
        assert_eq!(image.frame_count(), 1);
        let center = (135 * THUMBNAIL_SIZE.0 as usize + 240) * 4;
        assert_eq!(
            &image.as_bytes(0).unwrap()[center..center + 4],
            &[0, 0, 255, 255]
        );
    }

    #[test]
    fn preview_and_apply_use_the_discovered_wallpaper_assets() {
        let home = Fixture::new("playback-assets");
        let assets = home
            .0
            .join(".local/share/Steam/steamapps/common/wallpaper_engine/assets");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(home.0.join("project.json"), r#"{"type":"scene"}"#).unwrap();
        let discovery = SteamDiscovery::new(&home.0, home.0.join("wallpaperengine-gui")).unwrap();
        let project = Project::open(&home.0).unwrap();
        let preferences = crate::playback_preferences::PlaybackPreferences::default();
        let wallpaper = preferences.wallpaper(
            WallpaperSource::Path { path: project.path },
            project.web,
            Vec::new(),
        );
        let wallpaper = playback_wallpaper(wallpaper, || Ok(discovery)).unwrap();
        assert_eq!(
            wallpaper.assets_override.as_ref().map(FilePath::as_str),
            assets.to_str()
        );
        assert!(wallpaperengine_app::daemon::playback::supported(
            &Operation::OpenPreview {
                wallpaper: wallpaper.clone(),
                size: Dimensions {
                    width: 320.try_into().unwrap(),
                    height: 180.try_into().unwrap(),
                },
                muted: true,
            }
        ));
        let output = OutputId::new("HEADLESS-1").unwrap();
        let operation = preferences.operation(wallpaper, Some(&output)).unwrap();
        assert!(wallpaperengine_app::daemon::playback::supported(&operation));
    }

    #[test]
    fn workshop_catalog_lists_presets_with_their_own_identity() {
        let home = Fixture::new("workshop-preset");
        let workshop = home
            .0
            .join(".local/share/Steam/steamapps/workshop/content/431960");
        let preset = workshop.join("2");
        for (path, metadata) in [
            (
                workshop.join("1"),
                r#"{"title":"Base","type":"Web","file":"index.html"}"#,
            ),
            (
                preset.clone(),
                r#"{"title":"Preset","dependency":"1","preset":{}}"#,
            ),
        ] {
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("project.json"), metadata).unwrap();
        }
        let discovery = SteamDiscovery::new(&home.0, home.0.join("wallpaperengine-gui")).unwrap();

        let (projects, _) = discover_projects(Some(&discovery), BTreeMap::new());
        let selected = projects
            .iter()
            .find(|project| project.title == "Preset")
            .unwrap();
        assert!(selected.web);
        assert_eq!(selected.path.as_str(), preset.to_str().unwrap());
        assert_eq!(
            selected.workshop_url().as_deref(),
            Some("https://steamcommunity.com/sharedfiles/filedetails/?id=2")
        );
    }

    #[test]
    fn configured_wallpaper_is_first_and_lists_all_its_outputs() {
        let root = Fixture::new("configured");
        let mut saved = BTreeMap::new();
        for title in ["Autumn", "Winter"] {
            let path = root.0.join(title);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                path.join("project.json"),
                serde_json::json!({"title": title, "type": "scene"}).to_string(),
            )
            .unwrap();
            saved.insert(path, Vec::new());
        }
        let outputs = vec![
            OutputId::new("DP-1").unwrap(),
            OutputId::new("DP-2").unwrap(),
        ];
        saved.insert(root.0.join("Winter"), outputs.clone());
        let (projects, _) = discover_projects(None, saved);
        assert_eq!(projects[0].title, "Winter");
        assert_eq!(projects[0].outputs, outputs);
        assert!(projects[1].outputs.is_empty());
    }

    #[test]
    fn installed_examples_are_listed_before_other_workshop_projects() {
        let home = Fixture::new("workshop");
        let workshop = home
            .0
            .join(".local/share/Steam/steamapps/workshop/content/431960");
        for (id, title) in [
            ("1132505365", "Landscape"),
            ("1212260969", "Rainfall"),
            ("999", "First alphabetically"),
        ] {
            let path = workshop.join(id);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                path.join("project.json"),
                serde_json::json!({ "title": title, "type": "scene" }).to_string(),
            )
            .unwrap();
        }
        let discovery = SteamDiscovery::new(&home.0, home.0.join("wallpaperengine-gui")).unwrap();
        let (projects, _) = discover_projects(Some(&discovery), BTreeMap::new());
        assert_eq!(
            projects
                .iter()
                .map(|project| project.title.as_str())
                .collect::<Vec<_>>(),
            ["Landscape", "Rainfall", "First alphabetically"]
        );
        assert_eq!(
            projects[1].workshop_url().as_deref(),
            Some("https://steamcommunity.com/sharedfiles/filedetails/?id=1212260969")
        );
    }

    #[test]
    fn workshop_download_links_to_the_installed_item() {
        let root = Fixture::new("workshop-link");
        let path = root.0.join("steamapps/workshop/content/431960/12345");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("project.json"),
            r#"{"type":"scene","workshopid":"67890"}"#,
        )
        .unwrap();

        assert_eq!(
            Project::open(&path).unwrap().workshop_url().as_deref(),
            Some("https://steamcommunity.com/sharedfiles/filedetails/?id=12345")
        );
    }

    #[test]
    fn copied_wallpaper_uses_its_workshop_metadata() {
        let root = Fixture::new("workshop-metadata");
        for id in [
            serde_json::json!("9007199254740993"),
            serde_json::json!(9_007_199_254_740_993_u64),
        ] {
            std::fs::write(
                root.0.join("project.json"),
                serde_json::json!({ "type": "scene", "workshopid": id }).to_string(),
            )
            .unwrap();

            assert_eq!(
                Project::open(&root.0).unwrap().workshop_url().as_deref(),
                Some("https://steamcommunity.com/sharedfiles/filedetails/?id=9007199254740993")
            );
        }
    }

    #[test]
    fn local_wallpaper_without_a_valid_workshop_id_has_no_link() {
        let root = Fixture::new("local-workshop-link");
        let path = root.0.join("12345");
        std::fs::create_dir(&path).unwrap();
        for metadata in [
            r#"{"type":"scene"}"#,
            r#"{"type":"scene","workshopid":0}"#,
            r#"{"type":"scene","workshopid":-1}"#,
            r#"{"type":"scene","workshopid":"+42"}"#,
            r#"{"type":"scene","workshopid":"42&other=1"}"#,
        ] {
            std::fs::write(path.join("project.json"), metadata).unwrap();
            assert_eq!(Project::open(&path).unwrap().workshop_url(), None);
        }
    }
}

#[cfg(test)]
mod discovery_recovery_tests {
    use super::*;

    #[test]
    fn playlist_choices_keep_valid_names_and_report_missing_items() {
        let root = tempfile::tempdir().unwrap();
        let good = root.path().join("good");
        std::fs::create_dir(&good).unwrap();
        let missing = root.path().join("missing");
        let config = root.path().join("config.json");
        std::fs::write(
            &config,
            serde_json::json!({"steamuser": {"general": {"playlists": [{
                "name": "Favorites", "items": [good, missing]
            }]}}})
            .to_string(),
        )
        .unwrap();
        let (names, warnings) = playlist_choices_from(&config).unwrap();
        assert_eq!(names, [PlaylistName::new("Favorites").unwrap()]);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains(missing.to_str().unwrap()))
        );
    }

    #[test]
    fn invalid_playlist_reports_each_candidate_and_its_reason() {
        let root = tempfile::tempdir().unwrap();
        let broken = root.path().join("broken");
        std::fs::create_dir(&broken).unwrap();
        std::fs::write(broken.join("project.json"), b"{broken").unwrap();
        let missing = root.path().join("missing");
        let catalog = root.path().join("config.json");
        std::fs::write(
            &catalog,
            serde_json::json!({"steamuser": {"general": {"playlists": [{
                "name": "Broken", "items": [broken, missing]
            }]}}})
            .to_string(),
        )
        .unwrap();
        let error = playlist_preview_from(&catalog, &PlaylistName::new("Broken").unwrap())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(broken.to_str().unwrap()));
        assert!(error.contains(missing.to_str().unwrap()));
        assert!(error.contains("Could not read"));
    }

    #[test]
    fn catalog_keeps_valid_projects_and_reports_broken_metadata() {
        let root = tempfile::tempdir().unwrap();
        let good = root.path().join("good");
        let broken = root.path().join("broken");
        for path in [&good, &broken] {
            std::fs::create_dir(path).unwrap();
        }
        std::fs::write(
            good.join("project.json"),
            r#"{"title":"Good","type":"scene"}"#,
        )
        .unwrap();
        std::fs::write(broken.join("project.json"), b"{broken").unwrap();
        let (projects, warnings) = discover_projects(
            None,
            BTreeMap::from([(good, vec![]), (broken.clone(), vec![])]),
        );
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].title, "Good");
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains(broken.to_str().unwrap()))
        );
    }
}

#[cfg(test)]
mod settings_recovery_tests {
    use super::*;

    #[test]
    fn settings_readback_keeps_the_visible_value_after_directory_sync_failure() {
        let directory = tempfile::tempdir().unwrap();
        let store = SettingsStore::open(directory.path().join("settings")).unwrap();
        store
            .update_general(GeneralPatch {
                autostart: Some(true),
                fade_ms: Some(700),
                ..Default::default()
            })
            .unwrap();
        let recovered = read_updated_settings(
            Err(StoreError::DurabilityUnknown(io::Error::other(
                "injected fsync error",
            ))),
            || store.read(),
        )
        .unwrap();
        assert!(recovered.value.general.autostart);
        assert_eq!(recovered.value.general.fade_ms, 700);
        assert!(recovered.warning.unwrap().contains("injected fsync error"));
    }

    #[test]
    fn failed_settings_readback_reports_both_failures() {
        let error = read_updated_settings(
            Err(StoreError::DurabilityUnknown(io::Error::other(
                "sync failed",
            ))),
            || Err(StoreError::Io(io::Error::other("read failed"))),
        )
        .unwrap_err();
        assert!(error.contains("current value and durability are unknown"));
        assert!(error.contains("sync failed"));
        assert!(error.contains("read failed"));
    }

    #[test]
    fn a_failed_settings_write_does_not_read_back_an_uncommitted_value() {
        let error = read_updated_settings(
            Err(StoreError::Io(io::Error::other("write failed"))),
            || panic!("failed writes have no replacement to read back"),
        )
        .unwrap_err();
        assert!(error.contains("write failed"));
    }
}
