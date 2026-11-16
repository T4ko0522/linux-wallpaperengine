use super::Extent;
use crate::Result;
use libloading::Library;
use std::{
    ffi::c_void,
    fs::{File, OpenOptions},
    io::{self, Seek, SeekFrom},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::Path,
};
use wallpaperengine_resources::{Budget, Reservation};

pub(super) const ABGR8888: u32 = u32::from_le_bytes(*b"AB24");
pub(super) const INVALID_MODIFIER: u64 = (1 << 56) - 1;
const GBM_BO_USE_RENDERING: u32 = 1 << 2;

type CreateDevice = unsafe extern "C" fn(i32) -> *mut c_void;
type Destroy = unsafe extern "C" fn(*mut c_void);
type CreateBo = unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32) -> *mut c_void;
type BoFd = unsafe extern "C" fn(*mut c_void) -> i32;
type BoPlaneCount = unsafe extern "C" fn(*mut c_void) -> i32;
type BoStride = unsafe extern "C" fn(*mut c_void) -> u32;
type BoModifier = unsafe extern "C" fn(*mut c_void) -> u64;
type BoOffset = unsafe extern "C" fn(*mut c_void, i32) -> u32;

pub(super) struct Buffer {
    pub(super) extent: Extent,
    fd: OwnedFd,
    stride: i32,
    offset: i32,
    modifier: u64,
    _gpu: Reservation,
}

struct GbmObject {
    object: *mut c_void,
    destroy: Destroy,
}

impl GbmObject {
    fn new(object: *mut c_void, destroy: Destroy, label: &str) -> Result<Self> {
        if object.is_null() {
            return Err(format!("{label}: {}", io::Error::last_os_error()).into());
        }
        Ok(Self { object, destroy })
    }
}

impl Drop for GbmObject {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.object) }
    }
}

impl Buffer {
    pub(super) fn allocate(node: &Path, extent: Extent, budget: &Budget) -> Result<Self> {
        let bytes = usize::from(extent.width())
            .checked_mul(usize::from(extent.height()))
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or("DMA-BUF image size overflow")?;
        let mut reservation = budget.reserve(bytes)?;
        let path = Path::new(
            option_env!("LWE_GBM_LIBRARY").ok_or("build with trusted Nix LWE_GBM_LIBRARY")?,
        )
        .canonicalize()?;
        if !path.starts_with("/nix/store")
            || !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("libgbm.so."))
        {
            return Err("expected Nix store libgbm loader".into());
        }
        // Local GBM objects are destroyed before the loader and DRM file. The
        // exported DMA-BUF retains the allocation independently of the GBM BO.
        let drm = OpenOptions::new().read(true).write(true).open(node)?;
        let lib = unsafe { Library::new(path)? };
        unsafe {
            let create = lib.get::<CreateDevice>(b"gbm_create_device\0")?;
            let destroy = lib.get::<Destroy>(b"gbm_device_destroy\0")?;
            let create_bo = lib.get::<CreateBo>(b"gbm_bo_create\0")?;
            let destroy_bo = lib.get::<Destroy>(b"gbm_bo_destroy\0")?;
            let fd = lib.get::<BoFd>(b"gbm_bo_get_fd\0")?;
            let plane_count = lib.get::<BoPlaneCount>(b"gbm_bo_get_plane_count\0")?;
            let stride = lib.get::<BoStride>(b"gbm_bo_get_stride\0")?;
            let modifier = lib.get::<BoModifier>(b"gbm_bo_get_modifier\0")?;
            let offset = lib.get::<BoOffset>(b"gbm_bo_get_offset\0")?;

            let device = GbmObject::new(create(drm.as_raw_fd()), *destroy, "create GBM device")?;
            let bo = GbmObject::new(
                create_bo(
                    device.object,
                    u32::from(extent.width()),
                    u32::from(extent.height()),
                    ABGR8888,
                    GBM_BO_USE_RENDERING,
                ),
                *destroy_bo,
                "allocate renderable GBM buffer",
            )?;
            if plane_count(bo.object) != 1 {
                return Err("expected a single-plane ABGR8888 DMA-BUF".into());
            }
            let raw = fd(bo.object);
            if raw < 0 {
                return Err(io::Error::last_os_error().into());
            }
            let mut dma_buf = File::from_raw_fd(raw);
            let bytes = usize::try_from(dma_buf.seek(SeekFrom::End(0))?)?;
            if bytes < reservation.bytes() {
                return Err("GBM DMA-BUF size is smaller than its image".into());
            }
            reservation.resize(bytes)?;
            Ok(Self {
                extent,
                fd: dma_buf.into(),
                stride: i32::try_from(stride(bo.object))?,
                offset: i32::try_from(offset(bo.object, 0))?,
                modifier: modifier(bo.object),
                _gpu: reservation,
            })
        }
    }

    pub(super) fn import_attributes(&self) -> [i32; 17] {
        const EGL_NONE: i32 = 0x3038;
        let mut attributes = [
            0x3057, // EGL_WIDTH
            i32::from(self.extent.width()),
            0x3056, // EGL_HEIGHT
            i32::from(self.extent.height()),
            0x3271, // EGL_LINUX_DRM_FOURCC_EXT
            ABGR8888 as i32,
            0x3272, // EGL_DMA_BUF_PLANE0_FD_EXT
            self.fd.as_raw_fd(),
            0x3273, // EGL_DMA_BUF_PLANE0_OFFSET_EXT
            self.offset,
            0x3274, // EGL_DMA_BUF_PLANE0_PITCH_EXT
            self.stride,
            EGL_NONE,
            EGL_NONE,
            EGL_NONE,
            EGL_NONE,
            EGL_NONE,
        ];
        if self.modifier != INVALID_MODIFIER {
            attributes[12..16].copy_from_slice(&[
                0x3443, // EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT
                self.modifier as i32,
                0x3444, // EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT
                (self.modifier >> 32) as i32,
            ]);
        }
        attributes
    }
}
