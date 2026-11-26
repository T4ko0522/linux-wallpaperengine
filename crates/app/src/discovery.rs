use crate::cli::Wallpaper;
use crate::playlist::PlaylistCatalog;
use std::{
    io,
    path::{Path, PathBuf},
};

const APP_ROOTS: [&str; 4] = [
    ".steam/steam/steamapps/common",
    ".local/share/Steam/steamapps/common",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common",
    "snap/steam/common/.local/share/Steam/steamapps/common",
];
const WORKSHOP_ROOTS: [&str; 4] = [
    ".local/share/Steam/steamapps/workshop/content",
    ".steam/steam/steamapps/workshop/content",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/workshop/content",
    "snap/steam/common/.local/share/Steam/steamapps/workshop/content",
];

/// Environment inputs are supplied by the caller, never read from global process state.
#[derive(Debug, Clone)]
pub struct SteamDiscovery {
    home: PathBuf,
    executable: PathBuf,
}
impl SteamDiscovery {
    pub fn new(home: impl Into<PathBuf>, executable: impl Into<PathBuf>) -> io::Result<Self> {
        let home = home.into();
        let executable = executable.into();
        if !home.is_absolute() || !home.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "home must be an existing absolute directory",
            ));
        }
        if !executable.is_absolute() || executable.file_name().is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "executable must be an absolute file path",
            ));
        }
        Ok(Self { home, executable })
    }
    fn find(&self, roots: &[&str], suffix: &Path) -> io::Result<PathBuf> {
        roots
            .iter()
            .map(|root| self.home.join(root).join(suffix))
            .find(|p| p.is_dir())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("Steam directory not found: {}", suffix.display()),
                )
            })
    }
    pub fn app_directory(&self) -> io::Result<PathBuf> {
        self.find(&APP_ROOTS, Path::new("wallpaper_engine"))
    }
    pub fn config_path(&self) -> io::Result<PathBuf> {
        Ok(self.app_directory()?.join("config.json"))
    }
    pub fn workshop_directory(&self, id: &str) -> io::Result<PathBuf> {
        if id.is_empty() || id.contains('/') || matches!(id, "." | "..") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workshop ID must be a single directory name",
            ));
        }
        self.find(&WORKSHOP_ROOTS, &Path::new("431960").join(id))
    }
    pub fn workshop_projects(&self) -> impl Iterator<Item = PathBuf> + '_ {
        WORKSHOP_ROOTS
            .iter()
            .filter_map(|root| std::fs::read_dir(self.home.join(root).join("431960")).ok())
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.join("project.json").is_file())
    }
    /// Explicit and executable-adjacent paths follow legacy discovery semantics;
    /// the returned path is a candidate and is not guaranteed to exist.
    pub fn assets_directory(&self, explicit: Option<&Path>) -> PathBuf {
        if let Some(path) = explicit {
            return path.into();
        }
        self.find(&APP_ROOTS, Path::new("wallpaper_engine/assets"))
            .unwrap_or_else(|_| {
                self.executable
                    .parent()
                    .expect("validated executable")
                    .join("assets")
            })
    }
    pub fn wallpaper_path(
        &self,
        wallpaper: &Wallpaper,
        playlists: &PlaylistCatalog,
    ) -> io::Result<PathBuf> {
        match wallpaper {
            Wallpaper::Path(path) => Ok(path.clone()),
            Wallpaper::WorkshopId(id) => self.workshop_directory(id),
            Wallpaper::PlaylistFirst(name) => playlists
                .playlists
                .get(name)
                .and_then(|p| p.items.first())
                .cloned()
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("usable playlist not found: {name}"),
                    )
                }),
        }
    }
}
