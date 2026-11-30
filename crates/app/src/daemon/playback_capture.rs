use super::{Backend, BackendCommand, BackendEvent};
use crate::render::{scene::CapturePixels, scene_backend::SceneBackend};
use std::{
    fs::{File, OpenOptions},
    io::{self, BufWriter, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use wallpaperengine_platform::Result;
use wallpaperengine_protocol::{FilePath, RequestGeneration, Wallpaper};
use wallpaperengine_runtime::session::SessionLease;

pub(super) enum CaptureEvent {
    Frame(CapturePixels),
    Released(Result<()>),
}

pub(super) struct CaptureJob {
    pub(super) wallpaper: Wallpaper,
    pub(super) delay: Duration,
    pub(super) deadline: Option<Instant>,
    pub(super) size: wallpaperengine_protocol::Dimensions,
    pub(super) release: Arc<AtomicBool>,
    pub(super) reply: mpsc::Sender<CaptureEvent>,
}

pub(super) struct Capture<'a> {
    backend: SceneBackend<'a>,
    session: SessionLease,
    admitted: Instant,
    start: Option<Instant>,
    previous: Duration,
    interval: Duration,
    delay: Duration,
    deadline: Option<Instant>,
    release: Arc<AtomicBool>,
    reply: mpsc::Sender<CaptureEvent>,
    captured: bool,
    outcome: Option<Result<()>>,
}

impl<'a> Capture<'a> {
    pub(super) fn new(job: CaptureJob, mut backend: SceneBackend<'a>) -> Result<Self> {
        let session = SessionLease::allocate().map_err(|_| "session identity exhausted")?;
        let interval = Duration::from_secs_f64(1. / f64::from(job.wallpaper.playback.fps.get()));
        backend.command(BackendCommand::Prepare {
            session: session.id(),
            generation: RequestGeneration(1),
            wallpaper: Box::new(job.wallpaper),
        });
        Ok(Self {
            backend,
            session,
            admitted: Instant::now(),
            start: None,
            previous: Duration::ZERO,
            interval,
            delay: job.delay,
            deadline: job.deadline,
            release: job.release,
            reply: job.reply,
            captured: false,
            outcome: None,
        })
    }

    fn stop(&mut self, result: Result<()>) {
        if self.outcome.is_none() {
            self.outcome = Some(result);
            self.backend.command(BackendCommand::Stop {
                session: self.session.id(),
            });
        }
    }

    /// Returns completion only after the render session is released.
    pub(super) fn tick(&mut self, shutting_down: bool) -> Option<Result<()>> {
        if shutting_down || self.release.load(Ordering::Relaxed) {
            if self.captured {
                self.stop(Ok(()));
            } else {
                self.stop(Err("screenshot cancelled".into()));
            }
        } else if self.captured {
            // Keep the captured target until the save worker returns.
            return None;
        } else if self.start.is_none() && self.admitted.elapsed() >= Duration::from_secs(30) {
            self.stop(Err("screenshot preparation timed out".into()));
        }
        self.backend.tick();
        let mut first = false;
        while let Some(event) = self.backend.poll() {
            match event {
                BackendEvent::Ready { .. } if self.outcome.is_none() => {
                    self.start = Some(Instant::now());
                    first = true;
                }
                BackendEvent::Failed { reason, .. } => self.stop(Err(reason.into())),
                BackendEvent::OutputsLost => self.stop(Err("screenshot output was lost".into())),
                BackendEvent::OwnerLost => return Some(Err("screenshot render owner lost".into())),
                BackendEvent::Released { .. } => {
                    return Some(
                        self.outcome
                            .take()
                            .unwrap_or_else(|| Err("screenshot session ended early".into())),
                    );
                }
                _ => {}
            }
        }
        if !self.captured
            && self.outcome.is_none()
            && let Some(start) = self.start
        {
            let elapsed = if first {
                Duration::ZERO
            } else {
                start.elapsed()
            };
            let delta = elapsed - self.previous;
            if first || delta >= self.interval {
                let capture = self
                    .deadline
                    .map_or(elapsed >= self.delay, |deadline| Instant::now() >= deadline);
                match self
                    .backend
                    .capture_frame(self.session.id(), elapsed, delta, capture)
                {
                    Ok(Some(pixels)) => {
                        self.captured = true;
                        if self.reply.send(CaptureEvent::Frame(pixels)).is_err() {
                            self.stop(Ok(()));
                        }
                    }
                    Ok(None) => self.previous = elapsed,
                    Err(error) => {
                        if error.is::<wallpaperengine_platform::wayland::ContextLost>() {
                            return Some(Err(error));
                        }
                        self.stop(Err(error));
                    }
                }
            }
        }
        None
    }

    pub(super) fn owner_lost(&self) -> bool {
        self.backend.restart_required()
    }

    pub(super) fn finish(self, result: Result<()>) {
        let Self { backend, reply, .. } = self;
        drop(backend);
        let _ = reply.send(CaptureEvent::Released(result));
    }
}

pub(super) fn options(wallpaper: &mut Wallpaper) {
    super::playback::standalone_options(wallpaper);
    wallpaper.playback.audio_enabled = false;
}

pub(super) fn valid_path(path: &FilePath) -> bool {
    let path = Path::new(path.as_str());
    path.is_absolute() && ImageFormat::for_path(path).is_some()
}

#[repr(i32)]
#[derive(Clone, Copy)]
enum ImageFormat {
    Png = 0,
    Bmp = 1,
    Jpeg = 2,
}

impl ImageFormat {
    fn for_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "png" => Some(Self::Png),
            "bmp" => Some(Self::Bmp),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            _ => None,
        }
    }
}

const PNG_MEMORY_LIMIT: usize = 2 * 1024 * 1024;

unsafe extern "C" {
    fn lwe_write_capture(
        format: i32,
        callback: unsafe extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, i32),
        context: *mut std::ffi::c_void,
        width: i32,
        height: i32,
        rgba: *const u8,
        memory_limit: usize,
    ) -> i32;
}

struct ImageWriter {
    file: BufWriter<File>,
    error: Option<io::Error>,
}

unsafe extern "C" fn write_chunk(
    context: *mut std::ffi::c_void,
    data: *mut std::ffi::c_void,
    size: i32,
) {
    let writer = unsafe { &mut *context.cast::<ImageWriter>() };
    if size > 0 && writer.error.is_none() {
        let bytes = unsafe { std::slice::from_raw_parts(data.cast(), size as usize) };
        writer.error = writer.file.write_all(bytes).err();
    }
}

pub(super) fn save(mut pixels: CapturePixels, path: &FilePath) -> Result<()> {
    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

    let destination = Path::new(path.as_str());
    let format = ImageFormat::for_path(destination).ok_or("unsupported screenshot image format")?;
    let parent = destination
        .parent()
        .ok_or("screenshot output has no directory")?;
    let _encoder_memory = if matches!(format, ImageFormat::Png) {
        Some(pixels.cpu.reserve(PNG_MEMORY_LIMIT)?)
    } else {
        None
    };
    let stride = pixels.width as usize * 4;
    if !pixels.top_left {
        for row in 0..pixels.height as usize / 2 {
            let top = row * stride;
            let bottom = (pixels.height as usize - 1 - row) * stride;
            let (before, after) = pixels.rgba.split_at_mut(bottom);
            before[top..top + stride].swap_with_slice(&mut after[..stride]);
        }
    }
    for pixel in pixels.rgba.chunks_exact_mut(4) {
        pixel[3] = 255;
    }

    let mut staging;
    let file = loop {
        let sequence = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
        staging = parent.join(format!(".lwe-capture-{}-{sequence}", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staging)
        {
            Ok(file) => break file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    };
    let result = (|| -> Result<()> {
        let mut writer = ImageWriter {
            file: BufWriter::new(file),
            error: None,
        };
        let encoded = unsafe {
            lwe_write_capture(
                format as i32,
                write_chunk,
                (&raw mut writer).cast(),
                pixels.width,
                pixels.height,
                pixels.rgba.as_ptr(),
                PNG_MEMORY_LIMIT,
            )
        };
        if let Some(error) = writer.error {
            return Err(error.into());
        }
        if encoded == 0 {
            return Err("screenshot encoder failed".into());
        }
        writer.file.flush()?;
        writer.file.get_ref().sync_all()?;
        std::fs::rename(&staging, destination)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(staging);
    }
    result
}
