//! Resolve playlist items off the control loop while preserving durable selection.
use super::{PlaylistCatalog, PlaylistOrder, PlaylistSettings};
use crate::discovery::SteamDiscovery;
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    sync::Arc,
    time::Duration,
};
use wallpaperengine_protocol::{FilePath, ProjectSource, Wallpaper, WallpaperSource, WorkshopId};

const MAX_CATALOG_BYTES: usize = 1024 * 1024;
const MAX_ITEMS: usize = 256;

struct Plan {
    template: Wallpaper,
    items: Vec<FilePath>,
    settings: PlaylistSettings,
    initial_workshop: Option<(FilePath, WorkshopId)>,
}

#[derive(Clone)]
pub struct Cursor {
    plan: Arc<Plan>,
    order: Vec<usize>,
    position: usize,
    initial: Option<FilePath>,
    random: u64,
}

impl Cursor {
    /// Catalog I/O and Steam discovery belong on a preparation/settings worker.
    pub fn load(wallpaper: Wallpaper) -> io::Result<Self> {
        wallpaper.validate().map_err(invalid)?;
        let WallpaperSource::Playlist {
            name,
            catalog_path,
            initial_project,
        } = &wallpaper.source
        else {
            return Err(invalid("expected a playlist source"));
        };
        if !Path::new(catalog_path.as_str()).is_absolute() {
            return Err(invalid("playlist catalog path must be absolute"));
        }
        let mut bytes = Vec::new();
        File::open(catalog_path.as_str())?
            .take((MAX_CATALOG_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_CATALOG_BYTES {
            return Err(invalid("playlist catalog exceeds 1 MiB"));
        }
        let catalog = PlaylistCatalog::parse(std::str::from_utf8(&bytes).map_err(invalid)?)?;
        for diagnostic in &catalog.diagnostics {
            eprintln!("playlist {}: {}", diagnostic.location, diagnostic.message);
        }
        let definition = catalog.playlists.get(name.as_str()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("usable playlist not found: {}", name.as_str()),
            )
        })?;
        if definition.items.len() > MAX_ITEMS {
            return Err(invalid("playlist exceeds 256 items"));
        }
        if definition.settings.delay.duration().is_zero() {
            return Err(invalid("playlist delay must be positive"));
        }
        if definition.settings.video_sequence {
            return Err(invalid("playlist video sequence is unsupported"));
        }
        let items = definition
            .items
            .iter()
            .map(|p| {
                FilePath::new(
                    p.to_str()
                        .ok_or_else(|| invalid("playlist paths must be UTF-8"))?,
                )
                .map_err(invalid)
            })
            .collect::<io::Result<Vec<_>>>()?;
        let initial = initial_project.as_ref().map(project_path).transpose()?;
        let workshop_id = match initial_project {
            Some(ProjectSource::Workshop { id }) => Some(id.clone()),
            _ => wallpaper.workshop_id.clone(),
        };
        let initial_workshop = initial.clone().zip(workshop_id);
        let position = initial
            .as_ref()
            .and_then(|path| items.iter().position(|item| item == path));
        let initial = initial.filter(|_| position.is_none());
        let mut cursor = Self {
            order: (0..items.len()).collect(),
            position: position.unwrap_or(0),
            initial,
            random: if definition.settings.order == PlaylistOrder::Random {
                random_seed()?
            } else {
                1
            },
            plan: Arc::new(Plan {
                template: wallpaper,
                items,
                settings: definition.settings.clone(),
                initial_workshop,
            }),
        };
        if cursor.plan.settings.order == PlaylistOrder::Random {
            // Preserve the requested initial project, then visit every other item once.
            cursor.order.swap(0, cursor.position);
            cursor.position = 0;
            cursor.shuffle(1);
        }
        Ok(cursor)
    }

    pub fn wallpaper(&self) -> Wallpaper {
        let mut wallpaper = self.plan.template.clone();
        let path = self
            .initial
            .as_ref()
            .unwrap_or(&self.plan.items[self.order[self.position]]);
        wallpaper.workshop_id = self
            .plan
            .initial_workshop
            .as_ref()
            .filter(|(initial, _)| initial == path)
            .map(|(_, id)| id.clone());
        wallpaper.source = WallpaperSource::Path { path: path.clone() };
        wallpaper
    }

    /// Read saved edits for the current project on a preparation/settings worker.
    pub fn wallpaper_with_properties(
        &self,
        store: &wallpaperengine_runtime::settings::SettingsStore,
    ) -> io::Result<Wallpaper> {
        let mut wallpaper = self.wallpaper();
        store
            .restore_properties(&mut wallpaper)
            .map_err(io::Error::other)?;
        Ok(wallpaper)
    }

    pub fn next(&self) -> Self {
        let mut next = self.clone();
        if next.initial.take().is_some() {
            return next;
        }
        next.position += 1;
        if next.position == next.order.len() {
            next.position = 0;
            if next.plan.settings.order == PlaylistOrder::Random {
                next.shuffle(0);
            }
        }
        next
    }

    pub fn interval(&self) -> Option<Duration> {
        (self.plan.settings.mode == "timer").then(|| self.plan.settings.delay.duration())
    }

    pub fn update_on_pause(&self) -> bool {
        self.plan.settings.update_on_pause
    }

    fn shuffle(&mut self, start: usize) {
        for end in (start + 1..self.order.len()).rev() {
            // Private non-cryptographic stream, seeded once by the OS.
            self.random ^= self.random << 13;
            self.random ^= self.random >> 7;
            self.random ^= self.random << 17;
            let index = start + (self.random as usize % (end - start + 1));
            self.order.swap(index, end);
        }
    }
}

fn project_path(project: &ProjectSource) -> io::Result<FilePath> {
    let path = match project {
        ProjectSource::Path { path } => Path::new(path.as_str()).to_owned(),
        ProjectSource::Workshop { id } => {
            SteamDiscovery::from_environment()?.workshop_directory(id.as_str())?
        }
    };
    if !path.is_absolute() {
        return Err(invalid("playlist initial project path must be absolute"));
    }
    if !path.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "playlist initial project directory not found",
        ));
    }
    let normalized = super::normalize_item_path(
        path.to_str()
            .ok_or_else(|| invalid("playlist paths must be UTF-8"))?,
    )
    .ok_or_else(|| invalid("empty playlist initial project path"))?;
    FilePath::new(
        normalized
            .to_str()
            .ok_or_else(|| invalid("playlist paths must be UTF-8"))?,
    )
    .map_err(invalid)
}

fn random_seed() -> io::Result<u64> {
    let mut bytes = [0; 8];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(u64::from_ne_bytes(bytes).max(1))
}

fn invalid(message: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}
