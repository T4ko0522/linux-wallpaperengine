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
#[ignore = "requires an isolated nested niri and the fixed CEF Web host"]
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
        mouse: (0.0, 0.0, 0),
        session,
        generation: 1,
        time: 0.0,
        delta: 0.0,
        mix: Mix {
            opacity: 1.0,
            gain: 0.0,
        },
        preserve_resize: true,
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
    let first_charge = gpu.used();
    assert_eq!(
        host.upload_web(key, session, &snapshot, &gpu)?,
        WebUpload::Uploaded
    );
    assert_eq!(gpu.used(), first_charge);
    drop(snapshot);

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
