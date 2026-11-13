use glow::HasContext;
use std::{
    ffi::{CString, c_void},
    sync::Arc,
    time::{Duration, Instant},
};
use wallpaperengine_media::{
    AudioOutput, MemoryAsset, PreparedVideo, State, StopReceipt, VideoPreparer, VideoSession,
};
use wallpaperengine_platform::{Extent, GlResolver, X11Output};
unsafe fn address(data: *const c_void, name: &str) -> *mut c_void {
    let resolver = unsafe { &*data.cast::<GlResolver<'_>>() };
    CString::new(name).map_or(std::ptr::null_mut(), |name| resolver.resolve(&name))
}
fn volume(video: &mut VideoSession<'_>) -> Result<f64, String> {
    video.request_volume()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        video.update()?;
        if let Some(v) = video.observed_volume() {
            return Ok(v);
        }
        if Instant::now() > deadline {
            return Err("volume query timeout".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn prepare(pool: &VideoPreparer, asset: MemoryAsset, volume: f64) -> Result<PreparedVideo, String> {
    let mut job = pool.start(asset, volume, false, AudioOutput::Null)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(ready) = job.poll()? {
            return Ok(ready);
        }
        if Instant::now() > deadline {
            return Err("prepare timeout".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn wait_cleanup(mut receipt: StopReceipt) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !receipt.poll()? {
        if Instant::now() > deadline {
            return Err("video cleanup timeout".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}
fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let pool = VideoPreparer::new(std::num::NonZeroUsize::new(2).unwrap());
    let path = std::env::args()
        .nth(1)
        .ok_or("provide generated red video fixture")?;
    let bytes: Arc<[u8]> = std::fs::read(path)?.into();
    let weak = Arc::downgrade(&bytes);
    let asset = MemoryAsset::new(bytes);
    let stats = asset.stats();
    let mut output = X11Output::open_smoke_window(Extent::new(96, 64)?)?;
    println!("{}", output.graphics_info()?);
    let borrowed = output.borrow_gl()?;
    let resolver = borrowed.resolver();
    let bad_bytes: Arc<[u8]> = vec![1, 2, 3].into();
    let bad_weak = Arc::downgrade(&bad_bytes);
    unsafe fn no_address(_: *const c_void, _: &str) -> *mut c_void {
        std::ptr::null_mut()
    }
    let bad_prepared = prepare(&pool, MemoryAsset::new(bad_bytes), 1.0)?;
    let Err(failure) = (unsafe { bad_prepared.attach(&resolver, no_address) }) else {
        panic!("mpv accepted a loader that resolved no GL functions");
    };
    wait_cleanup(failure.cleanup)?;
    assert!(bad_weak.upgrade().is_none());

    let prepared = prepare(&pool, asset, 0.8)?;
    let mut video = match unsafe { prepared.attach(&resolver, address) } {
        Ok(video) => video,
        Err(failure) => {
            wait_cleanup(failure.cleanup)?;
            return Err(failure.error.into());
        }
    };
    std::thread::sleep(Duration::from_millis(350)); // before any update/property poll
    assert_eq!(volume(&mut video)?, 0.0);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if video.update()? {
            // Explicit regression: mpv moves next_frame to cur_frame after ~200ms.
            std::thread::sleep(Duration::from_millis(350));
            let extent = borrowed.drawable_extent()?;
            if unsafe { video.render(0, extent.width().into(), extent.height().into(), true)? } {
                break;
            }
        }
        assert!(Instant::now() < deadline, "first video frame timeout");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(video.state(), State::Ready);
    let extent = borrowed.drawable_extent()?;
    let mut pixel = [0u8; 4];
    unsafe {
        borrowed.gl().read_pixels(
            i32::from(extent.width()) / 2,
            i32::from(extent.height()) / 2,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixel)),
        );
    }
    println!("first frame RGBA={pixel:?}; stream={stats:?}");
    assert!(pixel[0] > 240 && pixel[1] < 10 && pixel[2] < 10);
    borrowed.present()?;
    video.report_presented();
    video.set_audio(0.8, 0.5, false)?;
    assert_eq!(volume(&mut video)?, 40.0);
    video.play()?;
    let start = Instant::now();
    let mut frames = 0;
    while start.elapsed() < Duration::from_millis(350) {
        if video.update()?
            && unsafe { video.render(0, extent.width().into(), extent.height().into(), true)? }
        {
            borrowed.present()?;
            video.report_presented();
            frames += 1;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(frames >= 2, "playing frames={frames}");
    println!("playing frames in 350ms={frames}");
    video.pause()?;
    video.stop();
    video.stop();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !video.poll_stop() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(weak.upgrade().is_none());
    assert_eq!(
        stats.opens.load(std::sync::atomic::Ordering::SeqCst),
        stats.closes.load(std::sync::atomic::Ordering::SeqCst)
    );
    println!("Ready/play/pause/stop passed; buffer reclaimed; {stats:?}");
    Ok(())
}
