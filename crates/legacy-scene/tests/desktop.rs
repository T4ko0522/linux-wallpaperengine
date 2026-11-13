//! Opt-in migration diagnostic for the synchronous ABI, not a runtime fallback.
use glow::HasContext;
use legacy_scene::{CurrentContext, Frame, Options, Text};
use std::{
    cell::Cell,
    ffi::{CStr, c_void},
    time::{Duration, Instant},
};
use wallpaperengine_platform::{Extent, Result, X11Output};

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const std::ffi::c_char) -> *mut c_void;
}
unsafe fn observer<T: Copy>(name: &CStr) -> T {
    let address = unsafe { dlsym(std::ptr::null_mut(), name.as_ptr()) };
    assert!(
        !address.is_null(),
        "run with the diagnostic GL observer preloaded"
    );
    assert_eq!(size_of::<T>(), size_of::<*mut c_void>());
    unsafe { std::mem::transmute_copy(&address) }
}
unsafe fn defaults(gl: &glow::Context) {
    unsafe {
        gl.disable(glow::RASTERIZER_DISCARD);
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::FRAMEBUFFER_SRGB);
        gl.disable(glow::BLEND);
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::CULL_FACE);
        gl.polygon_mode(glow::FRONT_AND_BACK, glow::FILL);
        gl.color_mask(true, true, true, true);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.use_program(None);
        gl.bind_vertex_array(None);
        gl.bind_buffer(glow::ARRAY_BUFFER, None);
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
    }
}

#[test]
#[ignore = "explicit live Xwayland opt-in; requires GL observer LD_PRELOAD"]
fn scene_lifecycle_on_rust_host() -> Result<()> {
    assert!(
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        "requires the real Wayland desktop with Xwayland"
    );
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let assets = root.join("tests/rewrite/fixtures/authored-size");
    let broken = root.join("tests/abi/fixtures/broken-shader");
    let assets = assets.to_str().unwrap();
    let mut output = X11Output::open_smoke_window(Extent::new(160, 96)?)?;
    println!("{}", output.graphics_info()?);
    let kinds: unsafe extern "C" fn() -> u32 = unsafe { observer(c"diagnostic_kinds") };
    let begin: unsafe extern "C" fn() = unsafe { observer(c"diagnostic_begin") };
    let end: unsafe extern "C" fn() = unsafe { observer(c"diagnostic_end") };
    let live: unsafe extern "C" fn() -> u32 = unsafe { observer(c"diagnostic_live") };
    let used: unsafe extern "C" fn() -> u32 = unsafe { observer(c"diagnostic_used") };
    let remaining: unsafe extern "C" fn() -> u32 = unsafe { observer(c"diagnostic_remaining") };
    let intact: unsafe extern "C" fn() -> u32 = unsafe { observer(c"diagnostic_dispatch_intact") };
    let init_calls: unsafe extern "C" fn() -> u32 = unsafe { observer(c"diagnostic_init_calls") };
    for iteration in 0..4 {
        let program;
        {
            let mut host = output.borrow_gl()?;
            let resolver = host.resolver();
            let gl = host.gl();
            unsafe {
                defaults(gl);
            }
            let fbo = unsafe { gl.create_framebuffer()? };
            let texture = unsafe { gl.create_texture()? };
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
                defaults(gl);
            }
            let calls = Cell::new(0);
            // SAFETY: host exclusively borrows output, pins loader/context; all scenes
            // drop before context/host/FBO. No other render context is made current.
            let context = unsafe {
                CurrentContext::borrow_current(|name| {
                    calls.set(calls.get() + 1);
                    resolver.resolve(name)
                })
            };
            let options = Options {
                project_directory: Text::new(assets)?,
                assets_directory: Text::new(assets)?,
                width: 160,
                height: 96,
                ..Default::default()
            };
            unsafe {
                begin();
            }
            let mut scene = context.create(&options)?;
            let initializations = unsafe { init_calls() };
            // Release the immutable GL view before mutating the host job state.
            host.prepare("#version 330 core\nvoid main(){vec2 p=vec2((gl_VertexID<<1)&2,gl_VertexID&2);gl_Position=vec4(p*2.-1.,0,1);}".into(),
            "#version 330 core\nout vec4 c;void main(){c=vec4(1,0,0,1);}".into())?;
            let gl = host.gl();
            for (w, h) in [(160, 96), (128, 80)] {
                host.resize(Extent::new(w, h)?)?;
                let deadline = Instant::now() + Duration::from_secs(2);
                while host.drawable_extent()? != Extent::new(w, h)? {
                    assert!(
                        Instant::now() < deadline,
                        "drawable resize did not converge"
                    );
                    host.present()?;
                }
                scene.resize(w, h)?;
                scene.update(&Frame::default())?;
                unsafe {
                    defaults(gl);
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                    gl.clear_color(0., 1., 0., 1.);
                    gl.clear(glow::COLOR_BUFFER_BIT);
                    scene.render(fbo.0.get(), false)?;
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                    let mut pixel = [0; 4];
                    gl.read_pixels(
                        1,
                        1,
                        1,
                        1,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::Slice(Some(&mut pixel)),
                    );
                    assert_eq!(&pixel[..3], &[51, 102, 204]);
                    println!(
                        "iteration={iteration} size={w}x{h} corner={pixel:?} GLEW={}",
                        intact()
                    );
                    assert_eq!(intact(), 1);
                    gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
                    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
                    gl.blit_framebuffer(
                        0,
                        0,
                        w as i32,
                        h as i32,
                        0,
                        0,
                        w as i32,
                        h as i32,
                        glow::COLOR_BUFFER_BIT,
                        glow::NEAREST,
                    );
                }
                host.present()?;
            }
            // Keep the SAME live Scene rendering until the worker publishes success.
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut frames = 0;
            program = loop {
                scene.update(&Frame::default())?;
                unsafe {
                    defaults(host.gl());
                    scene.render(fbo.0.get(), false)?;
                }
                host.present()?;
                frames += 1;
                if let Some(program) = host.poll_program()? {
                    break program;
                }
                assert!(Instant::now() < deadline);
            };
            scene.update(&Frame::default())?;
            unsafe {
                defaults(host.gl());
                scene.render(fbo.0.get(), false)?;
            }
            assert_eq!(unsafe { init_calls() }, initializations);
            println!(
                "live Scene worker completed, frames={frames}, GLEW init calls={initializations}"
            );
            let gl = host.gl();
            unsafe {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                let mut center = [0; 4];
                gl.read_pixels(
                    64,
                    40,
                    1,
                    1,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut center)),
                );
                assert_eq!(center, [224, 80, 32, 255]);
                assert_eq!(gl.get_error(), glow::NO_ERROR);
            }
            scene.stop()?;
            let stopped_calls = calls.get();
            assert_eq!(
                scene.update(&Frame::default()).unwrap_err().kind,
                legacy_scene::ErrorKind::Native(legacy_scene::raw::STOPPED)
            );
            scene.destroy()?;
            drop(scene);
            assert_eq!(calls.get(), stopped_calls);
            unsafe {
                assert!(used() > 0);
                assert_eq!(kinds(), 6, "all six tracked GL kinds must be exercised");
                println!(
                    "scene used={} live={} remaining={} resolver_calls={}",
                    used(),
                    live(),
                    remaining(),
                    calls.get()
                );
                assert_eq!(live(), 0);
                assert_eq!(remaining(), 0);
                end();
                assert!(gl.is_framebuffer(fbo));
                assert!(gl.is_texture(texture));
                defaults(gl);
                begin();
            }
            let invalid = Options {
                project_directory: Text::new(broken.to_str().unwrap())?,
                ..options.clone()
            };
            let error = context
                .create(&invalid)
                .err()
                .expect("broken shader must fail after allocating GL resources");
            println!("partial failure: {error}");
            assert_eq!(
                error.kind,
                legacy_scene::ErrorKind::Native(legacy_scene::raw::FAILED)
            );
            assert!(
                String::from_utf8_lossy(&error.message)
                    .contains("Could not find where to place includes for shader unit rectangle")
            );
            unsafe {
                assert!(used() > 0);
                assert_eq!(live(), 0);
                assert_eq!(remaining(), 0);
                end();
                defaults(gl);
                begin();
            }
            let mut recovered = context.create(&options)?;
            recovered.update(&Frame::default())?;
            unsafe {
                recovered.render(fbo.0.get(), false)?;
            }
            recovered.destroy()?;
            drop(recovered);
            drop(context);
            unsafe {
                assert_eq!(live(), 0);
                assert_eq!(remaining(), 0);
                end();
                assert!(gl.is_framebuffer(fbo));
                assert!(gl.is_texture(texture));
                gl.delete_framebuffer(fbo);
                gl.delete_texture(texture);
                defaults(gl);
            }
        }
        output.draw_triangle(&program)?;
        assert_eq!(output.read_center()?, [255, 0, 0, 255]);
        output.present()?;
        output.release_program(&program)?;
        assert_eq!(unsafe { intact() }, 1);
    }
    callback_scene(&mut output, &std::env::var("LWE_DIAGNOSTIC_VIDEO_SCENE")?)?;
    Ok(())
}

fn callback_scene(output: &mut X11Output, directory: &str) -> Result<()> {
    let host = output.borrow_gl()?;
    let resolver = host.resolver();
    let calls = Cell::new(0);
    let owner = std::thread::current().id();
    let capture = std::rc::Rc::new(());
    let weak = std::rc::Rc::downgrade(&capture);
    // The real mpv texture invokes this closure through C++ RenderContext.
    let count_ref = &calls;
    let counted = unsafe {
        CurrentContext::borrow_current(move |name| {
            let _retained = &capture;
            assert_eq!(std::thread::current().id(), owner);
            count_ref.set(count_ref.get() + 1);
            resolver.resolve(name)
        })
    };
    let extent = host.drawable_extent()?;
    let options = Options {
        project_directory: Text::new(directory)?,
        assets_directory: Text::new(directory)?,
        width: u32::from(extent.width()),
        height: u32::from(extent.height()),
        ..Default::default()
    };
    unsafe {
        defaults(host.gl());
    }
    let mut scene = counted.create(&options)?;
    assert!(
        calls.get() > 0,
        "fixture must invoke the actual native resolver"
    );
    scene.update(&Frame::default())?;
    unsafe {
        scene.render(0, false)?;
    }
    host.present()?;
    let before_stop = calls.get();
    scene.stop()?;
    assert_eq!(calls.get(), before_stop);
    for _ in 0..4 {
        assert_eq!(
            scene.update(&Frame::default()).unwrap_err().kind,
            legacy_scene::ErrorKind::Native(legacy_scene::raw::STOPPED)
        );
        host.present()?;
    }
    scene.destroy()?;
    drop(scene);
    assert_eq!(calls.get(), before_stop);
    assert!(weak.upgrade().is_some());
    drop(counted);
    assert!(weak.upgrade().is_none());
    println!("actual native resolver calls={before_stop}; unchanged through stop/destroy");
    Ok(())
}
