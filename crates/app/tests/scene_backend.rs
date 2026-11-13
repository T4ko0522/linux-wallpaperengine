use std::time::{Duration, Instant};
use wallpaperengine_app::render::scene_backend::SceneCatalog;
use wallpaperengine_app::{
    daemon::{Backend, BackendCommand, BackendEvent},
    render::scene_backend::SceneBackend,
};
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::session::{
    Action, AttemptGeneration, Mix, Persistence, Request, SessionLease, Transition,
};
use wallpaperengine_scene::{Budget, Preparation};
#[allow(dead_code)]
mod support;

struct Clock;
impl wallpaperengine_runtime::MonotonicClock for Clock {
    fn now(&self) -> BootTimeMs {
        BootTimeMs(0)
    }
}
fn lease() -> SessionLease {
    Transition::new(Clock)
        .replace(Request {
            ticket: (),
            generation: AttemptGeneration(1),
            persistence: Persistence::Save,
        })
        .unwrap()
        .into_iter()
        .find_map(|a| {
            if let Action::Prepare { lease, .. } = a {
                Some(lease)
            } else {
                None
            }
        })
        .unwrap()
}
fn wallpaper(path: &std::path::Path) -> Wallpaper {
    let mut wallpaper = Wallpaper::new(WallpaperSource::Path {
        path: FilePath::new(path.to_str().unwrap()).unwrap(),
    });
    wallpaper.playback.fps = FrameRate::new(60).unwrap();
    wallpaper.playback.layer = Layer::Background;
    wallpaper.playback.pause_on_fullscreen = false;
    wallpaper.playback.automute = false;
    wallpaper.playback.audio_processing = false;
    wallpaper.playback.mouse_enabled = false;
    wallpaper.playback.audio_enabled = false;
    wallpaper.presentation.scaling = Scaling::Stretch;
    wallpaper
}
fn copy_fixture(dst: &std::path::Path, color: &str) {
    fn copy(src: &std::path::Path, dst: &std::path::Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &dst.join(entry.file_name()));
            } else {
                std::fs::copy(entry.path(), dst.join(entry.file_name())).unwrap();
            }
        }
    }
    copy(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/authored-size"),
        dst,
    );
    std::fs::write(
        dst.join("shaders/rectangle.frag"),
        format!("void main(){{gl_FragColor=vec4({color},1.0);}}\n"),
    )
    .unwrap();
}
fn wait_event(
    backend: &mut SceneBackend<'_>,
    monitor: &wallpaperengine_app::render::scene_backend::SceneMonitor,
    expected: impl Fn(&BackendEvent) -> bool,
) {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        backend.tick();
        while let Some(event) = backend.poll() {
            if expected(&event) {
                return;
            }
        }
        assert!(
            Instant::now() < until,
            "events timed out; errors={:?} live={}",
            monitor.take_errors(),
            monitor.live_sessions()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn assert_no_native_compile() {
    let address =
        unsafe { libc::dlsym(std::ptr::null_mut(), c"staged_compile_wait_calls".as_ptr()) };
    assert!(!address.is_null(), "preload staged_observer.so");
    let count: unsafe extern "C" fn() -> u32 = unsafe { std::mem::transmute(address) };
    assert_eq!(
        unsafe { count() },
        0,
        "native render-thread compile/link/wait"
    );
}

#[test]
#[ignore = "explicit real Niri product Scene evaluator test"]
fn scene_backend_draws_rust_inherited_visibility() {
    let temp = support::TempDir::new();
    let hidden = temp.0.join("hidden");
    let visible = temp.0.join("visible");
    for (path, show_parent) in [(&hidden, false), (&visible, true)] {
        copy_fixture(path, "254.0/255.0,0.0,0.0");
        let scene = path.join("scene.json");
        let mut input: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&scene).unwrap()).unwrap();
        input["objects"][0]["parent"] = 2.into();
        input["objects"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": 2, "name": "Parent", "solid": true, "visible": show_parent,
            }));
        std::fs::write(scene, serde_json::to_vec(&input).unwrap()).unwrap();
    }
    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(
        vec![
            (hidden.clone(), hidden.clone()),
            (visible.clone(), visible.clone()),
        ],
        60,
    )
    .unwrap();
    let output = OutputId::new(std::env::var("LWE_SCENE_OUTPUT").unwrap()).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        catalog,
        output,
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    monitor.enable_pixel_readback(true);
    for (index, path) in [hidden, visible].iter().enumerate() {
        let session = lease();
        let id = session.id();
        backend.command(BackendCommand::Prepare {
            session: id,
            generation: RequestGeneration(index as u64 + 101),
            wallpaper: Box::new(wallpaper(path)),
        });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Ready { session } if *session == id),
        );
        backend.command(BackendCommand::Mix {
            session: id,
            mix: Mix {
                opacity: 1.,
                gain: 1.,
            },
        });
        backend.command(BackendCommand::Present { session: id });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Presented { session } if *session == id),
        );
        let pixel = monitor.take_frames().last().unwrap().pixel.unwrap();
        if index == 0 {
            assert!(
                pixel[2] > pixel[0],
                "hidden child drew over background: {pixel:?}"
            );
        } else {
            assert_eq!(pixel, [254, 0, 0, 255]);
        }
        backend.command(BackendCommand::Stop { session: id });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Released { session } if *session == id),
        );
    }
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[test]
#[ignore = "explicit nested Niri test of Rust puppet geometry and pose"]
fn scene_backend_draws_rust_puppet_mesh_and_pose() {
    fn copy_project(source: &std::path::Path, target: &std::path::Path) {
        std::fs::create_dir_all(target).unwrap();
        for entry in std::fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            let destination = target.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_project(&entry.path(), &destination);
            } else {
                std::fs::copy(entry.path(), destination).unwrap();
            }
        }
    }

    let project = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/rewrite/fixtures/puppet-effects")
        .canonicalize()
        .unwrap();
    let temp = support::TempDir::new();
    let unskinned = temp.0.join("unskinned");
    copy_project(&project, &unskinned);
    let scene = unskinned.join("scene.json");
    let mut input: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&scene).unwrap()).unwrap();
    for layer in input["objects"][0]["animationlayers"]
        .as_array_mut()
        .unwrap()
    {
        layer["visible"] = false.into();
    }
    std::fs::write(scene, serde_json::to_vec(&input).unwrap()).unwrap();

    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(
        vec![
            (project.clone(), project.clone()),
            (unskinned.clone(), unskinned.clone()),
        ],
        60,
    )
    .unwrap();
    let output = OutputId::new(std::env::var("LWE_SCENE_OUTPUT").unwrap()).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        catalog,
        output,
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    monitor.enable_pixel_readback(true);

    // The monitor reads only (80, 48). The fixture manifest expects clear
    // there after the two layers move the quad right. Hiding both layers
    // keeps it centered and the mirrored half-UV texture must be teal.
    for (index, (path, rgb)) in [(&project, [51, 102, 204]), (&unskinned, [32, 184, 144])]
        .into_iter()
        .enumerate()
    {
        let session = lease();
        let id = session.id();
        backend.command(BackendCommand::Prepare {
            session: id,
            generation: RequestGeneration(index as u64 + 201),
            wallpaper: Box::new(wallpaper(path)),
        });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Ready { session } if *session == id),
        );
        backend.command(BackendCommand::Mix {
            session: id,
            mix: Mix {
                opacity: 1.,
                gain: 1.,
            },
        });
        backend.command(BackendCommand::Present { session: id });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Presented { session } if *session == id),
        );
        let pixel = monitor.take_frames().last().unwrap().pixel.unwrap();
        assert!(
            pixel[..3]
                .iter()
                .zip(rgb)
                .all(|(&actual, expected)| actual.abs_diff(expected) <= 1),
            "{}: expected center {rgb:?}, got {pixel:?}",
            path.display(),
        );
        backend.command(BackendCommand::Stop { session: id });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Released { session } if *session == id),
        );
    }
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

fn capture_nested_scene(path: &std::path::Path) -> Vec<u8> {
    use std::process::Command;

    let status = Command::new("niri")
        .args([
            "msg",
            "action",
            "screenshot-screen",
            "--show-pointer",
            "false",
            "--path",
        ])
        .arg(path)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "nested compositor screenshot request failed"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if path.is_file() {
            let frame = Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(path)
                .args([
                    "-vf",
                    "scale=160:96:flags=neighbor",
                    "-frames:v",
                    "1",
                    "-pix_fmt",
                    "rgb24",
                    "-threads",
                    "1",
                    "-f",
                    "rawvideo",
                    "-",
                ])
                .output()
                .unwrap();
            if frame.status.success() {
                assert_eq!(frame.stdout.len(), 160 * 96 * 3);
                return frame.stdout;
            }
            assert!(
                Instant::now() < deadline,
                "{}",
                String::from_utf8_lossy(&frame.stderr)
            );
        }
        assert!(
            Instant::now() < deadline,
            "nested compositor did not save screenshot"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn nested_scene_output() -> OutputId {
    let output = std::env::var("LWE_SCENE_OUTPUT").expect("isolated Niri output");
    assert_eq!(output, "winit", "use a nested compositor");
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").expect("isolated runtime directory");
    let socket = std::env::var_os("NIRI_SOCKET").expect("isolated Niri socket");
    assert_eq!(
        std::path::Path::new(&socket).parent(),
        Some(std::path::Path::new(&runtime)),
        "screenshot requests must use the nested compositor's socket",
    );
    OutputId::new(output).unwrap()
}

#[test]
#[ignore = "requires isolated nested Niri and ffmpeg for full-frame screenshot"]
fn scene_backend_applies_effect_before_puppet_skin() {
    use std::{fs, path::Path};

    fn copy_project(source: &Path, target: &Path) {
        fs::create_dir_all(target).unwrap();
        for entry in fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            let destination = target.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_project(&entry.path(), &destination);
            } else {
                fs::copy(entry.path(), destination).unwrap();
            }
        }
    }

    let output = nested_scene_output();
    let project = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/rewrite/fixtures/puppet-effects")
        .canonicalize()
        .unwrap();
    let temp = support::TempDir::new();
    let without_effect = temp.0.join("without-effect");
    copy_project(&project, &without_effect);
    let scene = without_effect.join("scene.json");
    let mut input: serde_json::Value = serde_json::from_slice(&fs::read(&scene).unwrap()).unwrap();
    input["objects"][0]["effects"] = serde_json::json!([]);
    fs::write(scene, serde_json::to_vec(&input).unwrap()).unwrap();

    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(
        vec![
            (project.clone(), project.clone()),
            (without_effect.clone(), without_effect.clone()),
        ],
        60,
    )
    .unwrap();
    let (mut backend, monitor) =
        SceneBackend::connect(&service, catalog, output, cpu.clone(), gpu.clone(), None).unwrap();
    for (index, (path, moved_rgb)) in [(&project, [32, 184, 144]), (&without_effect, [224, 80, 32])]
        .into_iter()
        .enumerate()
    {
        let session = lease();
        let id = session.id();
        backend.command(BackendCommand::Prepare {
            session: id,
            generation: RequestGeneration(index as u64 + 301),
            wallpaper: Box::new(wallpaper(path)),
        });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Ready { session } if *session == id),
        );
        backend.command(BackendCommand::Mix {
            session: id,
            mix: Mix {
                opacity: 1.,
                gain: 1.,
            },
        });
        backend.command(BackendCommand::Present { session: id });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Presented { session } if *session == id),
        );

        // Both clip keyframes are identical. The compositor capture can sample
        // any presented frame, and both assertions use that same frame.
        let frame = capture_nested_scene(&temp.0.join(format!("frame-{index}.png")));
        for (x, expected) in [
            (80, [51, 102, 204]),
            (104, moved_rgb),
            (119, moved_rgb),
            (128, [51, 102, 204]),
        ] {
            let start = 3 * (48 * 160 + x);
            let actual = &frame[start..start + 3];
            println!("fixture={index} position=({x},48) rgb={actual:?}");
            assert!(
                actual
                    .iter()
                    .zip(expected)
                    .all(|(&channel, expected)| channel.abs_diff(expected) <= 1),
                "{}: pixel ({x},48) expected {expected:?}, got {actual:?}",
                path.display(),
            );
        }
        backend.command(BackendCommand::Stop { session: id });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Released { session } if *session == id),
        );
    }
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[test]
#[ignore = "requires isolated nested Niri and ffmpeg for full-frame screenshot"]
fn scene_backend_preserves_authored_size_and_parented_text() {
    let output = nested_scene_output();
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/rewrite");
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixtures.join("manifest.json")).unwrap()).unwrap();
    let scenes = ["authored-size", "parented-text"].map(|name| {
        (
            name,
            fixtures.join("fixtures").join(name).canonicalize().unwrap(),
        )
    });
    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(
        scenes
            .iter()
            .map(|(_, path)| (path.clone(), path.clone()))
            .collect(),
        60,
    )
    .unwrap();
    let (mut backend, monitor) =
        SceneBackend::connect(&service, catalog, output, cpu.clone(), gpu.clone(), None).unwrap();
    let temp = support::TempDir::new();

    for (index, (name, path)) in scenes.iter().enumerate() {
        let session = lease();
        let id = session.id();
        backend.command(BackendCommand::Prepare {
            session: id,
            generation: RequestGeneration(index as u64 + 401),
            wallpaper: Box::new(wallpaper(path)),
        });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Ready { session } if *session == id),
        );
        backend.command(BackendCommand::Mix {
            session: id,
            mix: Mix {
                opacity: 1.,
                gain: 1.,
            },
        });
        backend.command(BackendCommand::Present { session: id });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Presented { session } if *session == id),
        );

        let frame = capture_nested_scene(&temp.0.join(format!("{name}.png")));
        let samples = manifest["fixtures"][name]["expected_pixels"]
            .as_array()
            .unwrap();
        assert!(!samples.is_empty());
        let mut mismatches = Vec::new();
        for sample in samples {
            let [x, y]: [usize; 2] = serde_json::from_value(sample["position"].clone()).unwrap();
            let expected: [u8; 3] = serde_json::from_value(sample["rgb"].clone()).unwrap();
            let tolerance = u8::try_from(sample["tolerance"].as_u64().unwrap()).unwrap();
            assert!(x < 160 && y < 96);
            let start = (y * 160 + x) * 3;
            let actual = &frame[start..start + 3];
            println!("{name} position=({x},{y}) rgb={actual:?}");
            if !actual
                .iter()
                .zip(expected)
                .all(|(&a, e)| a.abs_diff(e) <= tolerance)
            {
                mismatches.push(format!("({x},{y}) expected {expected:?}, got {actual:?}"));
            }
        }
        assert!(mismatches.is_empty(), "{name}: {mismatches:?}");
        backend.command(BackendCommand::Stop { session: id });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Released { session } if *session == id),
        );
    }
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[test]
#[ignore = "explicit Niri GL-failure and wall-clock boundary observer"]
fn native_gl_failure_is_local_and_both_scenes_receive_the_same_wall_snapshot() {
    use std::{cell::Cell, rc::Rc};
    use wallpaperengine_app::render::scene_clock::WallClockSnapshot;
    let lookup = |name: &std::ffi::CStr| {
        let pointer = unsafe { libc::dlsym(std::ptr::null_mut(), name.as_ptr()) };
        assert!(!pointer.is_null(), "preload scene_backend_gl.so");
        pointer
    };
    let check: unsafe extern "C" fn(u64, i64, f32, i32) -> u32 =
        unsafe { std::mem::transmute(lookup(c"backend_clock_check")) };
    let inject: unsafe extern "C" fn(u64) =
        unsafe { std::mem::transmute(lookup(c"backend_gl_fail")) };
    let injections: unsafe extern "C" fn() -> u32 =
        unsafe { std::mem::transmute(lookup(c"backend_gl_injections")) };
    let destroy_inject: unsafe extern "C" fn(u64) =
        unsafe { std::mem::transmute(lookup(c"backend_destroy_gl_fail")) };
    let destroy_injections: unsafe extern "C" fn() -> u32 =
        unsafe { std::mem::transmute(lookup(c"backend_destroy_gl_injections")) };
    let temp = support::TempDir::new();
    let red = temp.0.join("red");
    let blue = temp.0.join("blue");
    copy_fixture(&red, "254.0/255.0,0.0,0.0");
    copy_fixture(&blue, "0.0,0.0,254.0/255.0");
    let cpu = Budget::default();
    let gpu = Budget::new(1 << 30).unwrap();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(
        vec![(red.clone(), red.clone()), (blue.clone(), blue.clone())],
        60,
    )
    .unwrap();
    let output = OutputId::new(std::env::var("LWE_SCENE_OUTPUT").unwrap()).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        catalog,
        output,
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    let wall = Rc::new(Cell::new(WallClockSnapshot::new(-123, 0.25).unwrap()));
    let source = wall.clone();
    backend.set_wall_clock(move || Ok(source.get()));
    monitor.enable_pixel_readback(true);
    let a = lease();
    let b = lease();
    for (id, generation, path) in [(a.id(), 101, &red), (b.id(), 102, &blue)] {
        backend.command(BackendCommand::Prepare {
            session: id,
            generation: RequestGeneration(generation),
            wallpaper: Box::new(wallpaper(path)),
        });
        wait_event(
            &mut backend,
            &monitor,
            |e| matches!(e,BackendEvent::Ready{session} if *session==id),
        );
        assert_eq!(
            unsafe { check(generation, -123, 0.25, 1) },
            0,
            "attach wall snapshot"
        );
        if id == a.id() {
            backend.command(BackendCommand::Mix {
                session: id,
                mix: Mix {
                    opacity: 1.,
                    gain: 1.,
                },
            });
        }
    }
    for (ms, day) in [(2_000_000_000_000, 0.75), (-456, 0.125)] {
        wall.set(WallClockSnapshot::new(ms, day).unwrap());
        backend.tick();
        for generation in [101, 102] {
            assert_eq!(
                unsafe { check(generation, ms, day, 0) },
                0,
                "same-tick frame wall snapshot"
            );
        }
    }
    backend.command(BackendCommand::Mix {
        session: a.id(),
        mix: Mix {
            opacity: 0.5,
            gain: 0.5,
        },
    });
    backend.command(BackendCommand::Mix {
        session: b.id(),
        mix: Mix {
            opacity: 0.5,
            gain: 0.5,
        },
    });
    unsafe { inject(102) };
    backend.tick();
    assert!(matches!(backend.poll(),Some(BackendEvent::Failed{session}) if session==b.id()));
    assert_eq!(unsafe { injections() }, 1);
    assert!(
        monitor.take_output_changes().is_empty(),
        "ordinary GL error retired healthy output"
    );
    backend.command(BackendCommand::Mix {
        session: a.id(),
        mix: Mix {
            opacity: 1.,
            gain: 1.,
        },
    });
    unsafe { destroy_inject(102) };
    backend.command(BackendCommand::Stop { session: b.id() });
    backend.tick();
    assert_eq!(unsafe { destroy_injections() }, 1);
    assert!(
        !matches!(backend.poll(), Some(BackendEvent::Failed { session }) if session == a.id()),
        "B destroy GL error was attributed to healthy A"
    );
    assert!(
        monitor.take_output_changes().is_empty(),
        "B destroy GL error retired healthy output"
    );
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Released{session} if *session==b.id()),
    );
    backend.command(BackendCommand::Present { session: a.id() });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Presented{session} if *session==a.id()),
    );
    assert_eq!(
        monitor.take_frames().last().unwrap().pixel,
        Some([254, 0, 0, 255])
    );
    backend.command(BackendCommand::Stop { session: a.id() });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Released{session} if *session==a.id()),
    );
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
    assert_no_native_compile();
    println!(
        "PASS GL_failure_local_old_recovered=1 destroy_error_local_old_continues=1 wall_attach_and_two_scene_tick=1 negative_epoch_and_clock_correction=1"
    );
}

#[test]
#[ignore = "explicit real Niri small-surface test"]
fn two_scene_pixels_present_gate_and_release_use_real_backend() {
    let temp = support::TempDir::new();
    let red = temp.0.join("red");
    let blue = temp.0.join("blue");
    copy_fixture(&red, "254.0/255.0,0.0,0.0");
    copy_fixture(&blue, "0.0,0.0,254.0/255.0");
    let cpu = Budget::default();
    let gpu = Budget::new(1 << 30).unwrap();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(
        vec![(red.clone(), red.clone()), (blue.clone(), blue.clone())],
        60,
    )
    .unwrap();
    let output = std::env::var("LWE_SCENE_OUTPUT").expect("set output connector explicitly");
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        catalog,
        OutputId::new(output).unwrap(),
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    monitor.enable_pixel_readback(true);
    let a = lease();
    let b = lease();
    let c = lease();
    backend.command(BackendCommand::Prepare {
        session: a.id(),
        generation: RequestGeneration(1),
        wallpaper: Box::new(wallpaper(&red)),
    });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e, BackendEvent::Ready {session} if *session == a.id()),
    );
    backend.command(BackendCommand::Mix {
        session: a.id(),
        mix: Mix {
            opacity: 1.,
            gain: 1.,
        },
    });
    backend.command(BackendCommand::Present { session: a.id() });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Presented {session} if *session==a.id()),
    );
    assert_eq!(
        monitor.take_frames().last().unwrap().pixel,
        Some([254, 0, 0, 255])
    );
    backend.command(BackendCommand::Prepare {
        session: b.id(),
        generation: RequestGeneration(2),
        wallpaper: Box::new(wallpaper(&blue)),
    });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e, BackendEvent::Ready {session} if *session == b.id()),
    );
    let frames = monitor.take_frames();
    assert!(
        frames.iter().all(|f| f.pixel == Some([254, 0, 0, 255])),
        "old frame changed during prepare"
    );
    backend.command(BackendCommand::Prepare {
        session: c.id(),
        generation: RequestGeneration(3),
        wallpaper: Box::new(wallpaper(&red)),
    });
    assert!(matches!(backend.poll(),Some(BackendEvent::Failed{session}) if session==c.id()));
    assert!(matches!(backend.poll(),Some(BackendEvent::Released{session}) if session==c.id()));
    for (old, new, pixel) in [(0.5, 0.5, [127, 0, 127, 255]), (0., 1., [0, 0, 254, 255])] {
        backend.command(BackendCommand::Mix {
            session: a.id(),
            mix: Mix {
                opacity: old,
                gain: old,
            },
        });
        backend.command(BackendCommand::Mix {
            session: b.id(),
            mix: Mix {
                opacity: new,
                gain: new,
            },
        });
        backend.tick();
        let frames = monitor.take_frames();
        assert_eq!(frames.last().unwrap().pixel, Some(pixel));
    }
    backend.command(BackendCommand::Present { session: b.id() });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Presented {session} if *session==b.id()),
    );
    let frames = monitor.take_frames();
    assert!(frames.last().unwrap().presented);
    backend.command(BackendCommand::Present { session: b.id() });
    backend.tick();
    assert!(
        !monitor.take_frames().last().unwrap().presented,
        "immediate swap should be gated"
    );
    assert!(
        !matches!(backend.poll(), Some(BackendEvent::Presented { .. })),
        "false swap acknowledged final frame"
    );
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Presented {session} if *session==b.id()),
    );
    backend.command(BackendCommand::Stop { session: a.id() });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Released {session} if *session==a.id()),
    );
    let limited = lease();
    let previous_limit = gpu.limit();
    gpu.set_limit(gpu.used()).unwrap();
    backend.command(BackendCommand::Prepare {
        session: limited.id(),
        generation: RequestGeneration(4),
        wallpaper: Box::new(wallpaper(&red)),
    });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Released {session} if *session==limited.id()),
    );
    assert_eq!(
        monitor.take_frames().last().unwrap().pixel,
        Some([0, 0, 254, 255])
    );
    assert!(
        !monitor.take_errors().is_empty(),
        "budget exhaustion must fail explicitly"
    );
    gpu.set_limit(previous_limit).unwrap();
    let cancelled = lease();
    backend.command(BackendCommand::Prepare {
        session: cancelled.id(),
        generation: RequestGeneration(5),
        wallpaper: Box::new(wallpaper(&red)),
    });
    backend.command(BackendCommand::Stop {
        session: cancelled.id(),
    });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Released {session} if *session==cancelled.id()),
    );
    assert_eq!(
        monitor.take_frames().last().unwrap().pixel,
        Some([0, 0, 254, 255])
    );
    monitor.resize_smoke((192, 112));
    for _ in 0..12 {
        backend.tick();
        std::thread::sleep(Duration::from_millis(3));
    }
    assert_eq!(
        monitor.take_frames().last().unwrap().pixel,
        Some([0, 0, 254, 255])
    );
    monitor.close_surface();
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Released {session} if *session==b.id()),
    );
    assert_eq!(gpu.used(), 0);
    monitor.reopen_surface();
    backend.tick();
    let reopened = lease();
    backend.command(BackendCommand::Prepare {
        session: reopened.id(),
        generation: RequestGeneration(6),
        wallpaper: Box::new(wallpaper(&red)),
    });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Ready {session} if *session==reopened.id()),
    );
    backend.command(BackendCommand::Mix {
        session: reopened.id(),
        mix: Mix {
            opacity: 1.,
            gain: 1.,
        },
    });
    backend.command(BackendCommand::Present {
        session: reopened.id(),
    });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Presented {session} if *session==reopened.id()),
    );
    assert_eq!(
        monitor.take_frames().last().unwrap().pixel,
        Some([254, 0, 0, 255])
    );
    backend.command(BackendCommand::Stop {
        session: reopened.id(),
    });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e,BackendEvent::Released {session} if *session==reopened.id()),
    );
    assert_eq!(monitor.max_live_sessions(), 2);
    assert_eq!(monitor.live_sessions(), 0);
    monitor.close_surface();
    backend.tick();
    assert_eq!(gpu.used(), 0);
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_no_native_compile();
    println!(
        "PASS real_scene_pixels_endpoints_and_midpoint=1 old_frame_during_prepare=1 two_slot_limit=1 actual_swap=1 false_swap_held=1 budget_old_preserved=1 early_cancel_receipt=1 resize=1 synthetic_reopen=1 released_cpu_gpu=1 native_compile_link_wait=0"
    );
}

#[test]
#[ignore = "explicit real Niri socket/SettingsExecution/Transition probe"]
fn socket_scene_select_stop_and_prepare_failure_preserve_real_output() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };
    use wallpaperengine_app::daemon::{Endpoint, Server, SettingsExecution};
    use wallpaperengine_app::render::scene_backend::OutputChange;
    use wallpaperengine_runtime::settings::SettingsStore;
    let temp = support::TempDir::new();
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let red = temp.0.join("red");
    let blue = temp.0.join("blue");
    let broken = temp.0.join("broken");
    copy_fixture(&red, "254.0/255.0,0.0,0.0");
    copy_fixture(&blue, "0.0,0.0,254.0/255.0");
    copy_fixture(&broken, "0.0,1.0,0.0");
    let catalog = SceneCatalog::load(
        vec![
            (red.clone(), red.clone()),
            (blue.clone(), blue.clone()),
            (broken.clone(), broken.clone()),
        ],
        60,
    )
    .unwrap();
    // This project was supported at catalog construction but now fails actual prepare.
    std::fs::write(broken.join("scene.json"), "invalid JSON").unwrap();
    let output = OutputId::new(std::env::var("LWE_SCENE_OUTPUT").unwrap()).unwrap();
    let endpoint = Endpoint::new(&temp.0, "scene-backend").unwrap();
    let thread_endpoint = endpoint.clone();
    let settings = temp.0.join("settings");
    let thread_settings = settings.clone();
    let thread_output = output.clone();
    let finished = Arc::new(AtomicBool::new(false));
    let stop = finished.clone();
    let (ready_send, ready) = mpsc::channel();
    let owner = std::thread::spawn(move || {
        let cpu = Budget::default();
        let gpu = Budget::new(1 << 30).unwrap();
        let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
        let (backend, monitor) = SceneBackend::connect(
            &service,
            catalog,
            thread_output.clone(),
            cpu.clone(),
            gpu.clone(),
            Some((160, 96)),
        )
        .unwrap();
        monitor.enable_pixel_readback(true);
        let execution = SettingsExecution::new(
            thread_output,
            SettingsStore::open(&thread_settings).unwrap(),
            backend,
        )
        .unwrap();
        let mut server = Server::with_execution(&thread_endpoint, execution).unwrap();
        ready_send.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        let mut frames = vec![];
        let mut max_tick = Duration::ZERO;
        while !stop.load(Ordering::Acquire) {
            assert!(Instant::now() < until, "server deadline");
            let before = Instant::now();
            server.tick().unwrap();
            max_tick = max_tick.max(before.elapsed());
            for change in monitor.take_output_changes() {
                match change {
                    OutputChange::Lost => server.notify_outputs_lost(),
                    OutputChange::Reconnected => server.notify_outputs_reconnected(),
                }
            }
            frames.extend(monitor.take_frames());
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(monitor.live_sessions(), 0);
        let errors = monitor.take_errors();
        let max_live = monitor.max_live_sessions();
        drop(server);
        drop(service);
        assert_eq!(cpu.used(), 0);
        assert_eq!(gpu.used(), 0);
        (frames, errors, max_live, max_tick)
    });
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
    let mut client = wallpaperengine_protocol::client::Client::connect(
        endpoint.socket(),
        Duration::from_secs(10),
    )
    .unwrap();
    client
        .send(
            RequestId::new("lease").unwrap(),
            None,
            Operation::AcquireClient {},
        )
        .unwrap();
    let Message::Reply {
        result: QueryResult::Client { lease, .. },
        ..
    } = client.receive().unwrap()
    else {
        panic!()
    };
    let scope = lease.scope;
    for n in 0..100 {
        client
            .send(
                RequestId::new(format!("status-{n}")).unwrap(),
                None,
                Operation::Status {},
            )
            .unwrap();
        if matches!(client.receive().unwrap(),Message::Reply{result:QueryResult::Status{snapshot},..} if !snapshot.outputs.is_empty())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    let mut max_status = Duration::ZERO;
    let mut run = |id: &str, operation: Operation| {
        client
            .send(RequestId::new(id).unwrap(), Some(scope.clone()), operation)
            .unwrap();
        let mut accepted = false;
        let mut n = 0;
        let mut probes = std::collections::BTreeMap::new();
        loop {
            match client.receive().unwrap() {
                Message::Accepted { .. } => {
                    accepted = true;
                }
                Message::Completed { outcome, .. } => {
                    assert!(accepted);
                    break outcome;
                }
                Message::Rejected { error, .. } => panic!("operation rejected: {error:?}"),
                Message::Reply { id, .. } => {
                    if let Some(sent) = probes.remove(id.as_str()) {
                        max_status = max_status.max(Instant::now().duration_since(sent));
                    }
                }
                other => panic!("unexpected {other:?}"),
            }
            n += 1;
            let before = Instant::now();
            let probe_id = format!("{id}-status-{n}");
            probes.insert(probe_id.clone(), before);
            client
                .send(
                    RequestId::new(probe_id).unwrap(),
                    None,
                    Operation::Status {},
                )
                .unwrap();
            // Status probes are processed by the same owner loop while preparing/fading.
        }
    };
    let select = |path: &std::path::Path| Operation::Select {
        target: SelectionTarget::Independent {
            outputs: vec![output.clone()],
        },
        wallpaper: wallpaper(path),
    };
    assert!(matches!(
        run("red", select(&red)),
        TerminalOutcome::Success { .. }
    ));
    assert!(matches!(
        run("blue", select(&blue)),
        TerminalOutcome::Success { .. }
    ));
    assert!(matches!(
        run("broken", select(&broken)),
        TerminalOutcome::Failed { .. }
    ));
    assert!(matches!(
        run(
            "stop",
            Operation::Stop {
                targets: Targets::Outputs {
                    outputs: vec![output.clone()]
                }
            }
        ),
        TerminalOutcome::Success { .. }
    ));
    finished.store(true, Ordering::Release);
    let (frames, errors, max_live, max_tick) = owner.join().unwrap();
    assert!(max_live <= 2);
    assert!(
        !errors.is_empty(),
        "native broken prepare must report diagnostic"
    );
    assert!(
        frames
            .iter()
            .any(|f| f.presented && f.pixel == Some([254, 0, 0, 255]))
    );
    assert!(
        frames
            .iter()
            .any(|f| f.presented && f.pixel == Some([0, 0, 254, 255]))
    );
    let mixed: Vec<_> = frames
        .iter()
        .filter(|f| {
            f.presented
                && f.mixes.len() == 2
                && f.mixes[0].1.opacity > 0.
                && f.mixes[1].1.opacity > 0.
        })
        .collect();
    if std::env::var_os("LWE_SCENE_FRAME_TRACE").is_some() {
        eprintln!("frames={frames:#?} errors={errors:?}");
    }
    assert!(!mixed.is_empty(), "no presented transition frames");
    for frame in &mixed {
        assert_eq!(frame.mixes[0].1.opacity, frame.mixes[0].1.gain);
        assert_eq!(frame.mixes[1].1.opacity, frame.mixes[1].1.gain);
    }
    let first_mixed = frames
        .iter()
        .position(|f| f.presented && f.mixes.len() == 2 && f.mixes[1].1.opacity > 0.)
        .unwrap();
    let start = frames[..first_mixed]
        .iter()
        .rfind(|f| f.presented && f.pixel == Some([254, 0, 0, 255]))
        .unwrap()
        .at;
    let end = frames[first_mixed..]
        .iter()
        .find(|f| f.presented && f.pixel == Some([0, 0, 254, 255]))
        .unwrap()
        .at;
    let fade_ms = end.duration_since(start).as_secs_f64() * 1000.;
    let snapshot = SettingsStore::open(&settings).unwrap().read().unwrap();
    assert_eq!(
        snapshot.assignments[&output].wallpaper.source,
        WallpaperSource::Path {
            path: FilePath::new(blue.to_str().unwrap()).unwrap()
        }
    );
    assert_no_native_compile();
    println!(
        "PASS socket_settings_transition_select_stop=1 real_mix_frames={} presented_frame_tick_span_ms={fade_ms} max_owner_tick_ms={} status_roundtrip_ms={} errors={errors:?}",
        mixed.len(),
        max_tick.as_secs_f64() * 1000.,
        max_status.as_secs_f64() * 1000.
    );
}

#[test]
fn limited_scene_catalog_rejects_unknown_sources_and_unsupported_options_before_admission() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/rewrite/fixtures/authored-size")
        .canonicalize()
        .unwrap();
    let catalog = SceneCatalog::load(vec![(root.clone(), root.clone())], 60).unwrap();
    let mut wallpaper = Wallpaper::new(WallpaperSource::Path {
        path: FilePath::new(root.to_str().unwrap()).unwrap(),
    });
    assert!(
        !catalog.supports(&wallpaper),
        "legacy defaults need capabilities absent from this backend"
    );
    wallpaper.playback.fps = FrameRate::new(60).unwrap();
    wallpaper.playback.layer = Layer::Background;
    wallpaper.playback.pause_on_fullscreen = false;
    wallpaper.playback.automute = false;
    wallpaper.playback.audio_processing = false;
    wallpaper.playback.mouse_enabled = false;
    wallpaper.presentation.scaling = Scaling::Stretch;
    assert!(catalog.supports(&wallpaper));
    let supported = wallpaper.clone();
    wallpaper
        .playback
        .fullscreen_pause_ignore_app_ids
        .push("test".into());
    assert!(!catalog.supports(&wallpaper));
    wallpaper = supported.clone();
    wallpaper.source = WallpaperSource::Path {
        path: FilePath::new("/unknown/scene").unwrap(),
    };
    assert!(!catalog.supports(&wallpaper));
    wallpaper = supported.clone();
    wallpaper.playback.particles_enabled = false;
    assert!(!catalog.supports(&wallpaper));
    wallpaper = supported;
    wallpaper.presentation.clamp = Clamp::Repeat;
    assert!(!catalog.supports(&wallpaper));
}

#[test]
fn dynamic_catalog_accepts_unregistered_absolute_inputs_without_io() {
    let catalog = SceneCatalog::dynamic(30).unwrap();
    let mut value = wallpaper(std::path::Path::new("/missing/project"));
    value.playback.fps = FrameRate::new(30).unwrap();
    value.assets_override = Some(FilePath::new("/missing/assets").unwrap());
    assert!(catalog.supports(&value));
    value.raw_properties.push(RawProperty {
        name: PropertyName::new("color").unwrap(),
        value: "1".into(),
    });
    assert!(!catalog.supports(&value));
    value.raw_properties.clear();
    value.source = WallpaperSource::Path {
        path: FilePath::new("relative/project").unwrap(),
    };
    assert!(!catalog.supports(&value));
}

#[test]
fn product_catalog_accepts_audio_with_other_restrictions_preserved() {
    let catalog = SceneCatalog::dynamic(30).unwrap();
    let mut value = wallpaper(std::path::Path::new("/missing/project"));
    value.playback.fps = FrameRate::new(30).unwrap();
    value.assets_override = Some(FilePath::new("/missing/assets").unwrap());
    value.playback.audio_enabled = true;
    assert!(
        catalog.supports(&value),
        "managed product path supports audio"
    );
    value.playback.audio_enabled = false;
    assert!(catalog.supports(&value));
}

#[test]
#[ignore = "explicit nested Niri present pacing test"]
fn product_present_cadence_changes_with_visible_wallpaper_fps() {
    let temp = support::TempDir::new();
    let red = temp.0.join("red");
    let blue = temp.0.join("blue");
    copy_fixture(&red, "254.0/255.0,0.0,0.0");
    copy_fixture(&blue, "0.0,0.0,254.0/255.0");
    let cpu = Budget::default();
    let gpu = Budget::new(1 << 30).unwrap();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        SceneCatalog::product(),
        OutputId::new(std::env::var("LWE_SCENE_OUTPUT").unwrap()).unwrap(),
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    let a = lease();
    let b = lease();
    for (lease, path, fps) in [(&a, &red, 30), (&b, &blue, 60)] {
        let mut w = wallpaper(path);
        w.playback.fps = FrameRate::new(fps).unwrap();
        w.assets_override = Some(FilePath::new(path.to_str().unwrap()).unwrap());
        backend.command(BackendCommand::Prepare {
            session: lease.id(),
            generation: RequestGeneration(fps.into()),
            wallpaper: Box::new(w),
        });
        wait_event(
            &mut backend,
            &monitor,
            |e| matches!(e, BackendEvent::Ready { session } if *session == lease.id()),
        );
        if fps == 30 {
            backend.command(BackendCommand::Mix {
                session: lease.id(),
                mix: Mix {
                    opacity: 1.,
                    gain: 1.,
                },
            });
            backend.command(BackendCommand::Present {
                session: lease.id(),
            });
            wait_event(
                &mut backend,
                &monitor,
                |e| matches!(e, BackendEvent::Presented { session } if *session == lease.id()),
            );
        }
    }
    let measure = |backend: &mut SceneBackend<'_>, old, new, name| {
        for (session, opacity) in [(a.id(), old), (b.id(), new)] {
            backend.command(BackendCommand::Mix {
                session,
                mix: Mix {
                    opacity,
                    gain: opacity,
                },
            });
        }
        monitor.take_frames();
        let mut timestamps = Vec::new();
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            backend.tick();
            timestamps.extend(
                monitor
                    .take_frames()
                    .into_iter()
                    .filter(|f| f.presented)
                    .map(|f| f.at),
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let intervals: Vec<_> = timestamps.windows(2).skip(1).map(|p| p[1] - p[0]).collect();
        let short = intervals
            .iter()
            .filter(|v| **v < Duration::from_millis(31))
            .count();
        eprintln!(
            "{name}: presented={} intervals_below_31ms={short} min={:?}",
            timestamps.len(),
            intervals.iter().min()
        );
        assert!(intervals.len() >= 15, "{name}: insufficient samples");
        short
    };
    assert_eq!(measure(&mut backend, 1., 0., "30 visible, 60 ready"), 0);
    assert!(measure(&mut backend, 0.5, 0.5, "30+60 visible") > 0);
    assert_eq!(measure(&mut backend, 1., 0., "30 visible after mix"), 0);
    for session in [a.id(), b.id()] {
        backend.command(BackendCommand::Stop { session });
        wait_event(
            &mut backend,
            &monitor,
            |e| matches!(e, BackendEvent::Released { session: released } if *released == session),
        );
    }
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[test]
#[ignore = "explicit real Niri small-surface initialization failure test"]
fn compositor_initialization_failure_releases_and_next_select_can_retry() {
    let temp = support::TempDir::new();
    let red = temp.0.join("red");
    copy_fixture(&red, "254.0/255.0,0.0,0.0");
    let cpu = Budget::default();
    let gpu = Budget::new(1 << 30).unwrap();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(vec![(red.clone(), red.clone())], 60).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        catalog,
        OutputId::new(std::env::var("LWE_SCENE_OUTPUT").unwrap()).unwrap(),
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    let a = lease();
    backend.command(BackendCommand::Prepare {
        session: a.id(),
        generation: RequestGeneration(901),
        wallpaper: Box::new(wallpaper(&red)),
    });
    // Existing admitted CPU ownership remains charged. New compositor artifact
    // reservation must fail without inventing a disconnect or relaxing budgets.
    cpu.set_limit(1).unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    let mut failed = false;
    let mut released = false;
    while !released {
        backend.tick();
        while let Some(event) = backend.poll() {
            match event {
                BackendEvent::Failed { session } if session == a.id() => failed = true,
                BackendEvent::Released { session } if session == a.id() => {
                    assert!(failed, "Released preceded Failed");
                    released = true;
                }
                BackendEvent::OutputsLost | BackendEvent::OwnerLost => {
                    panic!("ordinary initialization failure became output/owner loss")
                }
                _ => {}
            }
        }
        assert!(
            Instant::now() < until,
            "cleanup timeout: {:?}",
            monitor.take_errors()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!backend.restart_required());
    assert_eq!(
        cpu.used(),
        0,
        "CPU initial request cleanup must precede release"
    );
    assert_eq!(
        gpu.used(),
        0,
        "partial compositor group cleanup must precede release"
    );
    cpu.set_limit(2 << 30).unwrap();
    let b = lease();
    backend.command(BackendCommand::Prepare {
        session: b.id(),
        generation: RequestGeneration(902),
        wallpaper: Box::new(wallpaper(&red)),
    });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Ready { session } if *session == b.id()),
    );
    backend.command(BackendCommand::Stop { session: b.id() });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Released { session } if *session == b.id()),
    );
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[test]
#[ignore = "explicit real Niri small-surface product idle teardown test"]
fn product_stop_and_initial_load_failure_remove_surface_until_next_select() {
    let temp = support::TempDir::new();
    let red = temp.0.join("red");
    copy_fixture(&red, "254.0/255.0,0.0,0.0");
    let cpu = Budget::default();
    let gpu = Budget::new(1 << 30).unwrap();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        SceneCatalog::dynamic(30).unwrap(),
        OutputId::new(std::env::var("LWE_SCENE_OUTPUT").unwrap()).unwrap(),
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    let make = |path: &std::path::Path| {
        let mut w = wallpaper(path);
        w.playback.fps = FrameRate::new(30).unwrap();
        w.playback.audio_enabled = false;
        w.assets_override = Some(FilePath::new(red.to_str().unwrap()).unwrap());
        w
    };
    let rejected = lease();
    let mut audible = make(&red);
    audible.playback.audio_enabled = true;
    assert!(!backend.supports(&Operation::Select {
        target: SelectionTarget::Independent {
            outputs: vec![OutputId::new(std::env::var("LWE_SCENE_OUTPUT").unwrap()).unwrap()]
        },
        wallpaper: audible.clone(),
    }));
    backend.command(BackendCommand::Prepare {
        session: rejected.id(),
        generation: RequestGeneration(910),
        wallpaper: Box::new(audible),
    });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e, BackendEvent::Failed { session } if *session == rejected.id()),
    );
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e, BackendEvent::Released { session } if *session == rejected.id()),
    );
    assert_eq!(
        service.stats().conversions,
        0,
        "missing audio owner rejected before native preparation"
    );
    assert_eq!(monitor.live_sessions(), 0);
    let a = lease();
    backend.command(BackendCommand::Prepare {
        session: a.id(),
        generation: RequestGeneration(911),
        wallpaper: Box::new(make(&red.join("missing"))),
    });
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e, BackendEvent::Failed { session } if *session == a.id()),
    );
    wait_event(
        &mut backend,
        &monitor,
        |e| matches!(e, BackendEvent::Released { session } if *session == a.id()),
    );
    assert!(
        monitor.take_frames().iter().all(|frame| !frame.presented),
        "initial failed material presented an empty background"
    );
    assert!(
        !backend.has_surface(),
        "failed first selection left a background surface"
    );
    for generation in [912, 913] {
        let b = lease();
        backend.command(BackendCommand::Prepare {
            session: b.id(),
            generation: RequestGeneration(generation),
            wallpaper: Box::new(make(&red)),
        });
        wait_event(
            &mut backend,
            &monitor,
            |e| matches!(e, BackendEvent::Ready { session } if *session == b.id()),
        );
        let preparing_frames = monitor.take_frames();
        assert!(!preparing_frames.is_empty());
        assert!(
            preparing_frames.iter().any(|frame| frame.mixes.is_empty()),
            "fixture must observe preparation before a live frame exists"
        );
        assert!(
            preparing_frames.iter().any(|frame| !frame.mixes.is_empty()
                && frame.mixes.iter().all(|(_, mix)| mix.opacity == 0.)),
            "fixture must observe zero-opacity Ready"
        );
        assert!(
            preparing_frames.iter().all(|frame| !frame.presented),
            "zero-opacity Ready frame was presented"
        );
        assert!(backend.has_surface());
        backend.command(BackendCommand::Mix {
            session: b.id(),
            mix: Mix {
                opacity: 1.,
                gain: 1.,
            },
        });
        backend.command(BackendCommand::Present { session: b.id() });
        wait_event(
            &mut backend,
            &monitor,
            |e| matches!(e, BackendEvent::Presented { session } if *session == b.id()),
        );
        assert!(monitor.take_frames().iter().any(|frame| frame.presented));

        backend.command(BackendCommand::Stop { session: b.id() });
        wait_event(
            &mut backend,
            &monitor,
            |e| matches!(e, BackendEvent::Released { session } if *session == b.id()),
        );
        assert!(
            !backend.has_surface(),
            "Stop receipt preceded surface teardown"
        );
        monitor.take_frames();
        for _ in 0..10 {
            backend.tick();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            monitor.take_frames().is_empty(),
            "idle backend kept rendering"
        );
        assert_eq!(gpu.used(), 0);
    }
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[test]
fn catalog_accepts_web_and_rejects_video_without_changing_options() {
    let temp = support::TempDir::new();
    let web = temp.0.join("web");
    let assets = temp.0.join("assets");
    std::fs::create_dir(&web).unwrap();
    std::fs::create_dir(&assets).unwrap();
    std::fs::write(
        web.join("project.json"),
        r#"{"type":"web","title":"Web","file":"page/main.html"}"#,
    )
    .unwrap();
    let catalog = SceneCatalog::load(vec![(web.clone(), assets.clone())], 60).unwrap();
    assert!(catalog.supports(&wallpaper(&web)));
    std::fs::write(
        web.join("project.json"),
        r#"{"type":"video","title":"Video","file":"movie.mp4"}"#,
    )
    .unwrap();
    assert!(SceneCatalog::load(vec![(web, assets)], 60).is_err());
}
