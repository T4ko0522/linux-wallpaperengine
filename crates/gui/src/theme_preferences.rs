use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Appearance {
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThemePreferences {
    pub seed: u32,
    pub appearance: Appearance,
}

impl Default for ThemePreferences {
    fn default() -> Self {
        Self {
            seed: 0x008577,
            appearance: Appearance::Dark,
        }
    }
}

impl ThemePreferences {
    pub(crate) fn load_from(directory: &Path) -> io::Result<Self> {
        match fs::read(directory.join("gui-theme.json")) {
            Ok(bytes) => {
                let preferences: Self = serde_json::from_slice(&bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                if preferences.seed > 0x00ff_ffff {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Theme seed must be a 24-bit RGB color",
                    ));
                }
                Ok(preferences)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn save_to(
        &self,
        directory: &Path,
    ) -> io::Result<crate::preferences_file::SavedValue<()>> {
        if self.seed > 0x00ff_ffff {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Theme seed must be a 24-bit RGB color",
            ));
        }
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        Self::load_from(directory).map_err(|error| {
            io::Error::new(error.kind(), format!("Cannot overwrite unreadable gui-theme.json. Repair or remove the file before saving. {error}"))
        })?;
        crate::preferences_file::save(directory, "gui-theme.json", &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn missing_preferences_use_the_default_dark_teal_theme() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            ThemePreferences::load_from(directory.path()).unwrap(),
            ThemePreferences {
                seed: 0x008577,
                appearance: Appearance::Dark,
            }
        );
        assert!(!directory.path().join("gui-theme.json").exists());
    }

    #[test]
    fn saving_replaces_the_theme_and_preserves_playback_settings() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("settings");
        let first = ThemePreferences {
            seed: 0x6750a4,
            appearance: Appearance::Light,
        };
        first.save_to(&directory).unwrap();
        assert_eq!(ThemePreferences::load_from(&directory).unwrap(), first);
        assert_eq!(
            fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );

        fs::write(directory.join("settings.json"), b"playback settings").unwrap();
        let second = ThemePreferences {
            seed: 0xffb300,
            appearance: Appearance::Dark,
        };
        second.save_to(&directory).unwrap();
        assert_eq!(ThemePreferences::load_from(&directory).unwrap(), second);
        assert_eq!(
            fs::read(directory.join("settings.json")).unwrap(),
            b"playback settings"
        );
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
    }

    #[test]
    fn saving_preserves_existing_directory_permissions() {
        let directory = tempfile::tempdir().unwrap();
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o750)).unwrap();
        ThemePreferences::default()
            .save_to(directory.path())
            .unwrap();
        assert_eq!(
            fs::metadata(directory.path()).unwrap().permissions().mode() & 0o777,
            0o750
        );
    }

    #[test]
    fn a_failed_replacement_removes_its_temporary_file() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("gui-theme.json");
        fs::create_dir(&destination).unwrap();
        assert!(
            ThemePreferences::default()
                .save_to(directory.path())
                .is_err()
        );
        assert!(destination.is_dir());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn invalid_preferences_are_reported_without_overwriting_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("gui-theme.json");
        for invalid in [
            "{",
            r#"{"seed":16777216,"appearance":"dark"}"#,
            r#"{"seed":-1,"appearance":"dark"}"#,
            r#"{"seed":123,"appearance":"system"}"#,
            r#"{"seed":123,"appearance":"dark","unknown":true}"#,
        ] {
            fs::write(&path, invalid).unwrap();
            assert_eq!(
                ThemePreferences::load_from(directory.path())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData,
                "{invalid}"
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        }
    }

    #[test]
    fn an_invalid_seed_cannot_replace_a_saved_theme() {
        let directory = tempfile::tempdir().unwrap();
        let saved = ThemePreferences::default();
        saved.save_to(directory.path()).unwrap();
        let invalid = ThemePreferences {
            seed: 0x0100_0000,
            appearance: Appearance::Light,
        };
        assert_eq!(
            invalid.save_to(directory.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            ThemePreferences::load_from(directory.path()).unwrap(),
            saved
        );
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn unreadable_theme_is_preserved_until_repaired() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("gui-theme.json");
        fs::write(&path, b"{broken").unwrap();
        assert!(
            ThemePreferences::default()
                .save_to(directory.path())
                .is_err()
        );
        assert_eq!(fs::read(path).unwrap(), b"{broken");
    }
}
