//! Opt-in single-context diagnostic. Compilation is test setup, never a product fallback.
use glow::HasContext;
use legacy_scene::{
    CompletedProgram, CurrentContext, ErrorKind, Frame, Options, Plan, PlanOptions,
    ProgramDescriptor, ProgramSet, Text, ValidatedProgramSet,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use wallpaperengine_platform::{Extent, X11Output};

unsafe extern "C" {
    fn dlsym(handle: *mut std::ffi::c_void, name: *const std::ffi::c_char)
    -> *mut std::ffi::c_void;
}
#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetProcAddress(name: *const std::ffi::c_char) -> Option<unsafe extern "C" fn()>;
}
fn native_compile_wait_calls() -> u32 {
    let address = unsafe { dlsym(std::ptr::null_mut(), c"staged_compile_wait_calls".as_ptr()) };
    assert!(
        !address.is_null(),
        "preload staged_observer.so for this diagnostic"
    );
    let calls: unsafe extern "C" fn() -> u32 = unsafe { std::mem::transmute(address) };
    unsafe { calls() }
}

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        fn copy(source: &Path, target: &Path) {
            std::fs::create_dir_all(target).unwrap();
            for entry in std::fs::read_dir(source).unwrap() {
                let entry = entry.unwrap();
                let to = target.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    copy(&entry.path(), &to);
                } else {
                    std::fs::copy(entry.path(), to).unwrap();
                }
            }
        }
        let path = std::env::temp_dir().join(format!("lwe-rust-staged-{}", std::process::id()));
        assert!(!path.exists());
        let result = Self(path);
        copy(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/rewrite/fixtures/authored-size"),
            &result.0,
        );
        let project_path = result.0.join("project.json");
        let scene_path = result.0.join("scene.json");
        let mut project: Value =
            serde_json::from_slice(&std::fs::read(&project_path).unwrap()).unwrap();
        let mut scene: Value =
            serde_json::from_slice(&std::fs::read(&scene_path).unwrap()).unwrap();
        project["general"]["properties"] =
            json!({"blend":{"type":"slider","value":0}, "alpha":{"type":"slider","value":1}});
        scene["objects"][0]["colorBlendMode"] = json!({"value":0,"user":"blend"});
        scene["objects"][0]["alpha"] = json!({"value":1.0,"user":"alpha"});
        std::fs::write(project_path, project.to_string()).unwrap();
        std::fs::write(scene_path, scene.to_string()).unwrap();
        std::fs::write(result.0.join("shaders/rectangle.frag"), "uniform float g_Time;\nuniform float g_Alpha;\nvoid main(){gl_FragColor=vec4(g_Time*g_Alpha,0.0,0.0,1.0);}\n").unwrap();
        result
    }
    fn plan(&self) -> Plan {
        let path = Text::new(self.0.to_str().unwrap()).unwrap();
        Plan::create(&PlanOptions {
            generation: 7,
            project_directory: path,
            assets_directory: path,
            properties: &[],
            debug: &Default::default(),
        })
        .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
struct Programs<'a> {
    gl: &'a glow::Context,
    names: Vec<glow::NativeProgram>,
}
impl Drop for Programs<'_> {
    fn drop(&mut self) {
        for p in &self.names {
            unsafe {
                self.gl.delete_program(*p);
            }
        }
    }
}
struct Metadata {
    pass: String,
    variant: String,
    conversion: String,
    reflection: String,
}
unsafe fn compile(gl: &glow::Context, conversion: &Value) -> glow::NativeProgram {
    unsafe {
        let program = gl.create_program().unwrap();
        for (kind, key) in [
            (glow::VERTEX_SHADER, "vertex"),
            (glow::FRAGMENT_SHADER, "fragment"),
        ] {
            let shader = gl.create_shader(kind).unwrap();
            gl.shader_source(shader, conversion[key].as_str().unwrap());
            gl.compile_shader(shader);
            assert!(
                gl.get_shader_compile_status(shader),
                "{}",
                gl.get_shader_info_log(shader)
            );
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        assert!(
            gl.get_program_link_status(program),
            "{}",
            gl.get_program_info_log(program)
        );
        program
    }
}
unsafe fn reflection(gl: &glow::Context, program: glow::NativeProgram) -> String {
    unsafe {
        let mut entries = Vec::new();
        for i in 0..gl.get_active_uniforms(program) {
            let u = gl.get_active_uniform(program, i).unwrap();
            let location = gl
                .get_uniform_location(program, &u.name)
                .map(|v| v.0 as i32)
                .unwrap_or(-1);
            entries.push(json!({"storage":"uniform", "name":u.name,"gl_type":u.utype,"array_size":u.size,"location":location}));
        }
        for i in 0..gl.get_active_attributes(program) {
            let a = gl.get_active_attribute(program, i).unwrap();
            let location = gl
                .get_attrib_location(program, &a.name)
                .map(|v| v as i32)
                .unwrap_or(-1);
            entries.push(json!({"storage":"attribute", "name":a.name,"gl_type":a.atype,"array_size":a.size,"location":location}));
        }
        serde_json::to_string(&entries).unwrap()
    }
}
fn descriptors<'a>(
    programs: &Programs<'_>,
    metadata: &'a [Metadata],
) -> Vec<ProgramDescriptor<'a>> {
    programs
        .names
        .iter()
        .zip(metadata)
        .map(|(p, m)| ProgramDescriptor {
            program: p.0.get(),
            generation: 7,
            share_group: 1,
            pass_id: Text::new(&m.pass).unwrap(),
            variant_id: Text::new(&m.variant).unwrap(),
            conversion_json: &m.conversion,
            reflection_json: &m.reflection,
        })
        .collect()
}

fn prepare<'a>(plan: &Plan, programs: &'a Programs<'_>, metadata: &[Metadata]) -> ProgramSet<'a> {
    let records: Vec<_> = descriptors(programs, metadata)
        .into_iter()
        .map(|descriptor| unsafe { CompletedProgram::borrow(programs, descriptor) })
        .collect();
    // Metadata may cross threads without accessing/dropping the thread-affine GL owner.
    std::thread::scope(|scope| {
        scope
            .spawn(move || plan.prepare_programs(1, &records))
            .join()
            .unwrap()
            .unwrap()
    })
}

fn prepare_owned(
    plan: &Plan,
    programs: &Programs<'_>,
    metadata: &[Metadata],
) -> ValidatedProgramSet {
    let records = descriptors(programs, metadata);
    std::thread::scope(|scope| {
        scope
            .spawn(move || plan.validate_programs(1, &records))
            .join()
            .unwrap()
            .unwrap()
    })
}

fn owned_resolver(owner: Rc<()>) -> impl FnMut(&std::ffi::CStr) -> *mut std::ffi::c_void {
    move |name| {
        let _keep_alive = &owner;
        unsafe { eglGetProcAddress(name.as_ptr()) }
            .map_or(std::ptr::null_mut(), |address| address as *mut _)
    }
}

#[test]
#[ignore = "explicit live Xwayland diagnostic; compiles test programs before attach"]
fn staged_attach_owns_no_programs_and_reports_consumption() {
    assert!(std::env::var_os("WAYLAND_DISPLAY").is_some());
    assert_eq!(native_compile_wait_calls(), 0);
    let fixture = Fixture::new();
    let plan = fixture.plan();
    let mut output = X11Output::open_smoke_window(Extent::new(160, 96).unwrap()).unwrap();
    println!("{}", output.graphics_info().unwrap());
    let host = output.borrow_gl().unwrap();
    let gl = host.gl();
    let resolver = host.resolver();
    let mut programs = Programs {
        gl,
        names: Vec::new(),
    };
    let mut metadata = Vec::new();
    for i in 0..plan.count().unwrap() {
        let variant: Value = serde_json::from_str(&plan.variant(i).unwrap()).unwrap();
        let conversion = plan.convert(i).unwrap().copy().unwrap();
        let converted: Value = serde_json::from_str(&conversion).unwrap();
        let program = unsafe { compile(gl, &converted) };
        metadata.push(Metadata {
            pass: variant["pass_id"].as_str().unwrap().into(),
            variant: variant["variant_id"].as_str().unwrap().into(),
            conversion,
            reflection: unsafe { reflection(gl, program) },
        });
        programs.names.push(program);
    }
    // Single-context test setup: all compilation has completed before attestation.
    unsafe {
        gl.finish();
    }
    let context = unsafe { CurrentContext::borrow_current(move |name| resolver.resolve(name)) };
    let options = Options {
        generation: 7,
        width: 160,
        height: 96,
        ..Default::default()
    };
    let set = prepare(&plan, &programs, &metadata);
    let other = fixture.plan();
    let other_set = prepare(&other, &programs, &metadata);
    let broken = fixture.plan();
    let broken_set = prepare_owned(&broken, &programs, &metadata);
    let owned_plan = fixture.plan();
    let owned_set = prepare_owned(&owned_plan, &programs, &metadata);
    // No JSON input survives to any attach, including both failure paths.
    drop(metadata);
    let legacy_scene::AttachError {
        error,
        plan: rejected_plan,
        programs: set,
    } = fixture
        .plan()
        .attach(&context, &options, set)
        .err()
        .unwrap();
    assert!(rejected_plan.is_some());
    assert!(String::from_utf8_lossy(&error.message).contains("another plan"));
    drop(rejected_plan);
    let legacy_scene::AttachError {
        error,
        plan: retained_plan,
        programs: set,
    } = plan
        .attach(
            &context,
            &Options {
                generation: 8,
                ..options.clone()
            },
            set,
        )
        .err()
        .unwrap();
    assert_eq!(
        error.kind,
        ErrorKind::Native(legacy_scene::raw::STALE_GENERATION)
    );
    let mut first = retained_plan
        .unwrap()
        .attach(&context, &options, set)
        .unwrap();
    let mut second = other.attach(&context, &options, other_set).unwrap();
    // Renderer construction fails after validation consumes this plan.
    let texture_path = fixture.0.join("materials/rectangle.tex");
    let texture = std::fs::read(&texture_path).unwrap();
    std::fs::remove_file(&texture_path).unwrap();
    let failed_loader = Rc::new(());
    let failed_observer = Rc::downgrade(&failed_loader);
    // The missing texture is read during native construction. The same
    // attested programs and current context are live throughout rollback.
    let failure =
        unsafe { broken.attach_owned(&options, broken_set, owned_resolver(failed_loader)) }
            .err()
            .unwrap();
    std::fs::write(texture_path, texture).unwrap();
    assert!(failure.plan.is_none());
    assert!(failed_observer.upgrade().is_none());
    drop(failure);
    let fbo = unsafe { gl.create_framebuffer().unwrap() };
    let texture = unsafe { gl.create_texture().unwrap() };
    unsafe {
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            160,
            96,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        assert_eq!(
            gl.check_framebuffer_status(glow::FRAMEBUFFER),
            glow::FRAMEBUFFER_COMPLETE
        );
    }
    let draw = |scene: &mut legacy_scene::Scene<'_, '_>, time: f32| {
        scene
            .update(&Frame {
                generation: 7,
                time,
                ..Default::default()
            })
            .unwrap();
        unsafe {
            gl.disable(glow::RASTERIZER_DISCARD);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::FRAMEBUFFER_SRGB);
            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.color_mask(true, true, true, true);
            gl.polygon_mode(glow::FRONT_AND_BACK, glow::FILL);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            scene.render(fbo.0.get(), false).unwrap();
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            let mut pixel = [0; 4];
            gl.read_pixels(
                80,
                48,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixel)),
            );
            pixel
        }
    };
    assert_eq!(&draw(&mut first, 0.25)[..3], &[64, 0, 0]);
    assert_eq!(&draw(&mut second, 0.75)[..3], &[191, 0, 0]);
    let error = first
        .set_property(Text::new("blend").unwrap(), Text::new("invalid").unwrap())
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::RepreparationRequired);
    first
        .set_property(Text::new("alpha").unwrap(), Text::new("0.5").unwrap())
        .unwrap();
    assert_eq!(&draw(&mut first, 0.25)[..3], &[32, 0, 0]);
    first.stop().unwrap();
    for p in &programs.names {
        assert!(unsafe { gl.is_program(*p) });
    }
    assert_eq!(&draw(&mut second, 0.75)[..3], &[191, 0, 0]);
    first.destroy().unwrap();
    second.destroy().unwrap();
    let loader_owner = Rc::new(());
    let loader_observer = Rc::downgrade(&loader_owner);
    // Same current context, same attested completed programs and EGL loader.
    let mut owned =
        unsafe { owned_plan.attach_owned(&options, owned_set, owned_resolver(loader_owner)) }
            .unwrap();
    assert!(loader_observer.upgrade().is_some());
    unsafe {
        owned.destroy().unwrap();
    }
    drop(owned);
    assert!(loader_observer.upgrade().is_none());
    for p in &programs.names {
        assert!(unsafe { gl.is_program(*p) });
    }
    let names = programs.names.clone();
    drop(first);
    drop(second);
    drop(context);
    drop(programs);
    unsafe {
        gl.use_program(None);
    }
    for p in names {
        assert!(!unsafe { gl.is_program(p) });
    }
    unsafe {
        gl.delete_framebuffer(fbo);
        gl.delete_texture(texture);
    }
    assert_eq!(native_compile_wait_calls(), 0);
    println!(
        "staged native compile/link/wait=0; RGB=64/191 then 32/191; selector refused; plan retained/consumed; owned loader retained through destroy and released after rollback; programs survive stop/destroy"
    );
}

// The fake device never schedules callbacks. Only start invokes one synchronously;
// close removes its userdata before native streams/context can be released.
mod managed_audio {
    use super::*;
    use legacy_scene::raw;
    use std::{cell::RefCell, ffi::c_void, mem::size_of, ptr};

    #[derive(Clone, Copy, PartialEq)]
    enum Failure {
        None,
        Open,
        OpenWithDevice,
        Start,
    }
    struct State {
        events: Vec<&'static str>,
        failure: Failure,
        callback: Option<(raw::AudioCallback, *mut c_void)>,
        spec_valid: bool,
        initial_silent: bool,
    }
    type Context = RefCell<State>;
    unsafe extern "C" fn retain(context: *mut c_void) {
        unsafe { Rc::increment_strong_count(context.cast::<Context>()) };
        unsafe { &*context.cast::<Context>() }
            .borrow_mut()
            .events
            .push("retain");
    }
    unsafe extern "C" fn release(context: *mut c_void) {
        unsafe { &*context.cast::<Context>() }
            .borrow_mut()
            .events
            .push("release");
        unsafe { Rc::decrement_strong_count(context.cast::<Context>()) };
    }
    unsafe extern "C" fn open(
        context: *mut c_void,
        requested: *const raw::AudioSpec,
        callback: Option<raw::AudioCallback>,
        userdata: *mut c_void,
        device: *mut *mut c_void,
        obtained: *mut raw::AudioSpec,
    ) -> i32 {
        let mut state = unsafe { &*context.cast::<Context>() }.borrow_mut();
        state.events.push("open");
        let spec = unsafe { &*requested };
        state.spec_valid = spec.struct_size as usize == size_of::<raw::AudioSpec>()
            && spec.format == raw::AUDIO_F32_NATIVE
            && spec.sample_rate == 48000
            && spec.channels == 2
            && spec.frames == 512;
        unsafe {
            *device = ptr::null_mut();
            *obtained = std::mem::zeroed();
        }
        if state.failure == Failure::Open {
            return raw::FAILED;
        }
        state.callback = callback.map(|callback| (callback, userdata));
        unsafe {
            *device = context;
            *obtained = *spec;
        }
        if state.failure == Failure::OpenWithDevice {
            raw::FAILED
        } else {
            raw::OK
        }
    }
    unsafe extern "C" fn start(context: *mut c_void, _device: *mut c_void) -> i32 {
        let mut state = unsafe { &*context.cast::<Context>() }.borrow_mut();
        state.events.push("start");
        if let Some((callback, userdata)) = state.callback {
            let mut samples = [f32::NAN; 1024];
            // Retained context and native stream owner are both live. No callback
            // survives this call, including the injected failed-start path.
            unsafe { callback(userdata, samples.as_mut_ptr(), 512) };
            state.initial_silent = samples.iter().all(|&v| v == 0.0);
        }
        if state.failure == Failure::Start {
            raw::FAILED
        } else {
            raw::OK
        }
    }
    unsafe extern "C" fn close(context: *mut c_void, _device: *mut c_void) -> i32 {
        let mut state = unsafe { &*context.cast::<Context>() }.borrow_mut();
        state.events.push("close");
        state.callback = None;
        raw::OK
    }
    fn bridge(failure: Failure) -> (Rc<Context>, raw::AudioBridge) {
        let context = Rc::new(RefCell::new(State {
            events: Vec::new(),
            failure,
            callback: None,
            spec_valid: false,
            initial_silent: false,
        }));
        let bridge = raw::AudioBridge {
            struct_size: size_of::<raw::AudioBridge>() as u32,
            abi_version: raw::AUDIO_BRIDGE_VERSION,
            context: Rc::as_ptr(&context).cast_mut().cast(),
            retain: Some(retain),
            release: Some(release),
            open_paused: Some(open),
            start: Some(start),
            close_and_quiesce: Some(close),
        };
        (context, bridge)
    }

    #[test]
    #[ignore = "isolated desktop diagnostic with fake managed audio device"]
    fn owned_managed_audio_lifecycle() {
        let fixture = Fixture::new();
        let scene_path = fixture.0.join("scene.json");
        let mut authored: Value =
            serde_json::from_slice(&std::fs::read(&scene_path).unwrap()).unwrap();
        authored["objects"].as_array_mut().unwrap().push(json!({
            "id": 900, "name": "managed audio tone", "sound": ["tone.wav"], "playbackmode": "loop"
        }));
        std::fs::write(scene_path, authored.to_string()).unwrap();
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/abi/fixtures/sound/tone.wav"),
            fixture.0.join("tone.wav"),
        )
        .unwrap();
        let mut output = X11Output::open_smoke_window(Extent::new(160, 96).unwrap()).unwrap();
        let host = output.borrow_gl().unwrap();
        let gl = host.gl();
        let initial = fixture.plan();
        let mut programs = Programs {
            gl,
            names: Vec::new(),
        };
        let mut metadata = Vec::new();
        for i in 0..initial.count().unwrap() {
            let variant: Value = serde_json::from_str(&initial.variant(i).unwrap()).unwrap();
            let conversion = initial.convert(i).unwrap().copy().unwrap();
            let program = unsafe { compile(gl, &serde_json::from_str(&conversion).unwrap()) };
            metadata.push(Metadata {
                pass: variant["pass_id"].as_str().unwrap().into(),
                variant: variant["variant_id"].as_str().unwrap().into(),
                conversion,
                reflection: unsafe { reflection(gl, program) },
            });
            programs.names.push(program);
        }
        unsafe { gl.finish() };
        drop(initial);
        let options = Options {
            generation: 7,
            width: 160,
            height: 96,
            audio_enabled: true,
            ..Default::default()
        };
        for (failure, audio, expected) in [
            (Failure::None, false, vec!["retain", "release"]),
            (
                Failure::None,
                true,
                vec!["retain", "open", "start", "close", "release"],
            ),
            (Failure::Open, true, vec!["retain", "open", "release"]),
            (
                Failure::OpenWithDevice,
                true,
                vec!["retain", "open", "close", "release"],
            ),
            (
                Failure::Start,
                true,
                vec!["retain", "open", "start", "close", "release"],
            ),
        ] {
            let plan = fixture.plan();
            let set = prepare_owned(&plan, &programs, &metadata);
            let (state, bridge) = bridge(failure);
            let loader = Rc::new(());
            let loader_weak = Rc::downgrade(&loader);
            let result = unsafe {
                plan.attach_owned_managed_audio(
                    &Options {
                        audio_enabled: audio,
                        ..options.clone()
                    },
                    set,
                    owned_resolver(loader),
                    &bridge,
                )
            };
            if failure == Failure::None {
                let mut scene = result.unwrap();
                assert_eq!(Rc::strong_count(&state), 2);
                if audio {
                    let (callback, userdata) = state.borrow().callback.unwrap();
                    // Give the real decoder time to fill its queue; this fixture
                    // uses synchronous callbacks only while the Scene is live.
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    let mut samples = [f32::NAN; 1024];
                    unsafe { callback(userdata, samples.as_mut_ptr(), 512) };
                    assert!(samples.iter().all(|&v| v == 0.0));
                    unsafe { scene.set_audio_gain(7, 1.0, false).unwrap() };
                    let mut audible = false;
                    for _ in 0..100 {
                        unsafe { callback(userdata, samples.as_mut_ptr(), 512) };
                        if samples.iter().any(|v| v.abs() > 0.001) {
                            audible = true;
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    assert!(
                        audible,
                        "gain 1 must expose real decoded PCM as a positive control"
                    );
                }
                unsafe {
                    scene.stop().unwrap();
                    assert_eq!(state.borrow().events, expected);
                    assert_eq!(Rc::strong_count(&state), 1);
                    assert!(state.borrow().callback.is_none());
                    scene.stop().unwrap();
                    scene.destroy().unwrap();
                }
                drop(scene);
            } else {
                let error = result.err().unwrap();
                assert!(error.plan.is_none());
                assert_eq!(error.error.kind, ErrorKind::Native(raw::FAILED));
                drop(error);
            }
            assert!(loader_weak.upgrade().is_none());
            assert_eq!(Rc::strong_count(&state), 1);
            assert_eq!(state.borrow().events, expected);
            assert!(state.borrow().callback.is_none());
            if audio {
                assert!(state.borrow().spec_valid);
            }
            if audio && matches!(failure, Failure::None | Failure::Start) {
                assert!(state.borrow().initial_silent);
            }
        }
        let plan = fixture.plan();
        let set = prepare_owned(&plan, &programs, &metadata);
        let (state, mut bridge) = bridge(Failure::None);
        bridge.start = None;
        let error = unsafe {
            plan.attach_owned_managed_audio(&options, set, owned_resolver(Rc::new(())), &bridge)
        }
        .err()
        .unwrap();
        assert_eq!(error.error.kind, ErrorKind::Native(raw::INVALID_ARGUMENT));
        assert!(error.plan.is_some());
        assert!(state.borrow().events.is_empty());
        bridge.start = Some(start);
        // Retry the returned plan and the same returned validated program set.
        let mut scene = unsafe {
            error.plan.unwrap().attach_owned_managed_audio(
                &options,
                error.programs,
                owned_resolver(Rc::new(())),
                &bridge,
            )
        }
        .unwrap();
        let weak = Rc::downgrade(&state);
        drop(state);
        assert!(weak.upgrade().is_some());
        unsafe {
            scene.destroy().unwrap();
        }
        assert!(weak.upgrade().is_none());
        for program in &programs.names {
            assert!(unsafe { gl.is_program(*program) });
        }
        assert_eq!(native_compile_wait_calls(), 0);
    }
}
