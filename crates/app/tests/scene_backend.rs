use std::{
    ffi::CString,
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
    time::{Duration, Instant},
};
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
        let project = path.join("project.json");
        let mut metadata: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&project).unwrap()).unwrap();
        metadata["general"]["properties"]["tint"] = serde_json::json!({
            "type": "slider", "value": 254.0 / 255.0, "min": 0.0, "max": 1.0
        });
        metadata["general"]["properties"]["clear"] = serde_json::json!({
            "type": "color", "value": "#3366cc"
        });
        metadata["file"] = serde_json::json!("alternate-scene.json");
        std::fs::write(project, serde_json::to_vec(&metadata).unwrap()).unwrap();
        let material = path.join("materials/rectangle.json");
        let mut metadata: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&material).unwrap()).unwrap();
        metadata["passes"][0]["constantshadervalues"]["tint"] =
            serde_json::json!({"value": 0.0, "user": "tint"});
        std::fs::write(material, serde_json::to_vec(&metadata).unwrap()).unwrap();
        std::fs::write(
            path.join("shaders/rectangle.frag"),
            "uniform float g_Tint; // { \"material\": \"tint\", \"default\": 0.0 }\n\
             void main() { gl_FragColor = vec4(g_Tint, 0.0, 0.0, 1.0); }\n",
        )
        .unwrap();
        let scene = path.join("scene.json");
        let mut input: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&scene).unwrap()).unwrap();
        input["general"]["clearcolor"] = serde_json::json!({
            "value": "0 0 0", "user": "clear"
        });
        input["objects"][0]["parent"] = 2.into();
        input["objects"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": 2, "name": "Parent", "solid": true, "visible": show_parent,
            }));
        std::fs::write(
            path.join("alternate-scene.json"),
            serde_json::to_vec(&input).unwrap(),
        )
        .unwrap();
        std::fs::remove_file(scene).unwrap();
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
        let project_reads = watch_reads(&path.join("project.json"));
        let scene_reads = watch_reads(&path.join("alternate-scene.json"));
        let model_reads = watch_reads(&path.join("models/rectangle.json"));
        let material_reads = watch_reads(&path.join("materials/rectangle.json"));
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
            assert_eq!(pixel, [51, 102, 204, 255]);
        } else {
            assert_eq!(pixel, [254, 0, 0, 255]);
            let request = RequestKey {
                scope: ClientScope {
                    boot_id: BootId::new("material-test").unwrap(),
                    client_id: ClientId::new("fixture").unwrap(),
                },
                request_id: RequestId::new("tint").unwrap(),
            };
            backend.command(BackendCommand::SetProperty {
                session: id,
                request: request.clone(),
                property: RawProperty {
                    name: PropertyName::new("tint").unwrap(),
                    value: "0.5".into(),
                },
            });
            wait_event(
                &mut backend,
                &monitor,
                |event| matches!(event, BackendEvent::PropertyUpdated { request: reply, result: Ok(()) } if reply == &request),
            );
            monitor.take_frames();
            backend.command(BackendCommand::Present { session: id });
            wait_event(
                &mut backend,
                &monitor,
                |event| matches!(event, BackendEvent::Presented { session } if *session == id),
            );
            let pixel = monitor.take_frames().last().unwrap().pixel.unwrap();
            assert!(
                pixel[0].abs_diff(128) <= 1 && pixel[1..] == [0, 0, 255],
                "{pixel:?}"
            );
        }
        backend.command(BackendCommand::Stop { session: id });
        wait_event(
            &mut backend,
            &monitor,
            |event| matches!(event, BackendEvent::Released { session } if *session == id),
        );
        assert_eq!(count_opens(&model_reads), 1, "Model reads during playback");
        assert_eq!(
            count_opens(&project_reads),
            1,
            "Project reads during playback"
        );
        assert_eq!(count_opens(&scene_reads), 1, "Scene reads during playback");
        assert_eq!(
            count_opens(&material_reads),
            1,
            "Material reads during playback"
        );
    }
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[test]
#[ignore = "explicit nested Niri test of Rust scene dependency order"]
fn scene_backend_draws_dependencies_before_their_authored_consumers() {
    let temp = support::TempDir::new();
    let project = temp.0.join("dependency-order");
    copy_fixture(&project, "1.0,0.0,0.0");
    let scene_path = project.join("scene.json");
    let mut input: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&scene_path).unwrap()).unwrap();
    let objects = input["objects"].as_array_mut().unwrap();
    let mut dependency = objects[0].clone();
    objects[0]["dependencies"] = serde_json::json!([1, 999, 2]);
    dependency["id"] = 2.into();
    dependency["name"] = "Dependency".into();
    dependency["image"] = "models/dependency.json".into();
    objects.push(dependency);
    std::fs::write(&scene_path, serde_json::to_vec(&input).unwrap()).unwrap();
    for (path, value) in [
        (
            "models/dependency.json",
            serde_json::json!({"material":"materials/dependency.json"}),
        ),
        ("materials/dependency.json", {
            let mut material: serde_json::Value = serde_json::from_slice(
                &std::fs::read(project.join("materials/rectangle.json")).unwrap(),
            )
            .unwrap();
            material["passes"][0]["shader"] = "dependency".into();
            material
        }),
    ] {
        std::fs::write(project.join(path), serde_json::to_vec(&value).unwrap()).unwrap();
    }
    std::fs::copy(
        project.join("shaders/rectangle.vert"),
        project.join("shaders/dependency.vert"),
    )
    .unwrap();
    std::fs::write(
        project.join("shaders/dependency.frag"),
        "void main(){gl_FragColor=vec4(0.0,1.0,0.0,1.0);}",
    )
    .unwrap();

    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(vec![(project.clone(), project.clone())], 60).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        catalog,
        nested_scene_output(),
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    monitor.enable_pixel_readback(true);
    let session = lease();
    let id = session.id();
    backend.command(BackendCommand::Prepare {
        session: id,
        generation: RequestGeneration(101),
        wallpaper: Box::new(wallpaper(&project)),
    });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Ready { session } if *session == id),
    );
    backend.command(BackendCommand::Mix {
        session: id,
        mix: Mix {
            opacity: 1.0,
            gain: 1.0,
        },
    });
    backend.command(BackendCommand::Present { session: id });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Presented { session } if *session == id),
    );
    let pixel = monitor.take_frames().last().unwrap().pixel.unwrap();
    assert_eq!(pixel, [255, 0, 0, 255], "dependency covered its consumer");
    backend.command(BackendCommand::Stop { session: id });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Released { session } if *session == id),
    );
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[test]
#[ignore = "explicit nested Niri test of Rust particle sidecar staging"]
fn scene_backend_draws_the_rust_resolved_particle_sheet_grid() {
    assert_particle_sheet_grid(ParticleGrid::Sidecar, None, [128, 255, 128]);
}

#[test]
#[ignore = "explicit nested Niri test of Rust embedded TEX staging"]
fn scene_backend_draws_the_rust_resolved_embedded_particle_sheet_grid() {
    assert_particle_sheet_grid(ParticleGrid::Embedded, None, [128, 128, 128]);
}

#[test]
#[ignore = "explicit nested Niri test of child Particle sheet staging"]
fn scene_backend_draws_rust_resolved_child_particle_sheets() {
    for kind in ["static", "eventspawn"] {
        assert_particle_sheet_grid(ParticleGrid::Sidecar, Some(kind), [128, 255, 128]);
    }
    assert_particle_sheet_grid(ParticleGrid::Embedded, Some("eventspawn"), [128, 128, 128]);
    assert_particle_sheet_grid(
        ParticleGrid::EmbeddedWithOversizedSidecar,
        Some("eventspawn"),
        [128, 128, 128],
    );
    assert_particle_sheet_grid(
        ParticleGrid::EmbeddedWithSidecarDirectory,
        Some("eventspawn"),
        [128, 128, 128],
    );
}

#[test]
#[ignore = "explicit nested Niri test of static Particle TEX staging"]
fn scene_backend_draws_particle_with_no_sprite_grid() {
    assert_particle_sheet_grid(ParticleGrid::Absent, Some("eventspawn"), [255, 0, 0]);
    assert_particle_sheet_grid(ParticleGrid::EmptySidecar, Some("eventspawn"), [255, 0, 0]);
}

#[test]
#[ignore = "explicit nested Niri test of an additional Particle texture"]
fn scene_backend_draws_particle_with_an_additional_texture() {
    assert_particle_sheet_grid(ParticleGrid::AdditionalTexture, None, [224, 80, 32]);
}

#[test]
#[ignore = "explicit nested Niri test of a multi-image TEX without animation"]
fn scene_backend_draws_a_multi_image_particle_texture() {
    assert_particle_sheet_grid(ParticleGrid::MultiImage, None, [224, 80, 32]);
}

#[test]
#[ignore = "explicit nested Niri test of a multi-mipmap Particle video TEX"]
fn scene_backend_stages_a_multi_mipmap_particle_video() {
    assert_particle_sheet_grid(ParticleGrid::Video, None, [255, 0, 0]);
}

#[test]
#[ignore = "explicit nested Niri test of a shader default TEX"]
fn scene_backend_draws_a_shader_default_texture() {
    assert_particle_sheet_grid(ParticleGrid::ShaderDefault, None, [224, 80, 32]);
}

#[test]
#[ignore = "explicit nested Niri test of a TEX beyond the initial packet payload"]
fn scene_backend_draws_an_image_beyond_the_initial_tex_payload() {
    assert_large_image_texture(4096, 6160);
}

#[test]
#[ignore = "explicit nested Niri test of one TEX larger than an inline LWMP packet"]
fn scene_backend_draws_a_single_tex_larger_than_an_inline_packet() {
    assert_large_image_texture(8192, 4160);
}

#[test]
#[ignore = "explicit nested Niri test of a 320 MiB TEX with two mipmaps"]
fn scene_backend_draws_a_tex_with_over_256_mib_of_mipmaps() {
    use std::io::Write;

    let temp = support::TempDir::new();
    let project = temp.0.join("large-mipmaps");
    copy_fixture(&project, "1.0,0.0,0.0");
    std::fs::write(
        project.join("shaders/rectangle.frag"),
        "uniform sampler2D g_Texture0;\nvoid main(){vec4 a=texSample2DLod(g_Texture0,vec2(0.5),0.0);vec4 b=texSample2DLod(g_Texture0,vec2(0.5),1.0);gl_FragColor=vec4(a.r,b.gb,1.0);}\n",
    )
    .unwrap();

    let file = project.join("materials/rectangle.tex");
    let mut header = std::fs::read(&file).unwrap();
    header.truncate(63);
    for offset in [26, 30, 34, 38] {
        header[offset..offset + 4].copy_from_slice(&8192u32.to_le_bytes());
    }
    header[59..63].copy_from_slice(&2u32.to_le_bytes());
    let mut file = std::fs::File::create(file).unwrap();
    file.write_all(&header).unwrap();
    for (side, pixel) in [(8192u32, [224, 80, 32, 255]), (4096, [30, 90, 180, 255])] {
        for word in [side, side, side * side * 4] {
            file.write_all(&word.to_le_bytes()).unwrap();
        }
        let row = pixel.repeat(side as usize);
        for _ in 0..side {
            file.write_all(&row).unwrap();
        }
    }
    drop(file);

    let cpu = Budget::new(768 << 20).unwrap();
    assert_prepared_image_texture(&project, 0, 320 << 20, [224, 90, 180], 2, cpu);
}

#[test]
#[ignore = "explicit nested Niri test of raw TEX pixel formats"]
fn scene_backend_draws_rust_rgb_and_half_float_textures() {
    use wallpaperengine_scene::input::TextureFormat;

    let cases = [
        (TextureFormat::Rgb888, vec![224, 80, 32], [224, 80, 32]),
        (
            TextureFormat::Rgb565,
            0xf81fu16.to_le_bytes().to_vec(),
            [255, 0, 255],
        ),
        (TextureFormat::R16f, vec![0x00, 0x38], [128, 0, 0]),
        (
            TextureFormat::Rg1616f,
            vec![0x00, 0x38, 0x00, 0x34],
            [128, 64, 0],
        ),
        (
            TextureFormat::Rgb161616f,
            vec![0x00, 0x38, 0x00, 0x34, 0x00, 0x30],
            [128, 64, 32],
        ),
        (
            TextureFormat::Rgba16161616f,
            vec![0x00, 0x38, 0x00, 0x34, 0x00, 0x30, 0x00, 0x3c],
            [128, 64, 32],
        ),
    ];
    for (format, texel, expected) in cases {
        // Three texels per row also cover uploads whose rows aren't four-byte aligned.
        assert_image_texture(3, 3, format as u32, &texel, expected, 1);
    }
}

#[test]
#[ignore = "explicit nested Niri test of BC7 and packed RGBA TEX"]
fn scene_backend_draws_rust_bc7_and_rgb10_a2_textures() {
    use wallpaperengine_scene::input::TextureFormat;

    // Mode 6 with identical endpoints, p-bits and all indices zero.
    let block = [64, 56, 28, 133, 130, 64, 254, 127, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_image_texture_blocks(4, 4, TextureFormat::Bc7 as u32, &block, [224, 80, 32]);
    let rgba = (3u32 << 30) | (128 << 20) | (320 << 10) | 900;
    assert_image_texture(
        3,
        3,
        TextureFormat::Rgba1010102 as u32,
        &rgba.to_le_bytes(),
        [224, 80, 32],
        1,
    );
}

#[test]
#[ignore = "explicit nested Niri test of a non-video B4 PNG TEX"]
fn scene_backend_draws_rust_non_video_b4_png() {
    let temp = support::TempDir::new();
    let project = temp.0.join("b4-png");
    copy_fixture(&project, "1.0,0.0,0.0");
    std::fs::write(
        project.join("materials/rectangle.tex"),
        include_bytes!("../../scene/tests/fixtures/input_tex/b4-png.tex"),
    )
    .unwrap();
    std::fs::write(
        project.join("shaders/rectangle.frag"),
        "uniform sampler2D g_Texture0;\nvoid main(){gl_FragColor=texSample2D(g_Texture0,vec2(0.25));}\n",
    )
    .unwrap();
    assert_prepared_image_texture(&project, u32::MAX, 16, [21, 21, 21], 1, Budget::default());
}

#[test]
#[ignore = "explicit nested Niri test of a non-video B4 WebP TEX"]
fn scene_backend_draws_rust_non_video_b4_webp() {
    let temp = support::TempDir::new();
    let project = temp.0.join("b4-webp");
    copy_fixture(&project, "1.0,0.0,0.0");
    // Lossless WebP with pixels [11, 42, 201, 33] and [120, 75, 7, 129].
    let webp = [
        82, 73, 70, 70, 36, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 76, 23, 0, 0, 0, 47, 1, 0, 0, 16,
        15, 240, 16, 149, 47, 180, 221, 39, 249, 33, 96, 81, 138, 10, 68, 244, 63, 0, 0,
    ];
    let mut tex = b"TEXV0005\0TEXI0001\0".to_vec();
    for word in [u32::MAX, 0, 2, 1, 2, 1, 0] {
        tex.extend(word.to_le_bytes());
    }
    tex.extend(b"TEXB0004\0");
    for word in [1u32, 35, 0, 1, 0, 0] {
        tex.extend(word.to_le_bytes());
    }
    tex.extend(b"{}\0");
    for word in [0u32, 2, 1, 0, 0, webp.len() as u32] {
        tex.extend(word.to_le_bytes());
    }
    tex.extend(webp);
    std::fs::write(project.join("materials/rectangle.tex"), tex).unwrap();
    std::fs::write(
        project.join("shaders/rectangle.frag"),
        "uniform sampler2D g_Texture0;\nvoid main(){vec4 p=texSample2D(g_Texture0,vec2(0.25,0.5));gl_FragColor=vec4(p.rg,p.a,1.0);}\n",
    )
    .unwrap();
    assert_prepared_image_texture(&project, u32::MAX, 8, [11, 42, 33], 2, Budget::default());
}

fn assert_image_texture_blocks(
    width: u32,
    height: u32,
    format: u32,
    block: &[u8; 16],
    expected: [u8; 3],
) {
    let bytes = width.div_ceil(4) * height.div_ceil(4) * 16;
    assert_image_texture_payload(width, height, format, bytes, expected, 1, |file| {
        use std::io::Write;
        for _ in 0..bytes / 16 {
            file.write_all(block).unwrap();
        }
    });
}

fn assert_large_image_texture(width: u32, height: u32) {
    assert_image_texture(width, height, 0, &[224, 80, 32, 255], [224, 80, 32], 2);
}

fn assert_image_texture(
    width: u32,
    height: u32,
    format: u32,
    texel: &[u8],
    expected: [u8; 3],
    opens: usize,
) {
    let bytes = width * height * u32::try_from(texel.len()).unwrap();
    assert_image_texture_payload(width, height, format, bytes, expected, opens, |file| {
        use std::io::Write;
        let row = texel.repeat(width as usize);
        for _ in 0..height {
            file.write_all(&row).unwrap();
        }
    });
}

fn assert_image_texture_payload(
    width: u32,
    height: u32,
    format: u32,
    bytes: u32,
    expected: [u8; 3],
    opens: usize,
    write_pixels: impl FnOnce(&mut std::fs::File),
) {
    use std::io::Write;

    let temp = support::TempDir::new();
    let project = temp.0.join("image-texture");
    copy_fixture(&project, "1.0,0.0,0.0");
    std::fs::write(
        project.join("shaders/rectangle.frag"),
        "uniform sampler2D g_Texture0;\nvoid main(){gl_FragColor=texSample2D(g_Texture0,vec2(0.5));}\n",
    )
    .unwrap();

    let texture = project.join("materials/rectangle.tex");
    let mut header = std::fs::read(&texture).unwrap();
    header.truncate(75);
    header[18..22].copy_from_slice(&format.to_le_bytes());
    for offset in [26, 34, 63] {
        header[offset..offset + 4].copy_from_slice(&width.to_le_bytes());
    }
    for offset in [30, 38, 67] {
        header[offset..offset + 4].copy_from_slice(&height.to_le_bytes());
    }
    header[71..75].copy_from_slice(&bytes.to_le_bytes());
    let mut file = std::fs::File::create(&texture).unwrap();
    file.write_all(&header).unwrap();
    write_pixels(&mut file);
    drop(file);

    assert_prepared_image_texture(&project, format, bytes, expected, opens, Budget::default());
}

fn assert_prepared_image_texture(
    project: &Path,
    format: u32,
    bytes: u32,
    expected: [u8; 3],
    opens: usize,
    cpu: Budget,
) {
    let reads = watch_reads(&project.join("materials/rectangle.tex"));
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(vec![(project.to_owned(), project.to_owned())], 60).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        catalog,
        nested_scene_output(),
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    monitor.enable_pixel_readback(true);
    let session = lease();
    let id = session.id();
    backend.command(BackendCommand::Prepare {
        session: id,
        generation: RequestGeneration(102),
        wallpaper: Box::new(wallpaper(project)),
    });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Ready { session } if *session == id),
    );
    assert!(cpu.used() >= bytes as usize, "imported TEX must be charged");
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
            .zip(expected)
            .all(|(&actual, expected)| actual.abs_diff(expected) <= 1),
        "TEX format {format}: got {pixel:?}, expected {expected:?}"
    );
    assert_eq!(count_opens(&reads), opens, "TEX format {format}");
    backend.command(BackendCommand::Stop { session: id });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Released { session } if *session == id),
    );
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[derive(Clone, Copy)]
enum ParticleGrid {
    Sidecar,
    Embedded,
    EmbeddedWithOversizedSidecar,
    EmbeddedWithSidecarDirectory,
    Absent,
    EmptySidecar,
    AdditionalTexture,
    ShaderDefault,
    MultiImage,
    Video,
}

fn assert_particle_sheet_grid(grid: ParticleGrid, child: Option<&str>, expected: [u8; 3]) {
    let temp = support::TempDir::new();
    let project = temp.0.join("particle-sheet");
    copy_fixture(&project, "1.0,0.0,0.0");
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/abi/fixtures/particle");
    for file in [
        "scene.json",
        "materials/particle.json",
        "shaders/particle.vert",
    ] {
        std::fs::copy(fixture.join(file), project.join(file)).unwrap();
    }
    let definition_reads = if let Some(kind) = child {
        let path = project.join("scene.json");
        let mut scene: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let root = &mut scene["objects"][0];
        root["origin"] = serde_json::json!("60 48 0");
        std::fs::write(
            project.join("child.json"),
            serde_json::to_vec(&root["particle"]).unwrap(),
        )
        .unwrap();
        root["particle"]["children"] = serde_json::json!([
            {"type": "unknown", "name": "child.json"},
            {"type": kind, "name": "child.json", "origin": "20 0 0"}
        ]);
        let parent = project.join("parent.json");
        std::fs::write(&parent, serde_json::to_vec(&root["particle"]).unwrap()).unwrap();
        root["particle"] = serde_json::json!("parent.json");
        std::fs::write(path, serde_json::to_vec(&scene).unwrap()).unwrap();
        Some([
            watch_reads(&parent),
            watch_reads(&project.join("child.json")),
        ])
    } else {
        None
    };
    let sidecar = project.join("materials/rectangle.tex-json");
    if matches!(grid, ParticleGrid::Video) {
        let texture = write_video_texture_fixture(&temp.0.join("video-source"));
        let mut bytes = std::fs::read(&texture).unwrap();
        add_video_mipmap(&mut bytes);
        std::fs::write(project.join("materials/rectangle.tex"), bytes).unwrap();
    }
    if matches!(
        grid,
        ParticleGrid::Embedded
            | ParticleGrid::EmbeddedWithOversizedSidecar
            | ParticleGrid::EmbeddedWithSidecarDirectory
    ) {
        std::fs::write(
            project.join("materials/rectangle.tex"),
            include_bytes!("../../scene/tests/fixtures/input_tex/s1.tex"),
        )
        .unwrap();
    }
    if matches!(grid, ParticleGrid::Sidecar) {
        std::fs::write(
            &sidecar,
            r#"{"spritesheetsequences":[
                {"frames":2,"width":4,"height":4,"duration":1},
                {"frames":1,"width":8,"height":4,"duration":2}
            ]}"#,
        )
        .unwrap();
    } else if matches!(grid, ParticleGrid::EmptySidecar) {
        std::fs::write(&sidecar, r#"{"spritesheetsequences":[]}"#).unwrap();
    } else if matches!(grid, ParticleGrid::EmbeddedWithOversizedSidecar) {
        std::fs::File::create(&sidecar)
            .unwrap()
            .set_len((8 << 20) + 1)
            .unwrap();
    } else if matches!(grid, ParticleGrid::EmbeddedWithSidecarDirectory) {
        std::fs::create_dir(&sidecar).unwrap();
    }
    std::fs::write(
        project.join("shaders/particle.frag"),
        r#"
uniform vec4 g_RenderVar1;
void main() {
#if SPRITESHEET
    gl_FragColor = vec4(g_RenderVar1.x, g_RenderVar1.y, g_RenderVar1.z / 4.0, 1.0);
#else
    gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0);
#endif
}
"#,
    )
    .unwrap();
    if matches!(grid, ParticleGrid::MultiImage) {
        let texture = project.join("materials/rectangle.tex");
        let mut bytes = std::fs::read(&texture).unwrap();
        bytes[55..59].copy_from_slice(&2u32.to_le_bytes());
        let second_image = bytes.len() + 16;
        bytes.extend_from_within(59..);
        for pixel in bytes[second_image..].chunks_exact_mut(4) {
            pixel.copy_from_slice(&[32, 184, 144, 255]);
        }
        std::fs::write(texture, bytes).unwrap();
        std::fs::write(
            project.join("shaders/particle.frag"),
            "uniform sampler2D g_Texture0;\nvoid main(){gl_FragColor=texSample2D(g_Texture0,vec2(0.5));}\n",
        )
        .unwrap();
    }
    if matches!(
        grid,
        ParticleGrid::AdditionalTexture | ParticleGrid::ShaderDefault
    ) {
        std::fs::copy(
            project.join("materials/rectangle.tex"),
            project.join("materials/extra.tex"),
        )
        .unwrap();
        let sampler = if matches!(grid, ParticleGrid::ShaderDefault) {
            std::fs::write(
                project.join("shaders/default.h"),
                "uniform sampler2D g_Texture1; // {\"default\":\"extra\"}\n",
            )
            .unwrap();
            "#include \"default.h\""
        } else {
            std::fs::write(
                project.join("materials/particle.json"),
                r#"{"passes":[{"shader":"particle","textures":["rectangle","extra"]}]}"#,
            )
            .unwrap();
            "uniform sampler2D g_Texture1;"
        };
        std::fs::write(
            project.join("shaders/particle.frag"),
            format!("{sampler}\nvoid main(){{gl_FragColor=texSample2D(g_Texture1,vec2(0.5));}}\n"),
        )
        .unwrap();
    }
    if matches!(grid, ParticleGrid::ShaderDefault) {
        let preparation = Preparation::new(Default::default(), Budget::default()).unwrap();
        let root = project.to_str().unwrap();
        let generation = wallpaperengine_scene::Generation::new(1);
        let extra = project.join("materials/extra.tex");
        let reads = watch_reads(&extra);
        preparation
            .submit(wallpaperengine_scene::Request {
                project: root,
                assets: root,
                generation: &generation,
                properties: &[],
            })
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(
            count_opens(&reads),
            1,
            "default TEX opened during CPU preparation"
        );
    }

    let sidecar_reads = sidecar.is_file().then(|| watch_reads(&sidecar));
    let texture_reads = watch_reads(&project.join("materials/rectangle.tex"));
    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(vec![(project.clone(), project.clone())], 60).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        catalog,
        nested_scene_output(),
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    monitor.enable_pixel_readback(true);
    let session = lease();
    let id = session.id();
    backend.command(BackendCommand::Prepare {
        session: id,
        generation: RequestGeneration(102),
        wallpaper: Box::new(wallpaper(&project)),
    });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Ready { session } if *session == id),
    );
    backend.command(BackendCommand::Mix {
        session: id,
        mix: Mix {
            opacity: 1.0,
            gain: 1.0,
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
            .zip(expected)
            .all(|(&actual, expected)| actual.abs_diff(expected) <= 1),
        "{pixel:?}"
    );
    backend.command(BackendCommand::Stop { session: id });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Released { session } if *session == id),
    );
    assert!(monitor.take_errors().is_empty());
    if let Some(reads) = sidecar_reads {
        let expected_reads =
            usize::from(!matches!(grid, ParticleGrid::EmbeddedWithOversizedSidecar));
        assert_eq!(count_opens(&reads), expected_reads, "sidecar reads");
    }
    assert_eq!(
        count_opens(&texture_reads),
        1,
        "Particle TEX read shared by grid and upload preparation"
    );
    if let Some([parent, child]) = definition_reads {
        assert_eq!(count_opens(&parent), 1, "parent definition reads");
        assert_eq!(count_opens(&child), 1, "child definition reads");
    }
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

fn watch_reads(path: &Path) -> OwnedFd {
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    // Watch both events so consecutive opens remain distinct in the queue.
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    assert!(fd >= 0, "{}", io::Error::last_os_error());
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let watch = unsafe {
        libc::inotify_add_watch(
            fd.as_raw_fd(),
            path.as_ptr(),
            libc::IN_OPEN | libc::IN_CLOSE_NOWRITE,
        )
    };
    assert!(watch >= 0, "{}", io::Error::last_os_error());
    fd
}

fn count_opens(fd: &OwnedFd) -> usize {
    let mut events = [0u8; 1024];
    let header = std::mem::size_of::<libc::inotify_event>();
    let mut opens = 0;
    loop {
        let read = unsafe { libc::read(fd.as_raw_fd(), events.as_mut_ptr().cast(), events.len()) };
        if read < 0 {
            assert_eq!(io::Error::last_os_error().kind(), io::ErrorKind::WouldBlock);
            return opens;
        }
        assert_ne!(read, 0, "inotify unexpectedly returned EOF");
        let mut offset = 0;
        while offset < read as usize {
            assert!(offset + header <= read as usize);
            let event = unsafe {
                events
                    .as_ptr()
                    .add(offset)
                    .cast::<libc::inotify_event>()
                    .read_unaligned()
            };
            assert_eq!(event.mask & libc::IN_Q_OVERFLOW, 0);
            opens += usize::from(event.mask & libc::IN_OPEN != 0);
            offset += header + event.len as usize;
        }
    }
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
    let mdlv0019 = temp.0.join("mdlv0019");
    copy_project(&project, &mdlv0019);
    let card_0019 = include_bytes!("../../scene/tests/fixtures/input_mdl/card-0019.mdl");
    std::fs::write(mdlv0019.join("models/card.mdl"), card_0019).unwrap();
    let unskinned = temp.0.join("unskinned");
    copy_project(&mdlv0019, &unskinned);
    let stripes = mdlv0019.join("materials/stripes.tex");
    let raw = std::fs::read(&stripes).unwrap();
    // TEXB0002 with one literal-only LZ4 block for the fixture's 128-byte mipmap.
    assert_eq!(&raw[46..55], b"TEXB0001\0");
    assert_eq!(raw.len() - 75, 128);
    let mut compressed = raw[..71].to_vec();
    compressed[53] = b'2';
    for word in [1u32, 128, 130] {
        compressed.extend_from_slice(&word.to_le_bytes());
    }
    compressed.extend_from_slice(&[0xf0, 128 - 15]);
    compressed.extend_from_slice(&raw[75..]);
    std::fs::write(stripes, compressed).unwrap();
    let scene = unskinned.join("scene.json");
    let mut input: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&scene).unwrap()).unwrap();
    for layer in input["objects"][0]["animationlayers"]
        .as_array_mut()
        .unwrap()
    {
        layer["visible"] = false.into();
    }
    // The hidden animation layers keep the quad in the center. Its base texture
    // must come from the instance when the material omitted that slot.
    input["objects"][0]["instance"] = serde_json::json!({"textures": ["stripes"]});
    let material = unskinned.join("materials/card.json");
    let mut material_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&material).unwrap()).unwrap();
    material_json["passes"][0]["textures"] = serde_json::json!([]);
    std::fs::write(material, serde_json::to_vec(&material_json).unwrap()).unwrap();
    std::fs::write(scene, serde_json::to_vec(&input).unwrap()).unwrap();

    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(
        vec![
            (project.clone(), project.clone()),
            (mdlv0019.clone(), mdlv0019.clone()),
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
    for (index, (path, rgb)) in [
        (&project, [51, 102, 204]),
        (&mdlv0019, [51, 102, 204]),
        (&unskinned, [32, 184, 144]),
    ]
    .into_iter()
    .enumerate()
    {
        let effect_reads = watch_reads(&path.join("effects/mirror.json"));
        let texture_reads = watch_reads(&path.join("materials/stripes.tex"));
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
        assert_eq!(
            count_opens(&effect_reads),
            1,
            "Effect reads during playback"
        );
        assert_eq!(
            count_opens(&texture_reads),
            1,
            "shared static TEX should only open during Rust preparation"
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

fn write_video_texture_fixture(project: &Path) -> std::path::PathBuf {
    use std::{fs, process::Command};

    copy_fixture(project, "1.0,0.0,0.0");
    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/rewrite/fixtures/authored-size");
    fs::copy(
        assets.join("shaders/rectangle.frag"),
        project.join("shaders/rectangle.frag"),
    )
    .unwrap();

    let clip = project.join("clip.mp4");
    let result = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=red:s=128x64:r=30:d=1",
            "-f",
            "lavfi",
            "-i",
            "color=lime:s=128x64:r=30:d=1",
            "-filter_complex",
            "[0:v][1:v]concat=n=2:v=1:a=0",
            "-an",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-threads",
            "1",
            "-movflags",
            "+faststart",
        ])
        .arg(&clip)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let clip = fs::read(clip).unwrap();
    let texture = project.join("materials/rectangle.tex");
    let mut tex = b"TEXV0005\0TEXI0001\0".to_vec();
    for word in [u32::MAX, 34, 128, 64, 128, 64, 0] {
        tex.extend(word.to_le_bytes());
    }
    tex.extend(b"TEXB0004\0");
    for word in [1, u32::MAX, 0, 1, 128, 64, 0, 0, clip.len() as u32] {
        tex.extend(word.to_le_bytes());
    }
    tex.extend(clip);
    fs::write(&texture, tex).unwrap();
    texture
}

#[test]
#[ignore = "requires isolated nested niri and FFmpeg with libx264"]
fn scene_backend_draws_rust_video_texture_without_reopening_it() {
    for layout in [
        VideoTexLayout::Mipmaps,
        VideoTexLayout::Images,
        VideoTexLayout::Animated,
        VideoTexLayout::AnimatedImages,
    ] {
        assert_rust_video_texture(layout);
    }
}

#[derive(Debug, Clone, Copy)]
enum VideoTexLayout {
    Mipmaps,
    Images,
    Animated,
    AnimatedImages,
}

fn assert_rust_video_texture(layout: VideoTexLayout) {
    let temp = support::TempDir::new();
    let project = temp.0.join("video-tex");
    let texture = write_video_texture_fixture(&project);
    let mut bytes = std::fs::read(&texture).unwrap();
    add_video_mipmap(&mut bytes);
    if matches!(
        layout,
        VideoTexLayout::Images | VideoTexLayout::AnimatedImages
    ) {
        let image_count = 55;
        let first_image = 67;
        assert_eq!(&bytes[image_count..image_count + 4], &1u32.to_le_bytes());
        bytes[image_count..image_count + 4].copy_from_slice(&2u32.to_le_bytes());
        let second_payload = bytes.len() + 24;
        let first_mip_end = first_image + 4 + (bytes.len() - first_image - 4) / 2;
        bytes.extend_from_within(first_image..first_mip_end);
        let second_image = second_payload - 24;
        bytes[second_image..second_image + 4].copy_from_slice(&1u32.to_le_bytes());
        bytes[second_image + 4..second_image + 8].copy_from_slice(&64u32.to_le_bytes());
        bytes[second_payload..].fill(0);
    }
    if matches!(
        layout,
        VideoTexLayout::Animated | VideoTexLayout::AnimatedImages
    ) {
        bytes[22..26].copy_from_slice(&38u32.to_le_bytes());
        bytes.extend_from_slice(b"TEXS0003\0");
        let image = u32::from(matches!(layout, VideoTexLayout::AnimatedImages));
        for word in [1u32, 128, 64, image] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        let frame_width = if image == 0 { 64.0 } else { 32.0 };
        for value in [1.0f32, 32., 0., frame_width, 0., 0., 64.] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        std::fs::write(
            project.join("shaders/rectangle.frag"),
            "uniform sampler2D g_Texture0;\n\
             uniform vec4 g_Texture0Rotation;\n\
             void main() {\n\
                 gl_FragColor = texSample2D(g_Texture0, vec2(0.5));\n\
                 if (abs(g_Texture0Rotation.x - 0.5) > 0.01) gl_FragColor = vec4(0.0);\n\
             }\n",
        )
        .unwrap();
    }
    std::fs::write(&texture, bytes).unwrap();
    let reads = watch_reads(&texture);

    let cpu = Budget::default();
    let gpu = Budget::default();
    let preparation = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(vec![(project.clone(), project.clone())], 60).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &preparation,
        catalog,
        nested_scene_output(),
        cpu,
        gpu,
        Some((160, 96)),
    )
    .unwrap();
    monitor.enable_pixel_readback(true);
    let session = lease();
    let id = session.id();
    backend.command(BackendCommand::Prepare {
        session: id,
        generation: RequestGeneration(702),
        wallpaper: Box::new(wallpaper(&project)),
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
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut seen = [false; 2];
    while Instant::now() < deadline && !seen.iter().all(|seen| *seen) {
        backend.tick();
        for [red, green, blue, _] in monitor
            .take_frames()
            .into_iter()
            .filter(|frame| frame.presented)
            .filter_map(|frame| frame.pixel)
        {
            seen[0] |= red > 220 && green < 20 && blue < 20;
            seen[1] |= red < 20 && green > 220 && blue < 20;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        seen,
        [true, true],
        "{layout:?} video frames: {:?}",
        monitor.take_errors()
    );
    assert_eq!(
        count_opens(&reads),
        1,
        "video TEX must only be opened during Rust preparation"
    );
    backend.command(BackendCommand::Stop { session: id });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Released { session } if *session == id),
    );
    assert!(monitor.take_errors().is_empty());
}

fn add_video_mipmap(bytes: &mut Vec<u8>) {
    let mip_count = 67;
    let mip_start = mip_count + 4;
    assert_eq!(&bytes[mip_count..mip_start], &1u32.to_le_bytes());
    bytes[mip_count..mip_start].copy_from_slice(&2u32.to_le_bytes());
    let second_payload = bytes.len() + 20;
    bytes.extend_from_within(mip_start..);
    // Only the first mipmap is a playable stream.
    bytes[second_payload..].fill(0);
}

#[test]
#[ignore = "explicit nested Niri test of Rust animated TEX staging"]
fn scene_backend_draws_rust_animated_image_texture() {
    assert_rust_animated_image_texture(false);
    assert_rust_animated_image_texture(true);
}

fn assert_rust_animated_image_texture(embedded: bool) {
    use std::fs;

    let temp = support::TempDir::new();
    let project = temp.0.join("animated-tex");
    copy_fixture(&project, "1.0,0.0,0.0");
    fs::write(
        project.join("shaders/rectangle.frag"),
        "uniform sampler2D g_Texture0;\nvarying vec2 v_TexCoord;\nvoid main(){gl_FragColor=texSample2D(g_Texture0,v_TexCoord);}\n",
    )
    .unwrap();
    let texture = project.join("materials/rectangle.tex");
    let raw = fs::read(&texture).unwrap();
    let mut animated = raw[..55].to_vec();
    animated[22..26].copy_from_slice(&4u32.to_le_bytes());
    if embedded {
        animated[53] = b'3';
    }
    animated.extend_from_slice(&2u32.to_le_bytes());
    if embedded {
        animated.extend_from_slice(&13u32.to_le_bytes()); // PNG
    }
    for (rgba, png) in [
        (
            [224, 80, 32, 255],
            "89504e470d0a1a0a0000000d494844520000000200000002080600000072b60d240000001149444154789c637810a0f01f8419600c0052d4093d311d28fe0000000049454e44ae426082",
        ),
        (
            [32, 184, 144, 255],
            "89504e470d0a1a0a0000000d494844520000000200000002080600000072b60d240000001149444154789c6350d831e13f0833c0180051a4099df83285190000000049454e44ae426082",
        ),
    ] {
        if embedded {
            // Nominal 8×4 mip dimensions differ from the embedded 2×2 pixels.
            let png: Vec<u8> = (0..png.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&png[i..i + 2], 16).unwrap())
                .collect();
            for word in [1, 8, 4, 0, 0, png.len() as u32] {
                animated.extend_from_slice(&word.to_le_bytes());
            }
            animated.extend_from_slice(&png);
        } else {
            animated.extend_from_slice(&raw[59..75]);
            animated.extend_from_slice(&rgba.repeat(32));
        }
    }
    animated.extend_from_slice(b"TEXS0003\0");
    for word in [2u32, 8, 4] {
        animated.extend_from_slice(&word.to_le_bytes());
    }
    for image in [0u32, 1] {
        animated.extend_from_slice(&image.to_le_bytes());
        for value in [0.4f32, 0., 0., 8., 0., 0., 4.] {
            animated.extend_from_slice(&value.to_le_bytes());
        }
    }
    fs::write(&texture, animated).unwrap();
    let reads = watch_reads(&texture);
    let auxiliary = project.join("materials/auxiliary.tex");
    fs::write(&auxiliary, &raw).unwrap();
    let auxiliary_reads = watch_reads(&auxiliary);
    fs::write(
        project.join("materials/rectangle.json"),
        r#"{"passes":[{"shader":"rectangle","textures":["rectangle","auxiliary"],"usertextures":[null,null,"missing"]}]}"#,
    )
    .unwrap();

    let cpu = Budget::default();
    let gpu = Budget::default();
    let preparation = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(vec![(project.clone(), project.clone())], 60).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &preparation,
        catalog,
        nested_scene_output(),
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    monitor.enable_pixel_readback(true);
    let session = lease();
    let id = session.id();
    backend.command(BackendCommand::Prepare {
        session: id,
        generation: RequestGeneration(701),
        wallpaper: Box::new(wallpaper(&project)),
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
    let mut colors = std::collections::BTreeSet::new();
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline && colors.len() < 2 {
        colors.extend(
            monitor
                .take_frames()
                .into_iter()
                .filter(|frame| frame.presented)
                .filter_map(|f| f.pixel)
                .filter(|pixel| pixel[..3] != [0, 0, 0])
                .map(|pixel| [pixel[0], pixel[1], pixel[2]]),
        );
        backend.tick();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(colors, [[224, 80, 32], [32, 184, 144]].into());
    assert_eq!(
        count_opens(&reads),
        1,
        "animated TEX source opened more than once"
    );
    assert_eq!(
        count_opens(&auxiliary_reads),
        1,
        "secondary TEX source opens"
    );
    backend.command(BackendCommand::Stop { session: id });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Released { session } if *session == id),
    );
    assert!(monitor.take_errors().is_empty());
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

use std::process::Child;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_some() {
            return;
        }
        unsafe { libc::kill(self.0.id() as i32, libc::SIGTERM) };
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.0.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "requires isolated nested niri and FFmpeg with libx264"]
fn cli_shuts_down_cleanly_after_replacing_a_video_texture_scene() {
    use std::process::Command;
    use wallpaperengine_app::daemon::Endpoint;

    let output = nested_scene_output();
    let temp = support::TempDir::new();
    let project = temp.0.join("video-tex");
    write_video_texture_fixture(&project);
    let still = temp.0.join("static");
    copy_fixture(&still, "0.1,0.2,0.3");
    let config = temp.dir("config");
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wallpaperengine-app"));
        command.env("XDG_CONFIG_HOME", &config);
        command
    };
    let endpoint = Endpoint::from_environment().unwrap();
    assert!(!endpoint.socket().exists(), "use a fresh nested compositor");
    let mut daemon = Daemon(cli().arg("--daemon").spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while endpoint.connect().is_err() {
        assert!(daemon.0.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline, "daemon startup timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    for project in [&project, &still] {
        let reply = cli()
            .args(["--screen-root", output.as_str(), "--assets-dir"])
            .arg(project)
            .arg("--bg")
            .arg(project)
            .args([
                "--fps",
                "60",
                "--scaling",
                "stretch",
                "--layer",
                "background",
                "--no-fullscreen-pause",
                "--noautomute",
                "--no-audio-processing",
                "--disable-mouse",
                "--silent",
            ])
            .output()
            .unwrap();
        assert!(
            reply.status.success(),
            "{}",
            String::from_utf8_lossy(&reply.stderr)
        );
    }
    assert_eq!(
        unsafe { libc::kill(daemon.0.id() as i32, libc::SIGTERM) },
        0
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = daemon.0.try_wait().unwrap() {
            assert!(status.success(), "daemon exit: {status}");
            break;
        }
        assert!(Instant::now() < deadline, "daemon shutdown timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        endpoint.connect().is_err(),
        "daemon still accepts connections"
    );
}

#[test]
#[ignore = "requires isolated nested Niri and ffmpeg for full-frame screenshot"]
fn cli_updates_running_scene_script_without_replacing_the_session() {
    use std::process::Command;
    use wallpaperengine_app::daemon::Endpoint;

    let output = nested_scene_output();
    let temp = support::TempDir::new();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    let assets = tests
        .join("rewrite/fixtures/authored-size")
        .canonicalize()
        .unwrap();
    let project = tests
        .join("abi/fixtures/evaluation/property-script")
        .canonicalize()
        .unwrap();
    let config = temp.dir("config");
    let cli = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wallpaperengine-app"));
        command.env("XDG_CONFIG_HOME", &config);
        command
    };
    let endpoint = Endpoint::from_environment().unwrap();
    assert!(!endpoint.socket().exists(), "use a fresh nested compositor");
    let mut daemon = Daemon(cli().arg("--daemon").spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while endpoint.connect().is_err() {
        assert!(daemon.0.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline, "daemon startup timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    let invoke = |args: &[&str]| {
        let result = cli().args(args).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    invoke(&[
        "--assets-dir",
        assets.to_str().unwrap(),
        "--screen-root",
        output.as_str(),
        "--bg",
        project.to_str().unwrap(),
        "--fps",
        "60",
        "--scaling",
        "stretch",
        "--layer",
        "background",
        "--no-fullscreen-pause",
        "--noautomute",
        "--no-audio-processing",
        "--disable-mouse",
        "--silent",
    ]);
    let snapshot = || invoke(&["--status"])["result"]["snapshot"].clone();
    let initial = snapshot();
    let id = &initial["sessions"][0]["session_id"];
    assert!(id.is_string());
    let pixel_at = |frame: &[u8], x: usize, expected: [u8; 3]| {
        let offset = (48 * 160 + x) * 3;
        let actual = &frame[offset..offset + 3];
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(&a, e)| a.abs_diff(e) <= 1),
            "pixel x={x} was {actual:?}"
        );
    };
    let frame = capture_nested_scene(&temp.0.join("initial.png"));
    let rectangle = [224, 80, 32];
    let background = [51, 102, 204];
    pixel_at(&frame, 40, rectangle);
    pixel_at(&frame, 110, background);

    let apply = |value| ["--screen-root", output.as_str(), "--set-property", value];
    let reply = invoke(&apply("position=100"));
    assert_eq!(reply["outcome"]["result"]["session_id"], *id);
    assert_eq!(reply["outcome"]["result"]["kind"], "property_updated");
    assert_eq!(snapshot(), initial);
    // The setter returns before the compositor presents the next update.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut attempt = 0;
    let frame = loop {
        let frame = capture_nested_scene(&temp.0.join(format!("update-{attempt}.png")));
        if frame[(48 * 160 + 110) * 3].abs_diff(rectangle[0]) <= 1 {
            break frame;
        }
        assert!(
            Instant::now() < deadline,
            "property update did not reach the display"
        );
        attempt += 1;
    };
    pixel_at(&frame, 40, background);
    pixel_at(&frame, 110, rectangle);

    let invalid = cli().args(apply("position=invalid")).output().unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid_argument"));
    let frame = capture_nested_scene(&temp.0.join("after-invalid.png"));
    pixel_at(&frame, 40, background);
    pixel_at(&frame, 110, rectangle);
}

#[test]
#[ignore = "requires isolated nested Niri and ffmpeg for full-frame screenshot"]
fn scene_backend_applies_initial_properties_before_scene_script_draws() {
    let output = nested_scene_output();
    let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    let assets = tests
        .join("rewrite/fixtures/authored-size")
        .canonicalize()
        .unwrap();
    let project = tests
        .join("abi/fixtures/evaluation/property-script")
        .canonicalize()
        .unwrap();
    let catalog = SceneCatalog::load(vec![(project.clone(), assets)], 60).unwrap();
    let mut wallpaper = wallpaper(&project);
    wallpaper.raw_properties = [("position", "100"), ("missing", "1")]
        .map(|(name, value)| RawProperty {
            name: PropertyName::new(name).unwrap(),
            value: value.into(),
        })
        .into();
    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let (mut backend, monitor) =
        SceneBackend::connect(&service, catalog, output, cpu.clone(), gpu.clone(), None).unwrap();
    let session = lease();
    let id = session.id();
    backend.command(BackendCommand::Prepare {
        session: id,
        generation: RequestGeneration(450),
        wallpaper: Box::new(wallpaper),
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

    let temp = support::TempDir::new();
    let frame = capture_nested_scene(&temp.0.join("initial-properties.png"));
    for (x, expected) in [(110, [224, 80, 32]), (40, [51, 102, 204])] {
        let offset = (48 * 160 + x) * 3;
        let actual = &frame[offset..offset + 3];
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(&a, e)| a.abs_diff(e) <= 1),
            "property fixture at ({x},48): expected {expected:?}, got {actual:?}",
        );
    }
    backend.command(BackendCommand::Stop { session: id });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Released { session } if *session == id),
    );
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[test]
#[ignore = "requires isolated nested Niri and ffmpeg for full-frame screenshot"]
fn scene_backend_draws_the_final_position_of_a_single_linear_timeline() {
    let output = nested_scene_output();
    let temp = support::TempDir::new();
    let project = temp.0.join("timeline");
    copy_fixture(&project, "0.8, 0.2, 0.1");
    let scene_path = project.join("scene.json");
    let mut scene: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&scene_path).unwrap()).unwrap();
    scene["objects"][0]["origin"] = serde_json::json!({
        "value": "40 48 0",
        "animation": {
            "c0": [
                {"frame": 0, "value": 40, "front": {"enabled": false, "x": 1, "y": 0}},
                {"frame": 15, "value": 120, "back": {"enabled": false, "x": -1, "y": 0}}
            ],
            "options": {"fps": 30, "length": 15, "mode": "single"}
        }
    });
    std::fs::write(scene_path, serde_json::to_vec(&scene).unwrap()).unwrap();

    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(vec![(project.clone(), project.clone())], 60).unwrap();
    let (mut backend, monitor) =
        SceneBackend::connect(&service, catalog, output, cpu.clone(), gpu.clone(), None).unwrap();
    let session = lease();
    let id = session.id();
    backend.command(BackendCommand::Prepare {
        session: id,
        generation: RequestGeneration(451),
        wallpaper: Box::new(wallpaper(&project)),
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

    let matches_pixels = |frame: &[u8], rectangle_x: usize, background_x: usize| {
        [
            (rectangle_x, [204_u8, 51, 26]),
            (background_x, [51, 102, 204]),
        ]
        .into_iter()
        .all(|(x, expected)| {
            let offset = (48 * 160 + x) * 3;
            frame[offset..offset + 3]
                .iter()
                .zip(expected)
                .all(|(&actual, expected)| actual.abs_diff(expected) <= 1)
        })
    };
    let initial = capture_nested_scene(&temp.0.join("timeline-initial.png"));
    assert!(matches_pixels(&initial, 40, 120));

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut captured = false;
    for index in 0.. {
        // Continue dispatching Wayland until the final position is visible.
        while backend.poll().is_some() {}
        backend.tick();
        assert!(monitor.take_errors().is_empty());
        assert!(Instant::now() < deadline, "timeline did not reach its end");
        if !captured || index % 20 == 0 {
            let frame = capture_nested_scene(&temp.0.join(format!("timeline-{index}.png")));
            if matches_pixels(&frame, 120, 40) {
                break;
            }
            captured = true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    backend.command(BackendCommand::Stop { session: id });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Released { session } if *session == id),
    );
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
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

    let with_event = temp.0.join("with-event");
    copy_project(&project, &with_event);
    let mut mdl = include_bytes!("../../scene/tests/fixtures/input_mdl/card-0019.mdl").to_vec();
    let animation = mdl
        .windows(9)
        .position(|word| word == b"MDLA0005\0")
        .unwrap();
    let end = mdl.len() - 1;
    let events = [
        (
            0.25_f32,
            br#"{"name":"reveal","frame":1,"value":42}"#.as_slice(),
        ),
        (0.0_f32, br#"{"name":"start","frame":0}"#.as_slice()),
        (0.0_f32, b"null".as_slice()),
        (0.0_f32, b"42".as_slice()),
        (0.0_f32, br#""label""#.as_slice()),
        (0.0_f32, b"true".as_slice()),
    ];
    mdl[end - 4..end].copy_from_slice(&(events.len() as u32).to_le_bytes());
    let records = events.into_iter().flat_map(|(time, payload)| {
        time.to_le_bytes()
            .into_iter()
            .chain(payload.iter().copied())
            .chain([0])
    });
    mdl.splice(end..end, records);
    let end = (mdl.len() - 1) as u32;
    mdl[animation + 9..animation + 13].copy_from_slice(&end.to_le_bytes());
    fs::write(with_event.join("models/card.mdl"), mdl).unwrap();
    let scene = with_event.join("scene.json");
    let mut input: serde_json::Value = serde_json::from_slice(&fs::read(&scene).unwrap()).unwrap();
    input["objects"][0]["animationlayers"][1]["rate"] = serde_json::json!(-1);
    input["objects"][0]["origin"] = serde_json::json!({
        "value": "80 48 0",
        "animation": {"options": {
            "mode": "single", "fps": 30, "length": 30,
            "events": [{"name": "timeline-ready", "frame": 0}]
        }}
    });
    input["objects"][0]["visible"] = serde_json::json!({
        "value": false,
        "script": r#"
            'use strict';
            let trace = '';
            export function animationEvent(event) {
                if (trace.length >= 7) return;
                if (event?.name === 'timeline-ready' && event.frame === 0) trace += 'T';
                else if (event?.name === 'start' && event.frame === 0) trace += 'S';
                else if (event === null) trace += 'N';
                else if (event === 42) trace += 'I';
                else if (event === 'label') trace += 'L';
                else if (event === true) trace += 'B';
                else if (event?.name === 'reveal' && event.frame === 1 && event.value === 42) trace += 'P';
            }
            export function update() { return trace === 'TSNILBP'; }
        "#,
    });
    fs::write(scene, serde_json::to_vec(&input).unwrap()).unwrap();

    let with_rate_change = temp.0.join("with-rate-change");
    copy_project(&with_event, &with_rate_change);
    let scene = with_rate_change.join("scene.json");
    input["objects"][0]["animationlayers"][1]["rate"] =
        serde_json::json!({"value": 0, "user": "rate"});
    input["objects"][0]["visible"]["script"] = serde_json::json!(
        r#"
        let trace = '';
        let revealBeforeStart = false;
        export function animationEvent(event) {
            if (event?.name === 'reveal') trace += 'P';
            if (event?.name === 'start') trace += 'S';
        }
        export function update() {
            if (trace === 'P') revealBeforeStart = true;
            // Markers crossed in one frame arrive in MDL order.
            return !revealBeforeStart && (trace === 'SP' || trace === 'PS');
        }
    "#
    );
    fs::write(scene, serde_json::to_vec(&input).unwrap()).unwrap();
    let path = with_rate_change.join("project.json");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    metadata["general"]["properties"]["rate"] =
        serde_json::json!({"type": "slider", "value": 0, "min": 0, "max": 1});
    fs::write(path, serde_json::to_vec(&metadata).unwrap()).unwrap();
    let path = with_rate_change.join("models/card.mdl");
    let mut mdl = fs::read(&path).unwrap();
    // The last clip has a half-second duration. With non-looping playback,
    // a late change from rate zero to one must still cross its markers separately.
    let playback = mdl.windows(5).rposition(|word| word == b"loop\0").unwrap();
    mdl[playback..playback + 4].copy_from_slice(b"once");
    fs::write(path, mdl).unwrap();

    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(
        vec![
            (project.clone(), project.clone()),
            (without_effect.clone(), without_effect.clone()),
            (with_event.clone(), with_event.clone()),
            (with_rate_change.clone(), with_rate_change.clone()),
        ],
        60,
    )
    .unwrap();
    let (mut backend, monitor) =
        SceneBackend::connect(&service, catalog, output, cpu.clone(), gpu.clone(), None).unwrap();
    for (index, (path, moved_rgb)) in [
        (&project, [32, 184, 144]),
        (&without_effect, [224, 80, 32]),
        (&with_event, [32, 184, 144]),
        (&with_rate_change, [32, 184, 144]),
    ]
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
        let shot = temp.0.join(format!("frame-{index}.png"));
        if path == &with_rate_change {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(900) {
                backend.tick();
                std::thread::sleep(Duration::from_millis(5));
            }
            let paused = capture_nested_scene(&temp.0.join("paused.png"));
            let start = 3 * (48 * 160 + 119);
            assert_eq!(&paused[start..start + 3], &[51, 102, 204]);
            let request = RequestKey {
                scope: ClientScope {
                    boot_id: BootId::new("puppet-test").unwrap(),
                    client_id: ClientId::new("fixture").unwrap(),
                },
                request_id: RequestId::new("rate").unwrap(),
            };
            backend.command(BackendCommand::SetProperty {
                session: id,
                request: request.clone(),
                property: RawProperty {
                    name: PropertyName::new("rate").unwrap(),
                    value: "1".into(),
                },
            });
            wait_event(
                &mut backend,
                &monitor,
                |event| matches!(event, BackendEvent::PropertyUpdated { request: reply, result: Ok(()) } if reply == &request),
            );
        }
        let deadline = Instant::now() + Duration::from_secs(4);
        let frame = loop {
            let frame = capture_nested_scene(&shot);
            let start = 3 * (48 * 160 + 119);
            if index < 2 || frame[start..start + 3] == moved_rgb {
                break frame;
            }
            assert!(
                Instant::now() < deadline,
                "animationEvents did not reveal the Image in {}",
                path.display()
            );
            while backend.poll().is_some() {}
            backend.tick();
            fs::remove_file(&shot).unwrap();
        };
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
    assert!(matches!(backend.poll(),Some(BackendEvent::Failed{session, ..}) if session==b.id()));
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
        !matches!(backend.poll(), Some(BackendEvent::Failed { session, .. }) if session == a.id()),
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
    assert!(matches!(backend.poll(),Some(BackendEvent::Failed{session, ..}) if session==c.id()));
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
fn limited_scene_catalog_checks_sources_and_accepts_playback_options() {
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
        "the default frame rate differs from the catalog frame rate"
    );
    wallpaper.playback.fps = FrameRate::new(60).unwrap();
    wallpaper.playback.layer = Layer::Background;
    wallpaper.playback.pause_on_fullscreen = false;
    wallpaper.playback.automute = false;
    wallpaper.playback.audio_processing = false;
    wallpaper.playback.mouse_enabled = false;
    wallpaper.presentation.scaling = Scaling::Stretch;
    assert!(catalog.supports(&wallpaper));
    for layer in [Layer::Background, Layer::Bottom, Layer::Top, Layer::Overlay] {
        wallpaper.playback.layer = layer;
        assert!(catalog.supports(&wallpaper));
    }
    let supported = wallpaper.clone();
    wallpaper
        .playback
        .fullscreen_pause_ignore_app_ids
        .push("test".into());
    wallpaper.playback.pause_on_fullscreen = true;
    wallpaper.playback.fullscreen_pause_only_active = true;
    assert!(catalog.supports(&wallpaper));
    wallpaper = supported.clone();
    wallpaper.source = WallpaperSource::Path {
        path: FilePath::new("/unknown/scene").unwrap(),
    };
    assert!(!catalog.supports(&wallpaper));
    wallpaper = supported.clone();
    wallpaper.playback.particles_enabled = false;
    assert!(catalog.supports(&wallpaper));
    wallpaper.playback.parallax_enabled = false;
    assert!(catalog.supports(&wallpaper));
    wallpaper = supported;
    wallpaper.presentation.clamp = Clamp::Repeat;
    assert!(catalog.supports(&wallpaper));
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
    assert!(catalog.supports(&value));
    value.raw_properties.clear();
    value.properties.push(Property {
        name: PropertyName::new("color").unwrap(),
        value: PropertyValue::Bool { value: true },
    });
    assert!(catalog.supports(&value));
    value.properties.clear();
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
#[ignore = "requires an isolated Wayland output"]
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
        let mut unpresented = 0;
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            backend.tick();
            for frame in monitor.take_frames() {
                if frame.presented {
                    timestamps.push(frame.at);
                } else {
                    unpresented += 1;
                }
            }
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
        assert_eq!(unpresented, 0, "{name}: rendered without a consumer");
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
                BackendEvent::Failed { session, .. } if session == a.id() => failed = true,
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
        |e| matches!(e, BackendEvent::Failed { session, .. } if *session == rejected.id()),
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
        |e| matches!(e, BackendEvent::Failed { session, .. } if *session == a.id()),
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
fn catalog_accepts_web_and_video() {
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
    let catalog = SceneCatalog::load(vec![(web.clone(), assets)], 60).unwrap();
    assert!(catalog.supports(&wallpaper(&web)));
}

#[test]
#[ignore = "requires dedicated niri output and a generated video with changing center pixels"]
fn video_backend_presents_frames_and_reclaims_on_owner_exit() {
    let fixture = std::env::var_os("LWE_VIDEO_FIXTURE").expect("set LWE_VIDEO_FIXTURE");
    let temp = support::TempDir::new();
    std::fs::copy(fixture, temp.0.join("video.mkv")).unwrap();
    std::fs::write(
        temp.0.join("project.json"),
        r#"{"type":"video","title":"Video","file":"video.mkv"}"#,
    )
    .unwrap();
    let cpu = Budget::default();
    let gpu = Budget::new(1 << 30).unwrap();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(vec![(temp.0.clone(), temp.0.clone())], 60).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        catalog,
        nested_scene_output(),
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    monitor.enable_pixel_readback(true);
    let session = lease().id();
    backend.command(BackendCommand::Prepare {
        session,
        generation: RequestGeneration(1),
        wallpaper: Box::new(wallpaper(&temp.0)),
    });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Ready { session: ready } if *ready == session),
    );
    backend.command(BackendCommand::Mix {
        session,
        mix: Mix {
            opacity: 1.,
            gain: 1.,
        },
    });
    backend.command(BackendCommand::Present { session });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Presented { session: presented } if *presented == session),
    );
    let first = monitor.take_frames().pop().unwrap().pixel.unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        backend.tick();
        if monitor
            .take_frames()
            .iter()
            .any(|sample| sample.presented && sample.pixel.is_some_and(|pixel| pixel != first))
        {
            break;
        }
        assert!(Instant::now() < deadline, "video frame did not advance");
        std::thread::sleep(Duration::from_millis(2));
    }
    let warmup_until = Instant::now() + Duration::from_secs(1);
    while Instant::now() < warmup_until {
        backend.tick();
        std::thread::sleep(Duration::from_millis(2));
    }
    // Allow the compositor and two 160x96 RGBA video images, with spare
    // capacity for their program metadata. A third image exceeds this limit.
    assert!(
        gpu.used() <= 1_080_000,
        "video used {} bytes of GPU budget, exceeding the two-image limit",
        gpu.used()
    );
    gpu.set_limit(1_080_000).unwrap();
    let last = monitor
        .take_frames()
        .into_iter()
        .rev()
        .find_map(|sample| sample.presented.then_some(sample.pixel).flatten())
        .expect("video did not produce a frame during warmup");
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        backend.tick();
        if monitor.take_frames().iter().any(|sample| {
            sample.presented
                && sample.pixel.is_some_and(|pixel| {
                    pixel != last && pixel[..3].iter().any(|channel| *channel > 16)
                })
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "video did not advance within the GPU budget"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(monitor.take_errors().is_empty());
    backend.command(BackendCommand::Pause {
        session,
        paused: true,
    });
    monitor.enable_pixel_readback(false);
    let observe_presentations = |backend: &mut SceneBackend<'_>, duration| {
        monitor.take_frames();
        let until = Instant::now() + duration;
        let mut presented = 0;
        while Instant::now() < until {
            backend.tick();
            presented += monitor
                .take_frames()
                .iter()
                .filter(|sample| sample.presented)
                .count();
            std::thread::sleep(Duration::from_millis(2));
        }
        presented
    };
    observe_presentations(&mut backend, Duration::from_millis(200));
    let paused = observe_presentations(&mut backend, Duration::from_millis(250));
    assert!(paused <= 1, "unchanged video was submitted {paused} times");

    gpu.set_limit(1 << 30).unwrap();
    monitor.resize_smoke((192, 108));
    let resized = observe_presentations(&mut backend, Duration::from_millis(500));
    assert!(resized >= 1, "paused video was not submitted after resize");
    let settled = observe_presentations(&mut backend, Duration::from_millis(250));
    assert!(settled <= 1, "resized video was submitted {settled} times");

    backend.command(BackendCommand::Pause {
        session,
        paused: false,
    });
    let resumed = observe_presentations(&mut backend, Duration::from_millis(350));
    assert!(resumed >= 2, "video did not resume presenting");
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[test]
#[ignore = "requires an isolated Wayland output"]
fn static_rust_scene_presents_after_property_changes_and_resize() {
    let temp = support::TempDir::new();
    let project = temp.0.join("static-scene");
    copy_fixture(&project, "1.0,0.0,0.0");
    std::fs::write(
        project.join("shaders/rectangle.frag"),
        include_str!("../../../tests/rewrite/fixtures/authored-size/shaders/rectangle.frag"),
    )
    .unwrap();
    let edit = |name: &str, change: fn(&mut serde_json::Value)| {
        let path = project.join(name);
        let mut document = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        change(&mut document);
        std::fs::write(path, serde_json::to_vec(&document).unwrap()).unwrap();
    };
    edit("project.json", |project| {
        project["general"]["properties"]["show"] = serde_json::json!({"type":"bool","value":true});
    });
    edit("scene.json", |scene| {
        scene["objects"][0]["visible"] = serde_json::json!({"value":true,"user":"show"});
    });
    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(vec![(project.clone(), project.clone())], 60).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        catalog,
        OutputId::new(std::env::var("LWE_SCENE_OUTPUT").unwrap()).unwrap(),
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    let session = lease().id();
    backend.command(BackendCommand::Prepare {
        session,
        generation: RequestGeneration(1),
        wallpaper: Box::new(wallpaper(&project)),
    });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Ready { session: ready } if *ready == session),
    );
    let prepared_gpu = gpu.used();
    backend.command(BackendCommand::Mix {
        session,
        mix: Mix {
            opacity: 1.,
            gain: 0.,
        },
    });
    backend.command(BackendCommand::Present { session });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Presented { session: presented } if *presented == session),
    );
    assert_eq!(gpu.used(), prepared_gpu);
    let observe = |backend: &mut SceneBackend<'_>| {
        monitor.take_frames();
        let until = Instant::now() + Duration::from_millis(300);
        let mut count = 0;
        while Instant::now() < until {
            backend.tick();
            count += monitor
                .take_frames()
                .iter()
                .filter(|frame| frame.presented)
                .count();
            std::thread::sleep(Duration::from_millis(2));
        }
        count
    };
    let hide = |backend: &mut SceneBackend<'_>, id: &str| {
        let request = RequestKey {
            scope: ClientScope {
                boot_id: BootId::new("static-scene-test").unwrap(),
                client_id: ClientId::new("fixture").unwrap(),
            },
            request_id: RequestId::new(id).unwrap(),
        };
        backend.command(BackendCommand::SetProperty {
            session,
            request: request.clone(),
            property: RawProperty {
                name: PropertyName::new("show").unwrap(),
                value: "false".into(),
            },
        });
        assert!(std::iter::from_fn(|| backend.poll()).any(|event| {
            matches!(event, BackendEvent::PropertyUpdated { request: reply, result: Ok(()) } if reply == request)
        }));
    };
    assert_eq!(observe(&mut backend), 0);
    backend.command(BackendCommand::Pause {
        session,
        paused: true,
    });
    hide(&mut backend, "hide");
    assert_eq!(observe(&mut backend), 0);
    backend.command(BackendCommand::Pause {
        session,
        paused: false,
    });
    assert_eq!(observe(&mut backend), 1);
    hide(&mut backend, "already-hidden");
    assert_eq!(observe(&mut backend), 0);
    let limit = gpu.limit();
    gpu.set_limit(prepared_gpu).unwrap();
    monitor.resize_smoke((192, 108));
    observe(&mut backend);
    assert!(monitor.take_errors().is_empty());
    assert_eq!(gpu.used(), prepared_gpu);
    gpu.set_limit(limit).unwrap();
    assert_eq!(observe(&mut backend), 1);
    assert_eq!(observe(&mut backend), 0);
    assert_eq!(gpu.used() - prepared_gpu, (192 * 108 - 160 * 96) * 4);
    monitor.resize_smoke((160, 96));
    assert_eq!(observe(&mut backend), 1);
    assert_eq!(observe(&mut backend), 0);
    assert_eq!(gpu.used(), prepared_gpu);
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}

#[test]
#[ignore = "requires an isolated Wayland output and the CEF Web host"]
fn static_web_submits_only_new_images_and_required_presentations() {
    let temp = support::TempDir::new();
    std::fs::write(
        temp.0.join("project.json"),
        r#"{"type":"web","title":"Static Web","file":"index.html","general":{"properties":{"changed":{"type":"bool","text":"Changed","value":false}}}}"#,
    )
    .unwrap();
    std::fs::write(
        temp.0.join("index.html"),
        r#"<!doctype html><style>html{background:rgb(17,38,54);height:100%}</style>
        <script>window.wallpaperPropertyListener={applyUserProperties(p){if(p.changed)document.documentElement.style.background=p.changed.value?'rgb(54,81,107)':'rgb(17,38,54)'}}</script>"#,
    )
    .unwrap();
    let cpu = Budget::default();
    let gpu = Budget::default();
    let service = Preparation::new(Default::default(), cpu.clone()).unwrap();
    let catalog = SceneCatalog::load(vec![(temp.0.clone(), temp.0.clone())], 60).unwrap();
    let (mut backend, monitor) = SceneBackend::connect(
        &service,
        catalog,
        OutputId::new(std::env::var("LWE_SCENE_OUTPUT").unwrap()).unwrap(),
        cpu.clone(),
        gpu.clone(),
        Some((160, 96)),
    )
    .unwrap();
    let session = lease().id();
    backend.command(BackendCommand::Prepare {
        session,
        generation: RequestGeneration(1),
        wallpaper: Box::new(wallpaper(&temp.0)),
    });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Ready { session: ready } if *ready == session),
    );
    backend.command(BackendCommand::Mix {
        session,
        mix: Mix {
            opacity: 1.,
            gain: 0.,
        },
    });
    backend.command(BackendCommand::Present { session });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Presented { session: presented } if *presented == session),
    );
    let observe = |backend: &mut SceneBackend<'_>, duration| {
        monitor.take_frames();
        let until = Instant::now() + duration;
        let mut count = 0;
        while Instant::now() < until {
            backend.tick();
            count += monitor
                .take_frames()
                .iter()
                .filter(|frame| frame.presented)
                .count();
            std::thread::sleep(Duration::from_millis(2));
        }
        count
    };
    observe(&mut backend, Duration::from_millis(250));
    assert_eq!(observe(&mut backend, Duration::from_millis(300)), 0);

    backend.command(BackendCommand::SetProperty {
        session,
        request: RequestKey {
            scope: ClientScope {
                boot_id: BootId::new("static-web-test").unwrap(),
                client_id: ClientId::new("fixture").unwrap(),
            },
            request_id: RequestId::new("change").unwrap(),
        },
        property: RawProperty {
            name: PropertyName::new("changed").unwrap(),
            value: "true".into(),
        },
    });
    assert!(observe(&mut backend, Duration::from_millis(500)) >= 1);
    assert_eq!(observe(&mut backend, Duration::from_millis(300)), 0);
    monitor.enable_pixel_readback(true);
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        backend.tick();
        if monitor
            .take_frames()
            .iter()
            .any(|frame| frame.pixel == Some([54, 81, 107, 255]))
        {
            break;
        }
        assert!(
            Instant::now() < until,
            "updated Web pixels were not rendered"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    monitor.enable_pixel_readback(false);
    observe(&mut backend, Duration::from_millis(100));
    assert_eq!(observe(&mut backend, Duration::from_millis(250)), 0);

    backend.command(BackendCommand::Present { session });
    wait_event(
        &mut backend,
        &monitor,
        |event| matches!(event, BackendEvent::Presented { session: presented } if *presented == session),
    );
    monitor.resize_smoke((192, 108));
    assert!(observe(&mut backend, Duration::from_millis(500)) >= 1);
    assert_eq!(observe(&mut backend, Duration::from_millis(300)), 0);
    assert!(monitor.take_errors().is_empty());
    drop(backend);
    drop(service);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
}
