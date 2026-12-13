macro_rules! mpv_cstr_to_str {
    ($cstr: expr) => {
        std::ffi::CStr::from_ptr($cstr)
            .to_str()
            .map_err(Error::from)
    };
}

mod errors;

/// Event handling
pub mod events;
pub mod protocol;
/// Custom rendering
#[cfg(feature = "render")]
pub mod render;

pub use self::errors::*;
use super::*;

use std::{
    ffi::{self, CString},
    mem::MaybeUninit,
    ops::Deref,
    ptr::{self, NonNull, null},
};

fn mpv_err<T>(ret: T, err: ctype::c_int) -> Result<T> {
    if err >= 0 {
        Ok(ret)
    } else {
        Err(Error::Raw(err))
    }
}

/// This trait describes which types are allowed to be passed to getter mpv APIs.
pub unsafe trait GetData: Sized {
    #[doc(hidden)]
    fn get_from_c_void<T, F: FnMut(*mut ctype::c_void) -> Result<T>>(mut fun: F) -> Result<Self> {
        let mut val = MaybeUninit::uninit();
        let _ = fun(val.as_mut_ptr() as *mut _)?;
        Ok(unsafe { val.assume_init() })
    }
    fn get_format() -> Format;
}

/// This trait describes which types are allowed to be passed to setter mpv APIs.
pub unsafe trait SetData: Sized {
    #[doc(hidden)]
    fn call_as_c_void<T, F: FnMut(*mut ctype::c_void) -> Result<T>>(
        mut self,
        mut fun: F,
    ) -> Result<T> {
        fun(&mut self as *mut Self as _)
    }
    fn get_format() -> Format;
}

unsafe impl GetData for f64 {
    fn get_format() -> Format {
        Format::Double
    }
}

unsafe impl SetData for f64 {
    fn get_format() -> Format {
        Format::Double
    }
}

unsafe impl GetData for i64 {
    fn get_format() -> Format {
        Format::Int64
    }
}

unsafe impl SetData for i64 {
    fn get_format() -> Format {
        Format::Int64
    }
}

unsafe impl GetData for bool {
    fn get_from_c_void<T, F: FnMut(*mut ctype::c_void) -> Result<T>>(mut fun: F) -> Result<Self> {
        let mut value: ctype::c_int = 0;
        fun((&mut value as *mut ctype::c_int).cast())?;
        Ok(value != 0)
    }

    fn get_format() -> Format {
        Format::Flag
    }
}

unsafe impl SetData for bool {
    fn call_as_c_void<T, F: FnMut(*mut ctype::c_void) -> Result<T>>(self, mut fun: F) -> Result<T> {
        let mut cpy: ctype::c_int = self.into();
        fun(&mut cpy as *mut ctype::c_int as *mut _)
    }

    fn get_format() -> Format {
        Format::Flag
    }
}

struct MpvStringAllocation(NonNull<ctype::c_char>);

impl MpvStringAllocation {
    fn get<T>(mut fun: impl FnMut(*mut ctype::c_void) -> Result<T>) -> Result<Self> {
        let mut pointer = ptr::null_mut::<ctype::c_char>();
        fun((&mut pointer as *mut *mut ctype::c_char).cast())?;
        Ok(Self(NonNull::new(pointer).ok_or(Error::Null)?))
    }

    fn as_str(&self) -> Result<&str> {
        unsafe { mpv_cstr_to_str!(self.0.as_ptr()) }
    }
}

impl Drop for MpvStringAllocation {
    fn drop(&mut self) {
        unsafe { libmpv2_sys::mpv_free(self.0.as_ptr().cast()) };
        #[cfg(test)]
        string_tests::FREES.with(|frees| frees.set(frees.get() + 1));
    }
}

unsafe impl GetData for String {
    fn get_from_c_void<T, F: FnMut(*mut ctype::c_void) -> Result<T>>(fun: F) -> Result<String> {
        let allocation = MpvStringAllocation::get(fun)?;
        Ok(allocation.as_str()?.to_owned())
    }

    fn get_format() -> Format {
        Format::String
    }
}

unsafe impl SetData for String {
    fn call_as_c_void<T, F: FnMut(*mut ctype::c_void) -> Result<T>>(self, mut fun: F) -> Result<T> {
        let string = CString::new(self)?;
        fun((&mut string.as_ptr()) as *mut *const ctype::c_char as *mut _)
    }

    fn get_format() -> Format {
        Format::String
    }
}

/// An owned UTF-8 string released with mpv's allocator when dropped.
pub struct MpvStr(MpvStringAllocation);

impl Deref for MpvStr {
    type Target = str;
    fn deref(&self) -> &str {
        // Construction validates UTF-8 before exposing this immutable allocation.
        self.0
            .as_str()
            .expect("MpvStr was validated during construction")
    }
}

impl std::fmt::Debug for MpvStr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("MpvStr").field(&&**self).finish()
    }
}

impl std::hash::Hash for MpvStr {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&**self, state);
    }
}

impl PartialEq for MpvStr {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}
impl Eq for MpvStr {}

unsafe impl GetData for MpvStr {
    fn get_from_c_void<T, F: FnMut(*mut ctype::c_void) -> Result<T>>(fun: F) -> Result<Self> {
        let allocation = MpvStringAllocation::get(fun)?;
        allocation.as_str()?;
        Ok(Self(allocation))
    }

    fn get_format() -> Format {
        Format::String
    }
}

unsafe impl<'a> SetData for &'a str {
    fn call_as_c_void<T, F: FnMut(*mut ctype::c_void) -> Result<T>>(self, mut fun: F) -> Result<T> {
        let string = CString::new(self)?;
        fun((&mut string.as_ptr()) as *mut *const ctype::c_char as *mut _)
    }

    fn get_format() -> Format {
        Format::String
    }
}

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
/// Subset of `mpv_format` used by the public API.
pub enum Format {
    String,
    Flag,
    Int64,
    Double,
    Node,
}

impl Format {
    fn as_mpv_format(&self) -> MpvFormat {
        match *self {
            Format::String => mpv_format::String,
            Format::Flag => mpv_format::Flag,
            Format::Int64 => mpv_format::Int64,
            Format::Double => mpv_format::Double,
            Format::Node => mpv_format::Node,
        }
    }
}

/// Context passed to the `initializer` of `Mpv::with_initialzer`.
pub struct MpvInitializer {
    ctx: *mut libmpv2_sys::mpv_handle,
}

impl MpvInitializer {
    /// Set a property to a given value. Properties are essentially variables which
    /// can be queried or set at runtime. For example, writing to the pause property
    /// will actually pause or unpause playback.
    ///
    /// Will return `Err` If the format `T` doesn't match with the internal format of
    /// the property and it also fails to convert to `T` or if setting properties not
    /// backed by options.
    pub fn set_property<T: SetData>(&self, name: &str, data: T) -> Result<()> {
        let name = CString::new(name)?;
        let format = T::get_format().as_mpv_format() as _;
        data.call_as_c_void(|ptr| {
            mpv_err((), unsafe {
                libmpv2_sys::mpv_set_property(self.ctx, name.as_ptr(), format, ptr)
            })
        })
    }

    /// Set the value of an option
    pub fn set_option<T: SetData>(&self, name: &str, data: T) -> Result<()> {
        let name = CString::new(name)?;
        let format = T::get_format().as_mpv_format() as _;
        data.call_as_c_void(|ptr| {
            mpv_err((), unsafe {
                libmpv2_sys::mpv_set_option(self.ctx, name.as_ptr(), format, ptr)
            })
        })
    }

    /// Load a config file. This loads and parses the file, and sets every entry in
    /// the config file's default section as if MpvInitializer::set_option() is called.
    ///
    /// The filename should be an absolute path. If it isn't, the actual path used
    /// is unspecified.
    ///
    /// Will return `Err` if the file wasn't found or if a fatal error happens when
    /// parsing a config file.
    pub fn load_config(&self, path: &str) -> Result<()> {
        let file = CString::new(path)?;
        mpv_err((), unsafe {
            libmpv2_sys::mpv_load_config_file(self.ctx, file.as_ptr())
        })
    }
}

struct CoreLifetime {
    handles: std::sync::Mutex<usize>,
    protocol_userdata: std::sync::Mutex<Vec<Box<dyn std::any::Any + Send + Sync>>>,
}
/// The central mpv context.
pub struct Mpv {
    /// The handle to the mpv core
    pub ctx: NonNull<libmpv2_sys::mpv_handle>,
    wakeup_callback_cleanup: Option<Box<dyn FnOnce()>>,
    event_lock: std::sync::Mutex<()>,
    // Only used for clients
    // Need this to free client name later on
    name_ptr: *const ffi::c_char,
    primary: bool,
    core: std::sync::Arc<CoreLifetime>,
}

unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

impl Drop for Mpv {
    fn drop(&mut self) {
        // Destroy/terminate joins callback invocation before captured state is freed.
        unsafe {
            libmpv2_sys::mpv_set_wakeup_callback(self.ctx.as_ptr(), None, ptr::null_mut());
            let mut handles = self.core.handles.lock().unwrap_or_else(|e| e.into_inner());
            *handles -= 1;
            if *handles == 0 { libmpv2_sys::mpv_terminate_destroy(self.ctx.as_ptr()); }
            else { libmpv2_sys::mpv_destroy(self.ctx.as_ptr()); }
        }
        if let Some(cleanup) = self.wakeup_callback_cleanup.take() { cleanup(); }
        if !self.name_ptr.is_null() { drop(unsafe { CString::from_raw(self.name_ptr.cast_mut()) }); }
        // The shared core retains protocol userdata until the last handle terminates.
    }
}

impl Mpv {
    /// Create and initialize a new `Mpv` instance with default options. Use
    /// [`with_initializer`](Mpv::with_initializer) instead if you want to
    /// set options.
    ///
    /// Unlike the command line player, this will have initial settings suitable
    /// for embedding in applications. The following settings are different:
    /// - stdin/stdout/stderr and the terminal will never be accessed. This is
    ///   equivalent to setting the --no-terminal option.
    ///   (Technically, this also suppresses C signal handling.)
    /// - No config files will be loaded. This is roughly equivalent to using
    ///   --config=no. You can re-enable this option, which will make libmpv
    ///   load config files during mpv_initialize(). If you do this, you are
    ///   strongly encouraged to set the "config-dir" option too.
    ///   (Otherwise it will load the mpv command line player's config.)
    ///
    /// For example:
    /// ```
    /// # use libmpv2::Mpv;
    /// Mpv::with_initializer(|init| {
    ///     init.set_option("config-dir", "test-data")?;
    ///     init.set_option("config", "mpv.conf")?;
    ///     Ok(())
    /// });
    /// ```
    ///
    /// - Idle mode is enabled, which means the playback core will enter idle
    ///   mode if there are no more files to play on the internal playlist,
    ///   instead of exiting. This is equivalent to the --idle option.
    /// - Disable parts of input handling.
    /// - Most of the different settings can be viewed with the command line
    ///   player by running "mpv --show-profile=libmpv".
    ///
    /// All this assumes that API users want a mpv instance that is strictly
    /// isolated from the command line player's configuration, user settings,
    /// and so on. You can re-enable disabled features by setting the
    /// appropriate options.
    ///
    /// The mpv command line parser is not available through this API, but you
    /// can set individual options with
    /// [`set_property`](Mpv::set_property). Files for playback must be
    /// loaded with [`command`](Mpv::command) or others.
    ///
    /// Will return `Err` if out of memory or LC_NUMERIC is not set to "C".
    pub fn new() -> Result<Mpv> {
        Mpv::with_initializer(|_| Ok(()))
    }

    /// Create and initialize a new `Mpv` instance with options set by the
    /// `initializer`.
    ///
    /// The following options can't be set after initialization:
    /// 1. options which are only read at initialization time:
    ///     - config
    ///     - config-dir
    ///     - input-conf
    ///     - load-scripts
    ///     - script
    ///     - player-operation-mode
    ///     - input-app-events (OSX)
    /// 2. all encoding mode options
    ///
    /// Will return `Err` if out of memory or LC_NUMERIC is not set to "C" or
    /// `initializer` fails.
    pub fn with_initializer<F: FnOnce(MpvInitializer) -> Result<()>>(
        initializer: F,
    ) -> Result<Mpv> {
        let api_version = unsafe { libmpv2_sys::mpv_client_api_version() };
        if crate::MPV_CLIENT_API_MAJOR != api_version >> 16 {
            return Err(Error::VersionMismatch {
                linked: crate::MPV_CLIENT_API_VERSION,
                loaded: api_version,
            });
        }

        let ctx = unsafe { libmpv2_sys::mpv_create() };
        if ctx.is_null() {
            return Err(Error::Null);
        }

        if let Err(error) = initializer(MpvInitializer { ctx }) {
            unsafe { libmpv2_sys::mpv_terminate_destroy(ctx) };
            return Err(error);
        }
        mpv_err((), unsafe { libmpv2_sys::mpv_initialize(ctx) }).map_err(|err| {
            unsafe { libmpv2_sys::mpv_terminate_destroy(ctx) };
            err
        })?;

        let ctx = unsafe { NonNull::new_unchecked(ctx) };

        Ok(Mpv {
            ctx,
            wakeup_callback_cleanup: None,
            event_lock: std::sync::Mutex::new(()),
            name_ptr: null(),
            primary: true,
            core: std::sync::Arc::new(CoreLifetime { handles: std::sync::Mutex::new(1), protocol_userdata: std::sync::Mutex::new(Vec::new()) }),
        })
    }

    /// Create a new client handle connected to the same player core as `self`. This
    /// context has its own event queue, its own [`enable_event`](Mpv::enable_event)
    /// and [`disable_event`](Mpv::disable_event) states, its own
    /// [`request_log_messages`](Mpv::request_log_messages) state, its own set of observed
    /// properties, and its own state for asynchronous operations. Otherwise,
    /// everything is shared.
    ///
    /// The core will live as long as there is at least 1 handle referencing
    /// it.
    ///
    /// # Arguments
    ///
    /// * `name` - The client name. This will be returned by mpv_client_name()
    ///            (unimplemented). If the name is already in use, or contains
    ///            non-alphanumeric characters (other than '_'), the name is
    ///            modified to fit. If `None`, an arbitrary name is automatically
    ///            chosen.
    pub fn create_client(&self, name: Option<&str>) -> Result<Mpv> {
        let name = name.map(CString::new).transpose()?;
        let ptr = name.as_ref().map_or(ptr::null(), |s| s.as_ptr());
        let handle = unsafe { libmpv2_sys::mpv_create_client(self.ctx.as_ptr(), ptr) };
        let ctx = NonNull::new(handle).ok_or(Error::Null)?;
        *self.core.handles.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Ok(Mpv { ctx, wakeup_callback_cleanup: None, event_lock: std::sync::Mutex::new(()), name_ptr: null(), primary: false, core: self.core.clone() })
    }

    /// Request log events for this client at the given mpv log level.
    /// Pass `"no"` to disable them. Terminal logging is configured separately.
    pub fn request_log_messages(&self, level: &str) -> Result<()> {
        let level = CString::new(level)?;
        mpv_err((), unsafe {
            libmpv2_sys::mpv_request_log_messages(self.ctx.as_ptr(), level.as_ptr())
        })
    }

    /// Send a command to the player. Commands are the same as those used in
    /// input.conf.
    pub fn command(&self, name: &str, args: &[&str]) -> Result<()> {
        let mut cstr_args: Vec<CString> = Vec::with_capacity(args.len() + 1);
        cstr_args.push(CString::new(name)?);

        for arg in args {
            cstr_args.push(CString::new(*arg)?);
        }

        let mut ptrs: Vec<_> = cstr_args.iter().map(|cstr| cstr.as_ptr()).collect();
        ptrs.push(std::ptr::null());

        mpv_err((), unsafe {
            libmpv2_sys::mpv_command(self.ctx.as_ptr(), ptrs.as_mut_ptr())
        })
    }

    /// Queue a command without blocking the rendering thread. Completion/error is an event.
    pub fn command_async(&self, id: u64, name: &str, args: &[&str]) -> Result<()> {
        let values = std::iter::once(name).chain(args.iter().copied()).map(CString::new).collect::<std::result::Result<Vec<_>, _>>()?;
        let mut ptrs: Vec<_> = values.iter().map(|s| s.as_ptr()).collect(); ptrs.push(ptr::null());
        mpv_err((), unsafe { libmpv2_sys::mpv_command_async(self.ctx.as_ptr(), id, ptrs.as_mut_ptr()) })
    }
    /// Queue a property update; its result is returned by wait_event.
    pub fn set_property_async<T: SetData>(&self, id: u64, name: &str, data: T) -> Result<()> {
        let name = CString::new(name)?;
        data.call_as_c_void(|value| mpv_err((), unsafe { libmpv2_sys::mpv_set_property_async(self.ctx.as_ptr(), id, name.as_ptr(), T::get_format().as_mpv_format() as _, value) }))
    }
    /// Queue an actual engine property query, safe on render threads.
    pub fn get_property_async(&self, id: u64, name: &str, format: Format) -> Result<()> {
        let name = CString::new(name)?;
        mpv_err((), unsafe { libmpv2_sys::mpv_get_property_async(self.ctx.as_ptr(), id, name.as_ptr(), format.as_mpv_format() as _) })
    }

    /// Set a property to a given value. Properties are essentially variables which
    /// can be queried or set at runtime. For example, writing to the pause property
    /// will actually pause or unpause playback.
    ///
    /// Will return `Err` If the format `T` doesn't match with the internal format of
    /// the property and it also fails to convert to `T`.
    pub fn set_property<T: SetData>(&self, name: &str, data: T) -> Result<()> {
        let name = CString::new(name)?;
        let format = T::get_format().as_mpv_format() as _;
        data.call_as_c_void(|ptr| {
            mpv_err((), unsafe {
                libmpv2_sys::mpv_set_property(self.ctx.as_ptr(), name.as_ptr(), format, ptr)
            })
        })
    }

    /// Read the value of the given property. Tries to convert the value to the given
    /// format `T` if it does not match.
    ///
    /// Will return `Err` If the format `T` doesn't match with the internal format of
    /// the property and it also fails to convert to `T`.
    pub fn get_property<T: GetData>(&self, name: &str) -> Result<T> {
        let name = CString::new(name)?;

        let format = T::get_format().as_mpv_format() as _;
        T::get_from_c_void(|ptr| {
            mpv_err((), unsafe {
                libmpv2_sys::mpv_get_property(self.ctx.as_ptr(), name.as_ptr(), format, ptr)
            })
        })
    }

    /// Return the internal time in nanoseconds. This has an arbitrary start
    /// offset, but will never wrap or go backwards.
    ///
    /// Note that this is always the real time, and doesn't necessarily have to
    /// do with playback time. For example, playback could go faster or slower
    /// due to playback speed, or due to playback being paused. Use the
    /// "time-pos" property instead to get the playback status.
    ///
    /// Unlike other libmpv APIs, this can be called at absolutely any time
    /// (even within wakeup callbacks), as long as the context is valid.
    ///
    /// Safe to be called from mpv render API threads.
    pub fn get_time_ns(&self) -> i64 {
        unsafe { libmpv2_sys::mpv_get_time_ns(self.ctx.as_ptr()) }
    }

    /// Same as get_time_ns but in microseconds.
    pub fn get_time_us(&self) -> i64 {
        unsafe { libmpv2_sys::mpv_get_time_us(self.ctx.as_ptr()) }
    }
}

#[cfg(test)]
mod string_tests {
    use super::*;
    use std::cell::Cell;
    thread_local! { pub(super) static FREES: Cell<usize> = const { Cell::new(0) }; }

    fn native_string(mpv: &Mpv, pointer: *mut ctype::c_void, invalid: bool) -> Result<()> {
        mpv_err((), unsafe {
            libmpv2_sys::mpv_get_property(
                mpv.ctx.as_ptr(),
                c"mpv-version".as_ptr(),
                mpv_format::String,
                pointer,
            )
        })?;
        if invalid {
            unsafe {
                **pointer.cast::<*mut u8>() = 0xff;
            }
        }
        Ok(())
    }

    #[test]
    fn both_string_getters_release_invalid_utf8_once() {
        let mpv = Mpv::new().unwrap();
        FREES.with(|count| count.set(0));
        assert!(String::get_from_c_void(|pointer| native_string(&mpv, pointer, true)).is_err());
        FREES.with(|count| assert_eq!(count.get(), 1));
        assert!(MpvStr::get_from_c_void(|pointer| native_string(&mpv, pointer, true)).is_err());
        FREES.with(|count| assert_eq!(count.get(), 2));
    }

    #[test]
    fn owned_string_releases_after_copy_and_mpv_string_after_drop() {
        let mpv = Mpv::new().unwrap();
        FREES.with(|count| count.set(0));
        let text = String::get_from_c_void(|pointer| native_string(&mpv, pointer, false)).unwrap();
        assert!(text.starts_with("mpv "));
        FREES.with(|count| assert_eq!(count.get(), 1));
        let text = MpvStr::get_from_c_void(|pointer| native_string(&mpv, pointer, false)).unwrap();
        FREES.with(|count| assert_eq!(count.get(), 1));
        assert!(text.starts_with("mpv "));
        drop(text);
        FREES.with(|count| assert_eq!(count.get(), 2));
    }
}

#[cfg(test)]
mod flag_tests {
    use super::*;
    #[test]
    fn synchronous_flags_round_trip() {
        let mpv = Mpv::new().unwrap();
        for expected in [true, false, true, false] {
            mpv.set_property("pause", expected).unwrap();
            assert_eq!(mpv.get_property::<bool>("pause").unwrap(), expected);
            expected
                .call_as_c_void(|pointer| {
                    assert_eq!(
                        unsafe { *pointer.cast::<ctype::c_int>() },
                        ctype::c_int::from(expected)
                    );
                    Ok(())
                })
                .unwrap();
        }
        for value in [0 as ctype::c_int, 1, 256, -1] {
            let flag = bool::get_from_c_void(|pointer| {
                unsafe {
                    *pointer.cast::<ctype::c_int>() = value;
                }
                Ok(())
            })
            .unwrap();
            assert_eq!(flag, value != 0);
        }
    }
}
