//! Xwayland output. Each output owns its X connection, EGL share group and programs.
//! EGL/X11 handles stay private; foreign GL entry points are available through a
//! borrow-scoped resolver. All rendering stays on the creating thread.
//!
//! ```compile_fail
//! fn send<T: Send>() {}
//! send::<wallpaperengine_platform::X11Output>();
//! ```
//! ```compile_fail
//! fn send<T: Send>() {}
//! send::<wallpaperengine_platform::ReadyProgram>();
//! ```
mod egl_fence;
pub mod gpu_cache;
pub mod reflection;
pub mod xwayland_window;
use glow::HasContext;
use khronos_egl as egl;
use std::{
    ffi::c_void,
    marker::PhantomData,
    path::Path,
    ptr,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};
use x11rb::{
    connection::Connection,
    protocol::{Event, xproto::*},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Egl = egl::DynamicInstance<egl::EGL1_5>;
const CONTEXT: &[i32] = &[
    egl::CONTEXT_MAJOR_VERSION,
    3,
    egl::CONTEXT_MINOR_VERSION,
    3,
    egl::CONTEXT_OPENGL_PROFILE_MASK,
    egl::CONTEXT_OPENGL_CORE_PROFILE_BIT,
    egl::NONE,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    width: u16,
    height: u16,
}
impl Extent {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 || width > u16::MAX as u32 || height > u16::MAX as u32 {
            return Err("invalid X11 extent".into());
        }
        Ok(Self {
            width: width as u16,
            height: height as u16,
        })
    }
    pub fn width(self) -> u16 {
        self.width
    }
    pub fn height(self) -> u16 {
        self.height
    }
}

/// A completed program owned by its output. No native name or deletion capability.
#[derive(Debug)]
pub struct ReadyProgram {
    group: u64,
    index: usize,
    _thread: PhantomData<Rc<()>>,
}
static NEXT_GROUP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
// The EGL vendor can load its X11 and Wayland platform modules during first
// context creation. Serialize that initialization across the two owners.
static EGL_CONTEXT_INITIALIZATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
struct Worker {
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
    result: mpsc::Receiver<Result<glow::NativeProgram>>,
    consumed: bool,
}

/// Not Send/Sync. Drop joins preparation, deletes GL resources, then destroys EGL/X11.
/// Disconnect/close events invalidate operations rather than lending stale handles.
pub struct X11Output {
    program_gpu_budget: wallpaperengine_resources::Budget,
    cache: Option<gpu_cache::ProgramCache>,
    cache_lost: Arc<AtomicBool>,
    worker: Option<Worker>,
    programs: std::collections::BTreeMap<usize, glow::NativeProgram>,
    next_program: usize,
    gl: Option<glow::Context>,
    context: Option<egl::Context>,
    surface: Option<egl::Surface>,
    cleanup_surface: Option<egl::Surface>,
    display: Option<egl::Display>,
    eg: Rc<Egl>,
    xlib: x11_dl::xlib::Xlib,
    native: *mut x11_dl::xlib::Display,
    conn: RustConnection,
    window: Option<u32>,
    colormap: Option<u32>,
    delete_atom: u32,
    protocols_atom: u32,
    extent: Extent,
    unmanaged: bool,
    closed: bool,
    library: String,
    group: u64,
    _thread: PhantomData<Rc<()>>,
}
/// Exclusive borrow retaining the host context and loader through foreign rendering.
/// No EGL/X11 handles are exposed. Foreign GL calls remain unsafe: do not switch
/// current contexts, retain addresses beyond the borrow, or violate GL object/state
/// contracts. Restore renderer defaults before crossing between rendering engines.
///
/// ```compile_fail
/// use wallpaperengine_platform::BorrowedGl;
/// fn send<T: Send>() {}
/// send::<BorrowedGl<'static>>();
/// ```
/// ```compile_fail
/// use wallpaperengine_platform::X11Output;
/// fn invalid(mut host: X11Output) {
///     let borrowed = host.borrow_gl().unwrap();
///     drop(host);
///     borrowed.gl();
/// }
/// ```
pub struct BorrowedGl<'a> {
    output: &'a mut X11Output,
}
impl<'a> BorrowedGl<'a> {
    /// Function table borrowed from the host. Calling GL functions is unsafe.
    pub fn gl(&self) -> &glow::Context {
        self.output
            .gl
            .as_ref()
            .expect("borrow requires initialized GL")
    }
    /// A resolver retaining the pinned loader and the exclusive output lifetime.
    pub fn resolver(&self) -> GlResolver<'a> {
        GlResolver {
            eg: self.output.eg.clone(),
            _host: PhantomData,
        }
    }
    pub fn prepare(&mut self, vertex: String, fragment: String) -> Result<()> {
        self.output.prepare(vertex, fragment)
    }
    pub fn poll_program(&mut self) -> Result<Option<ReadyProgram>> {
        self.output.poll_program()
    }
    pub fn present(&self) -> Result<()> {
        self.output.present()
    }
    pub fn drawable_extent(&self) -> Result<Extent> {
        self.output.drawable_extent()
    }
    pub fn resize(&self, extent: Extent) -> Result<()> {
        self.output.resize(extent)
    }
}
/// Borrow-scoped GL resolver; no native context handles are exposed.
/// Calling returned pointers is unsafe and requires a current compatible context.
///
/// ```compile_fail
/// use wallpaperengine_platform::X11Output;
/// fn invalid(mut host: X11Output) {
///     let borrowed = host.borrow_gl().unwrap();
///     let resolver = borrowed.resolver();
///     drop(borrowed);
///     drop(host);
///     resolver.resolve(c"glClear");
/// }
/// ```
/// ```compile_fail
/// fn send<T: Send>() {}
/// send::<wallpaperengine_platform::GlResolver<'static>>();
/// ```
pub struct GlResolver<'a> {
    eg: Rc<Egl>,
    _host: PhantomData<&'a mut X11Output>,
}
impl GlResolver<'_> {
    pub fn resolve(&self, name: &std::ffi::CStr) -> *mut c_void {
        name.to_str()
            .ok()
            .and_then(|name| self.eg.get_proc_address(name))
            .map_or(ptr::null_mut(), |address| address as *mut c_void)
    }
}
impl X11Output {
    /// Make the context current and retain exclusive ownership until the borrow ends.
    /// Other context owners on this thread must not be made current during foreign use.
    pub fn borrow_gl(&mut self) -> Result<BorrowedGl<'_>> {
        self.current()?;
        Ok(BorrowedGl { output: self })
    }
    /// Built with LWE_EGL_LIBRARY pointing to the trusted Nix libEGL loader.
    /// The library is fixed at compile time, like a link dependency; no runtime override.
    /// Call before any other component opens Xlib displays: XInitThreads must be first.
    /// X-server loss can terminate the process via the driver/Xlib I/O handler;
    /// window closure is handled here, server restart recovery is not yet supported.
    pub fn open(extent: Extent) -> Result<Self> {
        Self::open_inner(extent, false, None, false)
    }
    /// Small unmanaged window reserved for short desktop smoke checks.
    pub fn open_smoke_window(extent: Extent) -> Result<Self> {
        Self::open_inner(extent, true, None, false)
    }
    fn open_inner(
        extent: Extent,
        unmanaged: bool,
        position: Option<(i16, i16)>,
        wallpaper_window: bool,
    ) -> Result<Self> {
        let library =
            Path::new(option_env!("LWE_EGL_LIBRARY").ok_or(
                "build platform with LWE_EGL_LIBRARY set to the trusted Nix libEGL loader",
            )?);
        if !library.is_absolute() {
            return Err("EGL loader path must be absolute".into());
        }
        if !library.starts_with("/nix/store") {
            return Err("EGL loader must be in the Nix store".into());
        }
        let library = library.canonicalize()?;
        if !library.starts_with("/nix/store")
            || !library
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "libEGL.so" || n.starts_with("libEGL.so."))
        {
            return Err("expected Nix store libEGL loader".into());
        }
        let library = library.to_str().ok_or("non-UTF8 EGL path")?.to_owned();
        let xlib = x11_dl::xlib::Xlib::open()?;
        // Must precede this crate's first Xlib display, including worker EGL access.
        static X_THREADS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*X_THREADS.get_or_init(|| unsafe { (xlib.XInitThreads)() != 0 }) {
            return Err("XInitThreads failed".into());
        }
        let eg = Rc::new(unsafe { Egl::load_required_from_filename(&library)? });
        let (conn, screen_num) = x11rb::connect(None)?;
        let native = unsafe { (xlib.XOpenDisplay)(ptr::null()) };
        if native.is_null() {
            return Err("XOpenDisplay failed".into());
        }
        let mut output = Self {
            program_gpu_budget: wallpaperengine_resources::Budget::gpu(usize::MAX)
                .expect("positive GPU limit"),
            cache: None,
            cache_lost: Arc::new(AtomicBool::new(false)),
            worker: None,
            programs: std::collections::BTreeMap::new(),
            next_program: 0,
            gl: None,
            context: None,
            surface: None,
            cleanup_surface: None,
            display: None,
            eg,
            xlib,
            native,
            conn,
            window: None,
            colormap: None,
            delete_atom: 0,
            protocols_atom: 0,
            extent,
            unmanaged,
            closed: false,
            library,
            group: NEXT_GROUP.fetch_add(1, Ordering::Relaxed),
            _thread: PhantomData,
        };
        // Every acquired resource is immediately assigned to the Drop guard.
        let initializing = EGL_CONTEXT_INITIALIZATION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        unsafe {
            let display =
                output
                    .eg
                    .get_platform_display(0x31D5, native.cast(), &[egl::ATTRIB_NONE])?;
            output.eg.initialize(display)?;
            output.display = Some(display);
            output.eg.bind_api(egl::OPENGL_API)?;
            let config = output
                .eg
                .choose_first_config(
                    display,
                    &[
                        egl::SURFACE_TYPE,
                        egl::WINDOW_BIT | egl::PBUFFER_BIT,
                        egl::RENDERABLE_TYPE,
                        egl::OPENGL_BIT,
                        egl::RED_SIZE,
                        8,
                        egl::GREEN_SIZE,
                        8,
                        egl::BLUE_SIZE,
                        8,
                        egl::ALPHA_SIZE,
                        8,
                        egl::NONE,
                    ],
                )?
                .ok_or("no EGL config")?;
            let visual = output
                .eg
                .get_config_attrib(display, config, egl::NATIVE_VISUAL_ID)?
                as u32;
            let screen = &output.conn.setup().roots[screen_num];
            let depth = screen
                .allowed_depths
                .iter()
                .find(|d| d.visuals.iter().any(|v| v.visual_id == visual))
                .ok_or("EGL visual absent from X screen")?
                .depth;
            let map = output.conn.generate_id()?;
            output
                .conn
                .create_colormap(ColormapAlloc::NONE, map, screen.root, visual)?
                .check()?;
            output.colormap = Some(map);
            let window = output.conn.generate_id()?;
            let (x, y) = position.unwrap_or((24, 24));
            output
                .conn
                .create_window(
                    depth,
                    window,
                    screen.root,
                    x,
                    y,
                    extent.width,
                    extent.height,
                    0,
                    WindowClass::INPUT_OUTPUT,
                    visual,
                    &CreateWindowAux::new()
                        .colormap(map)
                        .border_pixel(0)
                        .override_redirect(u32::from(unmanaged))
                        .event_mask(EventMask::STRUCTURE_NOTIFY),
                )?
                .check()?;
            output.window = Some(window);
            if unmanaged {
                output.set_smoke_size_hints(extent)?;
            }
            if wallpaper_window {
                output.set_wallpaper_window_properties(window, position)?;
            }
            let protocols = output
                .conn
                .intern_atom(false, b"WM_PROTOCOLS")?
                .reply()?
                .atom;
            output.protocols_atom = protocols;
            output.delete_atom = output
                .conn
                .intern_atom(false, b"WM_DELETE_WINDOW")?
                .reply()?
                .atom;
            output
                .conn
                .change_property32(
                    PropMode::REPLACE,
                    window,
                    protocols,
                    AtomEnum::ATOM,
                    &[output.delete_atom],
                )?
                .check()?;
            output
                .conn
                .change_property8(
                    PropMode::REPLACE,
                    window,
                    AtomEnum::WM_NAME,
                    AtomEnum::STRING,
                    if wallpaper_window {
                        b"linux-wallpaperengine"
                    } else {
                        b"wallpaper platform smoke"
                    },
                )?
                .check()?;
            output.surface = Some(output.eg.create_window_surface(
                display,
                config,
                window as usize as *mut c_void,
                None,
            )?);
            output.cleanup_surface = Some(output.eg.create_pbuffer_surface(
                display,
                config,
                &[egl::WIDTH, 1, egl::HEIGHT, 1, egl::NONE],
            )?);
            output.context = Some(output.eg.create_context(display, config, None, CONTEXT)?);
            output.current()?;
            output.gl = Some(load_gl(&output.eg));
        }
        drop(initializing);
        output.conn.map_window(output.window.unwrap())?.check()?;
        output.conn.flush()?;
        Ok(output)
    }
    fn set_wallpaper_window_properties(
        &self,
        window: u32,
        position: Option<(i16, i16)>,
    ) -> Result<()> {
        let pid = self.conn.intern_atom(false, b"_NET_WM_PID")?.reply()?.atom;
        self.conn
            .change_property32(
                PropMode::REPLACE,
                window,
                pid,
                AtomEnum::CARDINAL,
                &[std::process::id()],
            )?
            .check()?;
        self.conn
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                b"linux-wallpaperengine\0LinuxWallpaperEngine\0",
            )?
            .check()?;
        if let Some((x, y)) = position {
            let mut hints = x11rb::properties::WmSizeHints::new();
            hints.position = Some((
                x11rb::properties::WmSizeHintsSpecification::UserSpecified,
                i32::from(x),
                i32::from(y),
            ));
            hints.set_normal_hints(&self.conn, window)?.check()?;
        }
        Ok(())
    }
    fn check_cache_egl<T>(&self, result: std::result::Result<T, egl::Error>) -> Result<T> {
        if result.as_ref().err() == Some(&egl::Error::ContextLost) {
            self.cache_lost.store(true, Ordering::SeqCst);
        }
        result.map_err(Into::into)
    }
    fn current(&self) -> Result<()> {
        if self.cache_lost.load(Ordering::SeqCst) {
            return Err(egl::Error::ContextLost.into());
        }
        if self.closed {
            return Err("output closed".into());
        }
        self.check_cache_egl(self.eg.make_current(
            self.display.ok_or("no display")?,
            self.surface,
            self.surface,
            self.context,
        ))?;
        Ok(())
    }
    pub fn extent(&self) -> Extent {
        self.extent
    }
    /// Actual native drawable dimensions; does not assume a WM accepted resize.
    pub fn drawable_extent(&self) -> Result<Extent> {
        self.current()?;
        let d = self.display.unwrap();
        let surface = self.surface.unwrap();
        Extent::new(
            self.eg.query_surface(d, surface, egl::WIDTH)? as u32,
            self.eg.query_surface(d, surface, egl::HEIGHT)? as u32,
        )
    }
    /// Mark the output closed; subsequent rendering and preparation are rejected.
    /// Drop performs resource reclamation after joining any in-flight preparation.
    pub fn close(&mut self) {
        self.closed = true;
    }
    pub fn graphics_info(&self) -> Result<String> {
        self.current()?;
        let gl = self.gl.as_ref().ok_or("no GL")?;
        Ok(unsafe {
            format!(
                "vendor={} renderer={} version={} loader={}",
                gl.get_parameter_string(glow::VENDOR),
                gl.get_parameter_string(glow::RENDERER),
                gl.get_parameter_string(glow::VERSION),
                self.library
            )
        })
    }
    pub fn poll_events(&mut self) -> Result<bool> {
        self.poll_events_with(|_| {})
    }
    fn poll_events_with(&mut self, mut on_event: impl FnMut(&Event)) -> Result<bool> {
        loop {
            let event = match self.conn.poll_for_event() {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(e) => {
                    self.closed = true;
                    return Err(e.into());
                }
            };
            on_event(&event);
            match event {
                Event::DestroyNotify(e) if Some(e.window) == self.window => {
                    self.window = None;
                    self.closed = true;
                }
                Event::ClientMessage(e)
                    if Some(e.window) == self.window
                        && e.type_ == self.protocols_atom
                        && e.format == 32
                        && e.data.as_data32()[0] == self.delete_atom =>
                {
                    self.closed = true
                }
                Event::ConfigureNotify(e) if Some(e.window) == self.window => {
                    self.extent = Extent::new(e.width.into(), e.height.into())?
                }
                _ => {}
            }
        }
        Ok(!self.closed)
    }
    fn set_smoke_size_hints(&self, extent: Extent) -> Result<()> {
        let mut hints = x11rb::properties::WmSizeHints::new();
        let dimensions = (i32::from(extent.width), i32::from(extent.height));
        hints.min_size = Some(dimensions);
        hints.max_size = Some(dimensions);
        hints
            .set_normal_hints(&self.conn, self.window.ok_or("no window")?)?
            .check()?;
        Ok(())
    }
    pub fn resize(&self, extent: Extent) -> Result<()> {
        self.current()?;
        if self.unmanaged {
            self.set_smoke_size_hints(extent)?;
        }
        self.conn
            .configure_window(
                self.window.ok_or("no window")?,
                &ConfigureWindowAux::new()
                    .width(u32::from(extent.width))
                    .height(u32::from(extent.height)),
            )?
            .check()?;
        self.conn.flush()?;
        Ok(())
    }
    pub fn clear(&self, rgba: [f32; 4]) -> Result<()> {
        self.current()?;
        unsafe {
            let gl = self.gl.as_ref().ok_or("no GL")?;
            gl.clear_color(rgba[0], rgba[1], rgba[2], rgba[3]);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
        Ok(())
    }
    pub fn read_center(&self) -> Result<[u8; 4]> {
        self.current()?;
        let extent = self.drawable_extent()?;
        let mut pixel = [0; 4];
        unsafe {
            self.gl.as_ref().ok_or("no GL")?.read_pixels(
                i32::from(extent.width) / 2,
                i32::from(extent.height) / 2,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixel)),
            );
        }
        self.check_gl()?;
        Ok(pixel)
    }
    pub fn present(&self) -> Result<()> {
        self.current()?;
        self.check_cache_egl(
            self.eg
                .swap_buffers(self.display.unwrap(), self.surface.unwrap()),
        )?;
        Ok(())
    }
    fn check_gl(&self) -> Result<()> {
        let error = unsafe { self.gl.as_ref().ok_or("no GL")?.get_error() };
        if error == glow::CONTEXT_LOST {
            self.cache_lost.store(true, Ordering::SeqCst);
            return Err(egl::Error::ContextLost.into());
        }
        if error != glow::NO_ERROR {
            return Err(format!("GL error {error:#x}").into());
        }
        Ok(())
    }
    /// Starts one preparation job. Polling never waits for compile/link or GPU sync.
    pub fn prepare(&mut self, vertex: String, fragment: String) -> Result<()> {
        if self.cache.as_ref().is_some_and(|c| c.busy()) {
            return Err("GPU cache preparation pending".into());
        }
        if self.next_program == usize::MAX {
            return Err("program identity exhausted".into());
        }
        validate_shader_length(vertex.len())?;
        validate_shader_length(fragment.len())?;
        self.current()?;
        if self
            .worker
            .as_ref()
            .is_some_and(|w| w.consumed && w.join.as_ref().is_some_and(|j| j.is_finished()))
        {
            if let Some(mut worker) = self.worker.take() {
                if let Some(join) = worker.join.take() {
                    let _ = join.join();
                }
            }
        }
        if self.worker.is_some() {
            return Err("preparation already pending".into());
        }
        let display = self.display.unwrap();
        let config_id = self
            .eg
            .query_context(display, self.context.unwrap(), egl::CONFIG_ID)?;
        let config = self
            .eg
            .choose_first_config(display, &[egl::CONFIG_ID, config_id, egl::NONE])?
            .ok_or("shared config absent")?;
        // Private transfer of borrowed EGL identities. Self owns them until join in Drop;
        // worker creates/owns its own current context and never touches render context.
        let handles = (
            display.as_ptr() as usize,
            config.as_ptr() as usize,
            self.context.unwrap().as_ptr() as usize,
        );
        let library = self.library.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let lost = self.cache_lost.clone();
        let (tx, result) = mpsc::channel();
        let join = thread::Builder::new()
            .name("shader-prepare".into())
            .spawn(move || {
                let result = unsafe {
                    prepare_program(
                        &library,
                        handles,
                        &vertex,
                        &fragment,
                        &worker_stop,
                        Some(Box::new({
                            let lost = lost.clone();
                            move |e| {
                                if e == egl::Error::ContextLost {
                                    lost.store(true, Ordering::SeqCst);
                                }
                            }
                        })),
                    )
                };
                if result
                    .as_ref()
                    .err()
                    .and_then(|e| e.downcast_ref::<egl::Error>())
                    == Some(&egl::Error::ContextLost)
                {
                    lost.store(true, Ordering::SeqCst);
                }
                // Receiver remains alive until after join, including output teardown.
                let _ = tx.send(result);
            })?;
        self.worker = Some(Worker {
            stop,
            join: Some(join),
            result,
            consumed: false,
        });
        Ok(())
    }
    pub fn poll_program(&mut self) -> Result<Option<ReadyProgram>> {
        if self.closed {
            return Err("output closed".into());
        }
        let Some(worker) = self.worker.as_mut() else {
            return Ok(None);
        };
        if worker.consumed {
            return Ok(None);
        }
        let result = match worker.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err("preparation worker disconnected".into()),
        };
        // Do not join on the rendering path, even after result publication.
        // Worker is reaped on subsequent prepare only once is_finished, or at shutdown.
        worker.consumed = true;
        let program = result?;
        let index = self.next_program;
        self.next_program += 1;
        self.programs.insert(index, program);
        Ok(Some(ReadyProgram {
            group: self.group,
            index,
            _thread: PhantomData,
        }))
    }
    /// Release a completed program while retaining its non-reusable token identity.
    pub fn release_program(&mut self, program: &ReadyProgram) -> Result<()> {
        self.current()?;
        if program.group != self.group {
            return Err("program belongs to another share group".into());
        }
        let native = self
            .programs
            .remove(&program.index)
            .ok_or("program expired")?;
        unsafe {
            self.gl.as_ref().ok_or("no GL")?.delete_program(native);
        }
        self.check_gl()
    }
    /// Limited full-screen triangle entry for the vertical slice; VAO stays render-owned.
    pub fn draw_triangle(&self, program: &ReadyProgram) -> Result<()> {
        self.current()?;
        if program.group != self.group {
            return Err("program belongs to another share group".into());
        }
        let native = self
            .programs
            .get(&program.index)
            .copied()
            .ok_or("program expired")?;
        let extent = self.drawable_extent()?;
        unsafe {
            let gl = self.gl.as_ref().ok_or("no GL")?;
            let vao = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(vao));
            gl.use_program(Some(native));
            gl.viewport(0, 0, extent.width.into(), extent.height.into());
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.use_program(None);
            gl.bind_vertex_array(None);
            gl.delete_vertex_array(vao);
        }
        self.check_gl()
    }
}
impl X11Output {
    pub fn request_program(
        &mut self,
        artifact: Arc<gpu_cache::ProgramArtifact>,
    ) -> Result<gpu_cache::ProgramRequest> {
        self.current()?;
        let cache = self.cache.get_or_insert_with(|| {
            gpu_cache::ProgramCache::new(
                self.group,
                self.cache_lost.clone(),
                self.program_gpu_budget.clone(),
            )
        });
        unsafe { cache.request_current(artifact, Some(self.gl.as_ref().unwrap())) }
    }
    /// Set local cache limits. Shared GPU accounting uses set_program_gpu_budget.
    /// Lower limits retain live resources and refuse new allocations.
    /// Install a shared GPU ledger before requesting any programs.
    pub fn set_program_gpu_budget(
        &mut self,
        budget: wallpaperengine_resources::Budget,
    ) -> Result<()> {
        if let Some(cache) = self.cache.as_mut() {
            cache.set_gpu_budget(budget.clone())?;
        }
        self.program_gpu_budget = budget;
        Ok(())
    }
    pub fn configure_program_cache(&mut self, limits: gpu_cache::CacheLimits) -> Result<()> {
        self.current()?;
        let cache = self.cache.get_or_insert_with(|| {
            gpu_cache::ProgramCache::new(
                self.group,
                self.cache_lost.clone(),
                self.program_gpu_budget.clone(),
            )
        });
        cache.configure(limits)?;
        unsafe {
            cache.collect(self.gl.as_ref().unwrap());
        }
        Ok(())
    }
    pub fn program_cache_stats(&self) -> gpu_cache::CacheStats {
        self.cache
            .as_ref()
            .map_or_else(Default::default, |c| c.stats())
    }
    /// Progress without waiting for a running compile, link or worker mutex.
    pub fn poll_program_cache(&mut self) -> Result<()> {
        let result = self.poll_program_cache_current();
        if result
            .as_ref()
            .err()
            .and_then(|error| error.downcast_ref::<egl::Error>())
            == Some(&egl::Error::ContextLost)
        {
            self.cache_lost.store(true, Ordering::SeqCst);
        }
        if self.cache_lost.load(Ordering::SeqCst) {
            if let Some(cache) = self.cache.as_mut() {
                cache.reap_lost();
            }
            return Err(egl::Error::ContextLost.into());
        }
        result
    }
    fn poll_program_cache_current(&mut self) -> Result<()> {
        self.current()?;
        if let Some(w) = self.worker.as_ref() {
            if !w.consumed || !w.join.as_ref().is_none_or(|j| j.is_finished()) {
                return Ok(());
            }
        }
        let Some(cache) = self.cache.as_mut() else {
            return Ok(());
        };
        let display = self.display.unwrap();
        let config_id = self
            .eg
            .query_context(display, self.context.unwrap(), egl::CONFIG_ID)?;
        let config = self
            .eg
            .choose_first_config(display, &[egl::CONFIG_ID, config_id, egl::NONE])?
            .ok_or("shared config absent")?;
        let lost = self.cache_lost.clone();
        let notify_lost = lost.clone();
        let spec = gpu_cache::WorkerSpec {
            library: self.library.clone(),
            handles: (
                display.as_ptr() as usize,
                config.as_ptr() as usize,
                self.context.unwrap().as_ptr() as usize,
            ),
            lost,
            notify: Some(Arc::new(move |e| {
                if e == egl::Error::ContextLost {
                    notify_lost.store(true, Ordering::SeqCst);
                }
            })),
        };
        unsafe { cache.poll(self.gl.as_ref().unwrap(), spec) }
    }
    pub fn with_program_lease<T>(
        &self,
        lease: &gpu_cache::ProgramLease,
        draw: impl FnOnce(&glow::Context, gpu_cache::CompletedProgramRef<'_>) -> Result<T>,
    ) -> Result<T> {
        self.current()?;
        self.cache
            .as_ref()
            .ok_or("no program cache")?
            .validate(lease)?;
        draw(self.gl.as_ref().unwrap(), lease.completed()?)
    }
}
impl Drop for X11Output {
    fn drop(&mut self) {
        if let Some(cache) = self.cache.as_mut() {
            cache.stop_worker();
        }
        if let Some(mut worker) = self.worker.take() {
            worker.stop.store(true, Ordering::Release);
            if let Some(join) = worker.join.take() {
                let _ = join.join();
            }
            if let Ok(Ok(program)) = worker.result.try_recv() {
                self.programs.insert(self.next_program, program);
            }
        }
        if let Some(display) = self.display {
            if self
                .eg
                .make_current(
                    display,
                    self.cleanup_surface,
                    self.cleanup_surface,
                    self.context,
                )
                .is_ok()
            {
                if let Some(gl) = &self.gl {
                    if let Some(cache) = self.cache.as_mut() {
                        unsafe {
                            cache.release(if self.cache_lost.load(Ordering::SeqCst) {
                                None
                            } else {
                                Some(gl)
                            });
                        }
                    }
                    unsafe {
                        for (_, program) in std::mem::take(&mut self.programs) {
                            if !self.cache_lost.load(Ordering::SeqCst) {
                                gl.delete_program(program);
                            }
                        }
                    }
                }
            }
            if let Some(cache) = self.cache.as_mut() {
                unsafe {
                    cache.release(None);
                }
            }
            let _ = self.eg.make_current(display, None, None, None);
            if let Some(surface) = self.surface.take() {
                let _ = self.eg.destroy_surface(display, surface);
            }
            if let Some(surface) = self.cleanup_surface.take() {
                let _ = self.eg.destroy_surface(display, surface);
            }
            if let Some(context) = self.context.take() {
                let _ = self.eg.destroy_context(display, context);
            }
            let _ = self.eg.terminate(display);
        }
        if let Some(window) = self.window.take() {
            if let Ok(cookie) = self.conn.destroy_window(window) {
                let _ = cookie.check();
            }
        }
        if let Some(map) = self.colormap.take() {
            if let Ok(cookie) = self.conn.free_colormap(map) {
                let _ = cookie.check();
            }
        }
        let _ = self.conn.flush();
        unsafe {
            (self.xlib.XCloseDisplay)(self.native);
        }
    }
}
fn validate_shader_length(length: usize) -> Result<i32> {
    i32::try_from(length).map_err(|_| "GLSL source exceeds GL signed length".into())
}

unsafe fn load_gl(eg: &Egl) -> glow::Context {
    unsafe {
        glow::Context::from_loader_function(|name| {
            eg.get_proc_address(name)
                .map_or(ptr::null(), |p| p as *const c_void)
        })
    }
}

struct Preparation<'a> {
    counters: Option<&'a gpu_cache::CompileCounters>,
    eg: Egl,
    on_egl_error: Option<Box<dyn Fn(egl::Error)>>,
    context_lost: std::cell::Cell<bool>,
    display: egl::Display,
    context: Option<egl::Context>,
    surface: Option<egl::Surface>,
    gl: Option<glow::Context>,
    shaders: Vec<glow::NativeShader>,
    program: Option<glow::NativeProgram>,
    fence: Option<glow::NativeFence>,
}
impl Preparation<'_> {
    fn check_gl(&self) -> Result<()> {
        if self.context_lost.get() {
            return Err(egl::Error::ContextLost.into());
        }
        if let Some(gl) = &self.gl {
            check_preparation_gl_errors(
                || unsafe { gl.get_error() },
                &self.context_lost,
                self.on_egl_error.as_deref(),
            )?;
        }
        Ok(())
    }
}
impl Drop for Preparation<'_> {
    fn drop(&mut self) {
        // Also inspect errors on early-return paths before any GL destruction.
        let _ = self.check_gl();
        unsafe {
            if let Some(gl) = self.gl.as_ref().filter(|_| !self.context_lost.get()) {
                if let Some(fence) = self.fence.take() {
                    gl.delete_sync(fence);
                }
                for shader in self.shaders.drain(..) {
                    gl.delete_shader(shader);
                }
                if let Some(program) = self.program.take() {
                    gl.delete_program(program);
                    if let Some(counters) = self.counters {
                        counters.unpublished_deleted.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
        if let Err(error) = self.eg.make_current(self.display, None, None, None) {
            if let Some(notify) = &self.on_egl_error {
                notify(error);
            }
        }
        if let Some(surface) = self.surface.take() {
            let _ = self.eg.destroy_surface(self.display, surface);
        }
        if let Some(context) = self.context.take() {
            let _ = self.eg.destroy_context(self.display, context);
        }
    }
}
// Drain all reported flags so an ordinary error cannot hide a subsequent loss.
// Disable GL destruction and notify the owner before returning/unwinding.
fn check_preparation_gl_errors(
    mut next_error: impl FnMut() -> u32,
    lost: &std::cell::Cell<bool>,
    notify: Option<&dyn Fn(egl::Error)>,
) -> Result<()> {
    let mut first_error = None;
    loop {
        match next_error() {
            glow::NO_ERROR => break,
            glow::CONTEXT_LOST => {
                lost.set(true);
                if let Some(notify) = notify {
                    notify(egl::Error::ContextLost);
                }
                return Err(egl::Error::ContextLost.into());
            }
            error => {
                first_error.get_or_insert(error);
            }
        }
    }
    if let Some(error) = first_error {
        let name = match error {
            glow::INVALID_ENUM => "GL_INVALID_ENUM",
            glow::INVALID_VALUE => "GL_INVALID_VALUE",
            glow::INVALID_OPERATION => "GL_INVALID_OPERATION",
            glow::INVALID_FRAMEBUFFER_OPERATION => "GL_INVALID_FRAMEBUFFER_OPERATION",
            glow::OUT_OF_MEMORY => "GL_OUT_OF_MEMORY",
            _ => "unknown GL error",
        };
        return Err(format!("shader preparation failed: {name} ({error:#06x})").into());
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum PreparationStages<'a> {
    Raster {
        vertex: &'a str,
        fragment: &'a str,
        attributes: &'a [String],
    },
    Compute(&'a str),
}
impl<'a> PreparationStages<'a> {
    fn shaders(self) -> impl Iterator<Item = (u32, &'a str)> {
        match self {
            Self::Raster {
                vertex, fragment, ..
            } => [
                Some((glow::VERTEX_SHADER, vertex)),
                Some((glow::FRAGMENT_SHADER, fragment)),
            ],
            Self::Compute(source) => [Some((glow::COMPUTE_SHADER, source)), None],
        }
        .into_iter()
        .flatten()
    }

    fn attribute_bindings(self) -> impl Iterator<Item = (u32, &'a str)> {
        let attributes = match self {
            Self::Raster { attributes, .. } => attributes,
            Self::Compute(_) => &[],
        };
        attributes
            .iter()
            .enumerate()
            .map(|(index, name)| (index as u32, name.as_str()))
    }
}

unsafe fn prepare_program(
    library: &str,
    handles: (usize, usize, usize),
    vertex: &str,
    fragment: &str,
    stop: &AtomicBool,
    on_egl_error: Option<Box<dyn Fn(egl::Error)>>,
) -> Result<glow::NativeProgram> {
    unsafe {
        prepare_program_inner(
            library,
            handles,
            PreparationStages::Raster {
                vertex,
                fragment,
                attributes: &[],
            },
            None,
            stop,
            on_egl_error,
            None,
        )
        .map(|v| v.0)
    }
}

#[cfg(test)]
mod preparation_stage_tests {
    use super::*;

    #[test]
    fn compute_has_no_raster_stages_or_attribute_bindings() {
        let compute = PreparationStages::Compute("kernel");
        assert_eq!(
            compute.shaders().collect::<Vec<_>>(),
            [(glow::COMPUTE_SHADER, "kernel")]
        );
        assert_eq!(compute.attribute_bindings().count(), 0);
    }

    #[test]
    fn raster_uses_libmpv_attribute_order_as_link_locations() {
        let raster = PreparationStages::Raster {
            vertex: "v",
            fragment: "f",
            attributes: &["position".into(), "uv".into()],
        };
        assert_eq!(
            raster.shaders().collect::<Vec<_>>(),
            [(glow::VERTEX_SHADER, "v"), (glow::FRAGMENT_SHADER, "f"),]
        );
        assert_eq!(
            raster.attribute_bindings().collect::<Vec<_>>(),
            [(0, "position"), (1, "uv")]
        );
    }
}
#[allow(clippy::too_many_arguments)]
unsafe fn prepare_reflected_program(
    library: &str,
    handles: (usize, usize, usize),
    vertex: &str,
    fragment: &str,
    outputs: &[String],
    cpu_budget: &wallpaperengine_resources::Budget,
    stop: &AtomicBool,
    on_egl_error: Option<Box<dyn Fn(egl::Error)>>,
    counters: &gpu_cache::CompileCounters,
) -> Result<gpu_cache::Compiled> {
    let (native, reflection) = unsafe {
        prepare_program_inner(
            library,
            handles,
            PreparationStages::Raster {
                vertex,
                fragment,
                attributes: &[],
            },
            Some((outputs, cpu_budget)),
            stop,
            on_egl_error,
            Some(counters),
        )?
    };
    Ok(gpu_cache::Compiled {
        native,
        reflection: reflection.unwrap(),
    })
}
unsafe fn prepare_video_program(
    library: &str,
    handles: (usize, usize, usize),
    stages: PreparationStages<'_>,
    cpu_budget: &wallpaperengine_resources::Budget,
    stop: &AtomicBool,
    on_egl_error: Option<Box<dyn Fn(egl::Error)>>,
    counters: &gpu_cache::CompileCounters,
) -> Result<gpu_cache::Compiled> {
    // glow creates one temporary CString per glBindAttribLocation call.
    let attribute_scratch = stages
        .attribute_bindings()
        .map(|(_, name)| name.len() + 1)
        .max();
    let _scratch = attribute_scratch
        .map(|bytes| cpu_budget.reserve(bytes))
        .transpose()?;
    let reflection = reflection::ProgramReflection::empty(cpu_budget)?;
    let (native, _) = unsafe {
        prepare_program_inner(
            library,
            handles,
            stages,
            None,
            stop,
            on_egl_error,
            Some(counters),
        )?
    };
    Ok(gpu_cache::Compiled { native, reflection })
}

#[allow(clippy::too_many_arguments)]
unsafe fn prepare_program_inner(
    library: &str,
    handles: (usize, usize, usize),
    stages: PreparationStages<'_>,
    outputs: Option<(&[String], &wallpaperengine_resources::Budget)>,
    stop: &AtomicBool,
    on_egl_error: Option<Box<dyn Fn(egl::Error)>>,
    counters: Option<&gpu_cache::CompileCounters>,
) -> Result<(glow::NativeProgram, Option<reflection::ProgramReflection>)> {
    unsafe {
        let eg = Egl::load_required_from_filename(library)?;
        let display = egl::Display::from_ptr(handles.0 as *mut c_void);
        let config = egl::Config::from_ptr(handles.1 as *mut c_void);
        let share = egl::Context::from_ptr(handles.2 as *mut c_void);
        let mut prep = Preparation {
            counters,
            eg,
            on_egl_error,
            context_lost: std::cell::Cell::new(false),
            display,
            context: None,
            surface: None,
            gl: None,
            shaders: vec![],
            program: None,
            fence: None,
        };
        prep.eg.bind_api(egl::OPENGL_API)?;
        prep.context = Some(
            prep.eg
                .create_context(display, config, Some(share), CONTEXT)?,
        );
        prep.surface = Some(prep.eg.create_pbuffer_surface(
            display,
            config,
            &[egl::WIDTH, 1, egl::HEIGHT, 1, egl::NONE],
        )?);
        prep.eg
            .make_current(display, prep.surface, prep.surface, prep.context)?;
        prep.gl = Some(load_gl(&prep.eg));
        let gl = prep.gl.as_ref().unwrap();
        for (kind, source) in stages.shaders() {
            if stop.load(Ordering::Acquire) {
                return Err("preparation cancelled".into());
            }
            let shader = gl.create_shader(kind)?;
            prep.shaders.push(shader);
            gl.shader_source(shader, source);
            if let Some(counters) = counters {
                counters.shaders.fetch_add(1, Ordering::Relaxed);
            }
            gl.compile_shader(shader);
            let compiled = gl.get_shader_compile_status(shader);
            prep.check_gl()?;
            if !compiled {
                return Err(gl.get_shader_info_log(shader).into());
            }
        }
        if stop.load(Ordering::Acquire) {
            return Err("preparation cancelled".into());
        }
        let program = gl.create_program()?;
        prep.program = Some(program);
        for shader in &prep.shaders {
            gl.attach_shader(program, *shader);
        }
        for (index, name) in stages.attribute_bindings() {
            gl.bind_attrib_location(program, index, name);
        }
        prep.check_gl()?;
        if let Some(counters) = counters {
            counters.links.fetch_add(1, Ordering::Relaxed);
        }
        gl.link_program(program);
        let linked = gl.get_program_link_status(program);
        prep.check_gl()?;
        if !linked {
            return Err(gl.get_program_info_log(program).into());
        }
        for shader in &prep.shaders {
            gl.detach_shader(program, *shader);
        }
        let reflection = outputs
            .map(|(names, budget)| {
                reflection::snapshot(
                    gl,
                    program,
                    names,
                    budget,
                    counters.expect("reflected preparation counters"),
                )
            })
            .transpose()?;
        let fence = gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0)?;
        prep.fence = Some(fence);
        gl.flush();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if stop.load(Ordering::Acquire) || std::time::Instant::now() >= deadline {
                return Err("preparation cancelled or sync timed out".into());
            }
            match gl.client_wait_sync(fence, 0, 1_000_000) {
                glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => break,
                glow::TIMEOUT_EXPIRED => {}
                _ => {
                    prep.check_gl()?;
                    return Err("shader preparation GPU sync failed".into());
                }
            }
        }
        prep.check_gl()?;
        Ok((prep.program.take().unwrap(), reflection))
    }
}

#[cfg(test)]
mod desktop_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "requires explicitly authorized live Xwayland desktop"]
    fn own_window_close_and_destroy_invalidate_rendering() -> Result<()> {
        let (observer, _) = x11rb::connect(None)?;
        let mut output = X11Output::open_smoke_window(Extent::new(64, 48)?)?;
        let window = output.window.unwrap();
        for iteration in 0..16 {
            let deadline = Instant::now() + Duration::from_secs(5);
            while output
                .prepare(
                    "#version 330 core\nvoid main(){gl_Position=vec4(0);}".into(),
                    "#version 330 core\nout vec4 c;void main(){c=vec4(1);}".into(),
                )
                .is_err()
            {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
            let ready = loop {
                if let Some(ready) = output.poll_program()? {
                    break ready;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            };
            let native = output.programs[&ready.index];
            if iteration == 0 {
                let mut foreign = X11Output::open_smoke_window(Extent::new(64, 48)?)?;
                assert!(foreign.release_program(&ready).is_err());
                assert!(foreign.draw_triangle(&ready).is_err());
            }
            output.release_program(&ready)?;
            assert!(output.draw_triangle(&ready).is_err());
            assert!(output.release_program(&ready).is_err());
            assert!(!unsafe { output.gl.as_ref().unwrap().is_program(native) });
            assert!(
                output.programs.is_empty(),
                "released program metadata retained"
            );
        }
        // Wrong protocol type must not close the output.
        let wrong = ClientMessageEvent::new(
            32,
            window,
            AtomEnum::STRING,
            [output.delete_atom, 0, 0, 0, 0],
        );
        observer
            .send_event(false, window, EventMask::NO_EVENT, wrong)?
            .check()?;
        observer.flush()?;
        assert!(output.poll_events()?);
        let close = ClientMessageEvent::new(
            32,
            window,
            output.protocols_atom,
            [output.delete_atom, 0, 0, 0, 0],
        );
        observer
            .send_event(false, window, EventMask::NO_EVENT, close)?
            .check()?;
        observer.flush()?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while output.poll_events()? {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(output.present().is_err());
        drop(output);
        assert!(observer.get_geometry(window)?.reply().is_err());

        let mut output = X11Output::open_smoke_window(Extent::new(64, 48)?)?;
        let window = output.window.unwrap();
        output.prepare(
            "#version 330 core\nvoid main(){gl_Position=vec4(0);}".into(),
            "#version 330 core\nout vec4 c;void main(){c=vec4(1);}".into(),
        )?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let program = loop {
            if let Some(program) = output.poll_program()? {
                break program;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        };
        observer.destroy_window(window)?.check()?;
        observer.flush()?;
        while output.poll_events()? {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(output.draw_triangle(&program).is_err());
        // Cleanup must use the pbuffer, not the destroyed window surface.
        let display = output.display.unwrap();
        output.eg.make_current(
            display,
            output.cleanup_surface,
            output.cleanup_surface,
            output.context,
        )?;
        let native = output.programs[&program.index];
        assert!(unsafe { output.gl.as_ref().unwrap().is_program(native) });
        drop(output);
        assert!(observer.get_geometry(window)?.reply().is_err());
        Ok(())
    }
}

#[cfg(test)]
mod length_tests {
    use super::validate_shader_length;
    #[test]
    fn glsl_length_never_wraps_to_negative() {
        assert_eq!(validate_shader_length(0).unwrap(), 0);
        assert_eq!(validate_shader_length(i32::MAX as usize).unwrap(), i32::MAX);
        assert!(validate_shader_length(i32::MAX as usize + 1).is_err());
        assert!(validate_shader_length(usize::MAX).is_err());
    }
}

pub mod wayland;

#[cfg(test)]
mod preparation_loss_tests {
    use super::*;
    #[test]
    fn gl_loss_overrides_generic_errors_and_notifies_before_return() {
        let lost = std::cell::Cell::new(false);
        let notified = std::cell::Cell::new(false);
        let mut errors = [glow::INVALID_OPERATION, glow::CONTEXT_LOST].into_iter();
        let notify = |error| {
            assert_eq!(error, egl::Error::ContextLost);
            assert!(lost.get(), "disable GL destruction before notification");
            notified.set(true);
        };
        let result = check_preparation_gl_errors(
            || errors.next().unwrap_or(glow::NO_ERROR),
            &lost,
            Some(&notify),
        );
        assert_eq!(
            result.unwrap_err().downcast_ref::<egl::Error>(),
            Some(&egl::Error::ContextLost)
        );
        assert!(notified.get());
    }
    #[test]
    fn ordinary_gl_error_does_not_invalidate_group() {
        let lost = std::cell::Cell::new(false);
        let mut errors = [glow::OUT_OF_MEMORY, glow::INVALID_OPERATION, glow::NO_ERROR].into_iter();
        let error =
            check_preparation_gl_errors(|| errors.next().unwrap(), &lost, None).unwrap_err();
        assert!(
            error.to_string().contains("GL_OUT_OF_MEMORY (0x0505)"),
            "{error}"
        );
        assert!(errors.next().is_none());
        assert!(!lost.get());
        assert!(check_preparation_gl_errors(|| glow::NO_ERROR, &lost, None).is_ok());
    }
}
