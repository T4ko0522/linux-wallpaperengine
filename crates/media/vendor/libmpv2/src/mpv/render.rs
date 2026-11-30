use crate::Mpv;
use crate::{Error, Result, mpv::mpv_err};
use std::ffi::{CStr, c_char, c_void};
use std::marker::PhantomData;
use std::os::raw::c_int;
use std::ptr;

mod async_compiler;
pub use async_compiler::{AsyncCompilerV1, CompileV1, FrameStatus, ReleaseV1, ReserveV1};

type DeleterFn = unsafe fn(*mut c_void);

pub struct RenderContext<'a> {
    ctx: *mut libmpv2_sys::mpv_render_context,
    update_callback_cleanup: Option<Box<dyn FnOnce()>>,
    _init_params: Vec<RenderParamAllocation>,
    _marker: PhantomData<&'a Mpv>,
    _owner: Option<std::sync::Arc<Mpv>>,
}

/// For initializing the mpv OpenGL state via [RenderParam::InitParams]
pub struct OpenGLInitParams<GLContext: 'static> {
    /// This retrieves OpenGL function pointers, and will use them in subsequent
    /// operation.
    /// Usually, you can simply call the GL context APIs from this callback (e.g.
    /// glXGetProcAddressARB or wglGetProcAddress), but some APIs do not always
    /// return pointers for all standard functions (even if present); in this
    /// case you have to compensate by looking up these functions yourself when
    /// libmpv wants to resolve them through this callback.
    /// libmpv will not normally attempt to resolve GL functions on its own, nor
    /// does it link to GL libraries directly.
    pub get_proc_address: fn(ctx: &GLContext, name: &str) -> *mut c_void,

    /// Value passed as ctx parameter to get_proc_address().
    pub ctx: GLContext,
}

/// For [RenderParam::FBO]
#[repr(C)]
pub struct FBO {
    pub fbo: i32,
    pub width: i32,
    pub height: i32,
    pub internal_format: i32,
}

#[repr(u32)]
#[derive(Clone)]
pub enum RenderFrameInfoFlag {
    Present = libmpv2_sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_PRESENT,
    Redraw = libmpv2_sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_REDRAW,
    Repeat = libmpv2_sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_REPEAT,
    BlockVSync = libmpv2_sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_BLOCK_VSYNC,
}

impl From<u64> for RenderFrameInfoFlag {
    // mpv_render_frame_info_flag is u32, but mpv_render_frame_info.flags is u64 o\
    fn from(val: u64) -> Self {
        let val = val as u32;
        match val {
            libmpv2_sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_PRESENT => {
                RenderFrameInfoFlag::Present
            }
            libmpv2_sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_REDRAW => {
                RenderFrameInfoFlag::Redraw
            }
            libmpv2_sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_REPEAT => {
                RenderFrameInfoFlag::Repeat
            }
            libmpv2_sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_BLOCK_VSYNC => {
                RenderFrameInfoFlag::BlockVSync
            }
            _ => panic!("Tried converting invalid value to RenderFrameInfoFlag"),
        }
    }
}

#[derive(Clone)]
pub struct RenderFrameInfo {
    pub flags: RenderFrameInfoFlag,
    pub target_time: i64,
}

pub use libmpv2_sys::mpv_render_update_flag as MpvRenderUpdate;
pub mod mpv_render_update {
    pub use libmpv2_sys::mpv_render_update_flag_MPV_RENDER_UPDATE_FRAME as Frame;
}

pub enum RenderParamApiType {
    OpenGl,
}

pub enum RenderParam<GLContext: 'static> {
    Invalid,
    ApiType(RenderParamApiType),
    InitParams(OpenGLInitParams<GLContext>),
    FBO(FBO),
    FlipY(bool),
    Depth(i32),
    ICCProfile(Vec<u8>),
    AmbientLight(i32),
    X11Display(*const c_void),
    WaylandDisplay(*const c_void),
    AdvancedControl(bool),
    NextFrameInfo(RenderFrameInfo),
    BlockForTargetTime(bool),
    SkipRendering(bool),
}

impl<C> From<&RenderParam<C>> for u32 {
    fn from(val: &RenderParam<C>) -> Self {
        match val {
            RenderParam::Invalid => 0,
            RenderParam::ApiType(_) => 1,
            RenderParam::InitParams(_) => 2,
            RenderParam::FBO(_) => 3,
            RenderParam::FlipY(_) => 4,
            RenderParam::Depth(_) => 5,
            RenderParam::ICCProfile(_) => 6,
            RenderParam::AmbientLight(_) => 7,
            RenderParam::X11Display(_) => 8,
            RenderParam::WaylandDisplay(_) => 9,
            RenderParam::AdvancedControl(_) => 10,
            RenderParam::NextFrameInfo(_) => 11,
            RenderParam::BlockForTargetTime(_) => 12,
            RenderParam::SkipRendering(_) => 13,
        }
    }
}

unsafe extern "C" fn gpa_wrapper<GLContext: 'static>(
    ctx: *mut c_void,
    name: *const c_char,
) -> *mut c_void {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if ctx.is_null() || name.is_null() { return ptr::null_mut(); }
        let params = unsafe { &*(ctx as *const OpenGLInitParams<GLContext>) };
        let Ok(name) = unsafe { CStr::from_ptr(name) }.to_str() else { return ptr::null_mut(); };
        (params.get_proc_address)(&params.ctx, name)
    })).unwrap_or(ptr::null_mut())
}

unsafe extern "C" fn ru_wrapper<F: Fn() + Send + 'static>(ctx: *mut c_void) {
    if !ctx.is_null() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            unsafe { (*(ctx.cast::<F>()))() };
        }));
    }
}

impl<C> From<OpenGLInitParams<C>> for libmpv2_sys::mpv_opengl_init_params {
    fn from(val: OpenGLInitParams<C>) -> Self {
        Self {
            get_proc_address: Some(gpa_wrapper::<C>),
            get_proc_address_ctx: Box::into_raw(Box::new(val)) as *mut c_void,
        }
    }
}

impl<C> From<RenderParam<C>> for libmpv2_sys::mpv_render_param {
    fn from(val: RenderParam<C>) -> Self {
        let type_ = u32::from(&val);
        let data = match val {
            RenderParam::Invalid => ptr::null_mut(),
            RenderParam::ApiType(api_type) => match api_type {
                RenderParamApiType::OpenGl => {
                    libmpv2_sys::MPV_RENDER_API_TYPE_OPENGL.as_ptr() as *mut c_void
                }
            },
            RenderParam::InitParams(params) => {
                Box::into_raw(Box::new(libmpv2_sys::mpv_opengl_init_params::from(params)))
                    as *mut c_void
            }
            RenderParam::FBO(fbo) => Box::into_raw(Box::new(fbo)) as *mut c_void,
            RenderParam::FlipY(flip) => Box::into_raw(Box::new(flip as c_int)) as *mut c_void,
            RenderParam::Depth(depth) => Box::into_raw(Box::new(depth)) as *mut c_void,
            RenderParam::ICCProfile(bytes) => {
                Box::into_raw(bytes.into_boxed_slice()) as *mut c_void
            }
            RenderParam::AmbientLight(lux) => Box::into_raw(Box::new(lux)) as *mut c_void,
            RenderParam::X11Display(ptr) => ptr as *mut _,
            RenderParam::WaylandDisplay(ptr) => ptr as *mut _,
            RenderParam::AdvancedControl(adv_ctrl) => {
                Box::into_raw(Box::new(adv_ctrl as c_int)) as *mut c_void
            }
            RenderParam::NextFrameInfo(frame_info) => {
                Box::into_raw(Box::new(frame_info)) as *mut c_void
            }
            RenderParam::BlockForTargetTime(block) => {
                Box::into_raw(Box::new(block as c_int)) as *mut c_void
            }
            RenderParam::SkipRendering(skip_rendering) => {
                Box::into_raw(Box::new(skip_rendering as c_int)) as *mut c_void
            }
        };
        Self { type_, data }
    }
}

unsafe fn free_void_data<T>(ptr: *mut c_void) {
    drop(unsafe { Box::<T>::from_raw(ptr as *mut T) });
}

unsafe fn free_init_params<C: 'static>(ptr: *mut c_void) {
    let params = unsafe { Box::from_raw(ptr as *mut libmpv2_sys::mpv_opengl_init_params) };
    drop(unsafe { Box::from_raw(params.get_proc_address_ctx as *mut OpenGLInitParams<C>) });
}

struct RenderParamAllocation {
    data: *mut c_void,
    free: DeleterFn,
}

impl Drop for RenderParamAllocation {
    fn drop(&mut self) {
        unsafe { (self.free)(self.data) }
    }
}

impl Mpv {
    /// Own the core and resolver through native render-context destruction.
    ///
    /// # Safety
    /// The same OpenGL context must be current for initialization, use and
    /// destruction, and the loader must return valid GL symbols for that context.
    pub unsafe fn create_owned_render_context<C: 'static>(
        self: std::sync::Arc<Self>,
        params: impl IntoIterator<Item = RenderParam<C>>,
    ) -> Result<RenderContext<'static>> {
        let (ctx, init_params) = self.create_raw_render_context(params)?;
        Ok(RenderContext {
            ctx,
            update_callback_cleanup: None,
            _init_params: init_params,
            _marker: PhantomData,
            _owner: Some(self),
        })
    }
    pub fn create_render_context<C: 'static>(
        &'_ self,
        params: impl IntoIterator<Item = RenderParam<C>>,
    ) -> Result<RenderContext<'_>> {
        let (ctx, init_params) = self.create_raw_render_context(params)?;
        Ok(RenderContext {
            ctx,
            update_callback_cleanup: None,
            _init_params: init_params,
            _marker: PhantomData,
            _owner: None,
        })
    }

    fn create_raw_render_context<C: 'static>(
        &self,
        params: impl IntoIterator<Item = RenderParam<C>>,
    ) -> Result<(
        *mut libmpv2_sys::mpv_render_context,
        Vec<RenderParamAllocation>,
    )> {
        let mut raw_params = Vec::new();
        let mut init_params = Vec::new();
        let mut temporary_allocations = Vec::new();

        for p in params {
            let retain = matches!(p, RenderParam::InitParams(_));
            // The render params are type-erased after they are passed to mpv. This is where we last
            // know their real types, so we keep a deleter here.
            let deleter: Option<DeleterFn> = match p {
                RenderParam::InitParams(_) => Some(free_init_params::<C>),
                RenderParam::FBO(_) => Some(free_void_data::<FBO>),
                RenderParam::FlipY(_) => Some(free_void_data::<i32>),
                RenderParam::Depth(_) => Some(free_void_data::<i32>),
                RenderParam::ICCProfile(_) => Some(free_void_data::<Box<[u8]>>),
                RenderParam::AmbientLight(_) => Some(free_void_data::<i32>),
                RenderParam::NextFrameInfo(_) => Some(free_void_data::<RenderFrameInfo>),
                _ => None,
            };
            let raw_param: libmpv2_sys::mpv_render_param = p.into();
            if let Some(free) = deleter {
                let allocation = RenderParamAllocation {
                    data: raw_param.data,
                    free,
                };
                if retain {
                    init_params.push(allocation);
                } else {
                    temporary_allocations.push(allocation);
                }
            }

            raw_params.push(raw_param);
        }
        // the raw array must end with type = 0
        raw_params.push(libmpv2_sys::mpv_render_param {
            type_: 0,
            data: ptr::null_mut(),
        });

        let mut ctx = ptr::null_mut();
        let result = unsafe {
            libmpv2_sys::mpv_render_context_create(
                &mut ctx,
                self.ctx.as_ptr(),
                raw_params.as_mut_ptr(),
            )
        };
        mpv_err((), result)?;
        Ok((ctx, init_params))
    }
}

impl<'a> RenderContext<'a> {
    pub fn set_parameter<C: 'static>(&self, param: RenderParam<C>) -> Result<()> {
        unsafe {
            mpv_err(
                (),
                libmpv2_sys::mpv_render_context_set_parameter(
                    self.ctx,
                    libmpv2_sys::mpv_render_param::from(param),
                ),
            )
        }
    }

    pub fn get_info<C: 'static>(&self, param: RenderParam<C>) -> Result<RenderParam<C>> {
        let is_next_frame_info = matches!(param, RenderParam::NextFrameInfo(_));
        let raw_param = libmpv2_sys::mpv_render_param::from(param);
        let res = unsafe { libmpv2_sys::mpv_render_context_get_info(self.ctx, raw_param) };
        if res == 0 {
            if !is_next_frame_info {
                panic!("I don't know how to handle this info type.");
            }
            let raw_frame_info = raw_param.data as *mut libmpv2_sys::mpv_render_frame_info;
            unsafe {
                let raw_frame_info = *raw_frame_info;
                return Ok(RenderParam::NextFrameInfo(RenderFrameInfo {
                    flags: raw_frame_info.flags.into(),
                    target_time: raw_frame_info.target_time,
                }));
            }
        }
        Err(Error::Raw(res))
    }

    /// Render video.
    ///
    /// Typically renders the video to a target surface provided via `fbo`
    /// (the details depend on the backend in use). Options like "panscan" are
    /// applied to determine which part of the video should be visible and how the
    /// video should be scaled. You can change these options at runtime by using the
    /// mpv property API.
    ///
    /// The renderer will reconfigure itself every time the target surface
    /// configuration (such as size) is changed.
    ///
    /// This function implicitly pulls a video frame from the internal queue and
    /// renders it. If no new frame is available, the previous frame is redrawn.
    /// The update callback set with [set_update_callback](Self::set_update_callback)
    /// notifies you when a new frame was added. The details potentially depend on
    /// the backends and the provided parameters.
    ///
    /// Generally, libmpv will invoke your update callback some time before the video
    /// frame should be shown, and then lets this function block until the supposed
    /// display time. This will limit your rendering to video FPS. You can prevent
    /// this by setting the "video-timing-offset" global option to 0. (This applies
    /// only to "audio" video sync mode.)
    ///
    /// # Arguments
    ///
    /// * `fbo` - A framebuffer object to render to. In OpenGL, 0 is the current backbuffer
    /// * `width` - The width of the framebuffer in pixels. This is used for scaling the
    ///             video properly.
    /// * `height` - The height of the framebuffer in pixels. This is used for scaling the
    ///              video properly.
    /// * `flip` - Whether to draw the image upside down. This is needed for OpenGL because
    ///            it uses a coordinate system with positive Y up, but videos use positive
    ///            Y down.
    pub fn render<GLContext: 'static>(
        &self,
        fbo: i32,
        width: i32,
        height: i32,
        flip: bool,
    ) -> Result<()> {
        use libmpv2_sys::{
            mpv_opengl_fbo, mpv_render_param,
            mpv_render_param_type_MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME as BLOCK_FOR_TARGET_TIME,
            mpv_render_param_type_MPV_RENDER_PARAM_FLIP_Y as FLIP_Y,
            mpv_render_param_type_MPV_RENDER_PARAM_INVALID as INVALID,
            mpv_render_param_type_MPV_RENDER_PARAM_OPENGL_FBO as OPENGL_FBO,
        };
        let mut target = mpv_opengl_fbo {
            fbo,
            w: width,
            h: height,
            internal_format: 0,
        };
        let mut flip: c_int = flip.into();
        let mut block: c_int = 0;
        let mut params = [
            mpv_render_param {
                type_: OPENGL_FBO,
                data: ptr::from_mut(&mut target).cast(),
            },
            mpv_render_param {
                type_: FLIP_Y,
                data: ptr::from_mut(&mut flip).cast(),
            },
            mpv_render_param {
                type_: BLOCK_FOR_TARGET_TIME,
                data: ptr::from_mut(&mut block).cast(),
            },
            mpv_render_param {
                type_: INVALID,
                data: ptr::null_mut(),
            },
        ];
        // libmpv reads these parameters synchronously.
        unsafe {
            mpv_err(
                (),
                libmpv2_sys::mpv_render_context_render(self.ctx, params.as_mut_ptr()),
            )
        }
    }

    /// Next frame presentation timestamp in mpv 0.41 nanoseconds.
    /// The 0.41 render.h says microseconds, but vo_libmpv.c returns vo_frame.pts
    /// directly, which vo.h defines in nanoseconds. This integration pins 0.41.
    pub fn frame_target_time(&self) -> Result<Option<i64>> {
        let info = self.next_frame_info()?;
        Ok(frame_time_if_present(info.flags, info.target_time))
    }

    /// Next frame target and whether it represents a newly decoded image.
    pub fn frame_target_time_with_freshness(&self) -> Result<Option<(i64, bool)>> {
        let info = self.next_frame_info()?;
        let retained = RenderFrameInfoFlag::Redraw as u64 | RenderFrameInfoFlag::Repeat as u64;
        Ok(frame_time_if_present(info.flags, info.target_time)
            .map(|target| (target, info.flags & retained == 0)))
    }

    fn next_frame_info(&self) -> Result<libmpv2_sys::mpv_render_frame_info> {
        let mut info = libmpv2_sys::mpv_render_frame_info {
            flags: 0,
            target_time: 0,
        };
        mpv_err((), unsafe {
            libmpv2_sys::mpv_render_context_get_info(
                self.ctx,
                libmpv2_sys::mpv_render_param {
                    type_: libmpv2_sys::mpv_render_param_type_MPV_RENDER_PARAM_NEXT_FRAME_INFO,
                    data: (&mut info as *mut libmpv2_sys::mpv_render_frame_info).cast(),
                },
            )
        })?;
        Ok(info)
    }

    /// Tell the renderer that a frame was flipped at the given time. This is
    /// optional, but can help the player to achieve better timing.
    ///
    /// Note that calling this at least once informs libmpv that you will use this
    /// function. If you use it inconsistently, expect bad video playback.
    ///
    /// If this is called while no video is initialized, it is ignored.
    pub fn report_swap(&self) {
        unsafe { libmpv2_sys::mpv_render_context_report_swap(self.ctx) }
    }

    /// Set the callback that notifies you when a new video frame is available, or if the video display
    /// configuration somehow changed and requires a redraw. Similar to [EventContext::set_wakeup_callback](crate::events::EventContext::set_wakeup_callback), you
    /// must not call any mpv API from the callback, and all the other listed restrictions apply (such
    /// as not exiting the callback by throwing exceptions).
    ///
    /// This can be called from any thread, except from an update callback. In case of the OpenGL backend,
    /// no OpenGL state or API is accessed.
    ///
    /// Calling this will raise an update callback immediately.
    pub fn set_update_callback<F: Fn() + Send + Sync + 'static>(&mut self, callback: F) {
        let raw_callback = Box::into_raw(Box::new(callback));

        // This has to be called before the cleanup so mpv does not try to call
        // the old callback after cleanup
        unsafe {
            libmpv2_sys::mpv_render_context_set_update_callback(
                self.ctx,
                Some(ru_wrapper::<F>),
                raw_callback as *mut c_void,
            );
        }

        if let Some(old_callback_cleanup) =
            self.update_callback_cleanup.replace(Box::new(move || {
                drop(unsafe { Box::from_raw(raw_callback) });
            }) as Box<dyn FnOnce()>)
        {
            old_callback_cleanup();
        }
    }

    /// The API user is supposed to call this when the update callback was invoked
    /// (like all mpv_render_* functions, this has to happen on the render thread,
    /// and _not_ from the update callback itself).
    ///
    /// This is optional if MPV_RENDER_PARAM_ADVANCED_CONTROL was not set (default).
    /// Otherwise, it's a hard requirement that this is called after each update
    /// callback. If multiple update callback happened, and the function could not
    /// be called sooner, it's OK to call it once after the last callback.
    ///
    /// If an update callback happens during or after this function, the function
    /// must be called again at the soonest possible time.
    ///
    /// If MPV_RENDER_PARAM_ADVANCED_CONTROL was set, this will do additional work
    /// such as allocating textures for the video decoder.
    ///
    /// # Returns
    ///
    /// A bitset of mpv_render_update_flag values (i.e. multiple flags are
    /// combined with bitwise or). Typically, this will tell the API user
    /// what should happen next. E.g. if the MPV_RENDER_UPDATE_FRAME flag is
    /// set, mpv_render_context_render() should be called. If flags unknown
    /// to the API user are set, or if the return value is 0, nothing needs
    /// to be done.
    pub fn update(&self) -> Result<MpvRenderUpdate> {
        let res = unsafe { libmpv2_sys::mpv_render_context_update(self.ctx) };
        match res.try_into() {
            Ok(res) => Ok(res),
            Err(_) => Err(Error::Raw(libmpv2_sys::mpv_error_MPV_ERROR_GENERIC)),
        }
    }
}

impl Drop for RenderContext<'_> {
    fn drop(&mut self) {
        unsafe { libmpv2_sys::mpv_render_context_free(self.ctx); }
        if let Some(cleanup) = self.update_callback_cleanup.take() { cleanup(); }
    }
}

fn frame_time_if_present(flags: u64, target: i64) -> Option<i64> {
    (flags & u64::from(libmpv2_sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_PRESENT) != 0).then_some(target)
}
#[cfg(test)]
mod timing_tests {
    #[test]
    fn expired_frame_is_not_an_immediate_frame() {
        let sequence = [(1, 123), (0, 0), (3, 0)];
        let times: Vec<_> = sequence.into_iter().map(|(flags, time)| super::frame_time_if_present(flags, time)).collect();
        assert_eq!(times, [Some(123), None, Some(0)]);
    }
}
