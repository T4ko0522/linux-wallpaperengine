use super::*;
use sha2::{Digest, Sha256};
use wallpaperengine_protocol::{Property, RawProperty, WallpaperSource};

pub fn installed_workshop_id(path: &Path) -> Option<std::num::NonZeroU64> {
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

fn key(w: &Wallpaper) -> Option<PathBuf> {
    let id = match &w.source {
        WallpaperSource::Playlist { .. } => return None,
        WallpaperSource::Workshop { id } => Some(id),
        WallpaperSource::Path { .. } => w.workshop_id.as_ref(),
    };
    if let Some(id) = id {
        let id = id.as_str();
        let name = if id.bytes().all(|b| b.is_ascii_digit()) {
            id.to_owned()
        } else {
            format!("id-{:x}", Sha256::digest(id.as_bytes()))
        };
        return Some(PathBuf::from("workshop").join(format!("{name}.json")));
    }
    let WallpaperSource::Path { path } = &w.source else {
        unreachable!()
    };
    let path = Path::new(path.as_str());
    if let Some(id) = installed_workshop_id(path) {
        return Some(PathBuf::from("workshop").join(format!("{id}.json")));
    }
    let mut path = fs::canonicalize(path).unwrap_or_else(|_| path.components().collect());
    if path.file_name().is_some_and(|name| name == "project.json") {
        path.pop();
    }
    Some(PathBuf::from("local").join(format!(
        "{:x}.json",
        Sha256::digest(path.as_os_str().as_encoded_bytes())
    )))
}

pub fn same_project(a: &Wallpaper, b: &Wallpaper) -> bool {
    key(a).is_some_and(|k| Some(k) == key(b))
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edits {
    properties: Vec<Property>,
    raw_properties: Vec<RawProperty>,
}

impl Edits {
    fn merge(&mut self, changes: &Wallpaper) {
        let changed: BTreeSet<_> = changes
            .properties
            .iter()
            .map(|p| &p.name)
            .chain(changes.raw_properties.iter().map(|p| &p.name))
            .chain(&changes.overrides.reset_properties)
            .collect();
        self.properties.retain(|p| !changed.contains(&p.name));
        self.raw_properties.retain(|p| !changed.contains(&p.name));
        self.properties.extend_from_slice(&changes.properties);
        self.raw_properties
            .extend_from_slice(&changes.raw_properties);
    }
    pub(super) fn apply(&self, w: &mut Wallpaper) {
        w.properties.clone_from(&self.properties);
        w.raw_properties.clone_from(&self.raw_properties);
        w.overrides.reset_properties.clear();
    }
}

impl SettingsStore {
    fn edits_path(&self, w: &Wallpaper) -> Option<PathBuf> {
        key(w).map(|k| self.directory.join("properties").join(k))
    }
    pub(super) fn merged(&self, w: &Wallpaper) -> Result<Edits> {
        let mut edits = Edits::default();
        if let Some(path) = self.edits_path(w) {
            match OpenOptions::new()
                .read(true)
                .custom_flags(
                    (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
                )
                .open(path)
            {
                Ok(file) => {
                    if file.metadata()?.len() > MAX_DOCUMENT_BYTES as u64 {
                        return Err(StoreError::CapacityExceeded);
                    }
                    edits = serde_json::from_reader(std::io::BufReader::new(
                        file.take(MAX_DOCUMENT_BYTES as u64),
                    ))
                    .map_err(|e| StoreError::Invalid(e.to_string()))?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        edits.merge(w);
        Ok(edits)
    }
    pub fn restore_properties(&self, w: &mut Wallpaper) -> Result<()> {
        let _lock = self.lock()?;
        self.merged(w)?.apply(w);
        validate_wallpaper(w)
    }
    pub(super) fn save_edits(&self, w: &Wallpaper, edits: &Edits) -> Result<()> {
        if let Some(path) = self.edits_path(w) {
            let bytes =
                serde_json::to_vec(edits).map_err(|e| StoreError::Invalid(e.to_string()))?;
            self.write_json(&path, &bytes)?;
        }
        Ok(())
    }
    pub fn save_properties(
        &self,
        w: &Wallpaper,
        raw: &[RawProperty],
        typed: &[Property],
    ) -> Result<()> {
        let mut changes = w.clone();
        changes.properties = typed.to_vec();
        changes.raw_properties = raw.to_vec();
        changes.overrides.reset_properties.clear();
        self.save_selection_properties(&changes)
    }
    pub fn save_selection_properties(&self, w: &Wallpaper) -> Result<()> {
        if self.edits_path(w).is_none()
            || (w.properties.is_empty()
                && w.raw_properties.is_empty()
                && w.overrides.reset_properties.is_empty())
        {
            return Ok(());
        }
        let _lock = self.lock()?;
        let mut doc = self.load()?;
        validate_wallpaper(w)?;
        let edits = self.merged(w)?;
        for a in doc
            .saved
            .assignments
            .values_mut()
            .filter(|a| same_project(&a.wallpaper, w))
        {
            edits.apply(&mut a.wallpaper);
        }
        doc.saved.generation.0 = doc
            .saved
            .generation
            .0
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("generation exhausted".into()))?;
        doc.validate()?;
        self.commit(&doc, Some((w, &edits)), None)
    }
}
