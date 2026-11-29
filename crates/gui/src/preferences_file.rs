use std::{
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::Path,
};

/// The visible value is available even when directory synchronization failed.
#[derive(Debug)]
pub(crate) struct SavedValue<T> {
    pub value: T,
    pub warning: Option<String>,
}

impl<T> SavedValue<T> {
    pub(crate) fn durable(value: T) -> Self {
        Self {
            value,
            warning: None,
        }
    }
}

pub(crate) fn save(directory: &Path, name: &str, bytes: &[u8]) -> io::Result<SavedValue<()>> {
    save_with_sync(directory, name, bytes, File::sync_all)
}

fn save_with_sync(
    directory: &Path,
    name: &str,
    bytes: &[u8],
    sync_directory: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<SavedValue<()>> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let directory_file = File::open(directory)?;
    let mut pending = tempfile::NamedTempFile::new_in(directory)?;
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    pending
        .persist(directory.join(name))
        .map_err(|error| error.error)?;
    let warning = sync_directory(&directory_file).err().map(|error| {
        format!("{name} was replaced, but its durability could not be confirmed. {error}")
    });
    Ok(SavedValue { value: (), warning })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_sync_failure_returns_the_visible_replacement_with_a_warning() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("preferences.json"), b"old").unwrap();
        let result = save_with_sync(directory.path(), "preferences.json", b"new", |_| {
            Err(io::Error::other("injected directory sync failure"))
        })
        .unwrap();
        assert_eq!(
            fs::read(directory.path().join("preferences.json")).unwrap(),
            b"new"
        );
        let warning = result.warning.unwrap();
        assert!(warning.contains("preferences.json"));
        assert!(warning.contains("durability"));
        assert!(warning.contains("injected directory sync failure"));
    }

    #[test]
    fn a_failed_replacement_keeps_the_previous_file() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("preferences.json");
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join("keep"), b"old").unwrap();
        assert!(save(directory.path(), "preferences.json", b"new").is_err());
        assert_eq!(fs::read(destination.join("keep")).unwrap(), b"old");
    }
}
