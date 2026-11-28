use super::dma::{DmaChild, DmaEndpoint};
use super::image::FrameRequest;
use super::namespace::{Launch, Process};
use super::pcm::{PcmPacket, PcmPool, PcmStatus};
use super::reaper::{Reaper, Worker};
use super::wake::Wake;
use super::{Extent, Frame, FrameUpdate, ImagePool, SharedBudget};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

const MAX_MESSAGE: usize = 64 * 1024;
#[derive(Debug, Clone)]
pub struct PropertyAsset {
    pub root: PathBuf,
    pub relative: String,
    pub directory: bool,
}
#[derive(Clone)]
pub struct SessionConfig {
    pub host: PathBuf,
    pub root: PathBuf,
    pub entry: String,
    pub extent: Extent,
    pub slot_capacity: usize,
    pub fps: i32,
    pub properties: Value,
    pub property_assets: Vec<PropertyAsset>,
    pub shutdown_timeout: Duration,
}
impl SessionConfig {
    pub fn new(host: PathBuf, root: PathBuf, extent: Extent) -> Self {
        Self {
            host,
            root,
            entry: "index.html".into(),
            extent,
            slot_capacity: extent.byte_len(),
            fps: 30,
            properties: json!({}),
            property_assets: Vec::new(),
            shutdown_timeout: Duration::from_secs(5),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Graceful,
    Deadline,
    ParentGone,
    WorkerFailure,
    Forced,
    Protocol,
    HostFailure,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shutdown {
    pub reason: StopReason,
    pub worker_status: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStartProgress {
    /// The startup reaper is still running.
    Pending,
    /// The failed start has no outstanding reaper or local reservations.
    Reclaimed,
    /// No failed start was recorded, or its reaper exited without cleanup proof.
    Unverified,
}

/// Cleanup observation for a failed [Session::spawn_tracked] attempt.
/// Polling does not join the reaper or perform native operations. A successful
/// start transfers ownership to the Session, which has its own shutdown proof.
#[derive(Default)]
pub struct SessionStartReceipt {
    worker: Option<Worker>,
    local_failure: bool,
}

impl SessionStartReceipt {
    pub fn poll(&self) -> SessionStartProgress {
        match &self.worker {
            Some(worker) => match worker.cleanup_verified() {
                None => SessionStartProgress::Pending,
                Some(true) => SessionStartProgress::Reclaimed,
                Some(false) => SessionStartProgress::Unverified,
            },
            None if self.local_failure => SessionStartProgress::Reclaimed,
            None => SessionStartProgress::Unverified,
        }
    }
}

/// After startup, poll from the runtime's event loop without waiting for paint
/// or child exit. Drop closes the liveness socket and leaves reaping to the
/// background owner. Startup waits for that owner's launch reply.
pub struct Session {
    wake: Option<Wake>,
    control_eof: bool,
    supervision_eof: bool,
    control: Option<UnixStream>,
    supervision: Option<UnixStream>,
    process: Option<Arc<Process>>,
    // Field drop order must release this pool before the last session permit.
    pool: Option<ImagePool>,
    dma_endpoint: Option<Arc<DmaEndpoint>>,
    pcm: Option<PcmPool>,
    pcm_status: PcmStatus,
    reaper: Option<Reaper>,
    extent: Extent,
    extent_capacity: usize,
    generation: u64,
    outgoing: VecDeque<u8>,
    supervisor_out: VecDeque<u8>,
    incoming: Vec<u8>,
    status: Vec<u8>,
    worker_pid: Option<u32>,
    report: Option<Shutdown>,
    stopping: bool,
    complete: bool,
    timeout_ms: u32,
    budget: SharedBudget,
    loaded: bool,
    ready: bool,
    failure: Option<String>,
}
impl Session {
    pub fn spawn(config: SessionConfig, budget: SharedBudget) -> io::Result<Self> {
        Self::spawn_tracked(config, budget, &mut SessionStartReceipt::default())
    }

    /// Records the reaper before waiting for its startup reply. After an error
    /// or unwind, the caller may retain the receipt and poll it independently.
    /// Each call replaces the previous observation.
    pub fn spawn_tracked(
        config: SessionConfig,
        budget: SharedBudget,
        receipt: &mut SessionStartReceipt,
    ) -> io::Result<Self> {
        *receipt = SessionStartReceipt::default();
        let wake = match Wake::new() {
            Ok(wake) => wake,
            Err(error) => {
                receipt.local_failure = true;
                return Err(error);
            }
        };
        Self::spawn_with_paint(config, budget, receipt, None, wake)
    }

    pub(crate) fn spawn_with_paint(
        config: SessionConfig,
        budget: SharedBudget,
        receipt: &mut SessionStartReceipt,
        paint: Option<(DmaChild, PathBuf)>,
        wake: Wake,
    ) -> io::Result<Self> {
        *receipt = SessionStartReceipt::default();
        let result = Self::spawn_inner(config, budget, receipt, paint, wake);
        if result.is_err() && receipt.worker.is_none() {
            // spawn_inner has returned, so every temporary reservation is gone.
            receipt.local_failure = true;
        }
        result
    }

    fn spawn_inner(
        config: SessionConfig,
        budget: SharedBudget,
        receipt: &mut SessionStartReceipt,
        paint: Option<(DmaChild, PathBuf)>,
        wake: Wake,
    ) -> io::Result<Self> {
        let extent = Extent::new(config.extent.width(), config.extent.height())?;
        if !config.properties.is_object()
            || config.entry.len() > 4096
            || config.entry.contains('\0')
        {
            return Err(invalid("invalid init properties/entry"));
        }
        let timeout_ms = u32::try_from(config.shutdown_timeout.as_millis())
            .map_err(|_| invalid("shutdown timeout too large"))?;
        let root = config.root.canonicalize()?;
        if !root.is_dir() {
            return Err(invalid("wallpaper root is not a directory"));
        }
        let mut pool = if paint.is_none() {
            Some(ImagePool::new(config.slot_capacity, budget.clone())?)
        } else {
            None
        };
        if let Some(pool) = &mut pool {
            pool.set_wakeup(wake.clone());
        }
        let extent_capacity = pool
            .as_ref()
            .map_or(config.slot_capacity, ImagePool::capacity);
        let pcm = PcmPool::new(&budget)?;
        if extent.byte_len() > extent_capacity {
            return Err(invalid("extent exceeds slot capacity"));
        }
        let mut init = json!({"version":3, "op":"init", "root":root, "entry":config.entry, "width":extent.width(),"height":extent.height(),"generation":1,"pcm_session":pcm.session(),"fps":config.fps.clamp(1,60),"properties":config.properties});
        let mut assets = Vec::with_capacity(config.property_assets.len());
        for asset in config.property_assets {
            let root = asset.root;
            if !root.is_absolute()
                || asset.relative.is_empty()
                || asset
                    .relative
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
                || asset.relative.contains('\0')
            {
                return Err(invalid("invalid Web property asset"));
            }
            let root = root
                .to_str()
                .ok_or_else(|| invalid("Web property asset is not UTF-8"))?;
            assets.push(
                json!({"root": root, "relative": asset.relative, "directory": asset.directory}),
            );
        }
        init["property_assets"] = json!(assets);
        let paint_fd = match &paint {
            Some((child, _)) => {
                init["paint"] = json!("dmabuf");
                init["paint_capacity"] = json!(extent_capacity);
                child.fd()
            }
            None => pool.as_ref().expect("software paint pool").fd(),
        };
        let init = packet(&init)?;
        let (control, worker_control) = UnixStream::pair()?;
        let (supervision, worker_supervision) = UnixStream::pair()?;
        control.set_nonblocking(true)?;
        pcm.send_init_byte(control.as_raw_fd(), init[0], &wake)?;
        supervision.set_nonblocking(true)?;
        let mut launch = Launch::new(
            &config.host,
            worker_control.as_raw_fd(),
            worker_supervision.as_raw_fd(),
            paint_fd,
        )?;
        if let Some((_, display)) = &paint {
            launch.use_wayland_display(display)?;
        }
        let outgoing = init[1..].iter().copied().collect();
        let mut reaper = Reaper::start(
            pool.as_ref().map(ImagePool::lease),
            Some(pcm.lease()),
            &budget,
        )?;
        receipt.worker = Some(reaper.take_worker());
        let process = reaper.launch(launch, config.shutdown_timeout)?;
        drop(worker_control);
        let dma_endpoint = paint.map(|(child, _)| child.into_parent());
        drop(worker_supervision);
        reaper.restore_worker(receipt.worker.take().expect("tracked startup worker"));
        Ok(Self {
            wake: Some(wake),
            control_eof: false,
            supervision_eof: false,
            control: Some(control),
            supervision: Some(supervision),
            process: Some(process),
            reaper: Some(reaper),
            pool,
            dma_endpoint,
            pcm: Some(pcm),
            pcm_status: PcmStatus::default(),
            extent,
            extent_capacity,
            generation: 1,
            outgoing,
            supervisor_out: VecDeque::new(),
            incoming: Vec::new(),
            status: Vec::new(),
            worker_pid: None,
            report: None,
            stopping: false,
            complete: false,
            timeout_ms,
            budget,
            loaded: false,
            ready: false,
            failure: None,
        })
    }
    pub fn supervisor_pid(&self) -> Option<u32> {
        self.process.as_ref().map(|process| process.pid)
    }
    /// Diagnostic PID in the private namespace; never use for an external signal.
    pub fn namespace_worker_pid(&self) -> Option<u32> {
        self.worker_pid
    }
    pub fn loaded(&self) -> bool {
        self.loaded
    }
    /// Wait after evaluating all shared state. Wake is drained by Playback
    /// before that evaluation, so notifications arriving here remain pending.
    pub(crate) fn wait_for_activity(&self, retry: Option<Duration>) -> io::Result<()> {
        if self.complete
            || self.stopping
            || self.failure.is_some()
            || self.control_packet_pending()
            || self.supervisor_packet_pending()
            || self
                .process
                .as_ref()
                .is_some_and(|process| process.exit().is_some())
        {
            return Ok(());
        }
        let descriptor = |fd, events| libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        let mut descriptors = [descriptor(-1, 0); 4];
        let wake = self
            .wake
            .as_ref()
            .expect("running Web session has a wake descriptor");
        descriptors[0] = descriptor(wake.as_raw_fd(), libc::POLLIN);
        if let Some(control) = self.control.as_ref().filter(|_| !self.control_eof) {
            let writing = !self.outgoing.is_empty() && self.supervisor_out.is_empty();
            descriptors[1] = descriptor(
                control.as_raw_fd(),
                libc::POLLIN | if writing { libc::POLLOUT } else { 0 },
            );
        }
        if let Some(supervision) = self.supervision.as_ref().filter(|_| !self.supervision_eof) {
            descriptors[2] = descriptor(
                supervision.as_raw_fd(),
                libc::POLLIN
                    | if self.supervisor_out.is_empty() {
                        0
                    } else {
                        libc::POLLOUT
                    },
            );
        }
        if let Some(process) = &self.process {
            descriptors[3] = descriptor(process.poll_fd().as_raw_fd(), libc::POLLIN);
        }
        let due = retry.and_then(|duration| std::time::Instant::now().checked_add(duration));
        loop {
            let timeout = due.map_or(-1, |deadline| {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                remaining
                    .as_millis()
                    .saturating_add(u128::from(remaining.subsec_nanos() % 1_000_000 != 0))
                    .min(i32::MAX as u128) as i32
            });
            let ready =
                unsafe { libc::poll(descriptors.as_mut_ptr(), descriptors.len() as _, timeout) };
            if ready >= 0 {
                if descriptors
                    .iter()
                    .any(|fd| fd.revents & libc::POLLNVAL != 0)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid Web wait descriptor",
                    ));
                }
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    fn control_packet_pending(&self) -> bool {
        if self.incoming.len() < 4 {
            return false;
        }
        let length = word(&self.incoming, 0) as usize;
        length == 0 || length > MAX_MESSAGE || self.incoming.len() >= length + 4
    }

    fn supervisor_packet_pending(&self) -> bool {
        if self.worker_pid.is_none() {
            self.status.len() >= 8
        } else if self.report.is_none() {
            self.status.len() >= 12
        } else {
            !self.status.is_empty()
        }
    }
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn resize(&mut self, extent: Extent) -> io::Result<()> {
        let generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("generation overflow"))?;
        self.resize_generation(extent, generation)
    }
    pub(crate) fn resize_generation(&mut self, extent: Extent, generation: u64) -> io::Result<()> {
        let extent = Extent::new(extent.width(), extent.height())?;
        if extent.byte_len() > self.extent_capacity {
            return Err(invalid("resize exceeds reserved slot capacity"));
        }
        if generation <= self.generation {
            return Err(invalid("resize generation did not advance"));
        }
        self.enqueue(json!({"op":"resize","generation":generation,"width":extent.width(),"height":extent.height()}))?;
        self.extent = extent;
        self.generation = generation;
        Ok(())
    }
    pub fn reload(&mut self) -> io::Result<()> {
        self.enqueue(json!({"op":"reload"}))?;
        self.loaded = false;
        Ok(())
    }
    pub fn set_paused(&mut self, paused: bool) -> io::Result<()> {
        self.enqueue(json!({"op":"pause", "paused":paused}))
    }
    pub fn set_properties(&mut self, properties: Value) -> io::Result<()> {
        if !properties.is_object() {
            return Err(invalid("properties must be an object"));
        }
        self.enqueue(json!({"op":"properties","properties":properties}))
    }
    pub fn set_environment(&mut self, environment: Value) -> io::Result<()> {
        if !environment.is_object() {
            return Err(invalid("environment must be an object"));
        }
        self.enqueue(json!({"op":"environment", "environment":environment}))
    }
    /// Coordinates are in view pixels; button is 0=left, 1=middle, 2=right.
    pub fn pointer(&mut self, x: i32, y: i32, button: Option<(u8, bool)>) -> io::Result<()> {
        if button.is_some_and(|(b, _)| b > 2) {
            return Err(invalid("invalid pointer button"));
        }
        self.enqueue(json!({"op":"pointer", "x":x,"y":y,"button":button.map(|b| b.0),"down":button.map(|b| b.1)}))
    }
    pub fn pointer_leave(&mut self, x: i32, y: i32) -> io::Result<()> {
        self.enqueue(json!({"op":"pointer", "x":x, "y":y, "leave":true}))
    }
    fn enqueue(&mut self, value: Value) -> io::Result<()> {
        if self.stopping {
            return Err(invalid("session is stopping"));
        }
        let bytes = packet(&value)?;
        if self.outgoing.len() + bytes.len() > MAX_MESSAGE + 4 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "control queue full",
            ));
        }
        self.outgoing.extend(bytes);
        Ok(())
    }
    fn begin_stop(&mut self) -> bool {
        if self.stopping {
            return false;
        }
        self.timeout_ms = self.budget.shutdown_timeout_ms(self.timeout_ms);
        self.stopping = true;
        if let Some(process) = &self.process {
            process.stop(Duration::from_millis(self.timeout_ms as u64));
        }
        if let Some(dma) = &self.dma_endpoint {
            // Control and supervisor channels remain the source of the
            // completion report if the paint peer already disconnected.
            let _ = dma.stop();
        }
        true
    }
    pub fn request_stop(&mut self) -> io::Result<()> {
        if !self.begin_stop() {
            return Ok(());
        }
        self.loaded = false;
        self.supervisor_out.push_back(b'S');
        self.supervisor_out.extend(self.timeout_ms.to_le_bytes());
        // Arm the independent deadline before the worker can acknowledge CloseBrowser.
        flush(
            self.supervision
                .as_mut()
                .ok_or_else(|| invalid("supervisor closed"))?,
            &mut self.supervisor_out,
        )?;
        self.outgoing.extend(packet(&json!({"op":"stop"}))?);
        Ok(())
    }
    /// Returns completion only after the supervisor reaped all descendants and every Frame and PcmPacket was returned.
    pub fn poll(&mut self) -> io::Result<Option<Shutdown>> {
        if self.complete {
            return Ok(self.report);
        }
        let result = self.poll_inner();
        if let Err(error) = &result {
            self.failure.get_or_insert_with(|| error.to_string());
            self.begin_stop();
            // Half-close requests forced cleanup while retaining the completion proof from the supervisor.
            self.control.take();
            self.supervisor_out.clear();
            if let Some(stream) = &self.supervision {
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        }
        result
    }
    fn read_supervisor(&mut self) -> io::Result<()> {
        if let Some(stream) = &mut self.supervision {
            flush(stream, &mut self.supervisor_out)?;
            self.supervision_eof |= read_available(stream, &mut self.status, 20)?;
            if self.worker_pid.is_none() && self.status.len() >= 8 {
                if word(&self.status, 0) != 0x53545254 {
                    return Err(invalid("invalid supervisor greeting"));
                }
                if word(&self.status, 4) == 0 {
                    return Err(invalid("invalid supervisor worker PID"));
                }
                self.worker_pid = Some(word(&self.status, 4));
                self.status.drain(..8);
            }
            if self.worker_pid.is_some() && self.report.is_none() && self.status.len() >= 12 {
                if word(&self.status, 0) != 0x444f4e45 {
                    return Err(invalid("invalid supervisor completion"));
                }
                let reason = match word(&self.status, 4) {
                    0 => StopReason::Graceful,
                    1 => StopReason::Deadline,
                    2 => StopReason::ParentGone,
                    3 => StopReason::WorkerFailure,
                    4 => StopReason::Forced,
                    5 => StopReason::Protocol,
                    _ => return Err(invalid("unknown supervisor reason")),
                };
                self.report = Some(Shutdown {
                    reason,
                    worker_status: word(&self.status, 8) as i32,
                });
                self.status.drain(..12);
                self.stopping = true;
            }
            if self.report.is_some() && !self.status.is_empty() {
                return Err(invalid("trailing supervisor data"));
            }
        }
        Ok(())
    }
    fn poll_inner(&mut self) -> io::Result<Option<Shutdown>> {
        if self.failure.is_none() {
            if let Some(pool) = &self.pool {
                pool.check()?;
            }
        }
        if let Some(pcm) = &mut self.pcm {
            self.pcm_status = pcm.status();
            if self.failure.is_none() {
                pcm.check()?;
                if self.stopping {
                    for _ in 0..16 {
                        if !pcm.discard_next()? {
                            break;
                        }
                    }
                }
            }
        }
        if let Err(error) = self.read_supervisor() {
            self.status.clear();
            self.supervision.take();
            self.report = None;
            return Err(error);
        }
        if let Some(stream) = &mut self.control {
            // Supervisor arming must finish before any queued stop reaches the worker.
            if self.supervisor_out.is_empty() {
                if let Err(e) = flush(stream, &mut self.outgoing) {
                    if e.kind() != io::ErrorKind::BrokenPipe
                        && e.kind() != io::ErrorKind::ConnectionReset
                    {
                        return Err(e);
                    }
                }
            }
            self.control_eof |= read_available(stream, &mut self.incoming, MAX_MESSAGE + 4)?;
            for _ in 0..8 {
                if self.incoming.len() < 4 {
                    break;
                }
                let len = word(&self.incoming, 0) as usize;
                if len == 0 || len > MAX_MESSAGE {
                    return Err(invalid("worker message too large"));
                }
                if self.incoming.len() < len + 4 {
                    break;
                }
                let event: Value = serde_json::from_slice(&self.incoming[4..4 + len])
                    .map_err(|_| invalid("invalid worker JSON"))?;
                self.incoming.drain(..4 + len);
                match event["event"].as_str() {
                    Some("loaded") => {
                        if !self.ready {
                            return Err(invalid("loaded before PCM handshake"));
                        }
                        self.loaded = true;
                    }
                    Some("loading") => self.loaded = false,
                    Some("error") => {
                        self.failure = Some(
                            event["message"]
                                .as_str()
                                .unwrap_or("web host failed")
                                .to_owned(),
                        );
                        self.request_stop()?;
                    }
                    Some("ready") => {
                        validate_ready(&event, self.pcm.as_ref().unwrap().session(), self.ready)?;
                        self.ready = true;
                    }
                    _ => return Err(invalid("unknown worker event")),
                }
            }
        }
        if let Some(process) = &self.process {
            if let Some(exit) = process.exit() {
                let forced = process.forced.load(Ordering::Acquire);
                self.read_supervisor()?;
                self.process.take();
                self.control.take();
                self.supervision.take();
                if self.report.is_none() || exit.status != Some(0) {
                    let message = format!(
                        "web host init reaped: status={:?}, forced={forced}",
                        exit.status
                    );
                    if let Some(failure) = &mut self.failure {
                        failure.push_str("; ");
                        failure.push_str(&message);
                    } else {
                        self.failure = Some(message);
                    }
                    self.report = Some(Shutdown {
                        reason: if forced {
                            StopReason::Deadline
                        } else {
                            StopReason::HostFailure
                        },
                        worker_status: -1,
                    });
                }
                self.stopping = true;
                self.loaded = false;
            }
        }
        if self.process.is_none()
            && self.pcm.as_ref().is_none_or(|pcm| pcm.readers_finished())
            && self
                .pool
                .as_ref()
                .is_none_or(|pool| pool.readers_finished())
            && self
                .dma_endpoint
                .as_deref()
                .is_none_or(DmaEndpoint::readers_finished)
        {
            if let Some(reaper) = &mut self.reaper {
                if !reaper.poll_verified()? {
                    return Ok(None);
                }
            }
            if let Some(pcm) = &self.pcm {
                self.pcm_status = pcm.status();
                if let Err(error) = pcm.check() {
                    self.failure.get_or_insert_with(|| error.to_string());
                }
                if self
                    .report
                    .is_some_and(|r| r.reason == StopReason::Graceful)
                    && self.pcm_status.active
                {
                    self.failure.get_or_insert_with(|| {
                        "PCM capture remained active after graceful shutdown".into()
                    });
                }
            }
            if self.failure.is_some()
                && self
                    .report
                    .is_some_and(|r| r.reason == StopReason::Graceful)
            {
                self.report.as_mut().unwrap().reason = StopReason::HostFailure;
            }
            self.pool.take();
            self.dma_endpoint.take();
            self.pcm.take();
            self.reaper.take();
            self.wake.take();
            self.complete = true;
            return Ok(self.report);
        }
        Ok(None)
    }
    /// Audio has its own stream generation; resizing images does not invalidate it.
    pub fn next_pcm(&mut self) -> io::Result<Option<PcmPacket>> {
        self.receive_pcm(None, PcmPool::next)
    }
    /// Validates and releases one pending PCM slot without allocating a
    /// snapshot or reserving its CPU budget. Returns whether a slot was drained.
    pub fn discard_pcm(&mut self) -> io::Result<bool> {
        self.receive_pcm(false, PcmPool::discard_next)
    }
    fn receive_pcm<T>(
        &mut self,
        unavailable: T,
        receive: impl FnOnce(&mut PcmPool) -> io::Result<T>,
    ) -> io::Result<T> {
        if self.stopping || !self.ready {
            return Ok(unavailable);
        }
        let result = receive(
            self.pcm
                .as_mut()
                .ok_or_else(|| invalid("session stopped"))?,
        );
        if let Err(error) = &result {
            self.failure = Some(error.to_string());
            self.request_stop()?;
        }
        result
    }
    pub fn pcm_status(&self) -> PcmStatus {
        self.pcm
            .as_ref()
            .map_or(self.pcm_status, |pcm| pcm.status())
    }
    /// The native owner thread ended without a verified cleanup result.
    /// Shutdown cannot be reported successfully for this session.
    pub fn cleanup_unverified(&self) -> bool {
        self.reaper.as_ref().is_some_and(Reaper::cleanup_unverified)
    }
    pub fn latest_frame(&mut self) -> io::Result<Option<Frame>> {
        self.latest_update(FrameRequest::default())?
            .map(FrameUpdate::into_full)
            .transpose()
    }
    pub(crate) fn latest_update(
        &mut self,
        request: FrameRequest,
    ) -> io::Result<Option<FrameUpdate>> {
        if self.stopping || !self.ready {
            return Ok(None);
        }
        let Some(pool) = self.pool.as_mut() else {
            return Ok(None);
        };
        let result = pool.latest_update(self.generation, self.extent, request);
        if let Err(e) = &result {
            self.failure = Some(e.to_string());
            self.request_stop()?;
        }
        result
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.control.take();
        if let Some(stream) = &self.supervision {
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
        // Reaper::drop arms the independent deadline; its thread retains ownership.
    }
}

fn validate_ready(event: &Value, session: u64, already_ready: bool) -> io::Result<()> {
    if already_ready
        || event["version"].as_u64() != Some(3)
        || event["pcm_session"].as_u64() != Some(session)
    {
        return Err(invalid("incompatible or duplicate PCM host handshake"));
    }
    Ok(())
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn packet(value: &Value) -> io::Result<Vec<u8>> {
    let body = serde_json::to_vec(value)?;
    if body.is_empty() || body.len() > MAX_MESSAGE {
        return Err(invalid("control message too large"));
    }
    let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
    bytes.extend(body);
    Ok(bytes)
}
fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn flush(stream: &mut UnixStream, queue: &mut VecDeque<u8>) -> io::Result<()> {
    while !queue.is_empty() {
        match stream.write(queue.as_slices().0) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::BrokenPipe, "socket closed")),
            Ok(n) => {
                queue.drain(..n);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
fn read_available(stream: &mut UnixStream, buffer: &mut Vec<u8>, limit: usize) -> io::Result<bool> {
    let mut chunk = [0; 4096];
    for _ in 0..16 {
        let room = limit.saturating_sub(buffer.len());
        if room == 0 {
            break;
        }
        match stream.read(&mut chunk[..room.min(4096)]) {
            Ok(0) => return Ok(true),
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => return Ok(true),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn waiting_session(control: UnixStream) -> Session {
        Session {
            wake: Some(Wake::new().unwrap()),
            control_eof: false,
            supervision_eof: false,
            control: Some(control),
            supervision: None,
            process: None,
            pool: None,
            dma_endpoint: None,
            pcm: None,
            pcm_status: PcmStatus::default(),
            reaper: None,
            extent: Extent::new(2, 2).unwrap(),
            extent_capacity: 16,
            generation: 1,
            outgoing: VecDeque::new(),
            supervisor_out: VecDeque::new(),
            incoming: Vec::new(),
            status: Vec::new(),
            worker_pid: None,
            report: None,
            stopping: false,
            complete: false,
            timeout_ms: 5000,
            budget: SharedBudget::default(),
            loaded: false,
            ready: false,
            failure: None,
        }
    }

    #[test]
    fn waiting_keeps_notifications_pending_and_wakes_for_control_data() {
        let (control, mut child) = UnixStream::pair().unwrap();
        let session = waiting_session(control);
        let wake = session.wake.as_ref().unwrap();
        wake.notify();
        session
            .wait_for_activity(Some(Duration::from_secs(1)))
            .unwrap();
        let mut event = libc::pollfd {
            fd: wake.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert_eq!(
            unsafe { libc::poll(&mut event, 1, 0) },
            1,
            "wait consumed the wake"
        );
        wake.clear().unwrap();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            child.write_all(b"x").unwrap();
        });
        session
            .wait_for_activity(Some(Duration::from_secs(1)))
            .unwrap();
        writer.join().unwrap();
        let mut byte = [0];
        assert_eq!(
            unsafe {
                libc::recv(
                    session.control.as_ref().unwrap().as_raw_fd(),
                    byte.as_mut_ptr().cast(),
                    1,
                    libc::MSG_PEEK,
                )
            },
            1
        );
        assert_eq!(byte, [b'x']);
    }

    #[test]
    fn waiting_skips_buffered_packets_and_does_not_poll_empty_output_for_write() {
        let (control, _child) = UnixStream::pair().unwrap();
        let mut session = waiting_session(control);
        let before = std::time::Instant::now();
        session
            .wait_for_activity(Some(Duration::from_millis(6)))
            .unwrap();
        assert!(
            before.elapsed() >= Duration::from_millis(5),
            "empty socket woke for write"
        );
        session.incoming = packet(&json!({"event":"loaded"})).unwrap();
        let before = std::time::Instant::now();
        session
            .wait_for_activity(Some(Duration::from_secs(1)))
            .unwrap();
        assert!(before.elapsed() < Duration::from_millis(100));
        session.incoming.clear();
        session.resize(Extent::new(1, 2).unwrap()).unwrap();
        assert_eq!(session.generation(), 2);
        let before = std::time::Instant::now();
        session
            .wait_for_activity(Some(Duration::from_secs(1)))
            .unwrap();
        assert!(
            before.elapsed() < Duration::from_millis(100),
            "queued write did not wake"
        );
    }

    #[test]
    fn closed_control_is_observed_once_then_removed_from_wait() {
        let (control, child) = UnixStream::pair().unwrap();
        control.set_nonblocking(true).unwrap();
        let mut session = waiting_session(control);
        drop(child);
        session
            .wait_for_activity(Some(Duration::from_secs(1)))
            .unwrap();
        session.control_eof = read_available(
            session.control.as_mut().unwrap(),
            &mut session.incoming,
            MAX_MESSAGE + 4,
        )
        .unwrap();
        assert!(session.control_eof);
        let before = std::time::Instant::now();
        session
            .wait_for_activity(Some(Duration::from_millis(6)))
            .unwrap();
        assert!(
            before.elapsed() >= Duration::from_millis(5),
            "closed socket caused repeated wake"
        );
    }

    #[test]
    fn shutdown_timeout_updates_live_sessions_and_latches_the_first_stop() {
        let budget = SharedBudget::default();
        assert_eq!(
            budget.shutdown_timeout_ms(15),
            15,
            "creation settings apply before an owner policy"
        );
        let (control, _worker) = UnixStream::pair().unwrap();
        let (supervision, mut supervisor) = UnixStream::pair().unwrap();
        let mut session = waiting_session(control);
        session.supervision = Some(supervision);
        session.budget = budget.clone();
        session.loaded = true;
        session.ready = true;
        budget.set_shutdown_timeout_ms(777);
        session.request_stop().unwrap();
        let mut command = [0; 5];
        supervisor.read_exact(&mut command).unwrap();
        assert_eq!(command[0], b'S');
        assert_eq!(u32::from_le_bytes(command[1..].try_into().unwrap()), 777);
        budget.set_shutdown_timeout_ms(10);
        session.request_stop().unwrap();
        assert_eq!(session.timeout_ms, 777, "a started stop keeps its policy");
        supervisor.set_nonblocking(true).unwrap();
        assert_eq!(
            supervisor.read(&mut command).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            budget.shutdown_timeout_ms(5000),
            10,
            "new stops use the latest policy"
        );
    }
    #[test]
    fn early_spawn_failure_returns_only_its_reservations() {
        let budget = SharedBudget::default();
        let unrelated = budget.reserve_pcm(7).unwrap();
        let config = SessionConfig::new(
            "/proc/self/no-such-wallpaperengine-host".into(),
            std::env::temp_dir(),
            Extent::new(2, 2).unwrap(),
        );
        let mut receipt = SessionStartReceipt::default();
        assert!(Session::spawn_tracked(config, budget.clone(), &mut receipt).is_err());
        assert_eq!(receipt.poll(), SessionStartProgress::Reclaimed);
        assert_eq!(budget.cpu_used(), 7);
        drop(unrelated);
    }
    #[test]
    fn pcm_discard_ignores_input_before_handshake_and_after_stop() {
        let budget = SharedBudget::default();
        let config = SessionConfig::new(
            "/dev/null".into(),
            std::env::temp_dir(),
            Extent::new(2, 2).unwrap(),
        );
        let mut session = Session::spawn(config, budget).unwrap();
        assert!(!session.discard_pcm().unwrap());
        session.ready = true;
        assert!(!session.discard_pcm().unwrap());
        // This executable deliberately exits without serving the control
        // protocol. The write may fail, but stopping must still be sticky.
        let _ = session.request_stop();
        assert!(!session.discard_pcm().unwrap());
    }
    #[test]
    fn pcm_handshake_rejects_old_host_mismatched_session_and_duplicate_ready() {
        assert!(validate_ready(&json!({"event":"ready"}), 42, false).is_err());
        assert!(
            validate_ready(
                &json!({"event":"ready","version":1,"pcm_session":42}),
                42,
                false
            )
            .is_err()
        );
        assert!(
            validate_ready(
                &json!({"event":"ready","version":2,"pcm_session":42}),
                42,
                false
            )
            .is_err()
        );
        assert!(
            validate_ready(
                &json!({"event":"ready","version":3,"pcm_session":41}),
                42,
                false
            )
            .is_err()
        );
        let valid = json!({"event":"ready","version":3,"pcm_session":42});
        assert!(validate_ready(&valid, 42, false).is_ok());
        assert!(validate_ready(&valid, 42, true).is_err());
    }
    #[test]
    fn drop_after_reaper_exit_releases_images_before_returning_session_slot() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let budget = SharedBudget::default();
        let config = SessionConfig::new(
            "/dev/null".into(),
            std::env::temp_dir(),
            Extent::new(2, 2).unwrap(),
        );
        let mut session = Session::spawn(config, budget.clone()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        // Let the native init and its owning thread finish without polling Session.
        while !session.reaper.as_mut().unwrap().poll_verified().unwrap() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(session.process.as_ref().unwrap().exit().is_some());
        assert_eq!(budget.sessions(), 1);
        assert_eq!(budget.used(), 448);
        let observed = Arc::new(AtomicUsize::new(usize::MAX));
        let observation = observed.clone();
        let observed_budget = budget.clone();
        super::super::image::observe_session_release(move || {
            assert_eq!(observed_budget.sessions(), 0);
            observation.store(observed_budget.used(), Ordering::Release);
        });
        drop(session);
        assert_eq!(
            observed.load(Ordering::Acquire),
            0,
            "image reservation must be gone when the session slot becomes available"
        );
        assert_eq!(budget.cpu_used(), 0);
    }
    #[test]
    #[ignore = "requires the dedicated CEF host"]
    fn held_frame_keeps_only_image_budget_after_unpolled_session_drop() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let budget = SharedBudget::default();
        let host = std::env::var_os("WALLPAPERENGINE_WEB_HOST").unwrap().into();
        let root =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/rewrite/fixtures/web");
        let mut session = Session::spawn(
            SessionConfig::new(host, root, Extent::new(2, 2).unwrap()),
            budget.clone(),
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let frame = loop {
            assert!(session.poll().unwrap().is_none());
            if let Some(frame) = session.latest_frame().unwrap() {
                break frame;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        };
        let pixels = frame.pixels().to_vec();
        let reserved = frame.pixels().len();
        session.request_stop().unwrap();
        flush(session.control.as_mut().unwrap(), &mut session.outgoing).unwrap();
        while !session.reaper.as_mut().unwrap().poll_verified().unwrap() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let observed = Arc::new(AtomicUsize::new(usize::MAX));
        let observation = observed.clone();
        let observed_budget = budget.clone();
        super::super::image::observe_session_release(move || {
            assert_eq!(observed_budget.sessions(), 0);
            observation.store(observed_budget.used(), Ordering::Release);
        });
        drop(session);
        assert_eq!(observed.load(Ordering::Acquire), reserved);
        assert_eq!(budget.cpu_used(), reserved);
        assert_eq!(frame.pixels(), pixels);
        drop(frame);
        assert_eq!(budget.used(), 0);
        assert_eq!(budget.cpu_used(), 0);
    }
}
