//! Live Niri test. Build and preload the adjacent GLEW diagnostic DSO:
//! `c++ -shared -fPIC scene_attach_generation.cpp -o observer.so -lGLEW -lGL -ldl`.
use legacy_scene::{Options, ProgramDescriptor, Text, ValidatedProgramSet};
use std::{
    cell::Cell,
    ffi::c_void,
    path::Path,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use wallpaperengine_app::render::scene::{SceneAttachment, SceneHost, SceneShaders, prepare_scene};
use wallpaperengine_platform::{
    Result,
    gpu_cache::{ProgramArtifact, ProgramLease},
    wayland::WaylandHost,
};
use wallpaperengine_scene::{
    Budget, Config, Error, Generation, Preparation, PreparedScene, ReadyPlan, Request,
};

fn wait<T>(mut poll: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(item) = poll()? {
            return Ok(item);
        }
        assert!(Instant::now() < until, "timed out");
        thread::sleep(Duration::from_millis(1));
    }
}

struct Shader {
    pass: String,
    variant: String,
    artifact: Arc<ProgramArtifact>,
}

fn prepare_cpu(service: &Preparation, generation: &Generation) -> Result<PreparedScene> {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/rewrite/fixtures/scene");
    let path = fixture.to_str().unwrap();
    let ticket = wait(|| {
        match service.submit(Request {
            project: path,
            assets: path,
            properties: &[],
            generation,
        }) {
            Ok(ticket) => Ok(Some(ticket)),
            Err(Error::Busy) => Ok(None),
            Err(error) => Err(error.into()),
        }
    })?;
    Ok(ticket.wait()?)
}

fn prepare<'a>(
    host: &mut WaylandHost,
    service: &'a Preparation,
    generation: &Generation,
) -> Result<(ReadyPlan<'a, ValidatedProgramSet>, ProgramLease)> {
    let prepared = prepare_cpu(service, generation)?;
    let artifacts = wait(|| {
        match service.continue_plan(&prepared, |prepared, _| {
            // The fixture has just the required blit pass.
            let [shader] = prepared.shaders() else {
                return Err(Error::InvalidMetadata);
            };
            let budget = wallpaperengine_scene::Budget::default();
            let charge = budget.reserve(1 << 20)?;
            let converted: serde_json::Value =
                serde_json::from_str(&shader.conversion).map_err(|_| Error::InvalidMetadata)?;
            let field = |key| converted[key].as_str().ok_or(Error::InvalidMetadata);
            let outputs = converted["connections"]
                .as_array()
                .ok_or(Error::InvalidMetadata)?
                .iter()
                .filter(|c| c["storage"] == "fragment_output")
                .map(|c| {
                    c["name"]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or(Error::InvalidMetadata)
                })
                .collect::<std::result::Result<_, _>>()?;
            let artifact = ProgramArtifact::new(
                &budget,
                wallpaperengine_scene::content_key(field("compiler_identity")?, &shader.variant_id),
                field("vertex")?.to_owned(),
                field("fragment")?.to_owned(),
                shader.conversion.to_string(),
                outputs,
                charge,
            )
            .map_err(|error| Error::Native(error.to_string()))?;
            Ok(Shader {
                pass: shader.pass_id.clone(),
                variant: shader.variant_id.clone(),
                artifact,
            })
        }) {
            Ok(ticket) => Ok(Some(ticket)),
            Err(Error::Busy) => Ok(None),
            Err(error) => Err(error.into()),
        }
    })?;
    drop(prepared);
    let artifacts = wait(|| Ok(artifacts.poll().transpose()?))?;
    let request = host.request_program(artifacts.data().artifact.clone())?;
    let lease = wait(|| {
        host.poll_program_cache()?;
        Ok(request.poll().transpose()?)
    })?;
    let snapshot = lease.completed()?.cpu_snapshot()?;
    let expected = generation.current();
    let validated = artifacts.continue_with(move |shader, plan| {
        let text = |value| Text::new(value).map_err(|_| Error::InvalidMetadata);
        plan.validate_programs(
            snapshot.share_group,
            &[ProgramDescriptor {
                program: snapshot.program,
                generation: expected,
                share_group: snapshot.share_group,
                pass_id: text(&shader.pass)?,
                variant_id: text(&shader.variant)?,
                conversion_json: snapshot.artifact.conversion_json(),
                reflection_json: snapshot.reflection.native_json(),
            }],
        )
    });
    Ok((wait(|| Ok(validated.poll().transpose()?))?, lease))
}

struct Notify {
    enter: mpsc::Sender<()>,
    proceed: mpsc::Receiver<()>,
    invalidated: Cell<bool>,
}

extern "C" fn during_attach(userdata: *mut c_void) {
    // The preloaded probe calls on the attaching thread, synchronously while
    // the test's Notify remains alive.
    let notify = unsafe { &*userdata.cast::<Notify>() };
    notify.invalidated.set(
        notify.enter.send(()).is_ok()
            && notify.proceed.recv_timeout(Duration::from_secs(5)).is_ok(),
    );
}

#[repr(C)]
#[derive(Debug)]
struct Framebuffers {
    created: u32,
    deleted: u32,
    before_hook: u32,
}

type Arm = unsafe extern "C" fn(u32, extern "C" fn(*mut c_void), *mut c_void);
type End = unsafe extern "C" fn() -> Framebuffers;

fn probe() -> (Arm, End) {
    let arm = unsafe { libc::dlsym(std::ptr::null_mut(), c"lwe_test_observe_attach".as_ptr()) };
    let end = unsafe { libc::dlsym(std::ptr::null_mut(), c"lwe_test_end_attach".as_ptr()) };
    assert!(!arm.is_null() && !end.is_null(), "preload the GLEW probe");
    unsafe {
        (
            std::mem::transmute::<*mut c_void, Arm>(arm),
            std::mem::transmute::<*mut c_void, End>(end),
        )
    }
}

#[test]
#[ignore = "requires real Niri and the preloaded GLEW generation probe"]
fn rolls_back_native_attach_if_generation_advances_or_service_stops() -> Result<()> {
    let (arm, end) = probe();
    let mut host = WaylandHost::connect(30)?;
    let output = host
        .outputs()
        .into_iter()
        .find_map(|output| output.name)
        .ok_or("no output")?;
    let key = host.open_smoke(&output, (64, 48))?;
    wait(|| {
        host.poll_events()?;
        Ok(host.snapshot(key).and_then(|surface| surface.size))
    })?;
    println!("{}", host.graphics_info(key)?);

    for stop in [false, true] {
        let budget = Budget::default();
        let service = Preparation::new(
            Config {
                queue_capacity: 1,
                unused_cache_bytes: 0,
                ..Default::default()
            },
            budget.clone(),
        )?;
        let generation = Generation::new(7);
        let (validated, lease) = prepare(&mut host, &service, &generation)?;
        let (failure, fbos) = thread::scope(|scope| -> Result<_> {
            let (enter, entered) = mpsc::channel();
            let (proceed, resume) = mpsc::channel();
            let mut notify = Notify {
                enter,
                proceed: resume,
                invalidated: Cell::new(false),
            };
            let generation = &generation;
            let service = &service;
            let worker = scope.spawn(move || -> Result<()> {
                entered.recv_timeout(Duration::from_secs(5))?;
                if stop {
                    service.stop();
                } else {
                    generation.advance(8)?;
                }
                proceed.send(())?;
                Ok(())
            });
            let attached = host.access_resources(key, |proof, _| {
                let binding = proof.binding();
                binding.completed_program(&proof, &lease)?;
                let _native = unsafe { binding.retain_native(&proof)? };
                let options = Options {
                    generation: 7,
                    width: 64,
                    height: 48,
                    ..Default::default()
                };
                unsafe { arm(1, during_attach, (&mut notify as *mut Notify).cast()) };
                let result = unsafe {
                    validated.attach_owned(&options, move |name| {
                        name.to_str()
                            .map_or(std::ptr::null_mut(), |name| binding.resolve(name))
                    })
                };
                let counts = unsafe { end() };
                // Keep the native guard and current context through teardown
                // even on the failing (old implementation) path.
                match result {
                    Ok(mut scene) => {
                        unsafe { scene.destroy()? };
                        Ok((None, counts))
                    }
                    Err(error) => Ok((Some(error), counts)),
                }
            });
            worker.join().unwrap()?;
            assert!(
                notify.invalidated.get(),
                "invalidation must finish inside native attach"
            );
            attached
        })?;
        let expected = if stop {
            Error::Stopped
        } else {
            Error::StaleGeneration
        };
        let failure = failure.expect("published a Scene invalidated during native attach");
        assert_eq!(failure.error, expected);
        assert_eq!(fbos.before_hook, 0);
        assert!(fbos.created > 0, "native Scene did not construct an FBO");
        assert_eq!(fbos.created, fbos.deleted, "native rollback: {fbos:?}");
        wait(|| Ok(failure.cleanup.is_done().then_some(())))?;
        assert_eq!(service.stats().outstanding, 0);
        assert_eq!(budget.used(), 0);
        println!("{expected:?}: {fbos:?}; CPU permit and budget reclaimed");
    }
    host.close(key);
    host.release_retired()?;
    Ok(())
}

fn prepare_attachment<'a>(
    host: &mut SceneHost,
    service: &'a Preparation,
    generation: &Generation,
    budget: &Budget,
) -> Result<SceneAttachment<'a>> {
    let prepared = prepare_cpu(service, generation)?;
    let artifacts = wait(|| match prepare_scene(service, &prepared, budget.clone()) {
        Ok(ticket) => Ok(Some(ticket)),
        Err(Error::Busy) => Ok(None),
        Err(error) => Err(error.into()),
    })?;
    drop(prepared);
    let artifacts = wait(|| Ok(artifacts.poll().transpose()?))?;
    let mut shaders = SceneShaders::submit(artifacts, host).unwrap();
    wait(|| Ok(shaders.poll(host)?.then_some(())))?;
    let mut validation = shaders.validate().unwrap();
    wait(|| validation.poll().transpose())
}

#[test]
#[ignore = "requires real Niri and the preloaded GLEW generation probe"]
fn rejects_whole_batch_if_earlier_request_changes_during_later_attach() -> Result<()> {
    let (arm, end) = probe();
    let mut host = SceneHost::connect(30)?;
    let output = host.output_names().into_iter().next().ok_or("no output")?;
    let key = host.open_smoke(&output, (64, 48))?;
    wait(|| {
        host.poll_events()?;
        Ok(host.snapshot(key).and_then(|surface| surface.size))
    })?;
    println!("{}", host.graphics_info(key)?);
    let budget = Budget::default();
    let service = Preparation::new(
        Config {
            queue_capacity: 2,
            unused_cache_bytes: 0,
            ..Default::default()
        },
        budget.clone(),
    )?;
    let earlier = Generation::new(7);
    let later = Generation::new(7);
    let a = prepare_attachment(&mut host, &service, &earlier, &budget)?;
    let b = prepare_attachment(&mut host, &service, &later, &budget)?;
    let options = Options {
        generation: 7,
        width: 64,
        height: 48,
        ..Default::default()
    };
    assert!(host.program_cache_stats().in_use_estimated_bytes > 0);
    let (installed, fbos) = thread::scope(|scope| -> Result<_> {
        let (enter, entered) = mpsc::channel();
        let (proceed, resume) = mpsc::channel();
        let mut notify = Notify {
            enter,
            proceed: resume,
            invalidated: Cell::new(false),
        };
        let first = &earlier;
        let worker = scope.spawn(move || -> Result<()> {
            entered.recv_timeout(Duration::from_secs(5))?;
            first.advance(8)?;
            proceed.send(())?;
            Ok(())
        });
        unsafe { arm(2, during_attach, (&mut notify as *mut Notify).cast()) };
        let installed = host.install(key, vec![a, b], &options);
        let fbos = unsafe { end() };
        worker.join().unwrap()?;
        assert!(
            notify.invalidated.get(),
            "first request did not change during the second attach"
        );
        Ok((installed, fbos))
    })?;
    assert_eq!((earlier.current(), later.current()), (8, 7));
    // Each Scene in this fixture creates five FBOs. The observer fired
    // after the first Scene's allocation and before the second one's.
    assert_eq!(fbos.before_hook, 5);
    assert_eq!(fbos.created, 10);
    let failure = installed.expect_err("published the batch after the first request became stale");
    assert_eq!(
        failure.error.downcast_ref::<Error>(),
        Some(&Error::StaleGeneration)
    );
    assert!(
        host.access_resources(key, |_, scenes| Ok(scenes.len()))
            .is_err()
    );
    assert_eq!(fbos.created, fbos.deleted, "native rollback: {fbos:?}");
    wait(|| Ok(failure.is_done().then_some(())))?;
    assert_eq!(service.stats().outstanding, 0);
    // Rollback releases active use; idle program metadata remains on its CPU ledger.
    assert_eq!(budget.used(), host.program_cache_stats().metadata_bytes);
    assert!(budget.used() > 0);
    assert_eq!(host.program_cache_stats().in_use_estimated_bytes, 0);
    let old_context = host.generation();
    host.close(key);
    host.release_retired()?;
    assert!(host.generation().is_none());
    assert_eq!(budget.used(), 0);
    let next = host.open_smoke(&output, (64, 48))?;
    wait(|| {
        host.poll_events()?;
        Ok(host.snapshot(next).and_then(|surface| surface.size))
    })?;
    host.graphics_info(next)?;
    assert!(host.generation().is_some());
    assert_ne!(host.generation(), old_context);
    let retry = prepare_attachment(&mut host, &service, &later, &budget)?;
    host.install(next, vec![retry], &options)?;
    assert_eq!(
        host.access_resources(next, |_, scenes| Ok(scenes.len()))?,
        1
    );
    host.close(next);
    host.release_retired()?;
    assert!(host.generation().is_none());
    assert_eq!(service.stats().outstanding, 0);
    assert_eq!(budget.used(), 0);
    println!("batch rollback: {fbos:?}; leases released; installed again in a new context");
    Ok(())
}
