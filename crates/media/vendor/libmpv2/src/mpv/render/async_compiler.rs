use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
};

pub type CompileV1 = unsafe extern "C" fn(
    *mut c_void,
    *const c_char,
    *const c_char,
    *const c_char,
    *const *const c_char,
    usize,
    *mut u32,
    *mut u64,
) -> c_int;
pub type ReleaseV1 = unsafe extern "C" fn(*mut c_void, u64);
pub type ReserveV1 = unsafe extern "C" fn(*mut c_void, u32, u64) -> u64;
type Version = unsafe extern "C" fn() -> u32;
type SetCompiler = unsafe extern "C" fn(Option<CompileV1>, Option<ReleaseV1>, *mut c_void) -> c_int;
type SetAllocator =
    unsafe extern "C" fn(Option<ReserveV1>, Option<ReleaseV1>, *mut c_void) -> c_int;
type GetStatus = unsafe extern "C" fn() -> c_int;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameStatus {
    NoFrame,
    Pending,
    Complete,
    Failed,
}

#[derive(Clone, Copy)]
pub struct AsyncCompilerV1 {
    register_compiler: SetCompiler,
    register_allocator: SetAllocator,
    frame_status: GetStatus,
}

#[repr(C)]
struct DlInfo {
    file_name: *const c_char,
    base: *mut c_void,
    symbol_name: *const c_char,
    symbol: *mut c_void,
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dladdr(address: *const c_void, info: *mut DlInfo) -> c_int;
}

fn image_base(address: *const c_void) -> Option<*mut c_void> {
    let mut info = std::mem::MaybeUninit::<DlInfo>::uninit();
    // dladdr initializes the result on success.
    (unsafe { dladdr(address, info.as_mut_ptr()) } != 0).then(|| unsafe { info.assume_init().base })
}

impl AsyncCompilerV1 {
    /// Require the private v1 ABI on the already linked libmpv. The unmodified
    /// comparison library remains linkable and explicitly rejects async attach.
    pub fn load() -> Result<Self, String> {
        let linked = image_base(libmpv2_sys::mpv_render_context_create as *const c_void)
            .ok_or("could not identify the linked libmpv image")?;
        let lookup = |name: &CStr| {
            // On Linux a null handle is RTLD_DEFAULT. Check image identity so a
            // similarly named symbol on a different image is never called.
            let symbol = unsafe { dlsym(ptr::null_mut(), name.as_ptr()) };
            if symbol.is_null() || image_base(symbol) != Some(linked) {
                return Err(format!(
                    "linked libmpv does not export {}",
                    name.to_string_lossy()
                ));
            }
            Ok(symbol)
        };
        let version = lookup(c"mpv_lwe_async_abi_version")?;
        let register_compiler = lookup(c"mpv_lwe_set_compiler_v1")?;
        let register_allocator = lookup(c"mpv_lwe_set_allocator_v1")?;
        let frame_status = lookup(c"mpv_lwe_frame_status_v1")?;
        // These names and signatures are the fixed private v1 C ABI.
        let version = unsafe { std::mem::transmute::<*mut c_void, Version>(version) };
        let found = unsafe { version() };
        if found != 1 {
            return Err(format!("expected libmpv async compiler ABI 1, got {found}"));
        }
        Ok(Self {
            register_compiler: unsafe {
                std::mem::transmute::<*mut c_void, SetCompiler>(register_compiler)
            },
            register_allocator: unsafe {
                std::mem::transmute::<*mut c_void, SetAllocator>(register_allocator)
            },
            frame_status: unsafe { std::mem::transmute::<*mut c_void, GetStatus>(frame_status) },
        })
    }

    /// Register callbacks for the next OpenGL renderer creation on this thread.
    ///
    /// # Safety
    /// `create` must create that renderer on this thread without interleaving
    /// another create. The userdata and callbacks must remain valid until
    /// destruction of any renderer that consumes the registration.
    pub unsafe fn with_registration<T>(
        self,
        compile: CompileV1,
        release_program: ReleaseV1,
        reserve: ReserveV1,
        release_allocation: ReleaseV1,
        userdata: *mut c_void,
        create: impl FnOnce() -> T,
    ) -> Result<T, String> {
        struct ClearRegistration(AsyncCompilerV1);
        impl Drop for ClearRegistration {
            fn drop(&mut self) {
                unsafe {
                    (self.0.register_compiler)(None, None, ptr::null_mut());
                    (self.0.register_allocator)(None, None, ptr::null_mut());
                };
            }
        }
        let _registration = ClearRegistration(self);
        let status =
            unsafe { (self.register_compiler)(Some(compile), Some(release_program), userdata) };
        if status != 0 {
            return Err(format!(
                "libmpv rejected async compiler registration ({status})"
            ));
        }
        let status =
            unsafe { (self.register_allocator)(Some(reserve), Some(release_allocation), userdata) };
        if status != 0 {
            return Err(format!(
                "libmpv rejected async allocator registration ({status})"
            ));
        }
        Ok(create())
    }

    /// Read immediately after rendering, on the same thread, before calling
    /// another renderer on that thread.
    pub fn frame_status(self) -> Result<FrameStatus, String> {
        match unsafe { (self.frame_status)() } {
            -1 => Ok(FrameStatus::Failed),
            0 => Ok(FrameStatus::Complete),
            1 => Ok(FrameStatus::Pending),
            2 => Ok(FrameStatus::NoFrame),
            status => Err(format!("unknown libmpv async render status {status}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        static REGISTRATIONS: Cell<(bool, bool)> = const { Cell::new((false, false)) };
        static REJECT_ALLOCATOR: Cell<bool> = const { Cell::new(false) };
        static STATUS: Cell<c_int> = const { Cell::new(2) };
    }

    unsafe extern "C" fn compiler_set(
        compile: Option<CompileV1>,
        _: Option<ReleaseV1>,
        _: *mut c_void,
    ) -> c_int {
        let (_, allocator) = REGISTRATIONS.get();
        REGISTRATIONS.set((compile.is_some(), allocator));
        0
    }

    unsafe extern "C" fn allocator_set(
        reserve: Option<ReserveV1>,
        _: Option<ReleaseV1>,
        _: *mut c_void,
    ) -> c_int {
        let (compiler, _) = REGISTRATIONS.get();
        REGISTRATIONS.set((compiler, reserve.is_some()));
        if reserve.is_some() && REJECT_ALLOCATOR.get() {
            -1
        } else {
            0
        }
    }

    unsafe extern "C" fn compile(
        _: *mut c_void,
        _: *const c_char,
        _: *const c_char,
        _: *const c_char,
        _: *const *const c_char,
        _: usize,
        _: *mut u32,
        _: *mut u64,
    ) -> c_int {
        0
    }

    unsafe extern "C" fn release(_: *mut c_void, _: u64) {}
    unsafe extern "C" fn reserve(_: *mut c_void, _: u32, _: u64) -> u64 {
        0
    }
    unsafe extern "C" fn status() -> c_int {
        STATUS.get()
    }

    fn abi() -> AsyncCompilerV1 {
        AsyncCompilerV1 {
            register_compiler: compiler_set,
            register_allocator: allocator_set,
            frame_status: status,
        }
    }

    #[test]
    fn registration_clears_both_hooks_after_create_or_setup_failure() {
        let result = unsafe {
            abi().with_registration(compile, release, reserve, release, ptr::null_mut(), || {
                assert_eq!(REGISTRATIONS.get(), (true, true));
                Err::<(), _>("native create failure")
            })
        };
        assert_eq!(result.unwrap(), Err("native create failure"));
        assert_eq!(REGISTRATIONS.get(), (false, false));

        REJECT_ALLOCATOR.set(true);
        let result = unsafe {
            abi().with_registration::<()>(
                compile,
                release,
                reserve,
                release,
                ptr::null_mut(),
                || panic!("allocator rejection must prevent renderer creation"),
            )
        };
        assert!(result.is_err());
        assert_eq!(REGISTRATIONS.get(), (false, false));
    }

    #[test]
    fn native_frame_status_is_decoded_without_approving_unknown_values() {
        for (raw, expected) in [
            (-1, FrameStatus::Failed),
            (0, FrameStatus::Complete),
            (1, FrameStatus::Pending),
            (2, FrameStatus::NoFrame),
        ] {
            STATUS.set(raw);
            assert_eq!(abi().frame_status().unwrap(), expected);
        }
        STATUS.set(3);
        assert!(abi().frame_status().is_err());
    }

    #[test]
    fn linked_image_lookup_matches_the_runtime_library_capability() {
        let present = unsafe { dlsym(ptr::null_mut(), c"mpv_lwe_async_abi_version".as_ptr()) };
        if present.is_null() {
            match AsyncCompilerV1::load() {
                Ok(_) => panic!("stock libmpv unexpectedly accepted the async ABI"),
                Err(error) => assert!(error.contains("does not export mpv_lwe_async_abi_version")),
            }
        } else {
            assert!(AsyncCompilerV1::load().is_ok());
        }
    }
}
