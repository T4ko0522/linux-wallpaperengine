//! Ownership boundary for staged CPU preparation and native Scene rendering.

/// UTF-8 bytes copied by native calls; no trailing NUL is required.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Text<'a>(&'a str);

impl<'a> Text<'a> {
    pub fn new(value: &'a str) -> Result<Self, Error> {
        if value.len() > 1024 * 1024 || value.contains('\0') {
            return Err(Error {
                kind: ErrorKind::InvalidText,
                message: b"text must be NUL-free and at most 1 MiB".to_vec(),
            });
        }
        Ok(Self(value))
    }

    pub fn as_str(self) -> &'a str {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Native(i32),
    InvalidText,
    CallbackPanicked,
    /// Shader selector unchanged; prepare a new plan with the requested value.
    RepreparationRequired,
}

/// Owns a Rust-allocated error copy. Native error text may end in partial UTF-8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: Vec<u8>,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:?}: {}",
            self.kind,
            String::from_utf8_lossy(&self.message)
        )
    }
}
impl std::error::Error for Error {}

mod audio_monitor;
mod callbacks;
mod evaluation;
pub use audio_monitor::{AudioBands, AudioMonitor, AudioSpectrum};
pub use evaluation::ParticleEvaluator;
pub mod media;
pub mod raw;
pub use raw::PointerSample;
mod staged;
pub use staged::*;

impl Error {
    /// Copy this thread's last native error immediately after the failed call.
    /// Successful status returns `Ok(())` and does not read the error buffer.
    pub fn from_status(status: i32) -> Result<(), Self> {
        if status == raw::OK {
            return Ok(());
        }
        // Native only writes into the Rust allocation; no native pointer escapes.
        let mut message = vec![0; unsafe { raw::lwe_scene_error(std::ptr::null_mut(), 0) }];
        unsafe {
            raw::lwe_scene_error(message.as_mut_ptr().cast(), message.len());
        }
        if message.last() == Some(&0) {
            message.pop();
        }
        Err(Self {
            kind: if status == raw::REPREPARATION_REQUIRED {
                ErrorKind::RepreparationRequired
            } else {
                ErrorKind::Native(status)
            },
            message,
        })
    }
}

impl Text<'_> {
    fn raw(self) -> raw::StringSlice {
        raw::StringSlice {
            data: self.0.as_ptr().cast(),
            size: self.0.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, ffi::CStr, rc::Rc};

    #[test]
    fn scene_result_recovers_uniform_and_effect_callback_errors() {
        for uniform in [false, true] {
            let resolver = Rc::new(ResolverState::new(Box::new(|_: &CStr| ptr::null_mut())));
            let mut scene = NativeScene::new(resolver);
            let expected = Error {
                kind: ErrorKind::Native(raw::FAILED),
                message: b"timeline evaluation rejected fixture data".to_vec(),
            };
            let error = expected.clone();
            let status = if uniform {
                let evaluator = Rc::new(evaluation::UniformEvaluator::new(Box::new(
                    move |_, _, _, _| Err(error.clone()),
                )));
                let name = Text("color").raw();
                let mut output = [0.; 4];
                let mut present = 0;
                let status = unsafe {
                    evaluation::evaluate_uniform(
                        Rc::as_ptr(&evaluator).cast_mut().cast(),
                        1,
                        name,
                        name,
                        0.,
                        output.as_mut_ptr(),
                        &mut present,
                    )
                };
                scene.uniform_evaluator = Some(evaluator);
                status
            } else {
                let evaluator = Rc::new(callbacks::EffectVisibilityEvaluator::new(Box::new(
                    move |_, _, _, _| Err(error.clone()),
                )));
                let mut value = 0;
                let mut present = 0;
                let status = unsafe {
                    callbacks::evaluate_effect_visibility(
                        Rc::as_ptr(&evaluator).cast_mut().cast(),
                        1,
                        0,
                        0.,
                        1,
                        &mut value,
                        &mut present,
                    )
                };
                scene.effect_visibility_evaluator = Some(evaluator);
                status
            };
            assert_eq!(status, raw::FAILED);
            assert_eq!(scene.result(status), Err(expected));
        }
    }

    #[test]
    fn creation_options_forward_disabled_render_features() {
        let resolver = Rc::new(ResolverState::new(Box::new(|_: &CStr| ptr::null_mut())));
        let scene = NativeScene::new(resolver);
        let options = Options {
            disable_particles: true,
            disable_mouse_trails: true,
            disable_parallax: true,
            limit_scene_buffers: true,
            ..Default::default()
        };
        let raw = options.raw(&scene.callback);
        assert_eq!(raw.disable_particles, 1);
        assert_eq!(raw.disable_mouse_trails, 1);
        assert_eq!(raw.disable_parallax, 1);
        assert_eq!(raw.limit_scene_buffers, 1);
        assert_eq!(raw.abi_version, 5);
    }

    #[test]
    fn creation_options_copy_debug_flags_and_signed_filters() {
        let resolver = Rc::new(ResolverState::new(Box::new(|_: &CStr| ptr::null_mut())));
        let scene = NativeScene::new(resolver);
        let options = Options {
            debug: RenderDebug {
                base_only: true,
                no_solid_final: true,
                pass_log: true,
                object_filter: Some(-7),
                skip_objects: vec![-9, 2],
                skip_effects: vec![4],
                ..Default::default()
            },
            ..Default::default()
        };
        let raw = options.raw(&scene.callback);
        assert_eq!(raw.debug.flags, 15);
        assert_eq!(raw.debug.object_id, -7);
        assert_eq!(
            unsafe {
                std::slice::from_raw_parts(
                    raw.debug.skip_objects,
                    raw.debug.skip_object_count as usize,
                )
            },
            [-9, 2]
        );
        assert_eq!(
            unsafe {
                std::slice::from_raw_parts(
                    raw.debug.skip_effects,
                    raw.debug.skip_effect_count as usize,
                )
            },
            [4]
        );
    }

    #[test]
    fn audio_gain_rejects_destroyed_borrowed_and_owned_sessions() {
        let resolver = Rc::new(ResolverState::new(Box::new(|_: &CStr| ptr::null_mut())));
        let mut borrowed = Scene::new(NativeScene::new(resolver.clone()));
        assert_eq!(
            borrowed.set_audio_gain(1, 0.5, false).unwrap_err().kind,
            ErrorKind::Native(raw::STOPPED)
        );
        let mut owned = OwnedScene(NativeScene::new(resolver));
        assert_eq!(
            unsafe { owned.set_audio_gain(1, 0.5, false) }
                .unwrap_err()
                .kind,
            ErrorKind::Native(raw::STOPPED)
        );
    }

    #[test]
    fn failed_new_scene_does_not_poison_the_existing_scene() {
        let calls = Cell::new(0);
        let resolver = Rc::new(ResolverState::new(Box::new(|_: &CStr| {
            calls.set(calls.get() + 1);
            panic!("new scene resolver failed");
        })));
        // Null handles let this test exercise the production callback/error
        // gates without inventing a live native session or GL context.
        let old_scene = NativeScene::new(resolver.clone());
        let new_scene = NativeScene::new(resolver.clone());
        unsafe {
            resolve(
                Rc::as_ptr(&new_scene.callback).cast_mut().cast(),
                c"glTest".as_ptr(),
            );
        }
        assert_eq!(
            new_scene.result(raw::OK).unwrap_err().kind,
            ErrorKind::CallbackPanicked
        );
        assert!(old_scene.result(raw::OK).is_ok());
        assert_eq!(
            old_scene.active().unwrap_err().kind,
            ErrorKind::Native(raw::STOPPED)
        );
        // A later scene that actually needs the failed resolver also fails,
        // without calling the panicked closure a second time.
        let later_scene = Callback::new(resolver);
        unsafe {
            resolve(
                (&later_scene as *const Callback<'_>).cast_mut().cast(),
                c"glTest".as_ptr(),
            );
        }
        assert!(callback_status(&later_scene.failed).is_err());
        assert!(old_scene.result(raw::OK).is_ok());
        assert_eq!(
            old_scene.active().unwrap_err().kind,
            ErrorKind::Native(raw::STOPPED)
        );
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn callback_catches_panic_and_does_not_call_the_resolver_again() {
        let calls = Cell::new(0);
        let resolver = Rc::new(ResolverState::new(Box::new(|_: &CStr| {
            calls.set(calls.get() + 1);
            panic!("resolver failed");
        })));
        let callback = Callback::new(resolver);
        for _ in 0..2 {
            let result = unsafe {
                resolve(
                    (&callback as *const Callback<'_>).cast_mut().cast(),
                    c"glTest".as_ptr(),
                )
            };
            assert!(result.is_null());
        }
        assert!(callback.failed.get());
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn resolver_capture_is_retained_and_function_name_is_preserved() {
        let owned = Rc::new(());
        let weak = Rc::downgrade(&owned);
        let resolver = Rc::new(ResolverState::new(Box::new(move |name: &CStr| {
            let _keep = &owned;
            assert_eq!(name, c"glTest");
            std::ptr::dangling_mut()
        })));
        let callback = Callback::new(resolver.clone());
        assert!(weak.upgrade().is_some());
        assert_eq!(
            unsafe {
                resolve(
                    (&callback as *const Callback<'_>).cast_mut().cast(),
                    c"glTest".as_ptr(),
                )
            },
            std::ptr::dangling_mut()
        );
        drop(resolver);
        assert!(weak.upgrade().is_some());
        drop(callback);
        assert!(weak.upgrade().is_none());
    }
}

use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_char, c_void},
    marker::PhantomData,
    ptr,
    rc::Rc,
};

type Resolver<'a> = dyn FnMut(&CStr) -> *mut c_void + 'a;
struct ResolverState<'host> {
    resolver: RefCell<Box<Resolver<'host>>>,
    panicked: Cell<bool>,
}
impl<'host> ResolverState<'host> {
    fn new(resolver: Box<Resolver<'host>>) -> Self {
        Self {
            resolver: RefCell::new(resolver),
            panicked: Cell::new(false),
        }
    }
}

// Each native session gets stable userdata and its own failure state. A panic
// disables further calls into the shared closure, not unrelated live scenes.
struct Callback<'host> {
    resolver: Rc<ResolverState<'host>>,
    failed: Cell<bool>,
}
impl<'host> Callback<'host> {
    fn new(resolver: Rc<ResolverState<'host>>) -> Self {
        Self {
            resolver,
            failed: Cell::new(false),
        }
    }
}

unsafe extern "C" fn resolve(userdata: *mut c_void, name: *const c_char) -> *mut c_void {
    // The native contract calls synchronously with our still-live shared userdata
    // and a NUL-terminated function name. No mutable reference aliases the box.
    let callback = unsafe { &*userdata.cast::<Callback<'_>>() };
    if callback.resolver.panicked.get() {
        callback.failed.set(true);
        return ptr::null_mut();
    }
    match callbacks::catch_callback(|| {
        let name = unsafe { CStr::from_ptr(name) };
        (callback.resolver.resolver.borrow_mut())(name)
    }) {
        Ok(address) => address,
        Err(()) => {
            callback.resolver.panicked.set(true);
            callback.failed.set(true);
            ptr::null_mut()
        }
    }
}

/// Borrow of a host-owned, current OpenGL context. This does not create a GL
/// context, make it current, or verify its identity.
///
/// `Scene` borrows this guard, so its callback remains alive through destruction.
/// Both types are deliberately neither Send nor Sync. If the resolver panics,
/// the guard rejects further creation and never calls that resolver again. Only
/// scenes whose callbacks encounter that failure reject further mutation; other
/// scenes remain usable. Stop/destroy always report their native teardown status.
///
/// ```compile_fail
/// use scene_ffi::CurrentContext;
/// fn send<T: Send>() {}
/// send::<CurrentContext<'static>>();
/// ```
/// ```compile_fail
/// use scene_ffi::CurrentContext;
/// fn sync<T: Sync>() {}
/// sync::<CurrentContext<'static>>();
/// ```
pub struct CurrentContext<'host> {
    resolver: Rc<ResolverState<'host>>,
}

impl<'host> CurrentContext<'host> {
    /// Establish the host's GL and callback guarantees for this borrow.
    ///
    /// # Safety
    /// An OpenGL 3.3+ context (plus GL_KHR_debug for native Debug builds) must
    /// remain alive and current on this thread until this guard and all scenes
    /// borrowed from it are dropped. All other live native scenes must use this
    /// same context and thread; calls must be serialized. Do not reinitialize
    /// GLEW on another context while any session is live. The host owns the GL
    /// context, surfaces, FBOs and presentation. Every staged program set attached
    /// through this guard must belong to this context's actual share group.
    ///
    /// `resolver` must return the correct GL function address for the supplied
    /// name (or NULL if unavailable), never reenter the Scene ABI, and keep any
    /// backing loader alive. Unwinding panics are caught; aborting panics still
    /// terminate the process. The host must obey docs/SCENE_ABI.md's GL state
    /// contract: use a dedicated context or restore the required defaults before
    /// each call. Calls clobber GL state and do not restore it.
    pub unsafe fn borrow_current(resolver: impl FnMut(&CStr) -> *mut c_void + 'host) -> Self {
        Self {
            resolver: Rc::new(ResolverState::new(Box::new(resolver))),
        }
    }

    /// Synchronously load and compile a scene for desktop diagnostics.
    /// Starts at playback gain 1; asynchronous preparation uses `Plan::attach`.
    #[cfg(feature = "desktop-diagnostics")]
    pub fn create<'context>(
        &'context self,
        options: &Options<'_>,
    ) -> Result<Scene<'context, 'host>, Error> {
        callback_status(&self.resolver.panicked)?;
        let mut scene = Scene::new(NativeScene::new(self.resolver.clone()));
        let options = options.raw(&scene.native.callback);
        // Strings stay borrowed until the synchronous native copy has finished.
        // Failed native construction unwinds its partial allocations and sets
        // the output to NULL. The temporary Scene also covers a successful
        // native create followed by a recorded resolver panic.
        let status = unsafe { raw::lwe_scene_create(&options, &mut scene.native.handle) };
        scene.native.result(status)?;
        Ok(scene)
    }
}

fn callback_status(panicked: &Cell<bool>) -> Result<(), Error> {
    if panicked.get() {
        Err(Error {
            kind: ErrorKind::CallbackPanicked,
            message: b"GL procedure resolver panicked".to_vec(),
        })
    } else {
        Ok(())
    }
}

/// Decoder selection for video textures in a Scene.
#[derive(Debug, Clone, Copy, Default)]
#[repr(u32)]
pub enum HardwareDecoder {
    #[default]
    Auto = 0,
    NvdecCopy = 1,
    No = 2,
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(u32)]
pub enum Scaling {
    #[default]
    Stretch = 0,
    Default = 1,
    Fit = 2,
    Fill = 3,
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(u32)]
pub enum Clamp {
    #[default]
    Repeat = 0,
    Edge = 1,
    Border = 2,
}

/// Creation snapshot. Defaults are silent audio, volume 128, and zero clocks.
#[derive(Debug, Clone)]
pub struct Options<'a> {
    pub generation: u64,
    pub project_directory: Text<'a>,
    pub assets_directory: Text<'a>,
    pub width: u32,
    pub height: u32,
    pub audio_enabled: bool,
    pub volume: u32,
    pub disable_particles: bool,
    pub disable_mouse_trails: bool,
    pub disable_parallax: bool,
    pub limit_scene_buffers: bool,
    pub hardware_decoder: HardwareDecoder,
    pub scaling: Scaling,
    pub clamp: Clamp,
    pub initial_time: f32,
    pub initial_daytime: f32,
    pub unix_time_ms: i64,
    pub debug: RenderDebug,
}
impl Options<'_> {
    fn raw(&self, callback: &Rc<Callback<'_>>) -> raw::Options {
        raw::Options {
            struct_size: size_of::<raw::Options>() as u32,
            abi_version: raw::ABI_VERSION,
            generation: self.generation,
            project_directory: self.project_directory.raw(),
            assets_directory: self.assets_directory.raw(),
            width: self.width,
            height: self.height,
            audio_enabled: self.audio_enabled.into(),
            volume: self.volume,
            disable_particles: self.disable_particles.into(),
            disable_mouse_trails: self.disable_mouse_trails.into(),
            disable_parallax: self.disable_parallax.into(),
            limit_scene_buffers: self.limit_scene_buffers.into(),
            hardware_decoder: self.hardware_decoder as u32,
            scaling: self.scaling as u32,
            clamp: self.clamp as u32,
            initial_time: self.initial_time,
            initial_daytime: self.initial_daytime,
            unix_time_ms: self.unix_time_ms,
            gl_userdata: Rc::as_ptr(callback).cast_mut().cast(),
            get_proc_address: Some(resolve),
            debug: self.debug.raw(),
        }
    }
}
impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            generation: 0,
            project_directory: Text::default(),
            assets_directory: Text::default(),
            width: 0,
            height: 0,
            audio_enabled: false,
            volume: 128,
            disable_particles: false,
            disable_mouse_trails: false,
            disable_parallax: false,
            limit_scene_buffers: false,
            hardware_decoder: HardwareDecoder::Auto,
            scaling: Scaling::Stretch,
            clamp: Clamp::Repeat,
            initial_time: 0.0,
            initial_daytime: 0.0,
            unix_time_ms: 0,
            debug: RenderDebug::default(),
        }
    }
}

/// Render diagnostics, copied by the native creation/plan calls.
#[derive(Debug, Clone, Default)]
pub struct RenderDebug {
    pub base_only: bool,
    pub no_solid_final: bool,
    pub pass_log: bool,
    pub dump_structure: bool,
    pub object_filter: Option<i32>,
    pub skip_objects: Vec<i32>,
    pub skip_effects: Vec<i32>,
}
impl RenderDebug {
    fn raw(&self) -> raw::DebugOptions {
        raw::DebugOptions {
            flags: u32::from(self.base_only)
                | (u32::from(self.no_solid_final) << 1)
                | (u32::from(self.pass_log) << 2)
                | (u32::from(self.object_filter.is_some()) << 3)
                | (u32::from(self.dump_structure) << 4),
            object_id: self.object_filter.unwrap_or_default(),
            skip_objects: self.skip_objects.as_ptr(),
            skip_object_count: self.skip_objects.len().try_into().unwrap_or(u32::MAX),
            skip_effects: self.skip_effects.as_ptr(),
            skip_effect_count: self.skip_effects.len().try_into().unwrap_or(u32::MAX),
        }
    }
}

/// Complete frame snapshot, copied during `Scene::update`.
/// Values follow scene.h (mouse buttons 0..3, playback state 0..2).
#[derive(Debug, Clone)]
pub struct Frame<'a> {
    pub generation: u64,
    pub time: f32,
    pub delta_time: f32,
    pub daytime: f32,
    pub unix_time_ms: i64,
    /// Output pixel coordinates. Set both coordinates negative when the pointer is absent for parallax.
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub mouse_buttons: u32,
    /// Ordered input collected before the final mouse coordinates and button mask.
    pub pointer_samples: &'a [PointerSample],
    pub media_available: bool,
    pub playback_state: u32,
    pub title: Text<'a>,
    pub artist: Text<'a>,
    pub album: Text<'a>,
    pub artwork_url: Text<'a>,
    pub track_id: Text<'a>,
    pub duration: f64,
    pub position: f64,
    pub bands: AudioBands,
}
impl Default for Frame<'_> {
    fn default() -> Self {
        Self {
            generation: 0,
            time: 0.0,
            delta_time: 0.0,
            daytime: 0.0,
            unix_time_ms: 0,
            mouse_x: 0.0,
            mouse_y: 0.0,
            mouse_buttons: 0,
            pointer_samples: &[],
            media_available: false,
            playback_state: 0,
            title: Text::default(),
            artist: Text::default(),
            album: Text::default(),
            artwork_url: Text::default(),
            track_id: Text::default(),
            duration: 0.0,
            position: 0.0,
            bands: AudioBands::default(),
        }
    }
}

/// Native session, borrowing the current-context guard until Drop.
/// Explicit `stop` releases scene resources; `destroy` also releases the handle.
/// Drop destroys any remaining handle while the guard and callback are alive.
/// Staged host program leases stay borrowed until Scene itself is dropped,
/// including after successful stop/destroy; these methods do not end the Rust borrow.
///
/// ```compile_fail
/// use scene_ffi::Scene;
/// fn send<T: Send>() {}
/// send::<Scene<'static, 'static>>();
/// ```
/// ```compile_fail
/// use scene_ffi::Scene;
/// fn sync<T: Sync>() {}
/// sync::<Scene<'static, 'static>>();
/// ```
/// ```compile_fail
/// use scene_ffi::{CurrentContext, Options, Plan, ProgramSet};
/// fn example(context: CurrentContext<'_>, plan: Plan, programs: ProgramSet<'_>) {
///     let _scene = plan.attach(&context, &Options::default(), programs).unwrap();
///     drop(context); // callback/context guard cannot be dropped before the session
/// }
/// ```
pub struct Scene<'context, 'host> {
    native: NativeScene<'host>,
    // Staged attachment binds the program owner to this same lifetime.
    _context: PhantomData<&'context CurrentContext<'host>>,
}

impl<'context, 'host> Scene<'context, 'host> {
    /// Install external CPU evaluation once, before the first render. The closure
    /// is retained until native teardown. Input/output packets are borrowed only
    /// for the call; panic is contained and disables subsequent scene operations.
    pub fn set_evaluator(
        &mut self,
        generation: u64,
        layout: &[u8],
        evaluate: impl FnMut(&[u8], &mut [u8]) -> Result<usize, Error> + 'host,
    ) -> Result<(), Error> {
        self.native.set_evaluator(generation, layout, evaluate)
    }

    fn new(native: NativeScene<'host>) -> Self {
        Self {
            native,
            _context: PhantomData,
        }
    }

    pub fn update(&mut self, frame: &Frame<'_>) -> Result<(), Error> {
        self.native.update(frame)
    }

    /// Draw into the host's borrowed FBO without presenting or deleting it.
    ///
    /// # Safety
    /// `framebuffer` must be a complete FBO of suitable format and at least the
    /// configured scene size, belonging to the guard's current context. Its
    /// attachments must stay valid for this call. Zero denotes the current
    /// default framebuffer, subject to the same size/lifetime requirements.
    pub unsafe fn render(&mut self, framebuffer: u32, flip_y: bool) -> Result<(), Error> {
        self.native.render(framebuffer, flip_y)
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), Error> {
        self.native.resize(width, height)
    }

    pub fn set_property(&mut self, name: Text<'_>, value: Text<'_>) -> Result<(), Error> {
        self.native.set_property(name, value)
    }

    /// Set playback gain (finite 0..1) and mute without changing capture FFT.
    /// The host controls fade timing; staged sessions start at zero gain.
    /// Returns a native failure if no playback device is available.
    pub fn set_audio_gain(&mut self, generation: u64, gain: f32, muted: bool) -> Result<(), Error> {
        self.native.set_audio_gain(generation, gain, muted)
    }

    /// Idempotently release native rendering, subscriptions and audio resources.
    /// A stopped scene rejects further updates/render/property changes.
    pub fn stop(&mut self) -> Result<(), Error> {
        self.native.stop()
    }

    /// Stop and destroy, clearing the handle on success. Repeated destruction
    /// succeeds. On failure the handle is retained for retry while the guard
    /// remains borrowed. Use this to observe native teardown errors before Drop.
    pub fn destroy(&mut self) -> Result<(), Error> {
        self.native.destroy()
    }
}
impl Drop for Scene<'_, '_> {
    fn drop(&mut self) {
        if !self.native.handle.is_null() {
            // The explicit destructor keeps the context and the staged
            // program lease borrowed through implicit drop, too.
            unsafe {
                raw::lwe_scene_destroy(&mut self.native.handle);
            }
        }
    }
}

/// Render-thread session owning the resolver passed to `Plan::attach_owned`.
/// Context and program ownership stay with the host. The host must call
/// `destroy` with its current-context proof before dropping the session. Drop
/// aborts if a native handle remains, without attempting GL cleanup.
///
/// ```compile_fail
/// use scene_ffi::OwnedScene;
/// fn send<T: Send>() {}
/// send::<OwnedScene>();
/// ```
/// ```compile_fail
/// use scene_ffi::OwnedScene;
/// fn sync<T: Sync>() {}
/// sync::<OwnedScene>();
/// ```
pub struct OwnedScene(NativeScene<'static>);

impl OwnedScene {
    /// Install synchronous event selection before the first render.
    /// # Safety
    /// Follow the render-thread/context contract of `Plan::attach_owned`.
    /// The selector must follow the C ABI callback contract.
    pub unsafe fn set_timeline_event_selector(
        &mut self,
        generation: u64,
        select_events: raw::TimelineEventSelector,
    ) -> Result<(), Error> {
        let status = unsafe {
            raw::lwe_scene_set_timeline_event_selector_v1(
                self.0.active()?,
                generation,
                select_events,
            )
        };
        self.0.result(status)
    }

    /// Install synchronous uniform evaluation before the first render.
    /// # Safety
    /// Follow the render-thread/context contract of `Plan::attach_owned`.
    pub unsafe fn set_uniform_evaluator(
        &mut self,
        generation: u64,
        evaluate: impl Fn(i32, &str, &str, f32) -> Result<Option<[f32; 4]>, Error> + 'static,
    ) -> Result<(), Error> {
        let callback = Rc::new(evaluation::UniformEvaluator::new(Box::new(evaluate)));
        let status = unsafe {
            raw::lwe_scene_set_uniform_evaluator_v1(
                self.0.active()?,
                generation,
                evaluation::evaluate_uniform,
                Rc::as_ptr(&callback).cast_mut().cast(),
            )
        };
        self.0.result(status)?;
        self.0.uniform_evaluator = Some(callback);
        Ok(())
    }

    /// Evaluate Image effect visibility on the render thread. An absent result
    /// preserves the visibility already supplied to the callback.
    ///
    /// # Safety
    /// Install before the first render and follow the render-thread/context
    /// contract of `Plan::attach_owned`. The callback must not reenter Scene.
    pub unsafe fn set_effect_visibility_evaluator(
        &mut self,
        generation: u64,
        evaluate: impl FnMut(i32, u32, f32, bool) -> Result<Option<bool>, Error> + 'static,
    ) -> Result<(), Error> {
        let callback: Rc<callbacks::EffectVisibilityEvaluator> = Rc::new(
            callbacks::EffectVisibilityEvaluator::new(Box::new(evaluate)),
        );
        let status = unsafe {
            raw::lwe_scene_set_effect_visibility_evaluator_v1(
                self.0.active()?,
                generation,
                callbacks::evaluate_effect_visibility,
                Rc::as_ptr(&callback).cast_mut().cast(),
            )
        };
        if status == raw::OK {
            self.0.effect_visibility_evaluator = Some(callback);
        }
        self.0.result(status)
    }

    /// Install an owned evaluator before the first render.
    /// # Safety
    /// Follow the original render-thread/context contract of `Plan::attach_owned`.
    pub unsafe fn set_evaluator(
        &mut self,
        generation: u64,
        layout: &[u8],
        evaluate: impl FnMut(&[u8], &mut [u8]) -> Result<usize, Error> + 'static,
    ) -> Result<(), Error> {
        self.0.set_evaluator(generation, layout, evaluate)
    }

    /// Install synchronous Particle evaluation before this session's first render.
    /// # Safety
    /// Follow the original render-thread/context contract of `Plan::attach_owned`.
    pub unsafe fn set_particle_evaluator(
        &mut self,
        generation: u64,
        evaluator: ParticleEvaluator,
    ) -> Result<(), Error> {
        self.0.set_particle_evaluator(generation, evaluator)
    }

    /// Install lifetime-relative spritesheet sampling for the native Particle renderer.
    ///
    /// # Safety
    /// Install before rendering and follow the render-thread/context contract
    /// of `Plan::attach_owned`. The evaluator must not reenter Scene.
    pub unsafe fn set_particle_animation_evaluator(
        &mut self,
        generation: u64,
        evaluate: fn(raw::ParticleAnimation, &mut [raw::ParticleAnimationRow]) -> bool,
    ) -> Result<(), Error> {
        let callback = Rc::new(evaluate);
        self.0.result(unsafe {
            raw::lwe_scene_set_particle_animation_evaluator_v1(
                self.0.active()?,
                generation,
                callbacks::evaluate_particle_animation,
                Rc::as_ptr(&callback).cast_mut().cast(),
            )
        })?;
        self.0.particle_animation_evaluator = Some(callback);
        Ok(())
    }

    /// Install CPU TEX frame selection before the first render.
    ///
    /// # Safety
    /// Follow the render-thread/context contract of `Plan::attach_owned`.
    pub unsafe fn set_texture_animation_evaluator(
        &mut self,
        generation: u64,
        evaluate: fn(f64, &[f32], &[f32]) -> Option<u32>,
    ) -> Result<(), Error> {
        let callback = Rc::new(evaluate);
        self.0.result(unsafe {
            raw::lwe_scene_set_texture_animation_evaluator_v1(
                self.0.active()?,
                generation,
                callbacks::evaluate_texture_animation,
                Rc::as_ptr(&callback).cast_mut().cast(),
            )
        })?;
        self.0.texture_animation_evaluator = Some(callback);
        Ok(())
    }

    /// Apply playback gain and mute. The host owns fade timing.
    /// Returns a native failure if no playback device is available.
    ///
    /// # Safety
    /// Follow the original render-thread/context contract of `Plan::attach_owned`.
    pub unsafe fn set_audio_gain(
        &mut self,
        generation: u64,
        gain: f32,
        muted: bool,
    ) -> Result<(), Error> {
        self.0.set_audio_gain(generation, gain, muted)
    }

    /// # Safety
    /// The original render context must be current on this thread. Follow the
    /// host GL state and program ownership contracts of `Plan::attach_owned`.
    pub unsafe fn update(&mut self, frame: &Frame<'_>) -> Result<(), Error> {
        self.0.update(frame)
    }

    /// # Safety
    /// The original render context must be current on this thread and satisfy
    /// the GL state contract of `Plan::attach_owned`. The target must satisfy
    /// the framebuffer requirements of `Scene::render`.
    pub unsafe fn render(&mut self, framebuffer: u32, flip_y: bool) -> Result<(), Error> {
        self.0.render(framebuffer, flip_y)
    }

    /// # Safety
    /// The original render context must be current on this thread. Follow the
    /// host GL state and program ownership contracts of `Plan::attach_owned`.
    pub unsafe fn resize(&mut self, width: u32, height: u32) -> Result<(), Error> {
        self.0.resize(width, height)
    }

    /// # Safety
    /// The original render context must be current on this thread. Follow the
    /// host GL state and program ownership contracts of `Plan::attach_owned`.
    pub unsafe fn set_property(&mut self, name: Text<'_>, value: Text<'_>) -> Result<(), Error> {
        self.0.set_property(name, value)
    }
    /// # Safety
    /// The original render context must be current on this thread.
    pub unsafe fn set_properties(&mut self, updates: &[(Text<'_>, Text<'_>)]) -> Result<(), Error> {
        self.0.set_properties(updates)
    }
    /// # Safety
    /// The original render context must be current on this thread.
    pub unsafe fn trim_render_targets(&mut self) -> Result<(), Error> {
        self.0
            .result(unsafe { raw::lwe_scene_trim_render_targets_v1(self.0.active()?) })
    }

    /// # Safety
    /// The original render context must be current on this thread.
    pub unsafe fn set_audio_paused(&mut self, generation: u64, paused: bool) -> Result<(), Error> {
        self.0.result(unsafe {
            raw::lwe_scene_set_audio_paused(self.0.active()?, generation, paused.into())
        })
    }

    /// # Safety
    /// The original render context must be current on this thread. Keep the
    /// context and program leases until `destroy` confirms teardown.
    pub unsafe fn stop(&mut self) -> Result<(), Error> {
        self.0.stop()
    }

    /// Stop and destroy. On failure the handle and resolver remain owned.
    ///
    /// # Safety
    /// The original render context must be current on this thread. Keep the
    /// context and program leases until this call succeeds.
    pub unsafe fn destroy(&mut self) -> Result<(), Error> {
        self.0.destroy()
    }
}

impl Drop for OwnedScene {
    fn drop(&mut self) {
        if !self.0.handle.is_null() {
            abort_live_scene("owned Scene dropped before native destruction");
        }
    }
}

fn abort_live_scene(message: &str) -> ! {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "fatal: {message}");
    std::process::abort()
}

struct NativeScene<'host> {
    handle: *mut raw::Scene,
    // Rc::as_ptr stays valid across moves and mutable method calls.
    // A Box-derived pointer would carry the Box uniqueness requirements.
    callback: Rc<Callback<'host>>,
    evaluator: Option<Rc<evaluation::EvaluationCallback<'host>>>,
    particle_evaluator: Option<Rc<evaluation::ParticleEvaluator>>,
    particle_animation_evaluator: Option<Rc<callbacks::ParticleAnimationEvaluator>>,
    texture_animation_evaluator: Option<Rc<callbacks::TextureAnimationEvaluator>>,
    uniform_evaluator: Option<Rc<evaluation::UniformEvaluator<'host>>>,
    effect_visibility_evaluator: Option<Rc<callbacks::EffectVisibilityEvaluator>>,
    mesh_storage: Option<Box<dyn Send + Sync>>,
    package_source: Option<std::sync::Arc<dyn PackageSource>>,
}

impl<'host> NativeScene<'host> {
    fn set_evaluator(
        &mut self,
        generation: u64,
        layout: &[u8],
        evaluate: impl FnMut(&[u8], &mut [u8]) -> Result<usize, Error> + 'host,
    ) -> Result<(), Error> {
        let callback = Rc::new(evaluation::EvaluationCallback::new(evaluate));
        let options = raw::EvaluatorOptions {
            struct_size: size_of::<raw::EvaluatorOptions>() as u32,
            abi_version: raw::EVALUATOR_VERSION,
            generation,
            asset_layout: layout.as_ptr(),
            asset_layout_size: layout.len(),
            evaluate: Some(evaluation::evaluate),
            userdata: Rc::as_ptr(&callback).cast_mut().cast(),
        };
        self.result(unsafe { raw::lwe_scene_set_evaluator_v1(self.active()?, &options) })?;
        self.evaluator = Some(callback);
        Ok(())
    }

    fn set_particle_evaluator(
        &mut self,
        generation: u64,
        evaluate: evaluation::ParticleEvaluator,
    ) -> Result<(), Error> {
        let callback = Rc::new(evaluate);
        let options = raw::ParticleEvaluatorOptions {
            struct_size: size_of::<raw::ParticleEvaluatorOptions>() as u32,
            abi_version: raw::PARTICLE_EVALUATOR_VERSION,
            generation,
            evaluate: Some(evaluation::evaluate_particle),
            step: Some(evaluation::advance_particles),
            curve: Some(evaluation::evaluate_curve),
            oscillate: Some(evaluation::evaluate_oscillation),
            events: Some(evaluation::child_events),
            follow: Some(evaluation::child_follow),
            initialize: Some(evaluation::evaluate_initializer),
            userdata: Rc::as_ptr(&callback).cast_mut().cast(),
        };
        self.result(unsafe { raw::lwe_scene_set_particle_evaluator_v1(self.active()?, &options) })?;
        self.particle_evaluator = Some(callback);
        Ok(())
    }

    fn set_audio_gain(&mut self, generation: u64, gain: f32, muted: bool) -> Result<(), Error> {
        let status = unsafe {
            raw::lwe_scene_set_audio_gain(self.active()?, generation, gain, muted.into())
        };
        self.result(status)
    }

    fn new(resolver: Rc<ResolverState<'host>>) -> Self {
        Self {
            handle: ptr::null_mut(),
            callback: Rc::new(Callback::new(resolver)),
            evaluator: None,
            particle_evaluator: None,
            particle_animation_evaluator: None,
            texture_animation_evaluator: None,
            uniform_evaluator: None,
            effect_visibility_evaluator: None,
            mesh_storage: None,
            package_source: None,
        }
    }

    fn live(&self) -> Result<*mut raw::Scene, Error> {
        if self.handle.is_null() {
            Err(Error {
                kind: ErrorKind::Native(raw::STOPPED),
                message: b"scene is destroyed".to_vec(),
            })
        } else {
            Ok(self.handle)
        }
    }
    fn active(&self) -> Result<*mut raw::Scene, Error> {
        callback_status(&self.callback.failed)?;
        if let Some(evaluator) = &self.evaluator {
            evaluator.check()?;
        }
        self.live()
    }

    fn result(&self, status: i32) -> Result<(), Error> {
        let native = Error::from_status(status);
        callback_status(&self.callback.failed)?;
        if let Some(error) = self
            .evaluator
            .as_ref()
            .and_then(|evaluator| evaluator.take_error())
        {
            return Err(error);
        }
        if let Some(error) = self
            .uniform_evaluator
            .as_ref()
            .and_then(|evaluator| evaluator.failure.take_error())
            .or_else(|| {
                self.effect_visibility_evaluator
                    .as_ref()
                    .and_then(|evaluator| evaluator.failure.take_error())
            })
        {
            return Err(error);
        }
        native
    }

    fn update(&mut self, frame: &Frame<'_>) -> Result<(), Error> {
        let samples = frame.pointer_samples;
        let frame = raw::Update {
            struct_size: size_of::<raw::Update>() as u32,
            generation: frame.generation,
            time: frame.time,
            delta_time: frame.delta_time,
            daytime: frame.daytime,
            unix_time_ms: frame.unix_time_ms,
            mouse_x: frame.mouse_x,
            mouse_y: frame.mouse_y,
            mouse_buttons: frame.mouse_buttons,
            media_available: frame.media_available.into(),
            playback_state: frame.playback_state,
            title: frame.title.raw(),
            artist: frame.artist.raw(),
            album: frame.album.raw(),
            artwork_url: frame.artwork_url.raw(),
            track_id: frame.track_id.raw(),
            duration: frame.duration,
            position: frame.position,
            bands: frame.bands,
        };
        let scene = self.active()?;
        self.result(unsafe {
            raw::lwe_scene_update_with_pointer(
                scene,
                &frame,
                samples.as_ptr(),
                samples.len().try_into().unwrap_or(u32::MAX),
            )
        })
    }

    fn render(&mut self, framebuffer: u32, flip_y: bool) -> Result<(), Error> {
        let target = raw::Target {
            struct_size: size_of::<raw::Target>() as u32,
            framebuffer,
            flip_y: flip_y.into(),
        };
        self.result(unsafe { raw::lwe_scene_render(self.active()?, &target) })
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), Error> {
        self.result(unsafe { raw::lwe_scene_resize(self.active()?, width, height) })
    }

    fn set_property(&mut self, name: Text<'_>, value: Text<'_>) -> Result<(), Error> {
        self.result(unsafe { raw::lwe_scene_set_property(self.active()?, name.raw(), value.raw()) })
    }
    fn set_properties(&mut self, updates: &[(Text<'_>, Text<'_>)]) -> Result<(), Error> {
        let updates: Vec<_> = updates
            .iter()
            .map(|(name, value)| raw::PlanProperty {
                name: name.raw(),
                value: value.raw(),
            })
            .collect();
        self.result(unsafe {
            raw::lwe_scene_set_properties(self.active()?, updates.as_ptr(), updates.len())
        })
    }

    fn stop(&mut self) -> Result<(), Error> {
        let status = unsafe { raw::lwe_scene_stop(self.live()?) };
        Error::from_status(status)?;
        self.mesh_storage = None;
        Ok(())
    }

    fn destroy(&mut self) -> Result<(), Error> {
        let status = unsafe { raw::lwe_scene_destroy(&mut self.handle) };
        Error::from_status(status)?;
        self.mesh_storage = None;
        self.package_source = None;
        Ok(())
    }

    fn destroy_after_failed_attach(&mut self) {
        if !self.handle.is_null() && (self.destroy().is_err() || !self.handle.is_null()) {
            abort_live_scene("failed Scene attach left a live native handle");
        }
    }
}
