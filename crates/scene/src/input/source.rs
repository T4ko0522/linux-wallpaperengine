//! Ordered metadata lookup across the caller's scene mounts.
use super::assets::OverlayMount;
use super::{AssetName, ErrorKind, InputLimits, ParseError, ReadBudget};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetSource {
    Project,
    ScenePackage,
    GifScenePackage,
    Common,
    Caller,
}

/// Logical name and winning layer within this source set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetOrigin {
    pub source: AssetSource,
    pub name: AssetName,
}

#[derive(Debug)]
pub struct LoadedAsset {
    pub bytes: Vec<u8>,
    pub origin: AssetOrigin,
}

/// Project, scene.pkg, gifscene.pkg, common assets, then the optional caller mount.
/// All paths are selected explicitly by the caller. This has no virtual assets.
pub struct SceneAssetSources {
    mounts: Vec<(AssetSource, OverlayMount)>,
}

impl SceneAssetSources {
    /// Opens the required project/common roots and pins the available layers.
    /// Missing optional mounts and structurally malformed optional packages are
    /// skipped. Read limits, cancellation, and other I/O failures propagate.
    pub fn open(
        project: &Path,
        common: &Path,
        caller: Option<&Path>,
        limits: InputLimits,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Self, ParseError> {
        let project = OverlayMount::open(project, limits, budget)?;
        let mut mounts = Vec::with_capacity(5);
        if let OverlayMount::Directory(directory) = &project {
            for (source, filename) in [
                (AssetSource::ScenePackage, "scene.pkg"),
                (AssetSource::GifScenePackage, "gifscene.pkg"),
            ] {
                let name = AssetName::new(filename)?;
                match directory.mount_overlay_member(&name, budget) {
                    Ok(mount) => mounts.push((source, mount)),
                    Err(error) if optional_package_error(&error) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        mounts.insert(0, (AssetSource::Project, project));
        mounts.push((
            AssetSource::Common,
            OverlayMount::open(common, limits, budget)?,
        ));
        if let Some(path) = caller {
            match OverlayMount::open(path, limits, budget) {
                Ok(mount) => mounts.push((AssetSource::Caller, mount)),
                Err(error) if error.kind == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        budget.checkpoint(0)?;
        Ok(Self { mounts })
    }

    pub fn read(
        &mut self,
        name: &AssetName,
        budget: &mut ReadBudget<'_>,
    ) -> Result<LoadedAsset, ParseError> {
        self.read_bounded(name, u64::MAX, budget)
    }

    /// Apply a per-read payload cap in addition to the mount and cumulative
    /// limits. An oversized asset in the winning layer fails before allocation
    /// or payload reads and does not fall through to lower layers.
    pub fn read_bounded(
        &mut self,
        name: &AssetName,
        max_bytes: u64,
        budget: &mut ReadBudget<'_>,
    ) -> Result<LoadedAsset, ParseError> {
        budget.checkpoint(0)?;
        for (source, mount) in &mut self.mounts {
            match mount.read(name, max_bytes, budget) {
                Ok(bytes) => {
                    return Ok(LoadedAsset {
                        bytes,
                        origin: AssetOrigin {
                            source: *source,
                            name: name.clone(),
                        },
                    });
                }
                Err(error) if error.kind == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Err(ParseError::new(0, ErrorKind::NotFound))
    }
}

fn optional_package_error(error: &ParseError) -> bool {
    matches!(
        error.kind,
        ErrorKind::NotFound
            | ErrorKind::InvalidHeader
            | ErrorKind::OutOfBounds
            | ErrorKind::InvalidName
            | ErrorKind::InvalidUtf8
    )
}
