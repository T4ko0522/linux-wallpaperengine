use super::{Backend, BackendCommand, BackendEvent};
use crate::{
    playlist::playback::Cursor,
    render::scene_backend::{
        SceneBackend, WindowFrameState,
        av_trace::{self, AvTrace},
    },
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use wallpaperengine_media::audio_runtime::AudioClient;
use wallpaperengine_platform::{
    Extent, Result,
    xwayland_window::{Frame, FrameCompletion, ReleaseFence, Window},
};
use wallpaperengine_protocol::{
    BootTimeMs, RequestGeneration, SessionId, Wallpaper, WallpaperSource, WindowGeometry,
};
use wallpaperengine_runtime::{
    MonotonicClock,
    session::{
        Action, AttemptGeneration, Outcome, Persistence, Request, SessionId as NativeId,
        SessionLease, Transition,
    },
    settings::SettingsStore,
};

pub(super) enum WindowEvent {
    Opened(SessionId),
    Released(Result<()>),
}

pub(super) struct WindowJob {
    pub(super) store: SettingsStore,
    pub(super) wallpaper: Wallpaper,
    pub(super) geometry: WindowGeometry,
    pub(super) audio: Option<AudioClient>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) reply: mpsc::Sender<WindowEvent>,
}

struct Presenter {
    frames: mpsc::SyncSender<(Frame, FrameCompletion)>,
    presented: mpsc::Receiver<ReleaseFence>,
    extent: Arc<AtomicU32>,
    join: JoinHandle<Result<()>>,
}

impl Presenter {
    fn start(geometry: WindowGeometry, stop: Arc<AtomicBool>) -> Result<Self> {
        let extent = Extent::new(geometry.size.width.get(), geometry.size.height.get())?;
        let position = geometry.position.map(|p| (p.x, p.y));
        let (frames, pending) = mpsc::sync_channel(1);
        let (acknowledge, presented) = mpsc::sync_channel(1);
        let actual_extent = Arc::new(AtomicU32::new(0));
        let extent_update = actual_extent.clone();
        let renderer = thread::current();
        let join = thread::Builder::new()
            .name("xwayland-window".into())
            .spawn(move || {
                if stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                let mut window = Window::open(extent, position)?;
                let mut mapped = false;
                while !stop.load(Ordering::Acquire) && window.poll_events()? {
                    if !mapped {
                        mapped = window.is_mapped()?;
                        if !mapped {
                            thread::sleep(Duration::from_millis(4));
                            continue;
                        }
                    }
                    let size = window.extent();
                    extent_update.store(
                        (u32::from(size.width()) << 16) | u32::from(size.height()),
                        Ordering::Release,
                    );
                    match pending.recv_timeout(Duration::from_millis(4)) {
                        Ok((frame, completion)) if !stop.load(Ordering::Acquire) => {
                            if !window.poll_events()? {
                                break;
                            }
                            let fence = window.present_frame(frame, completion)?;
                            if acknowledge.try_send(fence).is_err() {
                                return Err(
                                    "Xwayland presentation acknowledgement unavailable".into()
                                );
                            }
                            renderer.unpark();
                        }
                        Ok(_) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                drop(window);
                renderer.unpark();
                Ok(())
            })?;
        Ok(Self {
            frames,
            presented,
            extent: actual_extent,
            join,
        })
    }

    fn extent(&self) -> Option<Extent> {
        let packed = self.extent.load(Ordering::Acquire);
        Extent::new(packed >> 16, packed & 0xffff).ok()
    }
}

#[derive(Clone)]
struct WindowClock(Instant);
impl MonotonicClock for WindowClock {
    fn now(&self) -> BootTimeMs {
        BootTimeMs(self.0.elapsed().as_millis().min(u64::MAX as u128) as u64)
    }
}

/// Dwell is measured from the displayed endpoint, independently of cleanup.
/// The next item may prepare at zero gain during this interval.
struct PlaylistTimer {
    interval: Duration,
    next_at: Option<Instant>,
    retry_at: Option<Instant>,
}

impl PlaylistTimer {
    fn new(interval: Duration) -> Self {
        Self {
            interval,
            next_at: None,
            retry_at: None,
        }
    }

    fn presented(&mut self, now: Instant) {
        self.next_at = now.checked_add(self.interval);
        self.retry_at = None;
    }

    fn failed(&mut self, now: Instant) {
        self.presented(now);
        self.retry_at = self.next_at;
    }

    fn deadline(&self) -> Option<Instant> {
        self.next_at
    }

    fn due(&self, now: Instant) -> bool {
        self.deadline().is_some_and(|at| now >= at)
    }

    fn can_prepare(&self, now: Instant) -> bool {
        self.next_at.is_some() && self.retry_at.is_none_or(|at| now >= at)
    }

    fn begin_fade(&mut self) {
        self.next_at = None;
        self.retry_at = None;
    }
}

fn load_item(cursor: Cursor, store: &SettingsStore) -> std::io::Result<(Cursor, Wallpaper)> {
    let wallpaper = cursor.wallpaper_with_properties(store)?;
    Ok((cursor, wallpaper))
}

struct Content {
    lease: SessionLease,
    source: WallpaperSource,
    workshop_id: Option<wallpaperengine_protocol::WorkshopId>,
    ready: bool,
    stopping: bool,
    start: Option<Instant>,
    last_frame: Duration,
}

pub(super) struct ActiveWindow<'a> {
    backend: SceneBackend<'a>,
    geometry: Option<WindowGeometry>,
    presenter: Option<Presenter>,
    writer: SessionLease,
    contents: Vec<Content>,
    transition: Transition<(), WindowClock>,
    store: SettingsStore,
    loader: Option<JoinHandle<Result<(Cursor, Wallpaper)>>>,
    initial: Option<Wallpaper>,
    candidate: Option<Wallpaper>,
    cursor: Option<Cursor>,
    timer: Option<PlaylistTimer>,
    ready_to_fade: Option<NativeId>,
    stop: Arc<AtomicBool>,
    reply: mpsc::Sender<WindowEvent>,
    interval: Duration,
    started: Instant,
    opened: bool,
    opening_failure: Option<String>,
    last_render: Option<Instant>,
    in_flight: Option<WindowFrameState>,
    closing: Option<Result<()>>,
    stop_requested: bool,
    buffer_released: bool,
    owner_failed: bool,
    trace: Option<AvTrace>,
}

impl<'a> ActiveWindow<'a> {
    pub(super) fn new(job: WindowJob, mut backend: SceneBackend<'a>) -> Result<Self> {
        let writer = SessionLease::allocate().map_err(|_| "session identity exhausted")?;
        let interval = Duration::from_secs_f64(1. / f64::from(job.wallpaper.playback.fps.get()));
        if let Some(audio) = job.audio {
            backend.set_audio_client(audio);
        }
        let (loader, initial) = if matches!(job.wallpaper.source, WallpaperSource::Playlist { .. })
        {
            let renderer = thread::current();
            let store = job.store.clone();
            let loader = thread::Builder::new()
                .name("window-playlist".into())
                .spawn(move || {
                    let result = Cursor::load(job.wallpaper)
                        .and_then(|cursor| load_item(cursor, &store))
                        .map_err(Into::into);
                    renderer.unpark();
                    result
                })?;
            (Some(loader), None)
        } else {
            (None, Some(job.wallpaper))
        };
        Ok(Self {
            backend,
            geometry: Some(job.geometry),
            store: job.store,
            presenter: None,
            writer,
            contents: Vec::new(),
            transition: Transition::new(WindowClock(Instant::now())),
            loader,
            initial,
            candidate: None,
            cursor: None,
            timer: None,
            ready_to_fade: None,
            stop: job.stop,
            reply: job.reply,
            interval,
            started: Instant::now(),
            opened: false,
            opening_failure: None,
            last_render: None,
            in_flight: None,
            closing: None,
            stop_requested: false,
            buffer_released: false,
            owner_failed: false,
            trace: av_trace::optional("window"),
        })
    }

    fn trace(&mut self, event: &'static str, fields: impl FnOnce() -> serde_json::Value) {
        if let Some(trace) = &mut self.trace {
            trace.record(event, fields);
        }
    }

    fn close(&mut self, result: Result<()>) {
        if self.closing.is_none()
            || result.is_err() && self.closing.as_ref().is_some_and(Result::is_ok)
        {
            self.closing = Some(result);
        }
        self.stop.store(true, Ordering::Release);
        if let Some(timer) = &mut self.timer {
            timer.begin_fade();
        }
        self.ready_to_fade = None;
    }

    fn actions(&mut self, actions: Vec<Action<()>>) -> Result<()> {
        for action in actions {
            match action {
                Action::Prepare { lease, generation } => {
                    let wallpaper = self.candidate.take().ok_or("window candidate absent")?;
                    let session = lease.id();
                    self.contents.push(Content {
                        lease,
                        source: wallpaper.source.clone(),
                        workshop_id: wallpaper.workshop_id.clone(),
                        ready: false,
                        stopping: false,
                        start: None,
                        last_frame: Duration::ZERO,
                    });
                    self.trace("prepare", || serde_json::json!({"session": session.get()}));
                    self.backend.command(BackendCommand::Prepare {
                        session,
                        generation: RequestGeneration(generation.0),
                        wallpaper: Box::new(wallpaper),
                    });
                    // A prefetched video's first frame must remain its first
                    // frame until the playlist deadline starts the fade.
                    self.backend.command(BackendCommand::Pause {
                        session,
                        paused: true,
                    });
                }
                Action::Stop { session } => {
                    if let Some(content) =
                        self.contents.iter_mut().find(|c| c.lease.id() == session)
                    {
                        content.stopping = true;
                    }
                    self.backend.command(BackendCommand::Stop { session });
                }
                Action::Mix { session, mix } => {
                    self.backend.command(BackendCommand::Mix { session, mix })
                }
                Action::Pause { session, paused } => {
                    if !paused
                        && let Some(content) =
                            self.contents.iter_mut().find(|c| c.lease.id() == session)
                    {
                        content.start.get_or_insert_with(Instant::now);
                    }
                    self.backend
                        .command(BackendCommand::Pause { session, paused });
                }
                Action::Present { session } => {
                    self.backend.command(BackendCommand::Present { session })
                }
                Action::Lifecycle { .. } => (),
                Action::Persist { .. } => {
                    return Err("window transition attempted durable save".into());
                }
                Action::Terminal { outcome, .. } => {
                    if self.closing.is_some() {
                        continue;
                    }
                    match outcome {
                        Outcome::Success => {
                            if !self.opened {
                                let id =
                                    SessionId::new(format!("window-{}", self.writer.id().get()))?;
                                self.reply
                                    .send(WindowEvent::Opened(id))
                                    .map_err(|_| "window control owner stopped")?;
                                self.opened = true;
                            }
                        }
                        Outcome::Failed if self.opened => {
                            if let Some(timer) = &mut self.timer {
                                timer.failed(Instant::now());
                            }
                        }
                        Outcome::Failed | Outcome::AppliedNotSaved => {
                            return Err(self
                                .opening_failure
                                .take()
                                .unwrap_or_else(|| "initial window wallpaper failed".into())
                                .into());
                        }
                        Outcome::Cancelled(_) => (),
                    }
                }
            }
        }
        Ok(())
    }

    fn begin_ready_fade(&mut self) -> Result<()> {
        let Some(id) = self.ready_to_fade else {
            return Ok(());
        };
        if self.opened
            && !self
                .timer
                .as_ref()
                .is_some_and(|timer| timer.due(Instant::now()))
        {
            return Ok(());
        }
        let content = self
            .contents
            .iter()
            .find(|c| c.lease.id() == id)
            .ok_or("ready window content absent")?;
        let actions = self
            .transition
            .begin_fade(&content.lease, self.closing.is_none());
        self.ready_to_fade = None;
        if let Some(timer) = &mut self.timer {
            timer.begin_fade();
        }
        self.trace("fade_started", || serde_json::json!({"session": id.get()}));
        self.actions(actions)
    }

    fn replace(&mut self, wallpaper: Wallpaper) -> Result<()> {
        let generation = self
            .transition
            .next_attempt()
            .map_err(|_| "window generation exhausted")?;
        self.candidate = Some(wallpaper);
        let actions = self
            .transition
            .replace(Request {
                ticket: (),
                generation,
                persistence: Persistence::Volatile,
            })
            .map_err(|_| "window transition unavailable")?;
        self.actions(actions)
    }

    fn selection(&mut self) -> Result<()> {
        if self
            .loader
            .as_ref()
            .is_some_and(|loader| loader.is_finished())
        {
            let (cursor, wallpaper) = self
                .loader
                .take()
                .unwrap()
                .join()
                .map_err(|_| "window playlist loader failed")??;
            if self.closing.is_none() {
                self.initial = Some(wallpaper);
                if self.cursor.is_none() {
                    self.timer = cursor.interval().map(PlaylistTimer::new);
                }
                self.cursor = Some(cursor);
            }
        }
        if self.closing.is_some() {
            return Ok(());
        }
        if let Some(wallpaper) = self.initial.take() {
            self.replace(wallpaper)?;
        } else if self.opened
            && self.loader.is_none()
            && self.transition.live_count() == 1
            && self
                .timer
                .as_ref()
                .is_some_and(|timer| timer.can_prepare(Instant::now()))
        {
            self.trace("prefetch", || serde_json::json!({}));
            let cursor = self.cursor.as_ref().ok_or("window playlist absent")?.next();
            let store = self.store.clone();
            let renderer = thread::current();
            self.loader = Some(
                thread::Builder::new()
                    .name("window-playlist".into())
                    .spawn(move || {
                        let result = load_item(cursor, &store).map_err(Into::into);
                        renderer.unpark();
                        result
                    })?,
            );
        }
        Ok(())
    }

    /// Content and the presentation owner must both finish before public release.
    pub(super) fn tick(&mut self, shutting_down: bool, fade_ms: u64) -> Option<Result<()>> {
        if self.opened {
            self.transition.set_fade_ms(fade_ms);
        }
        if shutting_down || self.stop.load(Ordering::Acquire) {
            self.close(Ok(()));
        }
        // Return consumer fences before reusing the writer or retiring content.
        // Mix/audio may advance while the exact submitted image stays pinned.
        if let Err(error) = self.maintain_frame() {
            self.close(Err(error));
        }
        if self
            .presenter
            .as_ref()
            .is_some_and(|p| p.join.is_finished())
        {
            let presenter = self.presenter.take().unwrap();
            let result = presenter
                .join
                .join()
                .unwrap_or_else(|_| Err("Xwayland presentation thread failed".into()));
            if let Ok(fence) = presenter.presented.try_recv() {
                let acknowledged = self
                    .in_flight
                    .take()
                    .ok_or_else(|| -> Box<dyn std::error::Error + Send + Sync> {
                        "unexpected final window acknowledgement".into()
                    })
                    .and_then(|state| {
                        self.backend
                            .window_frames_presented(self.writer.id(), &state, fence)?;
                        self.trace(
                            "frame_ack",
                            || serde_json::json!({"state": state.diagnostic(), "teardown": true}),
                        );
                        Ok(())
                    });
                if let Err(error) = acknowledged {
                    self.close(Err(error));
                }
            }
            self.close(result);
        }
        if let Err(error) = self.selection() {
            self.close(Err(error));
        }
        if self.closing.is_none()
            && !self.opened
            && self.started.elapsed() >= Duration::from_secs(30)
        {
            self.close(Err(
                "Xwayland window did not present its first frame within 30 seconds".into(),
            ));
        }
        if self.closing.is_some() {
            if self.presenter.is_some() || self.loader.is_some() {
                self.backend.window_audio_tick(true);
                return None;
            }
            if self.owner_failed || self.backend.restart_required() {
                return Some(Err(wallpaperengine_platform::wayland::ContextLost.into()));
            }
            if !self.buffer_released {
                if let Err(error) = self.backend.release_window_buffer(self.writer.id()) {
                    self.close(Err(error));
                }
                self.buffer_released = true;
                self.in_flight = None;
            }
            if !self.stop_requested {
                self.stop_requested = true;
                let generation = self
                    .transition
                    .next_attempt()
                    .unwrap_or(AttemptGeneration(u64::MAX));
                match self.transition.stop(Request {
                    ticket: (),
                    generation,
                    persistence: Persistence::Volatile,
                }) {
                    Ok(actions) => {
                        if let Err(error) = self.actions(actions) {
                            self.close(Err(error));
                        }
                    }
                    Err(_) => self.close(Err("window stop unavailable".into())),
                }
            }
        }
        // Submitted content stays behind the consumer fence; unreferenced
        // preparation and control-only audio may advance independently.
        if !self.contents.is_empty() {
            if let Some(held) = &self.in_flight {
                self.backend.window_progress(held);
            } else {
                self.backend.tick();
            }
            while let Some(event) = self.backend.poll() {
                if let Err(error) = self.event(event) {
                    self.close(Err(error));
                }
            }
        }
        if self.closing.is_none() {
            if let Err(error) = self.begin_ready_fade() {
                self.close(Err(error));
            }
            let actions = self.transition.tick();
            if let Err(error) = self.actions(actions) {
                self.close(Err(error));
            }
            self.backend.window_audio_tick(false);
            while let Some(event) = self.backend.poll() {
                if let Err(error) = self.event(event) {
                    self.close(Err(error));
                }
            }
            if self.closing.is_none()
                && let Err(error) = self.render()
            {
                self.close(Err(error));
            }
        }
        if self.closing.is_some()
            && self.presenter.is_none()
            && self.loader.is_none()
            && self.contents.is_empty()
            && self.buffer_released
        {
            Some(self.closing.take().unwrap())
        } else {
            None
        }
    }

    fn event(&mut self, event: BackendEvent) -> Result<()> {
        self.trace(
            "backend_event",
            || serde_json::json!({"event": format!("{event:?}")}),
        );
        let actions = match event {
            BackendEvent::Identified {
                session,
                workshop_id,
            } => {
                if let Some(content) = self
                    .contents
                    .iter_mut()
                    .find(|content| content.lease.id() == session)
                {
                    content.workshop_id.get_or_insert(workshop_id);
                }
                Vec::new()
            }
            BackendEvent::Ready { session } => {
                let Some(content) = self.contents.iter_mut().find(|c| c.lease.id() == session)
                else {
                    return Ok(());
                };
                if content.stopping {
                    return Ok(());
                }
                content.ready = true;
                if let Some(geometry) = self.geometry.take() {
                    self.presenter = Some(Presenter::start(geometry, self.stop.clone())?);
                }
                if self.transition.first_frame(&content.lease) {
                    self.ready_to_fade = Some(session);
                }
                Vec::new()
            }
            BackendEvent::Presented { session } => {
                let Some(content) = self.contents.iter().find(|c| c.lease.id() == session) else {
                    return Ok(());
                };
                let actions = self.transition.presented(&content.lease);
                if let Some(timer) = &mut self.timer {
                    timer.presented(Instant::now());
                }
                self.trace(
                    "endpoint_presented",
                    || serde_json::json!({"session": session.get()}),
                );
                actions
            }
            BackendEvent::Failed { session, reason } => {
                if self.ready_to_fade == Some(session) {
                    self.ready_to_fade = None;
                }
                let Some(content) = self.contents.iter().find(|c| c.lease.id() == session) else {
                    return Ok(());
                };
                super::log_wallpaper_failure(
                    &content.source,
                    content.workshop_id.as_ref(),
                    format_args!("window_session={}", session.get()),
                    &reason,
                );
                if !self.opened {
                    self.opening_failure.get_or_insert(reason);
                }
                self.transition.failed(&content.lease)
            }
            BackendEvent::Released { session } => {
                let Some(index) = self
                    .contents
                    .iter()
                    .position(|c| c.lease.id() == session && c.stopping)
                else {
                    return Ok(());
                };
                if self.ready_to_fade == Some(session) {
                    self.ready_to_fade = None;
                }
                let content = self.contents.remove(index);
                self.transition
                    .released(content.lease)
                    .map_err(|_| "window released an unretired lease")?
            }
            BackendEvent::OutputsLost | BackendEvent::OwnerLost => {
                self.owner_failed = true;
                return Err(wallpaperengine_platform::wayland::ContextLost.into());
            }
            _ => Vec::new(),
        };
        self.actions(actions)
    }

    fn maintain_frame(&mut self) -> Result<()> {
        let Some(presenter) = self.presenter.as_ref() else {
            return Ok(());
        };
        if let Ok(fence) = presenter.presented.try_recv() {
            let ids = self
                .in_flight
                .take()
                .ok_or("unexpected window frame acknowledgement")?;
            self.backend
                .window_frames_presented(self.writer.id(), &ids, fence)?;
            // Timestamp after the consumer fence has been imported.
            if let Some(trace) = &mut self.trace {
                trace.record(
                    "frame_ack",
                    || serde_json::json!({"state": ids.diagnostic()}),
                );
            }
        }
        if self.closing.is_none()
            && self.in_flight.is_none()
            && let Some(extent) = presenter.extent()
        {
            self.backend.resize_window(extent)?;
        }
        Ok(())
    }

    fn render(&mut self) -> Result<()> {
        let Some(presenter) = self.presenter.as_ref().filter(|p| p.extent().is_some()) else {
            return Ok(());
        };
        if self.in_flight.is_some()
            || self
                .last_render
                .is_some_and(|at| at.elapsed() < self.interval)
        {
            return Ok(());
        }
        let frames: Vec<_> = self
            .contents
            .iter()
            .filter(|c| c.ready && !c.stopping && c.start.is_some())
            .map(|content| {
                let elapsed = content.start.map_or(Duration::ZERO, |at| at.elapsed());
                (
                    content.lease.id(),
                    elapsed,
                    elapsed.saturating_sub(content.last_frame),
                )
            })
            .collect();
        if frames.is_empty() {
            return Ok(());
        }
        let render_started = Instant::now();
        if let Some((frame, state)) = self.backend.window_frames(self.writer.id(), &frames)? {
            presenter
                .frames
                .try_send((
                    frame,
                    if self.opened {
                        FrameCompletion::ConsumerRead
                    } else {
                        FrameCompletion::InitialPresentation
                    },
                ))
                .map_err(|_| "Xwayland frame presenter unavailable")?;
            for (id, time, _) in &frames {
                if let Some(content) = self.contents.iter_mut().find(|c| c.lease.id() == *id) {
                    content.last_frame = *time;
                }
            }
            self.trace("frame_submitted", || serde_json::json!({"render_us": render_started.elapsed().as_micros(), "sessions": frames.iter().map(|(id, _, _)| id.get()).collect::<Vec<_>>(), "state": state.diagnostic() }));
            self.in_flight = Some(state);
            self.last_render = Some(render_started);
        }
        Ok(())
    }

    pub(super) fn owner_lost(&self) -> bool {
        self.owner_failed || self.backend.restart_required()
    }

    pub(super) fn finish(self, result: Result<()>) {
        let Self { backend, reply, .. } = self;
        drop(backend);
        let _ = reply.send(WindowEvent::Released(result));
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    #[test]
    fn next_item_prepares_during_dwell_but_failures_wait_before_retrying() {
        let now = Instant::now();
        let mut timer = PlaylistTimer::new(Duration::from_secs(4));
        assert!(!timer.can_prepare(now));
        timer.presented(now);
        assert!(timer.can_prepare(now));
        assert!(!timer.due(now));
        timer.failed(now + Duration::from_millis(500));
        assert!(!timer.can_prepare(now + Duration::from_secs(4)));
        assert!(timer.can_prepare(now + Duration::from_millis(4500)));
        assert!(timer.due(now + Duration::from_millis(4500)));
    }

    #[test]
    fn next_deadline_is_anchored_to_the_presented_endpoint_not_cleanup() {
        let shown = Instant::now();
        let mut timer = PlaylistTimer::new(Duration::from_secs(4));
        timer.presented(shown);
        // Cleanup and preparation complete within the dwell, not after its deadline.
        assert!(!timer.due(shown + Duration::from_millis(3999)));
        assert!(timer.due(shown + Duration::from_secs(4)));
        assert_eq!(timer.deadline(), Some(shown + Duration::from_secs(4)));
        timer.begin_fade();
        assert!(!timer.due(shown + Duration::from_secs(5)));
        let next_shown = shown + Duration::from_millis(4300);
        timer.presented(next_shown);
        assert_eq!(timer.deadline(), Some(shown + Duration::from_millis(8300)));
    }
}
