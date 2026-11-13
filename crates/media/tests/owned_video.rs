use std::{
    ffi::c_void,
    num::NonZeroUsize,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};
use wallpaperengine_media::{AudioOutput, MemoryAsset, PreparedVideo, StopReceipt, VideoPreparer};

#[derive(Clone, Copy, Debug)]
enum Phase {
    Attach,
    Update,
    FirstRender,
    PlaybackRender,
    Present,
    Control,
    Release,
}

const PHASES: [Phase; 7] = [
    Phase::Attach,
    Phase::Update,
    Phase::FirstRender,
    Phase::PlaybackRender,
    Phase::Present,
    Phase::Control,
    Phase::Release,
];

type ShaderFn = unsafe extern "system" fn(u32);
static SHADER_TRACE: Mutex<Option<ShaderTrace>> = Mutex::new(None);

struct ShaderTrace {
    render_thread: thread::ThreadId,
    phase: Phase,
    counts: [[usize; 2]; PHASES.len()],
    off_thread: usize,
    functions: [ShaderFn; 2],
}

fn set_phase(phase: Phase) {
    SHADER_TRACE.lock().unwrap().as_mut().unwrap().phase = phase;
}

fn trace_shader_call(function: usize, object: u32) {
    let real = {
        let mut state = SHADER_TRACE.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(trace) = state.as_mut() else {
            // The wrappers are only installed while the probe is active.
            std::process::abort();
        };
        trace.counts[trace.phase as usize][function] += 1;
        trace.off_thread += usize::from(thread::current().id() != trace.render_thread);
        trace.functions[function]
    };
    unsafe { real(object) };
}

unsafe extern "system" fn compile_shader(shader: u32) {
    trace_shader_call(0, shader);
}

unsafe extern "system" fn link_program(program: u32) {
    trace_shader_call(1, program);
}

fn prepare(pool: &VideoPreparer, bytes: Arc<[u8]>) -> PreparedVideo {
    let mut job = pool
        .start(MemoryAsset::new(bytes), 1.0, true, AudioOutput::Null)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(prepared) = job.poll().unwrap() {
            return prepared;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
}

fn wait_cleanup(mut receipt: StopReceipt) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !receipt.poll().unwrap() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(receipt.poll().unwrap());
}

#[test]
fn unattached_prepared_video_returns_a_native_cleanup_receipt() {
    let pool = VideoPreparer::new(NonZeroUsize::MIN);
    let bytes = Arc::<[u8]>::from(&b"not loaded before GL attachment"[..]);
    let asset = Arc::downgrade(&bytes);
    wait_cleanup(prepare(&pool, bytes).shutdown());
    assert!(asset.upgrade().is_none());
    assert_eq!(pool.occupied(), 0);
}

#[test]
#[ignore = "requires an actual Xwayland EGL context"]
fn rejected_gl_attachment_returns_a_native_cleanup_receipt() {
    use wallpaperengine_platform::{Extent, X11Output};

    let pool = VideoPreparer::new(NonZeroUsize::MIN);
    let bytes = Arc::<[u8]>::from(&b"not loaded before GL attachment"[..]);
    let asset = Arc::downgrade(&bytes);
    let prepared = prepare(&pool, bytes);
    let loader = Rc::new(());
    let loader_life = Rc::downgrade(&loader);

    // Deliberately reject every GL symbol: mpv can only fail initialization.
    let mut output = X11Output::open_smoke_window(Extent::new(96, 64).unwrap()).unwrap();
    let _current = output.borrow_gl().unwrap();
    let Err(failure) =
        (unsafe { prepared.attach_owned(loader, |_, _| std::ptr::null_mut::<c_void>()) })
    else {
        panic!("mpv accepted a loader that resolved no GL functions");
    };
    assert!(!failure.error.is_empty());
    assert!(loader_life.upgrade().is_none());
    drop(output);
    wait_cleanup(failure.cleanup);
    assert!(asset.upgrade().is_none());
    assert_eq!(pool.occupied(), 0);
}

#[test]
#[ignore = "requires Xwayland and LWE_MEDIA_FIXTURE generated red AVI"]
fn owned_loader_lives_until_gpu_release_and_cpu_receipt_outlives_egl() {
    use std::ffi::{CStr, CString, c_char};
    use wallpaperengine_platform::{Extent, X11Output};

    type GetProcAddress = unsafe extern "C" fn(*const c_char) -> Option<unsafe extern "C" fn()>;
    struct EglLoader {
        lib: *mut c_void,
        get_proc: GetProcAddress,
    }
    impl EglLoader {
        fn address(&self, name: &CStr) -> *mut c_void {
            unsafe { (self.get_proc)(name.as_ptr()) }
                .map_or(std::ptr::null_mut(), |symbol| symbol as *mut c_void)
        }
    }
    impl Drop for EglLoader {
        fn drop(&mut self) {
            unsafe { libc::dlclose(self.lib) };
        }
    }
    let Some(egl_path) = option_env!("LWE_EGL_LIBRARY") else {
        panic!("set LWE_EGL_LIBRARY to the fixed loader at build time");
    };
    let egl_path = CString::new(egl_path).unwrap();
    let lib = unsafe { libc::dlopen(egl_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    assert!(!lib.is_null());
    let symbol = unsafe { libc::dlsym(lib, c"eglGetProcAddress".as_ptr()) };
    assert!(!symbol.is_null());
    // EGL's fixed ABI for this symbol is represented by GetProcAddress.
    let get_proc = unsafe { std::mem::transmute::<*mut c_void, GetProcAddress>(symbol) };
    let loader = Rc::new(EglLoader { lib, get_proc });
    let loader_life = Rc::downgrade(&loader);
    let bytes: Arc<[u8]> = std::fs::read(std::env::var("LWE_MEDIA_FIXTURE").unwrap())
        .unwrap()
        .into();
    let asset = Arc::downgrade(&bytes);
    let pool = VideoPreparer::new(NonZeroUsize::MIN);
    let prepared = prepare(&pool, bytes);
    let mut output = X11Output::open_smoke_window(Extent::new(96, 64).unwrap()).unwrap();
    let receipt = {
        let current = output.borrow_gl().unwrap();
        let shader_functions = [c"glCompileShader", c"glLinkProgram"].map(|name| {
            let address = loader.address(name);
            assert!(!address.is_null());
            // Both fixed GL API functions have the ABI represented by ShaderFn.
            unsafe { std::mem::transmute::<*mut c_void, ShaderFn>(address) }
        });
        *SHADER_TRACE.lock().unwrap() = Some(ShaderTrace {
            render_thread: thread::current().id(),
            phase: Phase::Attach,
            counts: [[0; 2]; PHASES.len()],
            off_thread: 0,
            functions: shader_functions,
        });
        let mut video = unsafe {
            prepared.attach_owned(loader, |loader, name| match name {
                "glCompileShader" => compile_shader as *mut c_void,
                "glLinkProgram" => link_program as *mut c_void,
                _ => loader.address(&CString::new(name).unwrap()),
            })
        }
        .unwrap();
        assert!(loader_life.upgrade().is_some());
        let extent = current.drawable_extent().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            set_phase(Phase::Update);
            let pending = video.update().unwrap();
            set_phase(Phase::FirstRender);
            if pending
                && unsafe { video.render(0, extent.width().into(), extent.height().into(), true) }
                    .unwrap()
            {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
        set_phase(Phase::Present);
        current.present().unwrap();
        video.report_presented();
        set_phase(Phase::Control);
        video.play().unwrap();
        let playback_until = Instant::now() + Duration::from_millis(350);
        let mut frames = 0;
        while Instant::now() < playback_until {
            set_phase(Phase::Update);
            let pending = video.update().unwrap();
            set_phase(Phase::PlaybackRender);
            if pending
                && unsafe { video.render(0, extent.width().into(), extent.height().into(), true) }
                    .unwrap()
            {
                set_phase(Phase::Present);
                current.present().unwrap();
                video.report_presented();
                frames += 1;
            }
            thread::sleep(Duration::from_millis(2));
        }
        assert!(frames >= 2);
        assert!(loader_life.upgrade().is_some());
        set_phase(Phase::Release);
        video.into_stop_receipt()
    };
    assert!(loader_life.upgrade().is_none());
    let trace = SHADER_TRACE.lock().unwrap().take().unwrap();
    drop(output);
    wait_cleanup(receipt);
    assert!(asset.upgrade().is_none());
    assert_eq!(pool.occupied(), 0);
    println!("libmpv GL render thread {:?}", trace.render_thread);
    for (phase, [compile, link]) in PHASES.into_iter().zip(trace.counts) {
        println!("{phase:?}: glCompileShader={compile}, glLinkProgram={link}");
    }
    println!(
        "libmpv shader calls off the render thread: {}",
        trace.off_thread
    );
    assert_eq!(trace.off_thread, 0);
}
