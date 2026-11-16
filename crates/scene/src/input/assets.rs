use super::{
    AssetName, CheckedReader, ErrorKind, InputLimits, PackageAssets, ParseError, ReadBudget,
};
use std::{fs::File, path::Path};

/// A trusted caller selects the root once. All untrusted names resolve beneath
/// that open directory, including when its original pathname is replaced.
/// Requires the host's trusted kernel procfs at /proc to reopen validated FDs.
/// Files may change in place: reads are bounded, but are not content snapshots.
#[derive(Debug)]
pub struct DirectoryAssets {
    root: File,
    limits: InputLimits,
}
impl DirectoryAssets {
    pub fn open(root: impl AsRef<Path>, limits: InputLimits) -> Result<Self, ParseError> {
        let root = beneath::path_handle(root.as_ref())?;
        if !root.metadata().map_err(|e| ParseError::io(0, e))?.is_dir() {
            return Err(ParseError::new(0, ErrorKind::NotRegularFile));
        }
        Ok(Self { root, limits })
    }
    /// Open a regular file beneath the pinned root for a caller-budgeted read.
    pub fn open_asset(
        &self,
        name: &AssetName,
        budget: &ReadBudget<'_>,
    ) -> Result<File, ParseError> {
        regular_file(self.pin_asset(name, budget)?, budget)
    }
    fn pin_asset(&self, name: &AssetName, budget: &ReadBudget<'_>) -> Result<File, ParseError> {
        budget.checkpoint(0)?;
        if name.as_bytes().len() as u64 > u64::from(self.limits.max_string_bytes) {
            return Err(ParseError::new(0, ErrorKind::LimitExceeded));
        }
        beneath::open(&self.root, name, budget)
    }
    pub(super) fn read_overlay(
        &self,
        name: &AssetName,
        max_bytes: u64,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Vec<u8>, ParseError> {
        let pinned = self.pin_asset(name, budget).map_err(lookup_error)?;
        self.read_file(regular_file(pinned, budget)?, max_bytes, budget)
    }
    pub(super) fn mount_overlay_member(
        &self,
        name: &AssetName,
        budget: &mut ReadBudget<'_>,
    ) -> Result<OverlayMount, ParseError> {
        OverlayMount::from_handle(
            self.pin_asset(name, budget).map_err(lookup_error)?,
            true,
            self.limits,
            budget,
        )
    }
    pub fn read(
        &self,
        name: &AssetName,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Vec<u8>, ParseError> {
        self.read_file(self.open_asset(name, budget)?, u64::MAX, budget)
    }
    fn read_file(
        &self,
        file: File,
        max_bytes: u64,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Vec<u8>, ParseError> {
        let mut reader = CheckedReader::new(file, budget)?;
        reader.bytes(reader.length(), self.limits.max_asset_bytes.min(max_bytes))
    }
    /// PKG files are opened under the same root policy, then held by descriptor.
    /// The package's full size need not fit max_asset_bytes: only its entries do.
    pub fn package(
        &self,
        name: &AssetName,
        budget: &mut ReadBudget<'_>,
    ) -> Result<PackageAssets<File>, ParseError> {
        PackageAssets::new(self.open_asset(name, budget)?, self.limits, budget)
    }
}

#[derive(Debug)]
pub(super) enum OverlayMount {
    Directory(DirectoryAssets),
    Package(PackageAssets<File>),
}

impl OverlayMount {
    pub(super) fn open(
        path: &Path,
        limits: InputLimits,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Self, ParseError> {
        budget.checkpoint(0)?;
        // Explicit caller-selected mount paths may be symlinks. The canonical
        // extension determines whether a regular mount is a package.
        let path = path
            .canonicalize()
            .map_err(|error| lookup_error(ParseError::io(0, error)))?;
        budget.checkpoint(0)?;
        let pinned = beneath::path_handle(&path).map_err(lookup_error)?;
        Self::from_handle(
            pinned,
            path.extension().is_some_and(|x| x == "pkg"),
            limits,
            budget,
        )
    }

    fn from_handle(
        pinned: File,
        allow_package: bool,
        limits: InputLimits,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Self, ParseError> {
        budget.checkpoint(0)?;
        let metadata = pinned
            .metadata()
            .map_err(|error| ParseError::io(0, error))?;
        if metadata.is_dir() {
            return Ok(Self::Directory(DirectoryAssets {
                root: pinned,
                limits,
            }));
        }
        if allow_package && metadata.is_file() {
            let file = beneath::reopen(&pinned, budget)?;
            return PackageAssets::new(file, limits, budget).map(Self::Package);
        }
        Err(ParseError::new(0, ErrorKind::NotRegularFile))
    }

    pub(super) fn inspect<T>(
        &mut self,
        name: &AssetName,
        budget: &mut ReadBudget<'_>,
        read: impl FnOnce(&mut CheckedReader<'_, '_, &mut File>) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        match self {
            Self::Directory(directory) => {
                let mut file = directory.open_asset(name, budget).map_err(lookup_error)?;
                read(&mut CheckedReader::new(&mut file, budget)?)
            }
            Self::Package(package) => read(&mut package.open_entry(name, budget)?),
        }
    }

    pub(super) fn read(
        &mut self,
        name: &AssetName,
        max_bytes: u64,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Vec<u8>, ParseError> {
        match self {
            Self::Directory(directory) => directory.read_overlay(name, max_bytes, budget),
            Self::Package(package) => package.read_bounded(name, max_bytes, budget),
        }
    }
}

fn lookup_error(error: ParseError) -> ParseError {
    if error.kind == ErrorKind::Io(std::io::ErrorKind::NotFound) {
        ParseError::new(error.offset, ErrorKind::NotFound)
    } else {
        error
    }
}

fn regular_file(pinned: File, budget: &ReadBudget<'_>) -> Result<File, ParseError> {
    if !pinned
        .metadata()
        .map_err(|e| ParseError::io(0, e))?
        .is_file()
    {
        return Err(ParseError::new(0, ErrorKind::NotRegularFile));
    }
    beneath::reopen(&pinned, budget)
}

#[cfg(all(
    target_os = "linux",
    target_pointer_width = "64",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "riscv64"
    )
))]
mod beneath {
    use super::*;
    use std::{
        ffi::{CString, c_long},
        io,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::OpenOptionsExt,
        },
    };
    // Linux UAPI on these architectures: asm-generic/unistd.h (437),
    // asm-generic/fcntl.h and linux/openat2.h. No fallback to path-based open.
    const SYS_OPENAT2: c_long = 437;
    const O_CLOEXEC: u64 = 0o2000000;
    const O_PATH: u64 = 0o10000000;
    const RESOLVE_NO_MAGICLINKS: u64 = 0x02;
    const RESOLVE_BENEATH: u64 = 0x08;
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    unsafe extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
    }
    pub(super) fn path_handle(path: &Path) -> Result<File, ParseError> {
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags((O_PATH | O_CLOEXEC) as i32)
            .open(path)
            .map_err(|e| ParseError::io(0, e))
    }
    pub(super) fn open(
        root: &File,
        name: &AssetName,
        budget: &ReadBudget<'_>,
    ) -> Result<File, ParseError> {
        let name = CString::new(name.as_bytes())
            .map_err(|_| ParseError::new(0, ErrorKind::InvalidName))?;
        let how = OpenHow {
            flags: O_CLOEXEC | O_PATH,
            mode: 0,
            resolve: RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS,
        };
        loop {
            budget.checkpoint(0)?;
            // SAFETY: root is live; name is NUL-terminated; how has the kernel
            // layout and both pointers remain valid until the syscall returns.
            let fd = unsafe {
                syscall(
                    SYS_OPENAT2,
                    root.as_raw_fd(),
                    name.as_ptr(),
                    &how as *const OpenHow,
                    std::mem::size_of::<OpenHow>(),
                )
            };
            if fd >= 0 {
                // SAFETY: a successful openat2 returns a new, uniquely owned fd.
                return Ok(unsafe { File::from_raw_fd(fd as i32) });
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(ParseError::io(0, error));
            }
        }
    }
    pub(super) fn reopen(pinned: &File, budget: &ReadBudget<'_>) -> Result<File, ParseError> {
        budget.checkpoint(0)?;
        // A live O_PATH fd pins the regular inode until this open completes.
        // Procfs follows the descriptor, so pathname replacement cannot redirect it.
        File::open(format!("/proc/self/fd/{}", pinned.as_raw_fd()))
            .map_err(|e| ParseError::io(0, e))
    }
}

#[cfg(not(all(
    target_os = "linux",
    target_pointer_width = "64",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "riscv64"
    )
)))]
mod beneath {
    use super::*;
    pub(super) fn path_handle(_: &Path) -> Result<File, ParseError> {
        Err(ParseError::new(
            0,
            ErrorKind::Io(std::io::ErrorKind::Unsupported),
        ))
    }
    pub(super) fn open(_: &File, _: &AssetName, _: &ReadBudget<'_>) -> Result<File, ParseError> {
        Err(ParseError::new(
            0,
            ErrorKind::Io(std::io::ErrorKind::Unsupported),
        ))
    }
    pub(super) fn reopen(_: &File, _: &ReadBudget<'_>) -> Result<File, ParseError> {
        Err(ParseError::new(
            0,
            ErrorKind::Io(std::io::ErrorKind::Unsupported),
        ))
    }
}
