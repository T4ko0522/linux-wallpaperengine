use crate::property_presentation::{PropertyPresentation, Translations, application_translations};
use gpui_kit::{App, Asset, ImageCacheError, ImageSource, RenderImage};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Cursor, Read},
    num::NonZeroU64,
    path::{Component, Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use wallpaperengine_app::{
    cli_client,
    daemon::{Endpoint, playback::settings_directory},
    discovery::SteamDiscovery,
};
use wallpaperengine_platform::wayland::WaylandHost;
use wallpaperengine_protocol::{client::Client, *};
use wallpaperengine_runtime::settings::{GeneralPatch, SettingsStore};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Show a few installed Scene and Video wallpapers at the top for the demo.
const EXAMPLE_WORKSHOP_IDS: [&str; 3] = ["1132505365", "1406075299", "1212260969"];

const MAX_THUMBNAIL_FILE_BYTES: u64 = 12 * 1024 * 1024;
const MAX_THUMBNAIL_SOURCE_EDGE: u32 = 4096;
const THUMBNAIL_SIZE: (u32, u32) = (480, 270);
const THUMBNAIL_CORNER_RADIUS: u32 = 22;
pub const THUMBNAIL_CORNER_RATIO: f32 = THUMBNAIL_CORNER_RADIUS as f32 / THUMBNAIL_SIZE.0 as f32;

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
        round_thumbnail_corners(&mut rgba);
        for pixel in rgba.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Ok(Arc::new(RenderImage::new([image::Frame::new(rgba)])))
    }
}

fn round_thumbnail_corners(image: &mut image::RgbaImage) {
    let radius = THUMBNAIL_CORNER_RADIUS as f32;
    let right = image.width() - 1;
    let bottom = image.height() - 1;
    for y in 0..THUMBNAIL_CORNER_RADIUS {
        for x in 0..THUMBNAIL_CORNER_RADIUS {
            let distance = (radius - x as f32 - 0.5).hypot(radius - y as f32 - 0.5);
            let coverage = (radius + 0.5 - distance).clamp(0., 1.);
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
    example: bool,
    thumbnail: Option<Arc<Thumbnail>>,
    workshop_id: Option<NonZeroU64>,
    property_presentation: Arc<PropertyPresentation>,
}

fn installed_workshop_id(path: &Path) -> Option<NonZeroU64> {
    if !path
        .parent()?
        .ends_with("steamapps/workshop/content/431960")
    {
        return None;
    }
    parse_workshop_id(path.file_name()?.to_str()?)
}

fn parse_workshop_id(id: &str) -> Option<NonZeroU64> {
    if !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    id.parse().ok()
}

impl Project {
    pub fn open(path: &Path) -> Result<Self> {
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
        let kind = metadata["type"].as_str().unwrap_or_default();
        if !matches!(kind, "scene" | "video" | "web") {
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
            web: kind == "web",
            example: false,
            thumbnail: Thumbnail::resolve(&path, metadata["preview"].as_str()),
            workshop_id,
            property_presentation: Arc::new(PropertyPresentation::from_project(&metadata)),
        })
    }

    pub fn workshop_url(&self) -> Option<String> {
        let id = self.workshop_id?;
        Some(format!(
            "https://steamcommunity.com/sharedfiles/filedetails/?id={id}"
        ))
    }

    pub fn thumbnail_source(&self) -> Option<ImageSource> {
        let thumbnail = self.thumbnail.clone()?;
        Some(ImageSource::Custom(Arc::new(move |window, cx| {
            window.use_asset::<Thumbnail>(&thumbnail, cx)
        })))
    }

    pub fn wallpaper(&self, properties: Vec<RawProperty>) -> Wallpaper {
        let mut wallpaper = Wallpaper::new(WallpaperSource::Path {
            path: self.path.clone(),
        });
        wallpaper.raw_properties = properties;
        wallpaper.playback.layer = Layer::Background;
        wallpaper.playback.pause_on_fullscreen = false;
        wallpaper.playback.automute = false;
        wallpaper.playback.mouse_enabled = false;
        wallpaper.playback.audio_processing = !self.web;
        wallpaper.presentation.scaling = Scaling::Stretch;
        wallpaper
    }

    pub fn properties(&self, raw_properties: Vec<RawProperty>) -> Result<Vec<PropertyDefinition>> {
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
                assets_override: None,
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
        b.example
            .cmp(&a.example)
            .then_with(|| a.title.cmp(&b.title))
    });
}

fn discover_projects(
    discovery: Option<&SteamDiscovery>,
    saved: impl IntoIterator<Item = PathBuf>,
) -> Vec<Project> {
    let mut paths: BTreeSet<_> = saved.into_iter().collect();
    let mut examples = BTreeSet::new();
    if let Some(discovery) = discovery {
        paths.extend(discovery.workshop_projects());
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
        .filter_map(|path| Project::open(path).ok())
        .filter(|project| seen.insert(project.path.clone()))
        .map(|mut project| {
            project.example = examples.contains(Path::new(project.path.as_str()));
            project
        })
        .collect();
    sort_projects(&mut projects);
    projects
}

pub struct Catalog {
    pub projects: Vec<Project>,
    pub outputs: Vec<OutputId>,
}

fn store() -> Result<SettingsStore> {
    Ok(SettingsStore::open(settings_directory()?)?)
}

fn steam_discovery() -> Result<SteamDiscovery> {
    let home = std::env::var_os("HOME")
        .ok_or_else(|| io::Error::other("HOME is required to discover wallpaper assets"))?;
    Ok(SteamDiscovery::new(home, std::env::current_exe()?)?)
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

fn playback_wallpaper(mut wallpaper: Wallpaper, discovery: &SteamDiscovery) -> Result<Wallpaper> {
    if wallpaper.assets_override.is_none() {
        let assets = discovery.assets_directory(None);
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

pub fn set_autostart(value: bool) -> std::result::Result<bool, String> {
    (|| -> Result<bool> {
        store()?.update_general(GeneralPatch {
            autostart: Some(value),
            ..Default::default()
        })?;
        Ok(value)
    })()
    .map_err(|error| error.to_string())
}

pub fn discover() -> std::result::Result<Catalog, String> {
    (|| -> Result<Catalog> {
        let snapshot = store()?.read()?;
        let discovery = steam_discovery().ok();
        let saved = snapshot.assignments.values().filter_map(|assignment| {
            match &assignment.wallpaper.source {
                WallpaperSource::Path { path } => Some(PathBuf::from(path.as_str())),
                _ => None,
            }
        });
        let projects = discover_projects(discovery.as_ref(), saved);
        let mut outputs: BTreeSet<_> = snapshot.assignments.keys().cloned().collect();
        if let Ok(host) = WaylandHost::<()>::connect(30) {
            outputs.extend(
                host.outputs()
                    .into_iter()
                    .filter_map(|info| OutputId::new(info.name?).ok()),
            );
        }
        Ok(Catalog {
            projects,
            outputs: outputs.into_iter().collect(),
        })
    })()
    .map_err(|error| error.to_string())
}

fn endpoint() -> Result<(Endpoint, PathBuf)> {
    let daemon = std::env::current_exe()?.with_file_name("wallpaperengine-app");
    Ok((Endpoint::from_environment()?, daemon))
}

fn run(operation: Operation) -> Result<Message> {
    let (endpoint, daemon) = endpoint()?;
    let mut client = endpoint.connect_or_start(&daemon)?;
    Ok(cli_client::execute(&mut client, operation, || {
        endpoint.connect()
    })?)
}

pub fn apply(output: OutputId, wallpaper: Wallpaper) -> std::result::Result<(), String> {
    let wallpaper = steam_discovery()
        .and_then(|discovery| playback_wallpaper(wallpaper, &discovery))
        .map_err(|error| error.to_string())?;
    run(Operation::Select {
        target: SelectionTarget::Independent {
            outputs: vec![output],
        },
        wallpaper,
    })
    .map(|_| ())
    .map_err(|error| error.to_string())
}

pub fn stop(output: OutputId) -> std::result::Result<(), String> {
    run(Operation::Stop {
        targets: Targets::Outputs {
            outputs: vec![output],
        },
    })
    .map(|_| ())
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
        let wallpaper = playback_wallpaper(wallpaper, &steam_discovery()?)?;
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
    let buffer =
        image::RgbaImage::from_raw(width, height, rgba).expect("validated frame dimensions");
    Ok(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let wallpaper = playback_wallpaper(project.wallpaper(Vec::new()), &discovery).unwrap();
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
        assert!(wallpaperengine_app::daemon::playback::supported(
            &Operation::Select {
                target: SelectionTarget::Independent {
                    outputs: vec![OutputId::new("HEADLESS-1").unwrap()],
                },
                wallpaper,
            }
        ));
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
        let projects = discover_projects(Some(&discovery), std::iter::empty::<PathBuf>());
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
