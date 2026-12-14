//! Bounded own-surface live probe; audio is isolated through mpv ao=null.
#[path = "live/frame_progress.rs"]
mod frame_progress;
use super::{OwnedVideo, VideoCleanup, video::VideoPrograms};
use glow::HasContext;
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use wallpaperengine_media::{
    AudioOutput, State, VideoAsset, VideoDecoder, VideoPlayback, VideoPreparer,
};
use wallpaperengine_platform::{
    Result,
    wayland::{OutputKey, WaylandHost},
};
use wallpaperengine_resources::Budget;
fn wait(
    host: &mut WaylandHost<OwnedVideo>,
    key: OutputKey,
    size: Option<(u32, u32)>,
) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(4);
    while host
        .snapshot(key)
        .and_then(|o| o.size)
        .is_none_or(|s| size.is_some_and(|v| s.logical != v))
    {
        assert!(Instant::now() < until);
        host.poll_events()?;
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}
#[test]
#[ignore = "authorized niri own-surface probe; LWE_VIDEO_FIXTURE must name generated numbered video"]
fn owned_video_wayland() -> Result<()> {
    let path = std::env::var("LWE_VIDEO_FIXTURE")
        .ok()
        .ok_or("provide generated numbered video fixture")?;
    let pool = VideoPreparer::new(NonZeroUsize::new(2).unwrap());
    let cleanup = VideoCleanup::default();
    let mut host = WaylandHost::<OwnedVideo>::connect(30)?;
    let cpu = Budget::default();
    let gpu = Budget::gpu(usize::MAX)?;
    host.set_program_gpu_budget(gpu.clone())?;
    let wake_pending = Arc::new(AtomicBool::new(true));
    let wake: wallpaperengine_media::VideoWake = {
        let pending = wake_pending.clone();
        Arc::new(move || pending.store(true, Ordering::Release))
    };
    host.set_program_wakeup(Some(wake.clone()));
    let names: Vec<_> = host.outputs().into_iter().filter_map(|o| o.name).collect();
    assert!(!names.is_empty(), "no configured test output");
    let mut last_generation = None;
    for iteration in 0..2 {
        let keys: Vec<_> = names
            .iter()
            .map(|n| host.open_smoke(n, (96, 64)))
            .collect::<Result<_>>()?;
        for key in &keys {
            wait(&mut host, *key, None)?;
        }
        println!("{}", host.graphics_info(keys[0])?);
        let input = std::fs::File::open(&path)?;
        let length = usize::try_from(input.metadata()?.len())?;
        let asset = VideoAsset::read_accounted(input, length, &cpu)?;
        let stats = asset.stats();
        let mut preparation = pool.start_with_wakeup(
            asset,
            1.0,
            true,
            AudioOutput::Null,
            host.access_resources(keys[0], |proof, _| {
                Ok(VideoPlayback::for_renderer(VideoDecoder::No, &unsafe {
                    proof.get_parameter_string(glow::RENDERER)
                }))
            })?,
            wake.clone(),
        )?;
        let until = Instant::now() + Duration::from_secs(5);
        let mut old_frames = 0;
        let prepared = loop {
            if let Some(prepared) = preparation.poll()? {
                break prepared;
            }
            assert!(Instant::now() < until);
            host.poll_events()?;
            for key in host.ready_outputs() {
                host.render(key, |proof, _, _| {
                    unsafe {
                        proof.clear_color(0., 1., 0., 1.);
                        proof.clear(glow::COLOR_BUFFER_BIT);
                    }
                    Ok(())
                })?;
                host.present(key)?;
                old_frames += 1;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        let programs = VideoPrograms::new(cpu.clone(), gpu.clone())?;
        host.install_resources(keys[0], |proof| {
            OwnedVideo::attach(&proof, prepared, cleanup.clone(), programs.clone())
        })?;
        let generation = host.generation().unwrap();
        assert_ne!(Some(generation), last_generation);
        last_generation = Some(generation);
        let startup = Instant::now();
        let startup_deadline = startup + Duration::from_secs(4);
        let mut playback_start: Option<Instant> = None;
        let mut progress = frame_progress::Progress::default();
        let mut presentations = 0;
        let mut frames = 0;
        let mut phases = [0; 3];
        let mut running = false;
        let mut started = false;
        let mut resized = false;
        let mut partial = false;
        let clock_output = keys[0];
        let mut clock_extent = None;
        let mut draw_requested = true;
        let mut next_retry = Instant::now();
        let mut retry_requested = false;
        let mut retained_generation = 0u64;
        let mut awaiting_clock_swap = false;
        let mut submitted = BTreeMap::new();
        let mut clock_ready = 0;
        let mut due_checks = 0;
        let mut native_updates = 0;
        let mut attempts = 0;
        let mut pending_attempts = 0;
        let mut max_target_delay = Duration::ZERO;
        while playback_start.is_none_or(|start| start.elapsed() < Duration::from_secs(2)) {
            assert!(
                playback_start.is_some() || Instant::now() < startup_deadline,
                "video startup timed out: started={started} attempts={attempts} pending={pending_attempts} cache={:?}",
                host.program_cache_stats()
            );
            host.poll_events()?;
            let wake = wake_pending.swap(false, Ordering::AcqRel);
            let retry = programs.pending() && Instant::now() >= next_retry;
            if wake || retry {
                programs.pump(&mut host)?;
                if let Some(error) = programs.error() {
                    return Err(error.into());
                }
                retry_requested = true;
                next_retry = Instant::now() + Duration::from_millis(8);
            }
            let delay = host.access_resources(clock_output, |proof, video| {
                let video = video.unwrap();
                let updated = video.update(&proof)?;
                native_updates += usize::from(updated);
                draw_requested |= updated;
                running |= video.state() == State::Running;
                if running && playback_start.is_none() {
                    playback_start = Some(Instant::now());
                }
                video.next_frame_delay(&proof)
            })?;
            max_target_delay = max_target_delay.max(delay.unwrap_or_default());
            let size = host
                .snapshot(clock_output)
                .and_then(|output| output.size)
                .ok_or("clock output has no configured extent")?;
            let changed = clock_extent != Some(size.pixels);
            let due = delay.is_none_or(|remaining| remaining.is_zero());
            let pending = host.access_resources(clock_output, |_, video| {
                Ok(video.unwrap().frame_status() == wallpaperengine_media::FrameStatus::Pending)
            })?;
            if !awaiting_clock_swap
                && due
                && (changed || (draw_requested && (!pending || retry_requested)))
            {
                retry_requested = false;
                clock_extent = Some(size.pixels);
                attempts += 1;
                host.access_resources(clock_output, |proof, video| {
                    let video = video.unwrap();
                    awaiting_clock_swap =
                        video.prepare_frame(&proof, size.pixels.0, size.pixels.1, true)?;
                    retained_generation += u64::from(awaiting_clock_swap);
                    draw_requested =
                        video.frame_status() == wallpaperengine_media::FrameStatus::Pending;
                    pending_attempts += usize::from(draw_requested);
                    Ok(())
                })?;
            }
            for key in host.ready_outputs() {
                clock_ready += usize::from(key == clock_output);
                due_checks += usize::from(key == clock_output && due);
                let drawn = host.render(key, |proof, video, size| {
                    let video = video.unwrap();
                    let changed = submitted.get(&key) != Some(&(retained_generation, size.pixels));
                    let drawn = changed && video.copy_output(&proof, size)?;
                    if !drawn {
                        return Ok(None);
                    }
                    let mut pixels = [[0; 4]; frame_progress::STRIPES];
                    unsafe {
                        proof.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
                        for (index, pixel) in pixels.iter_mut().enumerate() {
                            let x = size.pixels.0 * (2 * index as i32 + 1) / 16;
                            proof.read_pixels(
                                x,
                                size.pixels.1 / 2,
                                1,
                                1,
                                glow::RGBA,
                                glow::UNSIGNED_BYTE,
                                glow::PixelPackData::Slice(Some(pixel)),
                            );
                        }
                    }
                    let id = frame_progress::decode(pixels)?;
                    Ok(Some((size.pixels, id)))
                })?;
                let Some((extent, id)) = drawn else { continue };
                if !host.present(key)? {
                    continue;
                }
                submitted.insert(key, (retained_generation, extent));
                if key == clock_output && awaiting_clock_swap {
                    awaiting_clock_swap = false;
                    host.access_resources(key, |proof, video| {
                        let video = video.unwrap();
                        video.report_presented(&proof)?;
                        if video.state() == State::Ready && !started {
                            assert_eq!(id, 0, "first paused image must be frame zero");
                            progress.observe(id, Duration::ZERO)?;
                            println!("first_frame_ms={}", startup.elapsed().as_millis());
                            video.play(&proof)?;
                            started = true;
                        }
                        Ok(())
                    })?;
                    if let Some(start) = playback_start {
                        presentations += 1;
                        let elapsed = start.elapsed();
                        if progress.observe(id, elapsed)? {
                            println!("frame id={id} elapsed_ms={}", elapsed.as_millis());
                            frames += 1;
                            phases[if partial {
                                2
                            } else if resized {
                                1
                            } else {
                                0
                            }] += 1;
                        }
                    }
                }
            }
            let elapsed = playback_start.map_or(Duration::ZERO, |start| start.elapsed());
            if elapsed > Duration::from_millis(600) && !resized {
                host.resize_smoke(keys[0], (128, 80))?;
                wait(&mut host, keys[0], Some((128, 80)))?;
                resized = true;
            }
            if keys.len() > 1 && elapsed > Duration::from_millis(1100) && !partial {
                for key in keys.iter().skip(1) {
                    host.close(*key);
                }
                host.release_retired()?;
                assert_eq!(host.generation(), Some(generation));
                partial = true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            frames >= 10,
            "insufficient frames: {frames}; started={started} running={running} clock_ready={clock_ready} due={due_checks} update={native_updates} attempts={attempts} pending={pending_attempts} max_target_delay={max_target_delay:?} phases={phases:?} cache={:?}",
            host.program_cache_stats()
        );
        assert!(
            progress.reached(Duration::from_secs(2)),
            "video stalled before the end of the measurement: last={:?}",
            progress.last
        );
        assert!(started && resized && running);
        let cache = host.program_cache_stats();
        assert!(cache.compile_jobs > 0 && cache.shader_compile_calls > 0);
        assert!(
            phases[..if keys.len() > 1 { 3 } else { 2 }]
                .iter()
                .all(|n| *n >= 3),
            "present per phase={phases:?}"
        );
        host.close(keys[0]);
        host.release_retired()?;
        assert_eq!(host.generation(), None);
        let until = Instant::now() + Duration::from_secs(5);
        while !cleanup.poll()? {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(programs.is_drained());
        assert_eq!(programs.live_leases(), 0);
        drop(programs);
        assert_eq!(cpu.used(), 0);
        assert_eq!(gpu.used(), 0);
        assert_eq!(pool.occupied(), 0);
        assert!(stats.opens.load(std::sync::atomic::Ordering::Acquire) > 0);
        assert_eq!(
            stats.opens.load(std::sync::atomic::Ordering::Acquire),
            stats.closes.load(std::sync::atomic::Ordering::Acquire)
        );
        println!(
            "PASS iteration={iteration} generation={generation} distinct_frames={frames} presentations={presentations} phases={phases:?} running={running} partial_output_removed={partial} old_frames_during_prepare={old_frames} streams={stats:?} resized/final/reaped"
        );
    }
    Ok(())
}
