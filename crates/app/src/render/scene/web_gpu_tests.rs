use super::*;
use std::time::{Duration, Instant};
use wallpaperengine_media::web::{Extent, Session, SessionConfig, SharedBudget};
use wallpaperengine_protocol::BootTimeMs;
use wallpaperengine_runtime::{
    MonotonicClock,
    session::{Action, AttemptGeneration, Mix, Persistence, Request, SessionId, Transition},
};

struct Clock;
impl MonotonicClock for Clock {
    fn now(&self) -> BootTimeMs {
        BootTimeMs(0)
    }
}

fn session_id() -> SessionId {
    Transition::new(Clock)
        .replace(Request {
            ticket: (),
            generation: AttemptGeneration(1),
            persistence: Persistence::Save,
        })
        .unwrap()
        .into_iter()
        .find_map(|action| match action {
            Action::Prepare { lease, .. } => Some(lease.id()),
            _ => None,
        })
        .unwrap()
}

fn wait<T>(mut poll: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(result) = poll()? {
            return Ok(result);
        }
        if Instant::now() >= deadline {
            return Err("Web texture test timed out".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn read_frame(web: &mut Session) -> Result<wallpaperengine_media::web::Frame> {
    wait(|| {
        web.poll()?;
        if let Some(error) = web.failure() {
            return Err(error.to_owned().into());
        }
        if !web.loaded() {
            return Ok(None);
        }
        let Some(frame) = web.latest_frame()? else {
            return Ok(None);
        };
        // Loaded can race the first paint of about:blank. Only continue after
        // the fixture's opaque blue lower half reaches the shared image.
        let lower = frame.extent().byte_len() * 3 / 4;
        Ok((frame.pixels()[lower..lower + 4] == [255, 0, 0, 255]).then_some(frame))
    })
}

fn pixel_at(host: &mut SceneHost, key: OutputKey, x: i32, y: i32) -> Result<[u8; 4]> {
    use glow::HasContext;
    host.host.access_resources(key, |proof, _| {
        let mut pixel = [0; 4];
        unsafe {
            proof.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            proof.read_pixels(
                x,
                y,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixel)),
            );
        }
        Ok(pixel)
    })
}

fn assert_color(actual: [u8; 4], expected: [u8; 4]) {
    assert!(
        actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1),
        "pixel {actual:?}; expected {expected:?}"
    );
}

#[test]
#[ignore = "requires an isolated Wayland output with DMA-BUF import and CEF 158"]
fn web_dmabuf_copies_before_return_and_preserves_pixels_after_resize() -> Result<()> {
    use wallpaperengine_media::web::{
        Playback, PlaybackAudio, RequestIdentity, StopProgress, StopReason,
    };

    let mut host = SceneHost::connect(30)?;
    let cpu = Budget::default();
    let gpu = Budget::default();
    host.set_program_gpu_budget(gpu.clone())?;
    let key = host.open_smoke(&std::env::var("LWE_SCENE_OUTPUT")?, (64, 64))?;
    wait(|| {
        host.poll_events()?;
        Ok(host.snapshot(key).and_then(|output| output.size))
    })?;
    host.install_empty(key)?;
    let program = host.request_program(super::super::compositor::artifact(&cpu)?)?;
    let program = wait(|| {
        host.poll_program_cache()?;
        program.poll().transpose().map_err(Into::into)
    })?;
    host.install_compositor(key, program, &gpu)?;

    let budget = SharedBudget::new(0);
    let first = Extent::new(64, 64)?;
    let next = Extent::new(80, 64)?;
    let mut config = SessionConfig::new(
        std::env::var_os("WALLPAPERENGINE_WEB_HOST")
            .ok_or("missing fixed CEF host")?
            .into(),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/web_gpu"),
        first,
    );
    config.entry = "entry.html".into();
    config.slot_capacity = next.byte_len();
    let display = host
        .web_dma_display()
        .ok_or("no supported Web DMA-BUF display")?;
    let (mut playback, mut frames) = Playback::start_dmabuf(
        RequestIdentity::new(1)?,
        config,
        budget.clone(),
        PlaybackAudio::Silent,
        display,
    )?;
    let session = session_id();
    let mut frame = SceneFrame {
        mouse: None,
        pointer_samples: Default::default(),
        session,
        generation: 1,
        time: 0.,
        delta: 0.,
        mix: Mix {
            opacity: 1.,
            gain: 0.,
        },
        preserve_resize: true,
        web_render_scale: wallpaperengine_protocol::WebRenderScale::new(100).unwrap(),
        paused: false,
        audio_suppressed: true,
        wall: super::super::scene_clock::WallClockSnapshot::new(0, 0.)?,
        bands: Default::default(),
        media: None,
    };
    let mut generation = 1;
    for extent in [first, next, first] {
        let size = host.snapshot(key).unwrap().size.unwrap();
        wait(|| {
            if let Some(failure) = playback.stop_receipt().failure() {
                return Err(format!("CEF DMA-BUF playback failed: {failure:?}").into());
            }
            let Some(paint) = frames.receive(generation, extent)? else {
                return Ok(None);
            };
            assert_eq!(
                host.upload_web_dmabuf(key, session, paint, &gpu)?,
                WebUpload::Uploaded
            );
            host.composite(
                key,
                std::slice::from_ref(&frame),
                size,
                [0., 0., 1., 1.],
                false,
            )?;
            assert_color(pixel_at(&mut host, key, 10, 10)?, [0, 0, 255, 255]);
            assert_color(pixel_at(&mut host, key, 10, 55)?, [128, 0, 0, 255]);
            Ok(Some(()))
        })?;
        if generation < 3 {
            let requested = if generation == 1 { next } else { first };
            generation = wait(|| match playback.resize(requested) {
                Ok(epoch) => Ok(Some(epoch + 1)),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
                Err(error) => Err(error.into()),
            })?;
        }
    }
    host.resize_smoke(key, (128, 128))?;
    let size = wait(|| {
        host.poll_events()?;
        Ok(host
            .snapshot(key)
            .and_then(|output| output.size)
            .filter(|size| size.logical == (128, 128)))
    })?;
    frame.web_render_scale = wallpaperengine_protocol::WebRenderScale::new(50).unwrap();
    let report = host.render_sessions(key, std::slice::from_ref(&frame), size, &gpu)?;
    assert_eq!(report.current_size, [session]);
    let capture = host.read_capture(key, session, size, &cpu, &gpu)?;
    assert_eq!((capture.width, capture.height), (128, 128));
    assert!(capture.top_left);
    assert_color(capture.rgba[..4].try_into().unwrap(), [128, 0, 0, 128]);
    drop(capture);
    let receipt = playback.stop();
    drop(frames);
    wait(|| match receipt.poll() {
        StopProgress::Pending => Ok(None),
        StopProgress::Completed => Ok(Some(())),
        state => Err(format!("DMA-BUF cleanup was not verified: {state:?}").into()),
    })?;
    assert_eq!(
        receipt.status()?.shutdown.unwrap().reason,
        StopReason::Graceful
    );
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.cpu_used(), 0);
    host.stop_session(session)?;
    Ok(())
}

fn change_block(
    web: &mut Session,
    property: &str,
    x: usize,
    y: usize,
) -> Result<wallpaperengine_media::web::Frame> {
    web.set_properties(serde_json::json!({property: {"value": true}}))?;
    wait(|| {
        web.poll()?;
        if let Some(error) = web.failure() {
            return Err(error.to_owned().into());
        }
        let Some(frame) = web.latest_frame()? else {
            return Ok(None);
        };
        let offset = (y * frame.extent().width() as usize + x) * 4;
        Ok((frame.pixels()[offset..offset + 4] == [0, 255, 0, 255]).then_some(frame))
    })
}

#[test]
#[ignore = "requires an isolated Wayland output and the fixed CEF Web host"]
fn web_mapped_upload_recovers_after_the_destination_disappears() -> Result<()> {
    use glow::HasContext;
    use wallpaperengine_media::web::{
        FrameUpdate, Playback, PlaybackAudio, RequestIdentity, StopProgress,
    };

    let mut host = SceneHost::connect(30)?;
    let gpu = Budget::default();
    let cpu = Budget::default();
    let key = host.open_smoke(&std::env::var("LWE_SCENE_OUTPUT")?, (64, 64))?;
    wait(|| {
        host.poll_events()?;
        Ok(host.snapshot(key).and_then(|output| output.size))
    })?;
    host.install_empty(key)?;
    let budget = SharedBudget::default();
    let mut config = SessionConfig::new(
        std::env::var_os("WALLPAPERENGINE_WEB_HOST")
            .ok_or("missing fixed CEF host")?
            .into(),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/web_gpu"),
        Extent::new(64, 64)?,
    );
    config.entry = "entry.html".into();
    let mut playback = Playback::start(
        RequestIdentity::new(1)?,
        config,
        budget.clone(),
        PlaybackAudio::Silent,
    )?;
    let session = session_id();
    let latest = |playback: &mut Playback, base| match playback.latest_frame_for_upload(base) {
        Ok(frame) => Ok(frame),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error.into()),
    };
    let first = wait(|| {
        Ok(latest(&mut playback, None)?.and_then(|paint| {
            if let FrameUpdate::Full(frame) = paint.frame {
                let lower = frame.extent().byte_len() * 3 / 4;
                if frame.pixels()[lower..lower + 4] == [255, 0, 0, 255] {
                    return Some(frame);
                }
            }
            None
        }))
    })?;
    assert_eq!(
        host.upload_web(key, session, &first, &gpu)?,
        WebUpload::Uploaded
    );
    let mut base = first.id();
    drop(first);
    for tint in [true, false] {
        // Register the upload base before CEF paints the changed full page.
        wait(|| {
            playback
                .latest_frame_for_upload(Some(base))
                .map(|_| Some(()))
                .or_else(|error| {
                    if error.kind() == std::io::ErrorKind::WouldBlock {
                        Ok(None)
                    } else {
                        Err(error)
                    }
                })
                .map_err(Into::into)
        })?;
        wait(
            || match playback.set_properties(serde_json::json!({"tint": {"value": tint}})) {
                Ok(()) => Ok(Some(())),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
                Err(error) => Err(error.into()),
            },
        )?;
        let mut pending = Some(wait(|| latest(&mut playback, Some(base)))?);
        let FrameUpdate::Mapped(frame) = &pending.as_ref().unwrap().frame else {
            panic!("whole CEF paint must hold a shared slot");
        };
        base = frame.id();
        if tint {
            let pbo = host.host.access_resources(key, |proof, _| unsafe {
                let pbo = proof.create_buffer()?;
                proof.bind_buffer(glow::PIXEL_UNPACK_BUFFER, Some(pbo));
                proof.buffer_data_size(glow::PIXEL_UNPACK_BUFFER, 4, glow::STREAM_DRAW);
                proof.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 100);
                Ok(pbo)
            })?;
            let uploaded = host.upload_web_mapped(key, session, frame);
            host.host.access_resources(key, |proof, _| {
                unsafe { proof.delete_buffer(pbo) };
                Ok(())
            })?;
            assert_eq!(uploaded?, WebUpload::Uploaded);
            drop(pending);
            let capture = host.read_capture(
                key,
                session,
                host.snapshot(key).unwrap().size.unwrap(),
                &cpu,
                &gpu,
            )?;
            assert_color(capture.rgba[..4].try_into().unwrap(), [0, 128, 0, 128]);
        } else {
            host.stop_session(session)?;
            assert_eq!(
                host.upload_web_mapped(key, session, frame)?,
                WebUpload::NeedsFull
            );
            wait(|| match playback.request_full_frame(&mut pending) {
                Ok(()) => Ok(Some(())),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
                Err(error) => Err(error.into()),
            })?;
            let recovered = wait(|| latest(&mut playback, None))?;
            let FrameUpdate::Full(frame) = recovered.frame else {
                panic!("the lost GPU target requires an owned image");
            };
            assert_eq!(frame.id(), base);
            assert_eq!(
                host.upload_web(key, session, &frame, &gpu)?,
                WebUpload::Uploaded
            );
            let capture = host.read_capture(
                key,
                session,
                host.snapshot(key).unwrap().size.unwrap(),
                &cpu,
                &gpu,
            )?;
            assert_color(capture.rgba[..4].try_into().unwrap(), [128, 0, 0, 128]);
        }
    }
    let receipt = playback.stop();
    wait(|| match receipt.poll() {
        StopProgress::Pending => Ok(None),
        StopProgress::Completed => Ok(Some(())),
        state => Err(format!("shared CEF cleanup was not verified: {state:?}").into()),
    })?;
    assert_eq!(budget.used(), 0);
    host.stop_session(session)?;
    assert_eq!(gpu.used(), 0);
    Ok(())
}

#[test]
#[ignore = "requires an isolated Wayland output and the fixed CEF Web host"]
fn web_gpu_preserves_orientation_and_premultiplied_alpha() -> Result<()> {
    use glow::HasContext;
    let mut host = SceneHost::connect(30)?;
    let cpu = Budget::default();
    let gpu = Budget::default();
    host.set_program_gpu_budget(gpu.clone())?;
    let key = host.open_smoke(&std::env::var("LWE_SCENE_OUTPUT")?, (64, 64))?;
    wait(|| {
        host.poll_events()?;
        Ok(host.snapshot(key).and_then(|output| output.size))
    })?;
    host.install_empty(key)?;
    let program = host.request_program(super::super::compositor::artifact(&cpu)?)?;
    let program = wait(|| {
        host.poll_program_cache()?;
        program.poll().transpose().map_err(Into::into)
    })?;
    host.install_compositor(key, program, &gpu)?;

    let budget = SharedBudget::default();
    let mut config = SessionConfig::new(
        std::env::var_os("WALLPAPERENGINE_WEB_HOST")
            .ok_or("missing fixed CEF host")?
            .into(),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/web_gpu"),
        Extent::new(64, 64)?,
    );
    config.entry = "entry.html".into();
    config.slot_capacity = Extent::new(80, 64)?.byte_len();
    let mut web = Session::spawn(config, budget.clone())?;
    let frame = read_frame(&mut web)?;
    // CEF emits premultiplied BGRA. Red is in byte 2 and already halved.
    assert_color(frame.pixels()[..4].try_into().unwrap(), [0, 0, 128, 128]);
    let session = session_id();
    // A previous native renderer may leave unpack state or a PBO bound.
    // With offsets and a PBO, a raw slice upload would address that buffer.
    host.host
        .access_resources(key, |proof, _| {
            unsafe {
                let pbo = proof.create_buffer()?;
                proof.bind_buffer(glow::PIXEL_UNPACK_BUFFER, Some(pbo));
                proof.buffer_data_size(glow::PIXEL_UNPACK_BUFFER, 4, glow::STREAM_DRAW);
                proof.pixel_store_i32(glow::UNPACK_ALIGNMENT, 8);
                proof.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 77);
                proof.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, 2);
                proof.pixel_store_i32(glow::UNPACK_SKIP_ROWS, 3);
                // Deleting a bound PBO also unbinds it, so keep its name until
                // after upload. The return value is scoped to this test.
                Ok(pbo)
            }
        })
        .and_then(|pbo| {
            let uploaded = host.upload_web(key, session, &frame, &gpu);
            host.host.access_resources(key, |proof, _| {
                unsafe { proof.delete_buffer(pbo) };
                Ok(())
            })?;
            assert_eq!(uploaded?, WebUpload::Uploaded);
            Ok(())
        })?;
    drop(frame);
    fn draw(
        host: &mut SceneHost,
        key: OutputKey,
        frame: &SceneFrame,
        gpu: &Budget,
    ) -> Result<FrameReport> {
        let size = host.snapshot(key).unwrap().size.unwrap();
        let frames = std::slice::from_ref(frame);
        let report = host.render_sessions(key, frames, size, gpu)?;
        host.composite(key, frames, size, [0., 0., 1., 1.], false)?;
        Ok(report)
    }
    let mut frame = SceneFrame {
        mouse: None,
        pointer_samples: Default::default(),
        session,
        generation: 1,
        time: 0.0,
        delta: 0.0,
        mix: Mix {
            opacity: 1.0,
            gain: 0.0,
        },
        preserve_resize: true,
        web_render_scale: wallpaperengine_protocol::WebRenderScale::new(100).unwrap(),
        paused: false,
        audio_suppressed: true,
        wall: super::super::scene_clock::WallClockSnapshot::new(0, 0.0)?,
        bands: Default::default(),
        media: None,
    };
    for (opacity, upper, lower) in [
        (1.0, [128, 0, 0, 255], [0, 0, 255, 255]),
        (0.5, [64, 0, 0, 255], [0, 0, 128, 255]),
    ] {
        frame.mix.opacity = opacity;
        let report = draw(&mut host, key, &frame, &gpu)?;
        assert!(report.failed.is_empty());
        assert_eq!(report.current_size, [session]);
        assert_color(pixel_at(&mut host, key, 32, 48)?, upper);
        assert_color(pixel_at(&mut host, key, 32, 16)?, lower);
    }

    // Exercise the same-size upload path as well. Binding and row state must
    // be reset for this path independently of initial allocation.
    host.host.access_resources(key, |proof, _| {
        unsafe { proof.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 77) };
        Ok(())
    })?;
    web.reload()?;
    let snapshot = read_frame(&mut web)?;
    assert_eq!(
        snapshot.damage(),
        None,
        "the first paint after reload is full"
    );
    let first_charge = gpu.used();
    assert_eq!(
        host.upload_web(key, session, &snapshot, &gpu)?,
        WebUpload::Uploaded
    );
    assert_eq!(gpu.used(), first_charge);
    let last_uploaded = snapshot.number();
    drop(snapshot);

    let capture = host.read_capture(
        key,
        session,
        host.snapshot(key).unwrap().size.unwrap(),
        &cpu,
        &gpu,
    )?;
    assert_eq!((capture.width, capture.height), (64, 64));
    assert!(capture.top_left);
    let lower = 64 * 48 * 4;
    assert_color(capture.rgba[..4].try_into().unwrap(), [128, 0, 0, 128]);
    assert_color(
        capture.rgba[lower..lower + 4].try_into().unwrap(),
        [0, 0, 255, 255],
    );
    drop(capture);

    frame.mix.opacity = 1.0;
    let first = change_block(&mut web, "first", 9, 12)?;
    assert_eq!(first.number(), last_uploaded + 1);
    assert!(first.damage().is_some(), "CEF must report partial damage");
    assert_eq!(
        host.upload_web(key, session, &first, &gpu)?,
        WebUpload::Uploaded
    );
    drop(first);
    draw(&mut host, key, &frame, &gpu)?;
    assert_color(pixel_at(&mut host, key, 9, 51)?, [0, 255, 0, 255]);
    assert_color(pixel_at(&mut host, key, 9, 50)?, [0, 255, 0, 255]);
    assert_color(pixel_at(&mut host, key, 9, 49)?, [0, 255, 0, 255]);
    assert_color(pixel_at(&mut host, key, 14, 51)?, [128, 0, 0, 255]);

    let skipped = change_block(&mut web, "second", 22, 39)?;
    let skipped_number = skipped.number();
    drop(skipped);
    let latest = change_block(&mut web, "third", 47, 45)?;
    assert_eq!(latest.number(), skipped_number + 1);
    assert!(
        latest.damage().is_some(),
        "gap must end with partial damage"
    );
    assert_eq!(
        host.upload_web(key, session, &latest, &gpu)?,
        WebUpload::Uploaded
    );
    drop(latest);
    draw(&mut host, key, &frame, &gpu)?;
    assert_color(pixel_at(&mut host, key, 22, 24)?, [0, 255, 0, 255]);
    assert_color(pixel_at(&mut host, key, 47, 18)?, [0, 255, 0, 255]);

    host.resize_smoke(key, (80, 64))?;
    wait(|| {
        host.poll_events()?;
        Ok(host
            .snapshot(key)
            .and_then(|output| output.size)
            .filter(|size| size.logical == (80, 64)))
    })?;
    web.resize(Extent::new(80, 64)?)?;
    let next = read_frame(&mut web)?;
    assert_eq!(next.generation(), 2);
    assert_eq!(next.extent(), Extent::new(80, 64)?);
    gpu.set_limit(first_charge + next.extent().byte_len() - 1)?;
    assert_eq!(
        host.upload_web(key, session, &next, &gpu)?,
        WebUpload::Retained
    );
    assert_eq!(gpu.used(), first_charge);
    frame.mix.opacity = 1.0;
    let report = draw(&mut host, key, &frame, &gpu)?;
    assert!(report.failed.is_empty());
    assert!(report.current_size.is_empty());
    assert_color(pixel_at(&mut host, key, 40, 48)?, [128, 0, 0, 255]);
    assert_color(pixel_at(&mut host, key, 40, 16)?, [0, 0, 255, 255]);

    gpu.set_limit(first_charge + next.extent().byte_len())?;
    assert_eq!(
        host.upload_web(key, session, &next, &gpu)?,
        WebUpload::Uploaded
    );
    assert_eq!(
        gpu.used(),
        first_charge + next.extent().byte_len() - Extent::new(64, 64)?.byte_len()
    );
    drop(next);
    let report = draw(&mut host, key, &frame, &gpu)?;
    assert_eq!(report.current_size, [session]);
    assert_color(pixel_at(&mut host, key, 40, 48)?, [128, 0, 0, 255]);
    assert_color(pixel_at(&mut host, key, 40, 16)?, [0, 0, 255, 255]);
    let capture = host.read_capture(
        key,
        session,
        host.snapshot(key).unwrap().size.unwrap(),
        &cpu,
        &gpu,
    )?;
    assert_eq!((capture.width, capture.height), (80, 64));
    assert_color(capture.rgba[..4].try_into().unwrap(), [128, 0, 0, 128]);
    drop(capture);

    // A half-resolution Web image remains current and capture retains RGBA
    // when the output dimensions grow independently of the CEF texture.
    host.resize_smoke(key, (160, 128))?;
    wait(|| {
        host.poll_events()?;
        Ok(host
            .snapshot(key)
            .and_then(|output| output.size)
            .filter(|size| size.logical == (160, 128)))
    })?;
    frame.web_render_scale = wallpaperengine_protocol::WebRenderScale::new(50).unwrap();
    let report = draw(&mut host, key, &frame, &gpu)?;
    assert_eq!(report.current_size, [session]);
    let size = host.snapshot(key).unwrap().size.unwrap();
    let capture = host.read_capture(key, session, size, &cpu, &gpu)?;
    assert_eq!((capture.width, capture.height), (160, 128));
    assert!(capture.top_left);
    assert_color(capture.rgba[..4].try_into().unwrap(), [128, 0, 0, 128]);
    drop(capture);

    host.stop_session(session)?;
    host.close(key);
    host.release_retired()?;
    web.request_stop()?;
    wait(|| Ok(web.poll()?))?;
    drop(web);
    assert_eq!(budget.cpu_used(), 0);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
    Ok(())
}
