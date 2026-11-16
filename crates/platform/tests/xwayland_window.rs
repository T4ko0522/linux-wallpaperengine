use glow::HasContext;
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use wallpaperengine_platform::{
    Extent, Result,
    wayland::WaylandHost,
    xwayland_window::{FrameCompletion, FrameWriter, Window},
};
use wallpaperengine_resources::Budget;

#[test]
#[ignore = "requires a Wayland EGL desktop and Xwayland; creates a small managed window"]
fn presents_and_recycles_a_dma_buf_between_display_owners() -> Result<()> {
    let budget = Budget::new(1 << 20)?;
    let extent = Extent::new(80, 48)?;
    let (frames, incoming) = mpsc::channel();
    let (releases, replies) = mpsc::channel();
    let x11 = thread::spawn(move || -> Result<()> {
        let mut window = Window::open(extent, None)?;
        let deadline = Instant::now() + Duration::from_secs(3);
        while !window.is_mapped()? {
            if !window.poll_events()? || Instant::now() >= deadline {
                return Err("Xwayland did not map the managed test window".into());
            }
            thread::sleep(Duration::from_millis(5));
        }
        let mut startup_frames = 2;
        while let Ok(frame) = incoming.recv_timeout(Duration::from_secs(3)) {
            let completion = if startup_frames > 0 {
                startup_frames -= 1;
                FrameCompletion::InitialPresentation
            } else {
                FrameCompletion::ConsumerRead
            };
            let done = window.present_frame(frame, completion)?;
            releases.send(done)?;
        }
        Ok(())
    });
    let result = (|| -> Result<()> {
        let mut wayland = WaylandHost::<()>::connect(30)?;
        let key = wayland.open_offscreen()?;
        let mut writer =
            wayland.access_resources(key, |proof, _| FrameWriter::new(&proof, extent, &budget))?;
        let transfer = (|| -> Result<()> {
            for color in [
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 0.0, 1.0, 1.0],
                [0.0, 1.0, 0.0, 1.0],
            ] {
                let frame = wayland.access_resources(key, |proof, _| {
                    let framebuffer = writer.framebuffer(&proof)?;
                    unsafe {
                        proof.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(framebuffer));
                        proof.clear_color(color[0], color[1], color[2], color[3]);
                        proof.clear(glow::COLOR_BUFFER_BIT);
                        proof.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
                    }
                    writer.publish(&proof)
                })?;
                assert!(budget.used() >= 80 * 48 * 4);
                frames
                    .send(frame)
                    .map_err(|_| "Xwayland test presenter stopped")?;
                let done = replies.recv_timeout(Duration::from_secs(3))?;
                wayland.access_resources(key, |proof, _| writer.wait_release(&proof, done))?;
            }
            Ok(())
        })();
        wayland.access_resources(key, |proof, _| writer.release(&proof))?;
        wayland.close(key);
        wayland.release_retired()?;
        transfer
    })();
    drop(frames);
    let x11 = x11.join().map_err(|_| "Xwayland test presenter panicked")?;
    x11?;
    result?;
    assert_eq!(budget.used(), 0);
    Ok(())
}
