use crate::cli::Wallpaper;
use crate::playlist::PlaylistCatalog;
use std::{
    collections::HashSet,
    io::{self, Read},
    num::NonZeroU64,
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

pub fn installed_workshop_id(path: &Path) -> Option<NonZeroU64> {
    if !path
        .parent()?
        .ends_with("steamapps/workshop/content/431960")
    {
        return None;
    }
    let id = path.file_name()?.to_str()?;
    if !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    id.parse().ok()
}

fn existing_directory(path: PathBuf) -> io::Result<PathBuf> {
    if path.is_dir() {
        Ok(path)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("Steam directory not found: {}", path.display()),
        ))
    }
}

#[derive(Debug)]
enum VdfValue {
    Text(String),
    Object(Vec<(String, VdfValue)>),
}

fn parse_library_folders(input: &str) -> Vec<PathBuf> {
    let mut parser = VdfParser {
        input: input.as_bytes(),
        offset: 0,
    };
    let Some(root) = parser.object(false, 0) else {
        return Vec::new();
    };
    let Some(VdfValue::Object(libraries)) = root
        .into_iter()
        .find_map(|(key, value)| key.eq_ignore_ascii_case("libraryfolders").then_some(value))
    else {
        return Vec::new();
    };
    libraries
        .into_iter()
        .filter_map(|(key, value)| {
            if key.is_empty() || !key.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let path = match value {
                VdfValue::Text(path) => path,
                VdfValue::Object(values) => {
                    values.into_iter().find_map(|(key, value)| match value {
                        VdfValue::Text(path) if key.eq_ignore_ascii_case("path") => Some(path),
                        _ => None,
                    })?
                }
            };
            let path = PathBuf::from(path);
            path.is_absolute().then_some(path)
        })
        .collect()
}

struct VdfParser<'a> {
    input: &'a [u8],
    offset: usize,
}

impl VdfParser<'_> {
    fn skip_space(&mut self) {
        loop {
            while self
                .input
                .get(self.offset)
                .is_some_and(u8::is_ascii_whitespace)
            {
                self.offset += 1;
            }
            if self.input.get(self.offset..self.offset + 2) != Some(b"//") {
                break;
            }
            while self.input.get(self.offset).is_some_and(|c| *c != b'\n') {
                self.offset += 1;
            }
        }
    }
    fn string(&mut self) -> Option<String> {
        self.skip_space();
        if self.input.get(self.offset) != Some(&b'"') {
            return None;
        }
        self.offset += 1;
        let mut value = Vec::new();
        loop {
            let byte = *self.input.get(self.offset)?;
            self.offset += 1;
            match byte {
                b'"' => return String::from_utf8(value).ok(),
                b'\\' => {
                    let next = *self.input.get(self.offset)?;
                    if next == b'\\' || next == b'"' {
                        value.push(next);
                        self.offset += 1;
                    } else {
                        value.push(byte);
                    }
                }
                _ => value.push(byte),
            }
        }
    }
    fn object(&mut self, nested: bool, depth: usize) -> Option<Vec<(String, VdfValue)>> {
        if depth > 32 {
            return None;
        }
        let mut entries = Vec::new();
        loop {
            self.skip_space();
            match self.input.get(self.offset) {
                None if !nested => return Some(entries),
                Some(b'}') if nested => {
                    self.offset += 1;
                    return Some(entries);
                }
                None | Some(b'}') => return None,
                _ => {}
            }
            let key = self.string()?;
            self.skip_space();
            let value = if self.input.get(self.offset) == Some(&b'{') {
                self.offset += 1;
                VdfValue::Object(self.object(true, depth + 1)?)
            } else {
                VdfValue::Text(self.string()?)
            };
            entries.push((key, value));
        }
    }
}

/// Steam locations supplied by the caller or captured from the process environment.
#[derive(Debug, Clone)]
pub struct SteamDiscovery {
    home: PathBuf,
    executable: PathBuf,
    app_directory: Option<PathBuf>,
    workshop_directory: Option<PathBuf>,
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
        Ok(Self {
            home,
            executable,
            app_directory: None,
            workshop_directory: None,
        })
    }
    pub fn from_environment() -> io::Result<Self> {
        let home = std::env::var_os("HOME")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
        let directory = |key: &str| -> io::Result<Option<PathBuf>> {
            let path = std::env::var_os(key).map(PathBuf::from);
            if path.as_ref().is_some_and(|path| !path.is_absolute()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{key} must be an absolute directory path"),
                ));
            }
            Ok(path)
        };
        Ok(Self::new(home, std::env::current_exe()?)?.with_directories(
            directory("LWE_STEAM_APP_DIR")?,
            directory("LWE_STEAM_WORKSHOP_DIR")?,
        ))
    }
    pub fn with_directories(mut self, app: Option<PathBuf>, workshop: Option<PathBuf>) -> Self {
        self.app_directory = app;
        self.workshop_directory = workshop;
        self
    }
    fn library_folders(&self) -> Vec<PathBuf> {
        let mut folders = Vec::new();
        let mut seen = HashSet::new();
        for root in APP_ROOTS {
            let steam = self
                .home
                .join(root)
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .to_path_buf();
            for file in ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"] {
                let Ok(file) = std::fs::File::open(steam.join(file)) else {
                    continue;
                };
                let mut contents = String::new();
                if file
                    .take(1024 * 1024 + 1)
                    .read_to_string(&mut contents)
                    .is_err()
                    || contents.len() > 1024 * 1024
                {
                    continue;
                }
                for folder in parse_library_folders(&contents) {
                    let key = folder.canonicalize().unwrap_or_else(|_| folder.clone());
                    if seen.insert(key) {
                        folders.push(folder);
                    }
                }
            }
        }
        folders
    }
    fn search_roots(&self, roots: &[&str], suffix: &Path) -> Vec<PathBuf> {
        roots
            .iter()
            .map(|root| self.home.join(root))
            .chain(
                self.library_folders()
                    .into_iter()
                    .map(|root| root.join(suffix)),
            )
            .collect()
    }
    fn find(&self, roots: &[&str], library_suffix: &Path, suffix: &Path) -> io::Result<PathBuf> {
        roots
            .iter()
            .map(|root| self.home.join(root).join(suffix))
            .find(|p| p.is_dir())
            .or_else(|| {
                self.library_folders()
                    .into_iter()
                    .map(|root| root.join(library_suffix).join(suffix))
                    .find(|path| path.is_dir())
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("Steam directory not found: {}", suffix.display()),
                )
            })
    }
    pub fn app_directory(&self) -> io::Result<PathBuf> {
        if let Some(path) = &self.app_directory {
            return existing_directory(path.clone());
        }
        self.find(
            &APP_ROOTS,
            Path::new("steamapps/common"),
            Path::new("wallpaper_engine"),
        )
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
        if let Some(path) = &self.workshop_directory {
            return existing_directory(path.join(id));
        }
        self.find(
            &WORKSHOP_ROOTS,
            Path::new("steamapps/workshop/content"),
            &Path::new("431960").join(id),
        )
    }
    pub fn workshop_projects(&self) -> impl Iterator<Item = io::Result<PathBuf>> + '_ {
        let roots = match &self.workshop_directory {
            Some(path) => vec![path.clone()],
            None => self
                .search_roots(&WORKSHOP_ROOTS, Path::new("steamapps/workshop/content"))
                .into_iter()
                .map(|root| root.join("431960"))
                .collect(),
        };
        let mut seen = HashSet::new();
        let mut projects = Vec::new();
        for root in roots {
            let entries = match std::fs::read_dir(&root) {
                Ok(entries) => entries,
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound
                        && self.workshop_directory.is_none() =>
                {
                    continue;
                }
                Err(error) => {
                    projects.push(Err(io::Error::new(
                        error.kind(),
                        format!("Could not list {}. {error}", root.display()),
                    )));
                    continue;
                }
            };
            for entry in entries {
                let path = match entry {
                    Ok(entry) => entry.path(),
                    Err(error) => {
                        projects.push(Err(io::Error::new(
                            error.kind(),
                            format!("Could not read an entry in {}. {error}", root.display()),
                        )));
                        continue;
                    }
                };
                match path.join("project.json").metadata() {
                    Ok(metadata) if metadata.is_file() => {}
                    Ok(_) => continue,
                    Err(error)
                        if error.kind() == io::ErrorKind::NotFound
                            || error.kind() == io::ErrorKind::NotADirectory =>
                    {
                        continue;
                    }
                    Err(error) => {
                        projects.push(Err(io::Error::new(
                            error.kind(),
                            format!("Could not inspect {}. {error}", path.display()),
                        )));
                        continue;
                    }
                }
                match path.canonicalize() {
                    Ok(canonical) => {
                        if seen.insert(canonical) {
                            projects.push(Ok(path));
                        }
                    }
                    Err(error) => projects.push(Err(io::Error::new(
                        error.kind(),
                        format!("Could not resolve {}. {error}", path.display()),
                    ))),
                }
            }
        }
        projects.into_iter()
    }
    /// Explicit and executable-adjacent paths follow legacy discovery semantics;
    /// the returned path is a candidate and is not guaranteed to exist.
    pub fn assets_directory(&self, explicit: Option<&Path>) -> PathBuf {
        if let Some(path) = explicit {
            return path.into();
        }
        if let Some(path) = &self.app_directory {
            return path.join("assets");
        }
        self.find(
            &APP_ROOTS,
            Path::new("steamapps/common"),
            Path::new("wallpaper_engine/assets"),
        )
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
