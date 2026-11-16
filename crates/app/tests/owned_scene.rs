//! Explicit small-surface integration; does not exercise the product daemon.
use glow::HasContext;
use legacy_scene::{Frame, Options, Text};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use wallpaperengine_app::render::scene::{self, SceneAttachment, SceneHost, SceneShaders};
use wallpaperengine_platform::{Result, wayland::OutputKey};
use wallpaperengine_scene::{Budget, Config, Generation, Preparation, Request};
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        fn copy(src: &Path, dst: &Path) {
            std::fs::create_dir_all(dst).unwrap();
            for e in std::fs::read_dir(src).unwrap() {
                let e = e.unwrap();
                if e.file_type().unwrap().is_dir() {
                    copy(&e.path(), &dst.join(e.file_name()))
                } else {
                    std::fs::copy(e.path(), dst.join(e.file_name())).unwrap();
                }
            }
        }
        let path = std::env::temp_dir().join(format!("lwe-owned-scene-{}", std::process::id()));
        assert!(!path.exists());
        copy(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/rewrite/fixtures/authored-size"),
            &path,
        );
        let mut project: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path.join("project.json")).unwrap()).unwrap();
        project["general"]["properties"] = serde_json::json!({"alpha":{"type":"slider","value":1}});
        let mut scene: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path.join("scene.json")).unwrap()).unwrap();
        scene["objects"][0]["alpha"] = serde_json::json!({"value":1.0,"user":"alpha"});
        std::fs::write(path.join("project.json"), project.to_string()).unwrap();
        std::fs::write(path.join("scene.json"), scene.to_string()).unwrap();
        std::fs::write(path.join("shaders/rectangle.frag"),"uniform float g_Time;\nuniform float g_Alpha;\nvoid main(){gl_FragColor=vec4(g_Time*g_Alpha,0.0,0.0,1.0);}\n").unwrap();
        Self(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn wait_surface(host: &mut SceneHost, key: OutputKey) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(5);
    while host.snapshot(key).and_then(|s| s.size).is_none() {
        assert!(Instant::now() < until);
        host.poll_events()?;
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}
fn cpu<'a>(
    service: &'a Preparation,
    fixture: &Fixture,
    generation: &Generation,
    budget: &Budget,
) -> Result<wallpaperengine_scene::ReadyPlan<'a, scene::SceneArtifacts>> {
    let path = fixture.0.to_str().unwrap();
    let until = Instant::now() + Duration::from_secs(15);
    let ticket = loop {
        match service.submit(Request {
            project: path,
            assets: path,
            properties: &[],
            generation,
        }) {
            Ok(t) => break t,
            Err(wallpaperengine_scene::Error::Busy) => std::thread::yield_now(),
            Err(e) => return Err(e.into()),
        }
    };
    let prepared = ticket.wait()?;
    let next = loop {
        match scene::prepare_scene(service, &prepared, budget.clone()) {
            Ok(t) => break t,
            Err(wallpaperengine_scene::Error::Busy) => std::thread::yield_now(),
            Err(e) => return Err(e.into()),
        }
    };
    loop {
        if let Some(r) = next.poll() {
            return Ok(r?);
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn ready<'a>(shaders: SceneShaders<'a>, host: &mut SceneHost) -> Result<SceneAttachment<'a>> {
    let mut shaders = shaders;
    let until = Instant::now() + Duration::from_secs(15);
    while !shaders.poll(host)? {
        assert!(Instant::now() < until);
        host.poll_events()?;
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut validate = shaders.validate().unwrap();
    loop {
        if let Some(r) = validate.poll() {
            return r;
        }
        assert!(Instant::now() < until);
        host.poll_events()?;
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn native_calls() -> u32 {
    let address =
        unsafe { libc::dlsym(std::ptr::null_mut(), c"staged_compile_wait_calls".as_ptr()) };
    assert!(!address.is_null(), "preload staged_observer.so");
    let count: unsafe extern "C" fn() -> u32 = unsafe { std::mem::transmute(address) };
    unsafe { count() }
}
#[test]
#[ignore = "explicit real Niri small-surface Scene probe; preload staged observer"]
fn owned_scenes_use_worker_cache_and_release_on_last_close() -> Result<()> {
    let fixture = Fixture::new();
    let budget = Budget::default();
    let gpu_budget = Budget::new(1 << 30)?;
    let service = Preparation::new(
        Config {
            unused_cache_bytes: 0,
            ..Default::default()
        },
        budget.clone(),
    )?;
    let generation = Generation::new(7);
    let mut host = SceneHost::connect(30)?;
    host.set_program_gpu_budget(gpu_budget.clone())?;
    let names: Vec<_> = host.output_names();
    let mut keys = names
        .iter()
        .map(|n| host.open_smoke(n, (160, 96)))
        .collect::<Result<Vec<_>>>()?;
    for k in &keys {
        wait_surface(&mut host, *k)?;
    }
    let key = keys[0];
    println!("{}", host.graphics_info(key)?);
    // One cancellation does not revoke another waiter's shared compile job.
    let a =
        SceneShaders::submit(cpu(&service, &fixture, &generation, &budget)?, &mut host).unwrap();
    let b =
        SceneShaders::submit(cpu(&service, &fixture, &generation, &budget)?, &mut host).unwrap();
    host.poll_program_cache()?;
    let cancelled = a.cancel();
    let first = ready(b, &mut host).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while !cancelled.is_done() {
        assert!(Instant::now() < until);
        host.poll_program_cache()?;
        std::thread::sleep(Duration::from_millis(1));
    }
    let jobs = host.program_cache_stats().compile_jobs;
    let second = ready(
        SceneShaders::submit(cpu(&service, &fixture, &generation, &budget)?, &mut host).unwrap(),
        &mut host,
    )
    .unwrap();
    assert_eq!(host.program_cache_stats().compile_jobs, jobs);
    assert!(host.program_cache_stats().hits > 0);
    let options = Options {
        generation: 7,
        width: 160,
        height: 96,
        ..Default::default()
    };
    // Reject a valid manifest in another group before touching native Scene.
    let foreign = ready(
        SceneShaders::submit(cpu(&service, &fixture, &generation, &budget)?, &mut host).unwrap(),
        &mut host,
    )?;
    let mut other = SceneHost::connect(30)?;
    let other_key = other.open_smoke(&names[0], (16, 16))?;
    wait_surface(&mut other, other_key)?;
    let failure = other
        .install(other_key, vec![foreign], &options)
        .unwrap_err();
    assert!(failure.to_string().contains("foreign Scene share group"));
    wait_install_cleanup(&failure);
    drop(failure);
    other.close(other_key);
    other.release_retired()?;
    drop(other);
    let stale_generation = Generation::new(9);
    let stale = ready(
        SceneShaders::submit(
            cpu(&service, &fixture, &stale_generation, &budget)?,
            &mut host,
        )
        .unwrap(),
        &mut host,
    )?;
    stale_generation.advance(10)?;
    let failure = host
        .install(
            key,
            vec![stale],
            &Options {
                generation: 9,
                ..options.clone()
            },
        )
        .unwrap_err();
    assert!(failure.to_string().contains("StaleGeneration"));
    wait_install_cleanup(&failure);
    drop(failure);
    // Native construction consumes the plan then rolls back missing texture.
    let broken = ready(
        SceneShaders::submit(cpu(&service, &fixture, &generation, &budget)?, &mut host).unwrap(),
        &mut host,
    )?;
    let texture_path = fixture.0.join("materials/rectangle.tex");
    let texture = std::fs::read(&texture_path)?;
    std::fs::remove_file(&texture_path)?;
    let failure = host.install(key, vec![broken], &options).unwrap_err();
    std::fs::write(texture_path, texture)?;
    wait_install_cleanup(&failure);
    drop(failure);
    // A Scene with multiple passes can finish even when only one waiter fits.
    host.configure_program_cache(wallpaperengine_platform::gpu_cache::CacheLimits {
        requests: 1,
        ..Default::default()
    })?;
    let mut bounded =
        SceneShaders::submit(cpu(&service, &fixture, &generation, &budget)?, &mut host)
            .expect("queue saturation must defer remaining passes");
    assert_eq!(host.program_cache_stats().retained_requests, 1);
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let done = bounded.poll(&mut host)?;
        assert!(host.program_cache_stats().retained_requests <= 1);
        if done {
            break;
        }
        assert!(Instant::now() < until);
        host.poll_program_cache()?;
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut validation = bounded.validate().unwrap();
    let completed = loop {
        if let Some(result) = validation.poll() {
            break result?;
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    };
    drop(validation);
    let cancelled = completed.cancel();
    while !cancelled.is_done() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    }
    let pending = SceneShaders::submit(cpu(&service, &fixture, &generation, &budget)?, &mut host)
        .expect("queue saturation must defer remaining passes");
    assert_eq!(host.program_cache_stats().retained_requests, 1);
    let cancelled = pending.cancel();
    let until = Instant::now() + Duration::from_secs(5);
    while !cancelled.is_done() {
        assert!(Instant::now() < until);
        host.poll_program_cache()?;
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(host.program_cache_stats().retained_requests, 0);
    host.configure_program_cache(Default::default())?;
    host.install(key, vec![first, second], &options)?;
    let started = Instant::now();
    let mut frames = 0;
    let mut presents = 0;
    let mut resized = false;
    let mut partial = false;
    while frames < 40 {
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "only {frames} presents"
        );
        host.poll_events()?;
        for key in keys.iter().copied() {
            host.render(key, |proof, mut scenes, size| {
                for i in 0..scenes.len() {
                    let mut scene = scenes.scene(i);
                    scene.update(
                        &proof,
                        &Frame {
                            generation: 7,
                            time: if i == 0 { 0.25 } else { 0.75 },
                            ..Default::default()
                        },
                    )?;
                    unsafe {
                        proof.disable(glow::RASTERIZER_DISCARD);
                        proof.disable(glow::SCISSOR_TEST);
                        proof.disable(glow::FRAMEBUFFER_SRGB);
                        proof.disable(glow::BLEND);
                        proof.disable(glow::DEPTH_TEST);
                        proof.disable(glow::CULL_FACE);
                        proof.color_mask(true, true, true, true);
                        proof.polygon_mode(glow::FRONT_AND_BACK, glow::FILL);
                    }
                    scene.render_output(&proof, size)?;
                    let mut pixel = [0; 4];
                    unsafe {
                        proof.bind_framebuffer(glow::FRAMEBUFFER, None);
                        proof.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                        proof.read_pixels(
                            size.pixels.0 / 2,
                            size.pixels.1 / 2,
                            1,
                            1,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelPackData::Slice(Some(&mut pixel)),
                        );
                    }
                    let expected = if i == 0 {
                        if frames >= 20 { 32 } else { 64 }
                    } else {
                        191
                    };
                    assert!(
                        (pixel[0] as i32 - expected).abs() <= 1 && pixel[1] == 0 && pixel[2] == 0,
                        "frame {frames} scene {i} pixel {pixel:?}"
                    );
                }
                Ok(())
            })?;
            if host.present(key)? {
                presents += 1;
            }
            frames += 1;
            if frames == 20 {
                host.access_resources(key, |proof, mut scenes| {
                    scenes
                        .scene(0)
                        .set_property(&proof, Text::new("alpha")?, Text::new("0.5")?)
                })?;
            }
        }
        if frames >= 24 && !resized {
            host.resize_smoke(key, (192, 112))?;
            let until = Instant::now() + Duration::from_secs(4);
            while host
                .snapshot(key)
                .and_then(|s| s.size)
                .is_none_or(|s| s.logical != (192, 112))
            {
                assert!(Instant::now() < until);
                host.poll_events()?;
                std::thread::sleep(Duration::from_millis(2));
            }
            resized = true;
        }
        if frames >= 30 && !partial && keys.len() > 1 {
            let removed = keys.pop().unwrap();
            host.close(removed);
            host.release_retired()?;
            assert!(host.generation().is_some());
            partial = true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(presents >= 3, "actual presents={presents}");
    assert_eq!(native_calls(), 0, "native render-thread compile/link/wait");
    host.access_resources(key, |proof, mut scenes| scenes.scene(0).stop(&proof))?;
    host.render(key, |proof, mut scenes, size| {
        scenes.scene(1).render_output(&proof, size)?;
        let mut pixel = [0; 4];
        unsafe {
            proof.bind_framebuffer(glow::FRAMEBUFFER, None);
            proof.read_pixels(
                size.pixels.0 / 2,
                size.pixels.1 / 2,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixel)),
            );
        }
        assert_eq!(&pixel[..3], &[191, 0, 0]);
        Ok(())
    })?;
    let expired = ready(
        SceneShaders::submit(cpu(&service, &fixture, &generation, &budget)?, &mut host).unwrap(),
        &mut host,
    )?;
    let old_group = host.generation();
    assert_eq!(host.program_cache_stats().pending_jobs, 0);
    assert_eq!(host.program_cache_stats().retained_requests, 0);
    for key in keys {
        host.close(key);
    }
    host.release_retired()?;
    assert_eq!(host.generation(), None);
    assert_eq!(gpu_budget.used(), 0);
    let next = host.open_smoke(&names[0], (160, 96))?;
    wait_surface(&mut host, next)?;
    let failure = host.install(next, vec![expired], &options).unwrap_err();
    assert!(failure.to_string().contains("foreign Scene share group"));
    wait_install_cleanup(&failure);
    drop(failure);
    assert_ne!(host.generation(), old_group);
    let fresh = ready(
        SceneShaders::submit(cpu(&service, &fixture, &generation, &budget)?, &mut host).unwrap(),
        &mut host,
    )?;
    assert_eq!(host.program_cache_stats().compile_jobs, jobs);
    host.install(next, vec![fresh], &options)?;
    let mut foreign_current = SceneHost::connect(30)?;
    let foreign_key = foreign_current.open_smoke(&names[0], (16, 16))?;
    wait_surface(&mut foreign_current, foreign_key)?;
    foreign_current.graphics_info(foreign_key)?;
    drop(host);
    foreign_current.graphics_info(foreign_key)?;
    foreign_current.close(foreign_key);
    foreign_current.release_retired()?;
    assert_eq!(native_calls(), 0);
    drop(cancelled);
    drop(service);
    assert_eq!(budget.used(), 0);
    assert_eq!(gpu_budget.used(), 0);
    println!(
        "PASS rendered_frames={frames} presents={presents} compile_jobs={jobs} cache_hit=1 cancelled_waiter_reaped=1 foreign_and_stale_rejected=1 failed_attach_reaped=1 bounded_admission_and_cancellation=1 resized={resized} partial_close={partial} native_compile_link_wait=0 foreign_current_host_drop=1 last_surface_released=1 old_group_rejected=1 reopened_compiles=2 budget=0"
    );
    Ok(())
}

fn wait_install_cleanup(cleanup: &scene::SceneInstallError) {
    let until = Instant::now() + Duration::from_secs(5);
    while !cleanup.is_done() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    }
}
