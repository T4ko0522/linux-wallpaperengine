//! Process-main pump for a control worker that owns the daemon and render drain.
use std::{io, time::Duration};
use wallpaperengine_media::audio_runtime::{AudioClient, AudioRuntime};

/// Run control initialization, serving and destruction while main services SDL.
///
/// # Safety
/// Must be called on the process main thread with the exclusive SDL ownership
/// required by `AudioRuntime::new`. The worker must finish all render shutdown
/// receipts before returning; it must not detach owners using this client.
pub unsafe fn run(
    control: impl FnOnce(AudioClient) -> io::Result<()> + Send + 'static,
) -> io::Result<()> {
    // Lazy: claiming ownership does not initialize SDL or open any device.
    let mut audio = unsafe { AudioRuntime::new(64)? };
    let client = audio.client();
    let worker = std::thread::Builder::new()
        .name("daemon-control".into())
        .spawn(move || control(client))?;
    // This includes startup (lock/settings/factory) and Server/Owner drops.
    // In particular, never block main on a startup recv or premature join.
    while !worker.is_finished() {
        audio.pump();
        std::thread::sleep(Duration::from_millis(1));
    }
    let result = worker
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("daemon control worker panicked")));
    audio.shutdown();
    while !audio.is_shutdown() {
        audio.pump();
    }
    result
}
