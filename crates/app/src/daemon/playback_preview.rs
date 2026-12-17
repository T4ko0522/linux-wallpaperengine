//! Connection-owned offscreen playback and a bounded shared-image mailbox.
use super::{Backend, BackendCommand, BackendEvent, Clock};
use crate::render::{scene::CapturePixels, scene_backend::SceneBackend};
use std::{
    fs::File,
    io,
    num::NonZeroUsize,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::FileExt,
    },
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use wallpaperengine_media::audio_runtime::AudioClient;
use wallpaperengine_platform::{Extent, Result};
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::{
    CompletionToken, Dispatch, Ledger, Phase,
    session::{Mix, SessionLease},
};
use wallpaperengine_scene::{Budget, Reservation};

pub(super) const MAX_PREVIEWS: usize = 4;

pub(super) fn valid_size(size: Dimensions) -> bool {
    size.width.get() <= 4096
        && size.height.get() <= 4096
        && u64::from(size.width.get()) * u64::from(size.height.get()) <= 4096 * 2160
}

struct ImageSlot {
    file: File,
    frame: PreviewFrame,
    leased: bool,
    unread: bool,
    _reservation: Reservation,
}

pub(super) struct Images {
    generation: u64,
    sequence: u64,
    slots: Vec<ImageSlot>,
    resize: Option<Dimensions>,
    limit: NonZeroUsize,
}
impl Default for Images {
    fn default() -> Self {
        Self {
            generation: 0,
            sequence: 0,
            slots: Vec::new(),
            resize: None,
            limit: NonZeroUsize::new(3).unwrap(),
        }
    }
}
impl Images {
    fn configure_slots(&mut self, limit: NonZeroUsize) {
        self.limit = limit;
        self.trim();
    }

    fn trim(&mut self) {
        while self.slots.len() > self.limit.get() {
            let oldest = self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, slot)| !slot.leased)
                .min_by_key(|(_, slot)| slot.frame.id.sequence)
                .map(|(index, _)| index);
            let Some(index) = oldest else { break };
            self.slots.swap_remove(index);
        }
    }

    fn writable(&self) -> bool {
        self.slots.iter().any(|slot| !slot.leased) || self.slots.len() < self.limit.get()
    }

    fn publish(&mut self, pixels: &CapturePixels) -> io::Result<()> {
        self.publish_rgba(
            &pixels.rgba,
            Dimensions {
                width: (pixels.width as u32).try_into().map_err(io::Error::other)?,
                height: (pixels.height as u32)
                    .try_into()
                    .map_err(io::Error::other)?,
            },
            pixels.top_left,
            &pixels.cpu,
        )
    }
    fn publish_rgba(
        &mut self,
        rgba: &[u8],
        size: Dimensions,
        top_left: bool,
        budget: &Budget,
    ) -> io::Result<()> {
        let bytes = size.width.get() as usize * size.height.get() as usize * 4;
        if rgba.len() != bytes || !valid_size(size) {
            return Err(io::Error::other("invalid preview image extent"));
        }
        let index = if let Some(index) = self.slots.iter().position(|slot| {
            !slot.leased && slot.frame.size == size && slot.frame.id.generation == self.generation
        }) {
            index
        } else if self.writable() {
            if let Some(index) = self.slots.iter().position(|slot| !slot.leased) {
                self.slots.swap_remove(index);
            }
            let reservation = budget.reserve(bytes).map_err(io::Error::other)?;
            // CLOEXEC keeps image storage out of helper processes. The receiver
            // opens this process's descriptor through procfs while holding a lease.
            let descriptor =
                unsafe { libc::memfd_create(c"wallpaper-preview".as_ptr(), libc::MFD_CLOEXEC) };
            if descriptor < 0 {
                return Err(io::Error::last_os_error());
            }
            let file = unsafe { File::from_raw_fd(descriptor) };
            file.set_len(bytes as u64)?;
            let path = FilePath::new(format!(
                "/proc/{}/fd/{}",
                std::process::id(),
                file.as_raw_fd()
            ))
            .map_err(io::Error::other)?;
            self.slots.push(ImageSlot {
                file,
                frame: PreviewFrame {
                    id: PreviewFrameId {
                        generation: self.generation,
                        sequence: 0,
                    },
                    path,
                    size,
                    stride: size.width.get() * 4,
                    top_left,
                },
                leased: false,
                unread: false,
                _reservation: reservation,
            });
            self.slots.len() - 1
        } else {
            // Retain existing leases when the configured count is reduced.
            return Ok(());
        };
        let slot = &mut self.slots[index];
        slot.file.write_all_at(rgba, 0)?;
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("preview sequence exhausted"))?;
        slot.frame.id = PreviewFrameId {
            generation: self.generation,
            sequence: self.sequence,
        };
        slot.frame.top_left = top_left;
        slot.unread = true;
        Ok(())
    }
    fn acquire(
        &mut self,
        release: Option<PreviewFrameId>,
    ) -> std::result::Result<Option<PreviewFrame>, ErrorCode> {
        if let Some(id) = release {
            let slot = self
                .slots
                .iter_mut()
                .find(|slot| slot.leased && slot.frame.id == id)
                .ok_or(ErrorCode::StaleGeneration)?;
            slot.leased = false;
        }
        self.trim();
        let latest = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.unread && !slot.leased)
            .max_by_key(|(_, slot)| slot.frame.id.sequence)
            .map(|(index, _)| index);
        let Some(latest) = latest else {
            return Ok(None);
        };
        for slot in &mut self.slots {
            slot.unread = false;
        }
        self.slots[latest].leased = true;
        Ok(Some(self.slots[latest].frame.clone()))
    }
    fn resized(&mut self) -> io::Result<()> {
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| io::Error::other("preview generation exhausted"))?;
        self.slots.retain(|slot| slot.leased);
        for slot in &mut self.slots {
            slot.unread = false;
        }
        Ok(())
    }
}

pub(super) enum PreviewEvent {
    Opened(SessionId),
    Resized,
    Released(Result<()>),
}
pub(super) struct PreviewJob {
    pub wallpaper: Wallpaper,
    pub size: Dimensions,
    pub audio: Option<AudioClient>,
    pub stop: Arc<AtomicBool>,
    pub images: Arc<Mutex<Images>>,
    pub reply: mpsc::Sender<PreviewEvent>,
}

pub(super) struct ActivePreview<'a> {
    backend: SceneBackend<'a>,
    session: SessionLease,
    opened: bool,
    admitted: Instant,
    start: Option<Instant>,
    previous: Duration,
    interval: Duration,
    stop: Arc<AtomicBool>,
    images: Arc<Mutex<Images>>,
    reply: mpsc::Sender<PreviewEvent>,
    outcome: Option<Result<()>>,
}
impl<'a> ActivePreview<'a> {
    pub fn configure_image_slots(&mut self, count: NonZeroUsize) {
        self.images.lock().unwrap().configure_slots(count);
    }
    pub fn new(job: PreviewJob, mut backend: SceneBackend<'a>) -> Result<Self> {
        let session = SessionLease::allocate().map_err(|_| "preview session identity exhausted")?;
        let interval = Duration::from_secs_f64(1. / f64::from(job.wallpaper.playback.fps.get()));
        if let Some(audio) = job.audio {
            backend.set_audio_client(audio);
        }
        backend.command(BackendCommand::Prepare {
            session: session.id(),
            generation: RequestGeneration(1),
            wallpaper: Box::new(job.wallpaper),
        });
        Ok(Self {
            backend,
            session,
            opened: false,
            admitted: Instant::now(),
            start: None,
            previous: Duration::ZERO,
            interval,
            stop: job.stop,
            images: job.images,
            reply: job.reply,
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
    pub fn tick(&mut self, shutting_down: bool) -> Option<Result<()>> {
        if shutting_down || self.stop.load(Ordering::Acquire) {
            self.stop(Ok(()));
        }
        if self.start.is_none() && self.admitted.elapsed() >= Duration::from_secs(30) {
            self.stop(Err("preview preparation timed out".into()));
        }
        self.backend.tick();
        let mut first = false;
        while let Some(event) = self.backend.poll() {
            match event {
                BackendEvent::Ready { .. } if self.outcome.is_none() => {
                    self.backend.command(BackendCommand::Mix {
                        session: self.session.id(),
                        mix: Mix {
                            opacity: 1.,
                            gain: 1.,
                        },
                    });
                    self.start = Some(Instant::now());
                    first = true;
                }
                BackendEvent::Released { .. } => {
                    return Some(
                        self.outcome
                            .take()
                            .unwrap_or_else(|| Err("preview ended early".into())),
                    );
                }
                BackendEvent::OwnerLost => return Some(Err("preview render owner lost".into())),
                BackendEvent::Failed { reason, .. } => self.stop(Err(reason.into())),
                BackendEvent::OutputsLost => self.stop(Err("preview output was lost".into())),
                _ => {}
            }
        }
        if self.outcome.is_some() {
            return None;
        }
        let resize = self.images.lock().unwrap().resize.take();
        if let Some(size) = resize {
            let result = Extent::new(size.width.get(), size.height.get())
                .and_then(|extent| self.backend.resize_window(extent))
                .and_then(|()| self.images.lock().unwrap().resized().map_err(Into::into));
            if let Err(error) = result {
                self.stop(Err(error));
                return None;
            }
            let _ = self.reply.send(PreviewEvent::Resized);
        }
        if let Some(start) = self.start {
            let elapsed = if first {
                Duration::ZERO
            } else {
                start.elapsed()
            };
            let delta = elapsed.saturating_sub(self.previous);
            if !self.opened || delta >= self.interval {
                let read = {
                    let images = self.images.lock().unwrap();
                    images.writable()
                };
                let result = self
                    .backend
                    .preview_frame(self.session.id(), elapsed, delta, read)
                    .and_then(|pixels| {
                        let published = pixels.is_some();
                        if let Some(pixels) = pixels {
                            self.images.lock().unwrap().publish(&pixels)?;
                        }
                        Ok(published)
                    });
                match result {
                    Ok(published) => {
                        self.previous = elapsed;
                        if !self.opened && published {
                            self.opened = true;
                            let session =
                                SessionId::new(format!("preview-{}", self.session.id().get()))
                                    .unwrap();
                            if self.reply.send(PreviewEvent::Opened(session)).is_err() {
                                self.stop(Ok(()));
                            }
                        }
                    }
                    Err(error) => self.stop(Err(error)),
                }
            }
        }
        None
    }
    pub fn owner_lost(&self) -> bool {
        self.backend.restart_required()
    }
    pub fn finish(self, result: Result<()>) {
        let Self { backend, reply, .. } = self;
        drop(backend);
        let _ = reply.send(PreviewEvent::Released(result));
    }
}

struct Work {
    connection: u64,
    key: RequestKey,
    token: Option<CompletionToken>,
    session: Option<SessionId>,
    stop: Arc<AtomicBool>,
    images: Arc<Mutex<Images>>,
    replies: Option<mpsc::Receiver<PreviewEvent>>,
    close: Option<CompletionToken>,
    resize: Option<CompletionToken>,
    command: Option<RequestKey>,
    pending_size: Option<Dimensions>,
}
#[derive(Default)]
pub(super) struct Previews {
    work: Vec<Work>,
    failed: Vec<CompletionToken>,
}
impl Previews {
    fn find(&self, session: &SessionId) -> Option<&Work> {
        self.work
            .iter()
            .find(|work| work.session.as_ref() == Some(session))
    }
    pub fn authorize(
        &self,
        connection: u64,
        operation: &Operation,
    ) -> std::result::Result<(), ErrorCode> {
        match operation {
            Operation::ClosePreview { session_id }
            | Operation::ResizePreview { session_id, .. }
            | Operation::PreviewFrame { session_id, .. } => {
                let work = self.find(session_id).ok_or(ErrorCode::NotFound)?;
                if work.connection != connection {
                    return Err(ErrorCode::Unauthorized);
                }
                if work.stop.load(Ordering::Acquire) {
                    return Err(ErrorCode::NotFound);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
    pub fn admission(&self, operation: &Operation) -> std::result::Result<(), ErrorCode> {
        match operation {
            Operation::OpenPreview { .. } if self.work.len() >= MAX_PREVIEWS => {
                Err(ErrorCode::CapacityExceeded)
            }
            Operation::ResizePreview { session_id, .. }
            | Operation::ClosePreview { session_id } => {
                let work = self.find(session_id).ok_or(ErrorCode::NotFound)?;
                if work.command.is_some() {
                    Err(ErrorCode::CapacityExceeded)
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        }
    }
    pub fn admitted(&mut self, connection: u64, key: RequestKey, operation: &Operation) {
        if matches!(operation, Operation::OpenPreview { .. }) {
            self.work.push(Work {
                connection,
                key,
                token: None,
                session: None,
                stop: Arc::new(AtomicBool::new(false)),
                images: Arc::new(Mutex::new(Images::default())),
                replies: None,
                close: None,
                resize: None,
                command: None,
                pending_size: None,
            });
        } else if let Operation::ResizePreview { session_id, .. }
        | Operation::ClosePreview { session_id } = operation
            && let Some(work) = self
                .work
                .iter_mut()
                .find(|work| work.session.as_ref() == Some(session_id))
        {
            work.command = Some(key);
        }
    }
    pub fn start(
        &mut self,
        dispatch: Dispatch,
        audio: Option<AudioClient>,
        send: impl FnOnce(PreviewJob) -> Result<()>,
    ) {
        match dispatch.operation {
            Operation::OpenPreview {
                mut wallpaper,
                size,
                muted,
            } => {
                let work = self
                    .work
                    .iter_mut()
                    .find(|work| work.key == dispatch.key)
                    .expect("admitted preview");
                let (reply, replies) = mpsc::channel();
                super::playback::standalone_options(&mut wallpaper);
                wallpaper.playback.audio_enabled &= !muted;
                let job = PreviewJob {
                    wallpaper,
                    size,
                    audio,
                    stop: work.stop.clone(),
                    images: work.images.clone(),
                    reply: reply.clone(),
                };
                if let Err(error) = send(job) {
                    let _ = reply.send(PreviewEvent::Released(Err(error)));
                }
                work.token = Some(dispatch.token);
                work.replies = Some(replies);
            }
            Operation::ClosePreview { session_id } => {
                if let Some(work) = self
                    .work
                    .iter_mut()
                    .find(|work| work.session.as_ref() == Some(&session_id))
                {
                    work.close = Some(dispatch.token);
                } else {
                    self.failed.push(dispatch.token);
                }
            }
            Operation::ResizePreview { session_id, size } => {
                if let Some(work) = self
                    .work
                    .iter_mut()
                    .find(|work| work.session.as_ref() == Some(&session_id))
                {
                    work.resize = Some(dispatch.token);
                    work.pending_size = Some(size);
                } else {
                    self.failed.push(dispatch.token);
                }
            }
            _ => unreachable!("preview operation"),
        }
    }
    pub fn query(
        &mut self,
        connection: u64,
        operation: &Operation,
    ) -> Option<std::result::Result<QueryResult, ErrorCode>> {
        let Operation::PreviewFrame {
            session_id,
            release,
        } = operation
        else {
            return None;
        };
        Some(self.authorize(connection, operation).and_then(|()| {
            let work = self.find(session_id).ok_or(ErrorCode::NotFound)?;
            let frame = work.images.lock().unwrap().acquire(*release)?;
            Ok(QueryResult::PreviewFrame { frame })
        }))
    }
    pub fn disconnected(&mut self, connection: u64) {
        for work in &self.work {
            if work.connection == connection {
                work.stop.store(true, Ordering::Release);
            }
        }
    }
    pub fn shutdown(&self) {
        for work in &self.work {
            work.stop.store(true, Ordering::Release);
        }
    }
    pub fn sessions(&self) -> impl Iterator<Item = (&SessionId, Lifecycle)> + '_ {
        self.work.iter().filter_map(|work| {
            Some((
                work.session.as_ref()?,
                if work.stop.load(Ordering::Acquire) {
                    Lifecycle::Stopping
                } else {
                    Lifecycle::Running
                },
            ))
        })
    }
    pub fn tick(&mut self, ledger: &mut Ledger<Clock>, completions: &mut Vec<ValidatedMessage>) {
        for token in self.failed.drain(..) {
            completions.extend(ledger.complete(&token, failure("preview session is unavailable")));
        }
        self.work.retain_mut(|work| {
            if let Some(token) = &work.close {
                if ledger.phase(token) == Some(Phase::Cancelling) {
                    completions.extend(ledger.complete(
                        token,
                        TerminalOutcome::Cancelled {
                            reason: CancellationReason::Requested,
                        },
                    ));
                    work.close = None;
                } else if ledger.begin_apply(token) {
                    work.stop.store(true, Ordering::Release);
                }
            }
            if let Some(size) = work.pending_size.take()
                && let Some(token) = &work.resize
            {
                if ledger.begin_apply(token) {
                    work.images.lock().unwrap().resize = Some(size);
                } else {
                    completions.extend(ledger.complete(
                        token,
                        TerminalOutcome::Cancelled {
                            reason: CancellationReason::Requested,
                        },
                    ));
                    work.resize = None;
                }
            }
            let Some(replies) = &work.replies else {
                return matches!(ledger.result(&work.key), ResultState::Pending {});
            };
            if work
                .token
                .as_ref()
                .is_some_and(|token| ledger.phase(token) == Some(Phase::Cancelling))
            {
                work.stop.store(true, Ordering::Release);
            }
            loop {
                let event = match replies.try_recv() {
                    Ok(event) => event,
                    Err(mpsc::TryRecvError::Empty) => {
                        if work.command.as_ref().is_some_and(|key| {
                            !matches!(ledger.result(key), ResultState::Pending {})
                        }) {
                            work.command = None;
                        }
                        return true;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        PreviewEvent::Released(Err("preview renderer stopped".into()))
                    }
                };
                match event {
                    PreviewEvent::Opened(session_id) => {
                        if let Some(token) = work.token.take() {
                            if !work.stop.load(Ordering::Acquire) && ledger.begin_apply(&token) {
                                completions.extend(ledger.complete(
                                    &token,
                                    TerminalOutcome::Success {
                                        result: SuccessResult::SessionOpened {
                                            session_id: session_id.clone(),
                                        },
                                    },
                                ));
                                work.session = Some(session_id);
                            } else {
                                work.token = Some(token);
                                work.stop.store(true, Ordering::Release);
                            }
                        }
                    }
                    PreviewEvent::Resized => {
                        if let Some(token) = work.resize.take()
                            && ledger.phase(&token) == Some(Phase::Applying)
                        {
                            completions.extend(ledger.complete(
                                &token,
                                TerminalOutcome::Success {
                                    result: SuccessResult::PreviewResized {
                                        session_id: work.session.clone().unwrap(),
                                    },
                                },
                            ));
                        }
                    }
                    PreviewEvent::Released(result) => {
                        if let Some(token) = work.token.take() {
                            let outcome = if ledger.phase(&token) == Some(Phase::Cancelling) {
                                TerminalOutcome::Cancelled {
                                    reason: CancellationReason::Requested,
                                }
                            } else {
                                failure(&result.as_ref().err().map_or_else(
                                    || "preview connection closed".into(),
                                    ToString::to_string,
                                ))
                            };
                            completions.extend(ledger.complete(&token, outcome));
                        }
                        if let Some(token) = work.resize.take() {
                            completions.extend(
                                ledger.complete(&token, failure("preview closed during resize")),
                            );
                        }
                        if let Some(token) = work.close.take() {
                            completions.extend(ledger.complete(
                                &token,
                                match result {
                                    Ok(()) => TerminalOutcome::Success {
                                        result: SuccessResult::SessionClosed {},
                                    },
                                    Err(error) => failure(&error.to_string()),
                                },
                            ));
                        }
                        return false;
                    }
                }
            }
        });
    }
}
fn failure(message: &str) -> TerminalOutcome {
    TerminalOutcome::Failed {
        error: ProtocolError {
            code: ErrorCode::Io,
            message: message.into(),
        },
        effect: FailureEffect::Unchanged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changing_image_count_keeps_existing_leases_and_bounds_new_storage() {
        let budget = Budget::new(64).unwrap();
        let mut images = Images::default();
        let mut held = Vec::new();
        for value in 1..=3 {
            images
                .publish_rgba(&[value; 4], size(), true, &budget)
                .unwrap();
            held.push(images.acquire(None).unwrap().unwrap());
        }
        images.configure_slots(std::num::NonZeroUsize::new(1).unwrap());
        assert_eq!(budget.used(), 12);
        images.publish_rgba(&[9; 4], size(), true, &budget).unwrap();
        assert!(images.acquire(None).unwrap().is_none());
        for (index, frame) in held.iter().enumerate() {
            let mut rgba = [0; 4];
            File::open(frame.path.as_str())
                .unwrap()
                .read_exact_at(&mut rgba, 0)
                .unwrap();
            assert_eq!(rgba, [index as u8 + 1; 4]);
            assert!(images.acquire(Some(frame.id)).unwrap().is_none());
        }
        assert_eq!(budget.used(), 4);
        images.publish_rgba(&[9; 4], size(), true, &budget).unwrap();
        let first = images.acquire(None).unwrap().unwrap();
        images.configure_slots(std::num::NonZeroUsize::new(2).unwrap());
        images
            .publish_rgba(&[10; 4], size(), true, &budget)
            .unwrap();
        assert!(images.acquire(None).unwrap().is_some());
        assert_eq!(budget.used(), 8);
        assert!(images.acquire(Some(first.id)).is_ok());
    }
    fn size() -> Dimensions {
        Dimensions {
            width: 1.try_into().unwrap(),
            height: 1.try_into().unwrap(),
        }
    }
    #[test]
    fn a_slow_receiver_holds_at_most_three_immutable_images() {
        let budget = Budget::new(12).unwrap();
        let mut images = Images::default();
        let mut frames = Vec::new();
        for value in 1..=3 {
            images
                .publish_rgba(&[value; 4], size(), true, &budget)
                .unwrap();
            frames.push(images.acquire(None).unwrap().unwrap());
        }
        images.publish_rgba(&[9; 4], size(), true, &budget).unwrap();
        assert_eq!(images.acquire(None).unwrap(), None);
        for (index, frame) in frames.iter().enumerate() {
            let mut rgba = [0; 4];
            File::open(frame.path.as_str())
                .unwrap()
                .read_exact_at(&mut rgba, 0)
                .unwrap();
            assert_eq!(rgba, [index as u8 + 1; 4]);
        }
        assert_eq!(budget.used(), 12);
        images.acquire(Some(frames[0].id)).unwrap();
        images
            .publish_rgba(&[10; 4], size(), true, &budget)
            .unwrap();
        assert!(images.acquire(None).unwrap().is_some());
        assert_eq!(budget.used(), 12);
    }

    #[test]
    fn completed_resize_immediately_accepts_the_next_preview_command() {
        let mut ledger = Ledger::new(BootId::new("preview-test").unwrap(), Clock(Instant::now()));
        let scope = ledger.acquire_client().unwrap().scope;
        let mut previews = Previews::default();
        let open: Operation = serde_json::from_str(r#"{"op":"open_preview","wallpaper":{"source":{"kind":"path","path":"/fixture"},"properties":[]},"size":{"width":1,"height":1}}"#).unwrap();
        let key = ledger
            .submit(
                validate(Message::Request {
                    id: RequestId::new("open").unwrap(),
                    scope: Some(scope.clone()),
                    operation: Box::new(open.clone()),
                })
                .unwrap(),
            )
            .unwrap();
        previews.admitted(7, key, &open);
        let mut job = None;
        previews.start(ledger.next_dispatch().unwrap(), None, |next| {
            job = Some(next);
            Ok(())
        });
        let job = job.unwrap();
        let session_id = SessionId::new("preview").unwrap();
        job.reply
            .send(PreviewEvent::Opened(session_id.clone()))
            .unwrap();
        let mut completions = Vec::new();
        previews.tick(&mut ledger, &mut completions);

        let resize = Operation::ResizePreview {
            session_id: session_id.clone(),
            size: Dimensions {
                width: 2.try_into().unwrap(),
                height: 2.try_into().unwrap(),
            },
        };
        let key = ledger
            .submit(
                validate(Message::Request {
                    id: RequestId::new("resize").unwrap(),
                    scope: Some(scope),
                    operation: Box::new(resize.clone()),
                })
                .unwrap(),
            )
            .unwrap();
        previews.admitted(7, key.clone(), &resize);
        previews.start(ledger.next_dispatch().unwrap(), None, |_| {
            panic!("resize reuses its renderer")
        });
        assert_eq!(
            previews.admission(&resize),
            Err(ErrorCode::CapacityExceeded)
        );
        previews.tick(&mut ledger, &mut completions);
        job.reply.send(PreviewEvent::Resized).unwrap();
        previews.tick(&mut ledger, &mut completions);

        assert!(matches!(
            ledger.result(&key),
            ResultState::Terminal {
                outcome: TerminalOutcome::Success {
                    result: SuccessResult::PreviewResized { .. },
                },
            }
        ));
        assert_eq!(previews.admission(&resize), Ok(()));
        assert_eq!(
            previews.admission(&Operation::ClosePreview { session_id }),
            Ok(())
        );
    }

    #[test]
    fn a_preview_is_owned_by_its_connection_and_disconnect_releases_only_that_owner() {
        let mut ledger = Ledger::new(BootId::new("preview-test").unwrap(), Clock(Instant::now()));
        let scope = ledger.acquire_client().unwrap().scope;
        let mut previews = Previews::default();
        let mut jobs = Vec::new();
        for (connection, request) in [(7, "first"), (8, "second")] {
            let operation: Operation = serde_json::from_str(r#"{"op":"open_preview","wallpaper":{"source":{"kind":"path","path":"/fixture"},"properties":[]},"size":{"width":1,"height":1}}"#).unwrap();
            let message = validate(Message::Request {
                id: RequestId::new(request).unwrap(),
                scope: Some(scope.clone()),
                operation: Box::new(operation.clone()),
            })
            .unwrap();
            let key = ledger.submit(message).unwrap();
            previews.admitted(connection, key, &operation);
            let dispatch = ledger.next_dispatch().unwrap();
            previews.start(dispatch, None, |job| {
                jobs.push(job);
                Ok(())
            });
            jobs.last()
                .unwrap()
                .reply
                .send(PreviewEvent::Opened(SessionId::new(request).unwrap()))
                .unwrap();
        }
        let mut completions = Vec::new();
        previews.tick(&mut ledger, &mut completions);
        assert_eq!(completions.len(), 2);
        let frame = Operation::PreviewFrame {
            session_id: SessionId::new("first").unwrap(),
            release: None,
        };
        assert_eq!(previews.authorize(8, &frame), Err(ErrorCode::Unauthorized));
        assert_eq!(previews.authorize(7, &frame), Ok(()));
        assert!(!jobs[0].wallpaper.playback.audio_enabled);
        let resize = Operation::ResizePreview {
            session_id: SessionId::new("first").unwrap(),
            size: Dimensions {
                width: 2.try_into().unwrap(),
                height: 2.try_into().unwrap(),
            },
        };
        let message = validate(Message::Request {
            id: RequestId::new("resize").unwrap(),
            scope: Some(scope),
            operation: Box::new(resize.clone()),
        })
        .unwrap();
        let key = ledger.submit(message).unwrap();
        previews.admitted(7, key.clone(), &resize);
        assert_eq!(
            previews.admission(&resize),
            Err(ErrorCode::CapacityExceeded)
        );
        previews.start(ledger.next_dispatch().unwrap(), None, |_| {
            panic!("resize reuses its renderer")
        });
        let cancellation = ledger.request_cancel(&key).unwrap();
        assert!(cancellation.completion.is_none());
        previews.tick(&mut ledger, &mut completions);
        assert!(matches!(
            ledger.result(&key),
            ResultState::Terminal {
                outcome: TerminalOutcome::Cancelled {
                    reason: CancellationReason::Requested
                },
            }
        ));
        assert_eq!(jobs[0].images.lock().unwrap().resize, None);
        assert_eq!(previews.admission(&resize), Ok(()));
        previews.disconnected(7);
        assert!(jobs[0].stop.load(Ordering::Acquire));
        assert!(!jobs[1].stop.load(Ordering::Acquire));
        assert_eq!(previews.authorize(7, &frame), Err(ErrorCode::NotFound));
        jobs[0].reply.send(PreviewEvent::Released(Ok(()))).unwrap();
        previews.tick(&mut ledger, &mut completions);
        assert_eq!(
            previews
                .sessions()
                .map(|(session, _)| session.clone())
                .collect::<Vec<_>>(),
            [SessionId::new("second").unwrap()]
        );
    }
    #[test]
    fn leased_images_remain_unchanged_while_the_mailbox_keeps_latest_image() {
        let budget = Budget::new(64).unwrap();
        let mut images = Images::default();
        images
            .publish_rgba(&[1, 2, 3, 4], size(), true, &budget)
            .unwrap();
        let first = images.acquire(None).unwrap().unwrap();
        let file = File::open(first.path.as_str()).unwrap();
        images
            .publish_rgba(&[5, 6, 7, 8], size(), true, &budget)
            .unwrap();
        images
            .publish_rgba(&[9, 10, 11, 12], size(), true, &budget)
            .unwrap();
        let mut rgba = [0; 4];
        file.read_exact_at(&mut rgba, 0).unwrap();
        assert_eq!(rgba, [1, 2, 3, 4]);
        let latest = images.acquire(Some(first.id)).unwrap().unwrap();
        File::open(latest.path.as_str())
            .unwrap()
            .read_exact_at(&mut rgba, 0)
            .unwrap();
        assert_eq!(rgba, [9, 10, 11, 12]);
        assert_eq!(budget.used(), 8);
        assert!(images.acquire(Some(first.id)).is_err());
        images.resized().unwrap();
        assert_eq!(budget.used(), 4);
        assert_eq!(images.acquire(Some(latest.id)).unwrap(), None);
        images
            .publish_rgba(&[13, 14, 15, 16], size(), false, &budget)
            .unwrap();
        let resized = images.acquire(None).unwrap().unwrap();
        assert_ne!(resized.id.generation, latest.id.generation);
        assert_eq!(budget.used(), 4);
    }
}
