//! Ordered metadata lookup across the caller's scene mounts.
use super::assets::OverlayMount;
use super::{
    AssetName, CheckedReader, ErrorKind, InputLimits, PackageEntry, PackageIndex, ParseError,
    ReadBudget,
};
use std::{fs::File, path::Path, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetSource {
    Builtin,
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
#[derive(Debug)]
pub struct SceneAssetSources {
    mounts: Vec<(AssetSource, OverlayMount)>,
}

/// Package files and their validated indexes, pinned for the native plan and Scene.
#[derive(Debug, Default)]
pub(crate) struct ScenePackages {
    mounts: [Option<(File, Arc<PackageIndex>)>; 4],
}

impl ScenePackages {
    pub(crate) fn mount_mask(&self) -> u32 {
        self.mounts
            .iter()
            .enumerate()
            .fold(0, |mask, (index, mount)| {
                mask | (u32::from(mount.is_some()) << index)
            })
    }

    pub(crate) fn lookup(&self, mount: u32, name: &[u8]) -> Option<(&File, &PackageEntry)> {
        let (file, index) = self.mounts.get(mount as usize)?.as_ref()?;
        Some((file, index.find(name)?))
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self
                .mounts
                .iter()
                .flatten()
                .map(|(_, index)| index.retained_bytes())
                .sum::<usize>()
    }
}

impl SceneAssetSources {
    pub(crate) fn preparation_bytes(&self) -> usize {
        self.mounts.capacity() * std::mem::size_of::<(AssetSource, OverlayMount)>()
            + self
                .mounts
                .iter()
                .find_map(|(origin, mount)| match (origin, mount) {
                    (AssetSource::Caller, OverlayMount::Package(package)) => {
                        Some(package.index().retained_bytes())
                    }
                    _ => None,
                })
                .unwrap_or_default()
    }

    pub(crate) fn share_packages(&self) -> Result<ScenePackages, ParseError> {
        let mut packages = ScenePackages::default();
        for (source, mount) in &self.mounts {
            let OverlayMount::Package(package) = mount else {
                continue;
            };
            let index = match source {
                AssetSource::Project => 0,
                AssetSource::ScenePackage => 1,
                AssetSource::GifScenePackage => 2,
                AssetSource::Common => 3,
                AssetSource::Caller | AssetSource::Builtin => continue,
            };
            packages.mounts[index] = Some(package.share()?);
        }
        Ok(packages)
    }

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
        self.read_overlay(name, |mount| mount.read(name, max_bytes, budget))
    }

    pub(super) fn inspect<T>(
        &mut self,
        name: &AssetName,
        budget: &mut ReadBudget<'_>,
        mut read: impl FnMut(&mut CheckedReader<'_, '_, &mut File>) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        for (_, mount) in &mut self.mounts {
            match mount.inspect(name, budget, &mut read) {
                Err(error) if error.kind == ErrorKind::NotFound => {}
                result => return result,
            }
        }
        Err(ParseError::new(0, ErrorKind::NotFound))
    }

    fn read_overlay(
        &mut self,
        name: &AssetName,
        mut read: impl FnMut(&mut OverlayMount) -> Result<Vec<u8>, ParseError>,
    ) -> Result<LoadedAsset, ParseError> {
        for (source, mount) in &mut self.mounts {
            match read(mount) {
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
