//! Import the old files once. The state document is the final commit marker.
use super::*;

impl SettingsStore {
    pub(super) fn migrate(&self, legacy: &Path) -> Result<()> {
        let _lock = self.lock()?;
        if self.directory.join("state.json").try_exists()? {
            return Ok(());
        }
        let old = legacy.join("settings.json");
        let gui = legacy.join("gui-playback.json");
        let theme = legacy.join("gui-theme.json");
        if !old.try_exists()? && !gui.try_exists()? && !theme.try_exists()? {
            return Ok(());
        }
        let mut doc = self.load_document(&old)?;
        let mut config = self.config()?;
        let import_config = !self.config_path.try_exists()?;
        if import_config {
            config.general = doc.saved.general.clone();
        }
        if gui.try_exists()? {
            let mut state: serde_json::Map<String, serde_json::Value> =
                serde_json::from_slice(&legacy_bytes(&gui)?).map_err(json_error)?;
            let playback = state.remove("playback");
            let presentation = state.remove("presentation");
            let audio = state.remove("audio_processing");
            if import_config {
                config.import_playback(playback, presentation, audio)?;
            }
            let dest = self.directory.join("gui.json");
            if !dest.try_exists()? {
                self.write_json(&dest, &serde_json::to_vec(&state).map_err(json_error)?)?;
            }
        }
        let dest = self.directory.join("gui-theme.json");
        if theme.try_exists()? && !dest.try_exists()? {
            self.write_json(&dest, &legacy_bytes(&theme)?)?;
        }
        if import_config && (old.try_exists()? || gui.try_exists()?) {
            self.write_config(&config)?;
        }
        // The most recent assignment wins for overlapping edits to the same project.
        let mut items = doc.saved.assignments.iter().collect::<Vec<_>>();
        items.sort_by_key(|(id, _)| doc.saved.saved_requests[*id]);
        for (_, a) in items {
            let w = &a.wallpaper;
            if !w.raw_properties.is_empty() || !w.properties.is_empty() {
                self.save_edits(w, &self.merged(w)?)?;
            }
        }
        for a in doc.saved.assignments.values_mut() {
            let w = &mut a.wallpaper;
            if !matches!(
                w.source,
                wallpaperengine_protocol::WallpaperSource::Playlist { .. }
            ) {
                w.properties.clear();
                w.raw_properties.clear();
                self.merged(w)?.apply(w);
            }
            w.playback = Default::default();
            w.presentation = Default::default();
        }
        self.save(&doc)
    }
}

fn json_error(e: serde_json::Error) -> StoreError {
    StoreError::Invalid(e.to_string())
}
fn legacy_bytes(path: &Path) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(StoreError::CapacityExceeded);
    }
    Ok(bytes)
}
