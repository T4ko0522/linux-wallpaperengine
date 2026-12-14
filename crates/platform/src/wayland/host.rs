use super::{
    BufferSize, Event, FeedbackRequest, FrameSubmission, Output, OutputKey, PresentationBatch,
    client::Client,
    egl::{Drawable, Gpu},
};
use crate::{ReadyProgram, Result, Worker};
use glow::HasContext;
use smithay_client_toolkit::shell::WaylandSurface;
use std::{
    collections::BTreeMap,
    ffi::c_void,
    marker::PhantomData,
    os::fd::{AsRawFd, BorrowedFd},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};
use wayland_client::{
    Connection, EventQueue,
    backend::{ReadEventsGuard, WaylandError},
};

/// Resources transferred to the host are released while its context is current,
/// before EGL surfaces/context are destroyed. Stop audio/scripts/notifications in
/// `release` too. Runtime retains assignments separately and recreates on return.
pub trait GpuResources {
    fn release(self, gl: RenderContext<'_>);
    /// Release output-specific resources before those EGL surfaces disappear.
    fn release_outputs(&mut self, gl: RenderContext<'_>, outputs: &[OutputKey]);
    /// CPU-only context-loss path, with no GL calls. Registered native resources
    /// that require valid GL destruction cause process termination before this.
    /// Stop CPU/audio work here; never use this to silently leak live native GL.
    fn abandon(self);
}
impl GpuResources for () {
    fn release(self, _: RenderContext<'_>) {}
    fn release_outputs(&mut self, _: RenderContext<'_>, _: &[OutputKey]) {}
    fn abandon(self) {}
}

/// One render context across all outputs, plus the existing one-job preparation
/// worker. Native handles and current-context access never leave this thread.
///
/// ```compile_fail
/// fn send<T: Send>() {}
/// send::<wallpaperengine_platform::wayland::WaylandHost>();
/// ```
pub struct WaylandHost<R: GpuResources = ()> {
    resources: Option<R>,
    program_gpu_budget: wallpaperengine_resources::Budget,
    program_wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
    program_cache_limits: crate::gpu_cache::CacheLimits,
    cache: Option<crate::gpu_cache::ProgramCache>,
    worker: Option<Worker>,
    programs: BTreeMap<usize, glow::NativeProgram>,
    next_program: usize,
    drawables: BTreeMap<OutputKey, Drawable>,
    offscreen: BTreeMap<OutputKey, bool>,
    gpu: Option<Gpu>,
    client: Client,
    queue: EventQueue<Client>,
    conn: Connection,
    clock: Instant,
    needs_flush: bool,
    dispatch_revision: u64,
    activity_poll: Vec<libc::pollfd>,
    poisoned: bool,
    _thread: PhantomData<Rc<()>>,
}
impl<R: GpuResources> WaylandHost<R> {
    /// Connect and enumerate only. No layer is mapped until open_output/open_smoke.
    pub fn connect(fps: u32) -> Result<Self> {
        let (conn, queue, client) = Client::connect(fps)?;
        Ok(Self {
            resources: None,
            program_wakeup: None,
            program_gpu_budget: wallpaperengine_resources::Budget::gpu(usize::MAX)
                .expect("positive GPU limit"),
            program_cache_limits: crate::gpu_cache::CacheLimits::default(),
            cache: None,
            worker: None,
            programs: BTreeMap::new(),
            next_program: 0,
            drawables: BTreeMap::new(),
            offscreen: BTreeMap::new(),
            gpu: None,
            client,
            queue,
            conn,
            clock: Instant::now(),
            needs_flush: false,
            dispatch_revision: 0,
            activity_poll: Vec::new(),
            poisoned: false,
            _thread: PhantomData,
        })
    }
    pub fn desktop_idle(&self) -> bool {
        self.client.idle.idle()
    }
    pub fn fullscreen_supported(&self) -> bool {
        self.client.fullscreen.supported()
    }
    pub fn fullscreen_unavailable_reason(&self) -> Option<&str> {
        self.client.fullscreen.unavailable_reason()
    }
    pub fn fullscreen_pause_requested(
        &self,
        only_active: bool,
        ignored_app_ids: &[String],
    ) -> bool {
        self.client
            .fullscreen
            .should_pause(only_active, ignored_app_ids)
    }
    pub fn fullscreen_pause_on_outputs(
        &self,
        only_active: bool,
        ignored: &[String],
        outputs: &[String],
    ) -> bool {
        self.client
            .fullscreen_pause_on_outputs(only_active, ignored, outputs)
    }
    pub fn advertised_protocols(&self) -> &[(String, u32)] {
        &self.client.advertised
    }
    /// Whether the initialized EGL group can import a Web image into a 2D
    /// texture. The first actual frame still has to pass import and FBO checks.
    pub fn supports_web_dmabuf(&self) -> bool {
        !self.poisoned
            && self
                .client
                .advertised
                .iter()
                .any(|(name, version)| name == "zwp_linux_dmabuf_v1" && *version >= 3)
            && self.gpu.as_ref().is_some_and(|gpu| {
                gpu.binding.as_ref().is_some_and(|binding| {
                    binding.0.alive.get() && !binding.0.lost.load(Ordering::SeqCst)
                }) && gpu
                    .dma_import()
                    .is_some_and(|import| import.web_device_supported)
            })
    }
    pub fn outputs(&self) -> Vec<smithay_client_toolkit::output::OutputInfo> {
        self.client.enumerate()
    }
    pub fn validate_layer(&self, layer: super::Layer) -> Result<()> {
        self.client.validate_layer(layer)
    }
    pub fn set_layer(&mut self, key: OutputKey, layer: super::Layer) -> Result<()> {
        self.client.set_layer(key, layer)?;
        self.flush()
    }
    pub fn open_output(&mut self, name: &str) -> Result<OutputKey> {
        self.open(name, None)
    }
    /// Reserve access to the shared GL context without creating a Wayland
    /// surface. Drawing with this key requires a caller-owned framebuffer.
    pub fn open_offscreen(&mut self) -> Result<OutputKey> {
        if self.poisoned {
            return Err("EGL group quarantined; restart the execution process".into());
        }
        let key = OutputKey(crate::NEXT_GROUP.fetch_add(1, Ordering::Relaxed));
        self.offscreen.insert(key, false);
        Ok(key)
    }
    fn has_active_target(&self) -> bool {
        self.client
            .surfaces
            .values()
            .any(|surface| !surface.retired)
            || self.offscreen.values().any(|retired| !retired)
    }
    /// Small background-layer surface for authorized, bounded live checks.
    pub fn open_smoke(&mut self, name: &str, size: (u32, u32)) -> Result<OutputKey> {
        self.open(name, Some(size))
    }
    fn open(&mut self, name: &str, size: Option<(u32, u32)>) -> Result<OutputKey> {
        if self.poisoned {
            return Err("EGL unbind failed; restart the execution process".into());
        }
        if self.client.surfaces.values().any(|s| s.retired) {
            return Err("release retired outputs before opening a new generation".into());
        }
        let key = self.client.open(name, size, &self.queue.handle())?;
        self.flush()?;
        Ok(key)
    }
    pub fn snapshot(&self, key: OutputKey) -> Option<&Output> {
        self.client
            .surfaces
            .get(&key)
            .filter(|s| !s.retired)
            .map(|s| &s.snapshot)
    }
    pub fn ready_outputs(&self) -> Vec<OutputKey> {
        self.client.ready(self.clock.elapsed())
    }
    /// Dispatch without waiting for a frame. Integrators should poll the Wayland
    /// fd and FPS deadline, rather than spin this function.
    pub fn poll_events(&mut self) -> Result<Vec<Event>> {
        self.dispatch_pending()?;
        self.flush()?;
        if let Some(guard) = self.queue.prepare_read() {
            self.read_events(guard)?;
        }
        self.dispatch_pending()?;
        self.flush()?;
        Ok(self.drain_events())
    }

    fn dispatch_pending(&mut self) -> Result<bool> {
        match self.queue.dispatch_pending(&mut self.client) {
            Ok(0) => Ok(false),
            Ok(_) => {
                self.dispatch_revision = self.dispatch_revision.wrapping_add(1);
                Ok(true)
            }
            Err(error) => {
                self.retire_all();
                Err(error.into())
            }
        }
    }

    fn read_events(&mut self, guard: ReadEventsGuard) -> Result<()> {
        match guard.read() {
            Ok(_) => Ok(()),
            Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
            Err(error) => {
                self.retire_all();
                Err(error.into())
            }
        }
    }

    /// Includes callbacks (such as a frame callback) that do not emit an Event.
    pub fn dispatch_revision(&self) -> u64 {
        self.dispatch_revision
    }

    pub fn has_pending_program_work(&self) -> bool {
        self.worker.as_ref().is_some_and(|worker| {
            !worker.consumed || worker.join.as_ref().is_some_and(|join| !join.is_finished())
        }) || self
            .cache
            .as_ref()
            .is_some_and(|cache| cache.is_lost() || cache.needs_poll())
    }

    /// Wait after processing the current Wayland state. Returns whether the
    /// caller's notification FD was ready; the caller consumes that notification.
    /// Frame source data stays unread for the owning session to process.
    pub fn wait_for_activity(
        &mut self,
        notification: BorrowedFd<'_>,
        frame_sources: &[BorrowedFd<'_>],
        deadline: Option<Instant>,
    ) -> Result<bool> {
        self.flush()?;
        if self.dispatch_pending()? {
            return Ok(false);
        }
        let Some(guard) = self.queue.prepare_read() else {
            return Ok(false);
        };
        let mut events = libc::POLLIN;
        if self.needs_flush {
            events |= libc::POLLOUT;
        }
        self.activity_poll.clear();
        self.activity_poll.extend([
            libc::pollfd {
                fd: notification.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events,
                revents: 0,
            },
        ]);
        self.activity_poll
            .extend(frame_sources.iter().map(|source| libc::pollfd {
                fd: source.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            }));
        let timeout = deadline.map(|deadline| {
            let remaining = deadline.saturating_duration_since(Instant::now());
            libc::timespec {
                tv_sec: remaining.as_secs().min(libc::time_t::MAX as u64) as libc::time_t,
                tv_nsec: remaining.subsec_nanos() as _,
            }
        });
        let timeout = timeout
            .as_ref()
            .map_or(std::ptr::null(), std::ptr::from_ref);
        if unsafe {
            libc::ppoll(
                self.activity_poll.as_mut_ptr(),
                self.activity_poll.len() as _,
                timeout,
                std::ptr::null(),
            )
        } < 0
        {
            let error = std::io::Error::last_os_error();
            return if error.kind() == std::io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err(error.into())
            };
        }
        if self.activity_poll[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            self.read_events(guard)?;
        }
        Ok(self.activity_poll[0].revents & libc::POLLIN != 0)
    }
    /// Consume this surface's input independently of other playback owners polling events.
    pub fn take_pointer_input(&mut self, key: OutputKey) -> Vec<super::PointerInput> {
        self.client
            .surfaces
            .get_mut(&key)
            .map_or_else(Vec::new, |surface| surface.pointer.take())
    }
    /// Also available after a transport error so lifecycle notifications are not lost.
    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.client.events)
    }
    fn retire_all(&mut self) {
        for retired in self.offscreen.values_mut() {
            *retired = true;
        }
        let keys: Vec<_> = self.client.surfaces.keys().copied().collect();
        for key in keys {
            self.client.retire(key);
        }
    }
    fn flush(&mut self) -> Result<()> {
        match self.conn.flush() {
            Ok(()) => {
                self.needs_flush = false;
                Ok(())
            }
            Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                self.needs_flush = true;
                Ok(())
            }
            Err(e) => {
                self.retire_all();
                Err(e.into())
            }
        }
    }
    pub fn needs_flush(&self) -> bool {
        self.needs_flush
    }
    /// Poll until this deadline as well as fd readability/writability. None
    /// means every output is waiting for a callback/configure or is retired.
    pub fn next_frame_deadline(&self) -> Option<Instant> {
        self.client
            .surfaces
            .values()
            .filter(|s| !s.retired && s.snapshot.size.is_some())
            .filter_map(|s| s.gate.deadline())
            .min()
            .map(|due| self.clock + due)
    }
    pub fn frame_deadline(&self, key: OutputKey) -> Option<Instant> {
        let surface = self.client.surfaces.get(&key)?;
        if surface.retired || surface.snapshot.size.is_none() {
            return None;
        }
        surface.gate.deadline().map(|due| self.clock + due)
    }
    pub fn connection_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        std::os::fd::AsFd::as_fd(&self.conn)
    }
    pub fn close(&mut self, key: OutputKey) {
        if let Some(retired) = self.offscreen.get_mut(&key) {
            *retired = true;
        } else {
            self.client.retire(key);
        }
    }
    /// Retired surfaces remain alive until this explicit release point. On last
    /// loss: worker joins, host resources release, cached programs delete, EGL
    /// windows destroy, then context destroys. No assignment is removed here.
    pub fn release_retired(&mut self) -> Result<()> {
        // abandon_group may have removed all handles into quarantine. Empty
        // maps do not acknowledge release after a failed EGL unbind.
        if self.poisoned {
            return Err("EGL group quarantined; restart the execution process".into());
        }
        self.release_retired_with(|gpu| gpu.current(None))
    }
    fn release_retired_with(&mut self, cleanup: impl FnOnce(&Gpu) -> Result<()>) -> Result<()> {
        let mut retired: Vec<_> = self
            .client
            .surfaces
            .iter()
            .filter(|(_, s)| s.retired)
            .map(|(k, _)| *k)
            .collect();
        retired.extend(
            self.offscreen
                .iter()
                .filter(|(_, retired)| **retired)
                .map(|(key, _)| *key),
        );
        if retired.is_empty() {
            return Ok(());
        }
        let all = retired.len() == self.client.surfaces.len() + self.offscreen.len();
        if let Some(gpu) = &self.gpu {
            if let Err(e) = cleanup(gpu) {
                self.retire_all();
                self.abandon_group();
                return Err(e);
            }
        }
        if all {
            if let Err(e) = self.release_group() {
                self.retire_all();
                self.abandon_group();
                return Err(e);
            }
        } else if let (Some(gpu), Some(resources)) = (&self.gpu, &mut self.resources) {
            resources.release_outputs(RenderContext::new(gpu, &self.program_gpu_budget), &retired);
        }
        if all {
            if let Some(gpu) = &self.gpu {
                if let Err(e) = gpu.unbind() {
                    self.abandon_group();
                    return Err(e);
                }
            }
        }
        for key in retired {
            self.drawables.remove(&key);
            self.client.surfaces.remove(&key);
            self.offscreen.remove(&key);
        }
        if all {
            self.gpu.take();
        }
        self.flush()?;
        Ok(())
    }
    /// Request a size only on a fixed-size smoke surface. Actual dimensions come
    /// exclusively from subsequent compositor configure events.
    pub fn resize_smoke(&mut self, key: OutputKey, size: (u32, u32)) -> Result<()> {
        BufferSize::new(size, 1)?;
        let s = self
            .client
            .surfaces
            .get_mut(&key)
            .filter(|s| !s.retired)
            .ok_or("output retired")?;
        if s.requested.is_none() {
            return Err("wallpaper geometry belongs to compositor".into());
        }
        s.requested = Some(size);
        s.layer.set_size(size.0, size.1);
        s.layer.commit();
        self.flush()?;
        Ok(())
    }
    fn current(&mut self, key: OutputKey) -> Result<()> {
        if let Some(retired) = self.offscreen.get(&key) {
            if *retired {
                return Err("offscreen target retired".into());
            }
            if self.gpu.is_none() {
                self.gpu = Some(Gpu::new(&self.conn)?);
            }
            return self.gpu.as_ref().unwrap().current(None);
        }
        self.current_drawable(key)
    }
    fn current_drawable(&mut self, key: OutputKey) -> Result<()> {
        self.current_with(key, Drawable::new)
    }
    fn current_with(
        &mut self,
        key: OutputKey,
        create: impl FnOnce(
            &Gpu,
            &wayland_client::protocol::wl_surface::WlSurface,
            BufferSize,
        ) -> Result<Drawable>,
    ) -> Result<()> {
        let s = self
            .client
            .surfaces
            .get(&key)
            .filter(|s| !s.retired)
            .ok_or("output retired or stale generation")?;
        let size = s.snapshot.size.ok_or("waiting for layer configure/ack")?;
        let candidate = if self.gpu.is_none() {
            match Gpu::new(&self.conn) {
                Ok(gpu) => Some(gpu),
                Err(e) => {
                    self.client.retire(key);
                    return Err(e);
                }
            }
        } else {
            None
        };
        let gpu = self.gpu.as_ref().or(candidate.as_ref()).unwrap();
        let mut new_drawable = None;
        let result = (|| -> Result<()> {
            if !self.drawables.contains_key(&key) {
                new_drawable = Some(create(gpu, s.layer.wl_surface(), size)?);
            }
            let d = self
                .drawables
                .get_mut(&key)
                .or(new_drawable.as_mut())
                .unwrap();
            if d.size != size {
                d.resize(size);
            }
            gpu.current(Some(d.surface))?;
            let min = gpu.eg.get_config_attrib(
                gpu.display,
                gpu.config.unwrap(),
                crate::egl::MIN_SWAP_INTERVAL,
            )?;
            gpu.eg.swap_interval(gpu.display, min.max(0))?;
            Ok(())
        })();
        if let Err(e) = result {
            let group_lost =
                gpu.current(None).is_err() || (candidate.is_some() && gpu.unbind().is_err());
            if group_lost {
                // Transfer candidates to the same cleanup owner before handling
                // unbind failure; native windows must outlive deferred EGL destruction.
                if let Some(drawable) = new_drawable {
                    self.drawables.insert(key, drawable);
                }
                if let Some(gpu) = candidate {
                    self.gpu = Some(gpu);
                }
                self.retire_all();
                self.abandon_group();
            } else {
                drop(new_drawable);
                drop(candidate);
                self.client.retire(key);
            }
            return Err(e);
        }
        if let Some(drawable) = new_drawable {
            self.drawables.insert(key, drawable);
        }
        if let Some(gpu) = candidate {
            self.gpu = Some(gpu);
        }
        Ok(())
    }
    pub fn drawable_size(&mut self, key: OutputKey) -> Result<(i32, i32)> {
        self.current_drawable(key)?;
        let gpu = self.gpu.as_ref().unwrap();
        let surface = self.drawables[&key].surface;
        Ok((
            gpu.eg
                .query_surface(gpu.display, surface, crate::egl::WIDTH)?,
            gpu.eg
                .query_surface(gpu.display, surface, crate::egl::HEIGHT)?,
        ))
    }
    pub fn graphics_info(&mut self, key: OutputKey) -> Result<String> {
        self.current(key)?;
        self.gpu.as_ref().unwrap().info()
    }
    pub fn generation(&self) -> Option<u64> {
        self.gpu.as_ref().map(|g| g.generation)
    }
    /// Build owned scene/GPU resources on the render thread. Failure must clean
    /// up partial allocations within the builder, as with any GL construction.
    pub fn install_resources(
        &mut self,
        key: OutputKey,
        build: impl FnOnce(RenderContext<'_>) -> Result<R>,
    ) -> Result<()> {
        if self.resources.is_some() {
            return Err("resources already installed".into());
        }
        self.current(key)?;
        self.resources = Some(build(RenderContext::new(
            self.gpu.as_ref().unwrap(),
            &self.program_gpu_budget,
        ))?);
        Ok(())
    }
    /// Inspect metadata for an initialized target in a live group. This does
    /// not establish a current context or provide proof for GL operations.
    pub fn configured_resources(&self, key: OutputKey) -> Option<(&R, u64)> {
        let configured = self.offscreen.get(&key) == Some(&false)
            || self.drawables.get(&key).is_some_and(|drawable| {
                self.snapshot(key).and_then(|output| output.size) == Some(drawable.size)
            });
        let gpu = self.gpu.as_ref()?;
        let binding = gpu.binding.as_ref()?;
        if !configured || !binding.0.alive.get() || binding.0.lost.load(Ordering::SeqCst) {
            return None;
        }
        Some((self.resources.as_ref()?, gpu.generation))
    }

    /// Access resources on their current context without claiming a new frame.
    /// Use for updates, audio controls and post-present notification.
    pub fn access_resources<T>(
        &mut self,
        key: OutputKey,
        operation: impl FnOnce(RenderContext<'_>, Option<&mut R>) -> Result<T>,
    ) -> Result<T> {
        self.current(key)?;
        self.access_current_resources(operation)
    }

    /// Access explicit framebuffers in this group. The default framebuffer can
    /// belong to a different surface, so the operation must not draw into it.
    pub fn access_framebuffer_resources<T>(
        &mut self,
        key: OutputKey,
        operation: impl FnOnce(RenderContext<'_>, Option<&mut R>) -> Result<T>,
    ) -> Result<T> {
        let already_current = self.configured_resources(key).is_some()
            && self
                .gpu
                .as_ref()
                .and_then(|gpu| gpu.binding.as_ref())
                .is_some_and(|binding| binding.validate_current().is_ok());
        if !already_current {
            self.current(key)?;
        }
        self.access_current_resources(operation)
    }

    fn access_current_resources<T>(
        &mut self,
        operation: impl FnOnce(RenderContext<'_>, Option<&mut R>) -> Result<T>,
    ) -> Result<T> {
        operation(
            RenderContext::new(self.gpu.as_ref().unwrap(), &self.program_gpu_budget),
            self.resources.as_mut(),
        )
    }
    /// Access share-group resources through the pbuffer after a surface retires.
    pub fn access_group_resources<T>(
        &mut self,
        operation: impl FnOnce(RenderContext<'_>, &mut R) -> Result<T>,
    ) -> Result<Option<T>> {
        let (Some(gpu), Some(resources)) = (&self.gpu, &mut self.resources) else {
            return Ok(None);
        };
        gpu.current(None)?;
        operation(RenderContext::new(gpu, &self.program_gpu_budget), resources).map(Some)
    }
    /// Runtime updates the one span session once, then calls this for its output
    /// targets. No update/audio callback is run by the platform.
    pub fn render<T>(
        &mut self,
        key: OutputKey,
        draw: impl FnOnce(RenderContext<'_>, Option<&mut R>, BufferSize) -> Result<T>,
    ) -> Result<T> {
        self.current_drawable(key)?;
        let gpu = self.gpu.as_ref().unwrap();
        let size = self.drawables[&key].size;
        self.drawables.get_mut(&key).unwrap().rendered = None;
        let result = draw(
            RenderContext::new(gpu, &self.program_gpu_budget),
            self.resources.as_mut(),
            size,
        )?;
        self.drawables.get_mut(&key).unwrap().rendered = Some(size);
        Ok(result)
    }
    /// False means frame callback or FPS deadline has not allowed another present.
    pub fn present(&mut self, key: OutputKey) -> Result<bool> {
        Ok(self.present_frame(key, Instant::now(), false)?.is_some())
    }
    /// Request feedback for the commit made by this EGL swap. `None` means
    /// the pacing gate did not allow a swap. A successful submission is not
    /// evidence of display. Poll events and drain feedback separately.
    pub fn present_with_feedback(&mut self, key: OutputKey) -> Result<Option<FrameSubmission>> {
        self.present_frame(key, Instant::now(), true)
    }
    pub fn take_presentation_feedback(&mut self) -> PresentationBatch {
        self.client.presentation.take()
    }
    /// Submit a frame started when the output was ready. Start the next FPS
    /// interval at `started` so drawing counts towards it. The frame callback
    /// must still complete before the output is ready again.
    pub fn present_frame(
        &mut self,
        key: OutputKey,
        started: Instant,
        feedback: bool,
    ) -> Result<Option<FrameSubmission>> {
        let started = started
            .checked_duration_since(self.clock)
            .filter(|&started| started <= self.clock.elapsed())
            .ok_or("frame must start between connecting and submitting")?;
        if !self
            .client
            .surfaces
            .get(&key)
            .filter(|s| !s.retired)
            .ok_or("output retired")?
            .gate
            .ready(started)
        {
            return Ok(None);
        }
        let configured = self.client.surfaces[&key].snapshot.size;
        if configured.is_none() || self.drawables.get(&key).and_then(|d| d.rendered) != configured {
            return Err("output changed or no frame rendered; redraw before present".into());
        }
        self.current_drawable(key)?;
        if self.drawables[&key].rendered != configured {
            return Err("drawable resized; redraw before present".into());
        }
        let s = self.client.surfaces.get_mut(&key).unwrap();
        s.layer
            .wl_surface()
            .set_buffer_scale(configured.unwrap().scale);
        let token = s.gate.present(started).unwrap();
        s.pending_callback = Some(
            s.layer
                .wl_surface()
                .frame(&self.queue.handle(), (key, token)),
        );
        let submission = if feedback {
            self.client
                .request_presentation(key, token, &self.queue.handle())
        } else {
            FrameSubmission {
                output: key,
                sequence: token.sequence,
                feedback: FeedbackRequest::NotRequested,
            }
        };
        let gpu = self.gpu.as_ref().unwrap();
        if let Err(e) = gpu.check_egl(
            gpu.eg
                .swap_buffers(gpu.display, self.drawables[&key].surface),
        ) {
            if feedback {
                self.client.presentation.swap_failed(submission);
            }
            if e.is::<super::ContextLost>() {
                self.retire_all();
                self.abandon_group();
            } else {
                self.client.retire(key);
            }
            return Err(e);
        }
        self.drawables.get_mut(&key).unwrap().rendered = None;
        self.flush()?;
        Ok(Some(submission))
    }
    /// Group-owned job, independent of a particular output/session. Runtime
    /// checks its request generation before installing a result. Partial output
    /// loss preserves this work; final loss cancels and reclaims it before EGL.
    pub fn prepare(&mut self, vertex: String, fragment: String) -> Result<()> {
        if self.cache.as_ref().is_some_and(|c| c.busy()) {
            return Err("GPU cache preparation pending".into());
        }
        crate::validate_shader_length(vertex.len())?;
        crate::validate_shader_length(fragment.len())?;
        if self.next_program == usize::MAX {
            return Err("program IDs exhausted".into());
        }
        if !self.has_active_target() || self.gpu.is_none() {
            return Err("no active GPU group".into());
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|w| w.consumed && w.join.as_ref().is_some_and(|j| j.is_finished()))
        {
            if let Some(mut worker) = self.worker.take() {
                if let Some(join) = worker.join.take() {
                    let _ = join.join();
                }
            }
        }
        if self.worker.is_some() {
            return Err("preparation already pending".into());
        }
        let gpu = self.gpu.as_ref().unwrap();
        let handles = (
            gpu.display.as_ptr() as usize,
            gpu.config.unwrap().as_ptr() as usize,
            gpu.context.unwrap().as_ptr() as usize,
        );
        let library = gpu.library.clone();
        let binding = gpu.binding.as_ref().unwrap();
        let lost = binding.0.lost.clone();
        let native = binding.0.native.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let (tx, rx) = mpsc::channel();
        let join = std::thread::Builder::new()
            .name("wayland-shader-prepare".into())
            .spawn(move || {
                let teardown_lost = lost.clone();
                let teardown_native = native.clone();
                let result = unsafe {
                    crate::prepare_program(
                        &library,
                        handles,
                        &vertex,
                        &fragment,
                        &worker_stop,
                        Some(Box::new(move |error| {
                            super::binding::latch_worker_loss::<()>(
                                &Err(error.into()),
                                &teardown_lost,
                                &teardown_native,
                            )
                        })),
                    )
                };
                super::binding::latch_worker_loss(&result, &lost, &native);
                let _ = tx.send(result);
            })?;
        self.worker = Some(Worker {
            stop,
            join: Some(join),
            result: rx,
            consumed: false,
        });
        Ok(())
    }
    pub fn poll_program(&mut self) -> Result<Option<ReadyProgram>> {
        if !self.has_active_target() {
            return Err("all outputs retired".into());
        }
        let Some(worker) = self.worker.as_mut() else {
            return Ok(None);
        };
        if worker.consumed {
            return Ok(None);
        }
        match worker.result.try_recv() {
            Ok(result) => {
                worker.consumed = true;
                if self
                    .gpu
                    .as_ref()
                    .and_then(|g| g.binding.as_ref())
                    .is_some_and(|b| b.0.lost.load(Ordering::SeqCst))
                {
                    self.retire_all();
                    self.abandon_group();
                    return Err(super::ContextLost.into());
                }
                let program = result?;
                let index = self.next_program;
                self.next_program += 1;
                self.programs.insert(index, program);
                Ok(Some(ReadyProgram {
                    group: self.gpu.as_ref().unwrap().generation,
                    index,
                    _thread: PhantomData,
                }))
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(e) => {
                worker.consumed = true;
                Err(e.into())
            }
        }
    }
    /// Native program is borrowed only inside the render callback. Do not relink,
    /// delete, or retain it; the host owns its share group and reclamation.
    pub fn render_program<T>(
        &mut self,
        key: OutputKey,
        program: &ReadyProgram,
        draw: impl FnOnce(&glow::Context, glow::NativeProgram, BufferSize) -> Result<T>,
    ) -> Result<T> {
        self.current_drawable(key)?;
        let gpu = self.gpu.as_ref().unwrap();
        if program.group != gpu.generation {
            return Err("stale or foreign program generation".into());
        }
        let native = *self
            .programs
            .get(&program.index)
            .ok_or("program released")?;
        let size = self.drawables[&key].size;
        self.drawables.get_mut(&key).unwrap().rendered = None;
        let result = draw(gpu.gl.as_ref().unwrap(), native, size)?;
        self.drawables.get_mut(&key).unwrap().rendered = Some(size);
        Ok(result)
    }
    pub fn release_program(&mut self, program: &ReadyProgram) -> Result<()> {
        let gpu = self.gpu.as_ref().ok_or("no GPU generation")?;
        if gpu.generation != program.group {
            return Err("stale or foreign program generation".into());
        }
        gpu.current(None)?;
        let native = self
            .programs
            .remove(&program.index)
            .ok_or("program released")?;
        unsafe { gpu.gl.as_ref().unwrap().delete_program(native) };
        Ok(())
    }
    pub fn request_program(
        &mut self,
        artifact: Arc<crate::gpu_cache::ProgramArtifact>,
    ) -> Result<crate::gpu_cache::ProgramRequest> {
        if !self.has_active_target() {
            return Err("all outputs retired".into());
        }
        let gpu = self.gpu.as_ref().ok_or("no GPU generation")?;
        gpu.current(None)?;
        if self.cache.is_none() {
            let mut cache = crate::gpu_cache::ProgramCache::new(
                gpu.generation,
                gpu.binding.as_ref().unwrap().0.lost.clone(),
                self.program_gpu_budget.clone(),
            );
            cache.set_wakeup(self.program_wakeup.clone());
            cache.configure(self.program_cache_limits)?;
            self.cache = Some(cache);
        }
        let cache = self.cache.as_mut().unwrap();
        unsafe { cache.request_current(artifact, Some(gpu.gl.as_ref().unwrap())) }
    }
    /// Notify the owner loop after a preparation result is published. The
    /// callback runs on the worker, must return promptly and must not call GL.
    pub fn set_program_wakeup(&mut self, wakeup: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.program_wakeup = wakeup.clone();
        if let Some(cache) = self.cache.as_mut() {
            cache.set_wakeup(wakeup);
        }
    }
    /// Install a shared GPU ledger before requesting any programs.
    pub fn set_program_gpu_budget(
        &mut self,
        budget: wallpaperengine_resources::Budget,
    ) -> Result<()> {
        if self
            .gpu
            .as_ref()
            .and_then(|gpu| gpu.binding.as_ref())
            .is_some_and(|binding| binding.0.native.load(Ordering::Acquire) != 0)
        {
            return Err("cannot replace the GPU ledger while native renderers are live".into());
        }
        if let Some(cache) = self.cache.as_mut() {
            cache.set_gpu_budget(budget.clone())?;
        }
        self.program_gpu_budget = budget;
        Ok(())
    }
    /// Local limits persist across GPU generations and can be set before opening outputs.
    pub fn configure_program_cache(&mut self, limits: crate::gpu_cache::CacheLimits) -> Result<()> {
        if let Some(cache) = self.cache.as_mut() {
            let gpu = self.gpu.as_ref().ok_or("no GPU generation")?;
            gpu.current(None)?;
            cache.configure(limits)?;
            unsafe {
                cache.collect(gpu.gl.as_ref().unwrap());
            }
        }
        self.program_cache_limits = limits;
        Ok(())
    }
    pub fn program_cache_stats(&self) -> crate::gpu_cache::CacheStats {
        self.cache
            .as_ref()
            .map_or_else(Default::default, |c| c.stats())
    }
    pub fn poll_program_cache(&mut self) -> Result<()> {
        if self.cache.as_ref().is_some_and(|c| c.is_lost()) {
            self.retire_all();
            self.abandon_group();
            return Err(super::ContextLost.into());
        }
        if let Some(w) = self.worker.as_ref() {
            if !w.consumed || !w.join.as_ref().is_none_or(|j| j.is_finished()) {
                return Ok(());
            }
        }
        let gpu = self.gpu.as_ref().ok_or("no GPU generation")?;
        if self.cache.as_ref().is_some_and(|cache| !cache.needs_poll()) {
            return Ok(());
        }
        if let Err(error) = gpu.current(None) {
            if error.is::<super::ContextLost>() {
                self.retire_all();
                self.abandon_group();
            }
            return Err(error);
        }

        let Some(cache) = self.cache.as_mut() else {
            return Ok(());
        };
        let binding = gpu.binding.as_ref().unwrap();
        let lost = binding.0.lost.clone();
        let notify_lost = lost.clone();
        let native = binding.0.native.clone();
        let spec = crate::gpu_cache::WorkerSpec {
            library: gpu.library.clone(),
            handles: (
                gpu.display.as_ptr() as usize,
                gpu.config.unwrap().as_ptr() as usize,
                gpu.context.unwrap().as_ptr() as usize,
            ),
            lost,
            notify: Some(Arc::new(move |e| {
                super::binding::latch_worker_loss::<()>(&Err(e.into()), &notify_lost, &native)
            })),
        };
        let result = unsafe { cache.poll(gpu.gl.as_ref().unwrap(), spec) };
        if binding.0.lost.load(Ordering::SeqCst) {
            self.retire_all();
            self.abandon_group();
            return Err(super::ContextLost.into());
        }
        result
    }
    pub fn render_program_lease<T>(
        &mut self,
        key: OutputKey,
        lease: &crate::gpu_cache::ProgramLease,
        draw: impl FnOnce(
            RenderContext<'_>,
            crate::gpu_cache::CompletedProgramRef<'_>,
            BufferSize,
        ) -> Result<T>,
    ) -> Result<T> {
        self.current_drawable(key)?;
        self.cache
            .as_ref()
            .ok_or("no program cache")?
            .validate(lease)?;
        let gpu = self.gpu.as_ref().unwrap();
        let size = self.drawables[&key].size;
        self.drawables.get_mut(&key).unwrap().rendered = None;
        let result = draw(
            RenderContext::new(gpu, &self.program_gpu_budget),
            lease.completed()?,
            size,
        )?;
        self.drawables.get_mut(&key).unwrap().rendered = Some(size);
        Ok(result)
    }
    fn finish_worker(&mut self) {
        if let Some(cache) = self.cache.as_mut() {
            cache.stop_worker();
        }
        if let Some(mut worker) = self.worker.take() {
            worker.stop.store(true, Ordering::Release);
            if let Some(join) = worker.join.take() {
                let _ = join.join();
            }
            if let Ok(Ok(program)) = worker.result.try_recv() {
                self.programs.insert(self.next_program, program);
            }
        }
    }
    fn abandon_group(&mut self) {
        if self
            .gpu
            .as_ref()
            .and_then(|g| g.binding.as_ref())
            .is_some_and(|b| b.0.native.load(Ordering::Acquire) != 0)
        {
            super::binding::fatal_native_loss();
        }
        self.finish_worker();
        if let Some(resources) = self.resources.take() {
            resources.abandon();
        }
        if let Some(mut cache) = self.cache.take() {
            unsafe {
                cache.release(None);
            }
        }
        self.programs.clear();
        if self.gpu.as_ref().is_some_and(|gpu| gpu.unbind().is_err()) {
            // A driver refusing EGL_NO_CONTEXT can still refer to native windows.
            // Quarantine that irrecoverable group until process exit instead of
            // freeing pointers behind the driver. Never start another group here.
            self.poisoned = true;
            self.client.events.push(Event::Diagnostic(
                "EGL unbind failed; retained native group until process exit; restart required"
                    .into(),
            ));
            std::mem::forget((
                self.gpu.take(),
                std::mem::take(&mut self.drawables),
                std::mem::take(&mut self.client.surfaces),
                self.conn.clone(),
            ));
            return;
        }
        self.drawables.clear();
        self.client.surfaces.clear();
        self.offscreen.clear();
        self.gpu.take();
    }
    fn release_group(&mut self) -> Result<()> {
        if let Some(gpu) = &self.gpu {
            gpu.current(None)?;
        }
        self.finish_worker();
        if let Some(gpu) = &self.gpu {
            gpu.current(None)?;
            let gl = gpu.gl.as_ref().unwrap();
            if let Some(resources) = self.resources.take() {
                resources.release(RenderContext::new(gpu, &self.program_gpu_budget));
            }
            gpu.current(None)?;
            if gpu
                .binding
                .as_ref()
                .is_some_and(|binding| binding.0.native.load(Ordering::SeqCst) != 0)
            {
                super::binding::fatal_native_loss();
            }
            if let Some(mut cache) = self.cache.take() {
                unsafe {
                    cache.release(Some(gl));
                }
            }
            for (_, program) in std::mem::take(&mut self.programs) {
                unsafe { gl.delete_program(program) };
            }
        }
        Ok(())
    }
}
impl<R: GpuResources> Drop for WaylandHost<R> {
    fn drop(&mut self) {
        if self.release_group().is_err() {
            self.abandon_group();
        }
        if self.gpu.as_ref().is_some_and(|gpu| gpu.unbind().is_err()) {
            self.abandon_group();
        }
        self.drawables.clear();
        self.client.surfaces.clear();
        self.offscreen.clear();
        self.gpu.take();
        let _ = self.conn.flush();
    }
}

/// Borrow-scoped current GL table and pinned loader. Do not change contexts or
/// retain native objects/function pointers beyond their owning host generation.
/// ```compile_fail
/// use wallpaperengine_platform::wayland::{RenderContext, WaylandHost, OutputKey};
/// fn escape(host: &mut WaylandHost, key: OutputKey) -> RenderContext<'static> {
///     host.render(key, |proof, _, _| Ok(proof)).unwrap()
/// }
/// ```
pub struct RenderContext<'a> {
    gpu: &'a Gpu,
    program_gpu_budget: &'a wallpaperengine_resources::Budget,
    _thread: PhantomData<Rc<()>>,
}
impl<'a> RenderContext<'a> {
    fn new(gpu: &'a Gpu, program_gpu_budget: &'a wallpaperengine_resources::Budget) -> Self {
        Self {
            gpu,
            program_gpu_budget,
            _thread: PhantomData,
        }
    }
    /// The same GPU ledger used by the shared program cache.
    pub fn program_gpu_budget(&self) -> &wallpaperengine_resources::Budget {
        self.program_gpu_budget
    }
    pub fn binding(&self) -> super::RenderBinding {
        self.gpu
            .binding
            .as_ref()
            .expect("initialized render group")
            .clone()
    }
    pub fn gl(&self) -> &glow::Context {
        self.gpu.gl.as_ref().unwrap()
    }
    pub(crate) fn egl(&self) -> (&crate::Egl, crate::egl::Display) {
        (&self.gpu.eg, self.gpu.display)
    }
    pub(super) fn dma_import(&self) -> Option<&super::dma_copy::DmaImport> {
        self.gpu.dma_import()
    }
    pub fn resolve(&self, name: &std::ffi::CStr) -> *mut c_void {
        name.to_str()
            .ok()
            .and_then(|n| self.gpu.eg.get_proc_address(n))
            .map_or(std::ptr::null_mut(), |p| p as *mut c_void)
    }
}
impl std::ops::Deref for RenderContext<'_> {
    type Target = glow::Context;
    fn deref(&self) -> &Self::Target {
        self.gl()
    }
}

#[cfg(test)]
mod desktop_tests {
    use super::*;
    use std::{cell::Cell, time::Duration};
    struct Resource {
        texture: glow::NativeTexture,
        per_output: Option<(OutputKey, glow::NativeTexture)>,
        released: Rc<Cell<bool>>,
        partial: Rc<Cell<bool>>,
    }
    impl GpuResources for Resource {
        fn release(self, gl: RenderContext<'_>) {
            unsafe {
                assert!(gl.is_texture(self.texture));
                gl.delete_texture(self.texture);
            }
            self.released.set(true);
        }
        fn release_outputs(&mut self, gl: RenderContext<'_>, keys: &[OutputKey]) {
            unsafe {
                assert!(gl.is_texture(self.texture));
            }
            if let Some((key, texture)) = self.per_output.take() {
                assert!(keys.contains(&key));
                unsafe {
                    assert!(gl.is_texture(texture));
                    gl.delete_texture(texture);
                    assert!(!gl.is_texture(texture));
                }
            }
            self.partial.set(true);
        }
        fn abandon(self) {
            self.released.set(true);
        }
    }
    fn configured<R: GpuResources>(host: &mut WaylandHost<R>, key: OutputKey) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(3);
        while host.snapshot(key).and_then(|o| o.size).is_none() {
            assert!(Instant::now() < until);
            host.poll_events()?;
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }
    #[test]
    #[ignore = "requires an isolated Wayland output"]
    fn accessing_framebuffers_keeps_the_current_drawable() -> Result<()> {
        let mut host = WaylandHost::<()>::connect(30)?;
        let key = host.open_smoke(&std::env::var("LWE_SCENE_OUTPUT")?, (48, 32))?;
        configured(&mut host, key)?;
        host.install_resources(key, |_| Ok(()))?;
        let egl = host.gpu.as_ref().unwrap().eg.clone();
        let drawable = egl.get_current_surface(crate::egl::DRAW).unwrap();
        let cleanup = host
            .access_group_resources(|proof, _| {
                proof.binding().validate(&proof)?;
                Ok(egl.get_current_surface(crate::egl::DRAW).unwrap())
            })?
            .unwrap();
        assert_ne!(cleanup, drawable);
        host.access_framebuffer_resources(key, |proof, resources| {
            proof.binding().validate(&proof)?;
            assert!(resources.is_some());
            assert_eq!(egl.get_current_surface(crate::egl::DRAW), Some(cleanup));
            Ok(())
        })?;
        host.access_resources(key, |_, _| {
            assert_eq!(egl.get_current_surface(crate::egl::DRAW), Some(drawable));
            Ok(())
        })?;
        host.gpu.as_ref().unwrap().unbind()?;
        host.access_framebuffer_resources(key, |proof, _| {
            proof.binding().validate(&proof)?;
            assert_eq!(egl.get_current_surface(crate::egl::DRAW), Some(drawable));
            Ok(())
        })?;
        host.close(key);
        assert!(
            host.access_framebuffer_resources(key, |_, _| Ok(()))
                .is_err()
        );
        Ok(())
    }
    #[test]
    #[ignore = "requires an isolated Wayland output"]
    fn idle_program_poll_keeps_the_drawable_bound_and_collects_when_needed() -> Result<()> {
        use crate::gpu_cache::{CacheLimits, ProgramArtifact};
        use wallpaperengine_resources::Budget;

        let mut host = WaylandHost::<()>::connect(30)?;
        let gpu_budget = Budget::default();
        host.set_program_gpu_budget(gpu_budget.clone())?;
        let key = host.open_smoke(&std::env::var("LWE_SCENE_OUTPUT")?, (48, 32))?;
        configured(&mut host, key)?;
        host.render(key, |_, _, _| Ok(()))?;
        let cpu = Budget::default();
        let artifact = ProgramArtifact::new(
            &cpu,
            "idle-collection".into(),
            "#version 330 core\nvoid main(){gl_Position=vec4(0);}".into(),
            "#version 330 core\nout vec4 color;void main(){color=vec4(1);}".into(),
            "{}".into(),
            vec!["color".into()],
            cpu.reserve(1 << 20)?,
        )?;
        let request = host.request_program(artifact)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let lease = loop {
            host.poll_program_cache()?;
            if let Some(result) = request.poll() {
                break result?;
            }
            assert!(Instant::now() < deadline, "program worker did not finish");
            std::thread::sleep(Duration::from_millis(1));
        };
        host.render(key, |_, _, _| Ok(()))?;
        let egl = host.gpu.as_ref().unwrap().eg.clone();
        let draw = egl.get_current_surface(crate::egl::DRAW).unwrap();
        assert_eq!(Some(draw), Some(host.drawables[&key].surface));
        host.poll_program_cache()?;
        assert_eq!(egl.get_current_surface(crate::egl::DRAW), Some(draw));

        assert!(gpu_budget.used() > 0);
        drop(lease);
        host.poll_program_cache()?;
        assert_eq!(gpu_budget.used(), 0);
        assert_eq!(host.program_cache_stats().unused_programs, 1);
        host.configure_program_cache(CacheLimits {
            unused_programs: 0,
            ..Default::default()
        })?;
        host.poll_program_cache()?;
        assert_eq!(host.program_cache_stats().unused_programs, 0);
        Ok(())
    }
    #[test]
    #[ignore = "requires an isolated Wayland output"]
    fn paced_frame_counts_rendering_towards_the_next_deadline() -> Result<()> {
        let mut host = WaylandHost::<()>::connect(30)?;
        let key = host.open_smoke(&std::env::var("LWE_SCENE_OUTPUT")?, (48, 32))?;
        configured(&mut host, key)?;
        let started = Instant::now();
        host.render(key, |gl, _, _| {
            unsafe { gl.clear(glow::COLOR_BUFFER_BIT) };
            Ok(())
        })?;
        assert!(host.present_frame(key, started, false)?.is_some());
        assert_eq!(host.next_frame_deadline(), None);
        assert_eq!(host.frame_deadline(key), None);

        let until = Instant::now() + Duration::from_secs(3);
        let deadline = loop {
            host.poll_events()?;
            if let Some(deadline) = host.next_frame_deadline() {
                break deadline;
            }
            assert!(Instant::now() < until, "missing frame callback");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(deadline, started + Duration::from_nanos(33_333_333));
        assert_eq!(host.frame_deadline(key), Some(deadline));
        Ok(())
    }
    #[test]
    #[ignore = "requires a dedicated nested niri with wp_presentation"]
    fn feedback_reports_real_egl_swaps_in_compositor_clock() -> Result<()> {
        use crate::wayland::PresentationOutcome;
        let mut host = WaylandHost::<()>::connect(30)?;
        let key = host.open_smoke(&std::env::var("LWE_SCENE_OUTPUT")?, (48, 32))?;
        configured(&mut host, key)?;
        let mut requested = Vec::new();
        let mut records = Vec::new();
        let mut blocked = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while records.len() < 5 {
            host.poll_events()?;
            if requested.len() < 5 {
                host.render(key, |gl, _, size| {
                    unsafe {
                        gl.viewport(0, 0, size.pixels.0, size.pixels.1);
                        gl.clear_color(requested.len() as f32 / 4.0, 0.0, 0.5, 1.0);
                        gl.clear(glow::COLOR_BUFFER_BIT);
                    }
                    Ok(())
                })?;
                match host.present_with_feedback(key)? {
                    Some(submission) => {
                        assert_eq!(submission.output, key);
                        assert_eq!(submission.sequence, requested.len() as u64 + 1);
                        assert_eq!(submission.feedback, FeedbackRequest::Requested);
                        requested.push(submission);
                        assert!(host.present_with_feedback(key)?.is_none());
                    }
                    None => blocked = true,
                }
            }
            let batch = host.take_presentation_feedback();
            assert_eq!(batch.dropped, 0);
            for record in batch.feedback {
                let PresentationOutcome::Presented(frame) = record.outcome else {
                    panic!("expected presented, got {record:?}");
                };
                assert_eq!(frame.synchronized_to_output, Some(true));
                assert!(frame.timestamp().is_some());
                println!("submission={:?} presented={frame:?}", record.submission);
                records.push((record.submission, frame));
            }
            assert!(Instant::now() < deadline, "missing feedback: {records:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(blocked);
        for ((submission, frame), expected) in records.iter().zip(requested) {
            assert_eq!(*submission, expected);
            assert_eq!(frame.clock_id, records[0].1.clock_id);
        }
        assert!(
            records
                .windows(2)
                .all(|pair| pair[0].1.timestamp() < pair[1].1.timestamp())
        );
        host.close(key);
        host.release_retired()?;
        assert!(host.generation().is_none());
        Ok(())
    }
    #[test]
    #[ignore = "requires a Wayland connection; no surface or GL allocation"]
    fn quarantined_group_cannot_report_empty_retirement_as_success() -> Result<()> {
        let mut host = WaylandHost::<()>::connect(30)?;
        // State after abandon_group quarantines GPU/windows and takes ownership
        // out of the host: absence of handles is not proof of native release.
        host.poisoned = true;
        assert!(host.generation().is_none());
        assert!(host.client.surfaces.is_empty());
        assert!(host.release_retired().is_err());
        Ok(())
    }
    #[test]
    #[ignore = "requires authorized niri desktop; own tiny background surfaces only"]
    fn failed_drawable_rolls_back_new_group_and_preserves_existing_group() -> Result<()> {
        let mut host = WaylandHost::<Resource>::connect(30)?;
        let names: Vec<_> = host.outputs().into_iter().filter_map(|o| o.name).collect();
        assert!(
            names.len() >= 2,
            "two connected outputs required for partial failure test"
        );
        let failed = host.open_smoke(&names[0], (16, 16))?;
        configured(&mut host, failed)?;
        // Fault injection at the EGL window construction boundary, after its
        // real allocation. Scope exit must drop window then candidate context.
        assert!(
            host.current_with(failed, |gpu, surface, size| {
                let _allocated = Drawable::new(gpu, surface, size)?;
                Err("injected post-allocation failure".into())
            })
            .is_err()
        );
        assert!(host.generation().is_none());
        assert!(!host.ready_outputs().contains(&failed));
        assert!(host.drawables.is_empty());
        host.release_retired()?;
        let retained = host.open_smoke(&names[0], (16, 16))?;
        configured(&mut host, retained)?;
        let released = Rc::new(Cell::new(false));
        let partial = Rc::new(Cell::new(false));
        host.install_resources(retained, |gl| {
            let texture = unsafe { gl.create_texture()? };
            unsafe {
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            Ok(Resource {
                texture,
                per_output: None,
                released: released.clone(),
                partial: partial.clone(),
            })
        })?;
        let generation = host.generation();
        let failed = host.open_smoke(&names[1], (16, 16))?;
        configured(&mut host, failed)?;
        host.render(retained, |gl, resources, _| {
            let texture = unsafe { gl.create_texture()? };
            unsafe {
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            resources.unwrap().per_output = Some((failed, texture));
            Ok(())
        })?;
        assert!(
            host.current_with(failed, |gpu, surface, size| {
                let _allocated = Drawable::new(gpu, surface, size)?;
                Err("injected second-output failure".into())
            })
            .is_err()
        );
        assert_eq!(host.generation(), generation);
        assert_eq!(host.drawables.len(), 1);
        host.release_retired()?;
        assert!(partial.get());
        assert!(!released.get());
        host.render(retained, |gl, _, _| {
            unsafe {
                gl.clear_color(0., 0., 0., 1.);
                gl.clear(glow::COLOR_BUFFER_BIT);
            }
            Ok(())
        })?;
        host.close(retained);
        host.release_retired()?;
        assert!(released.get());
        assert!(host.generation().is_none());
        Ok(())
    }
    #[test]
    #[ignore = "requires authorized niri desktop; own tiny background surfaces only"]
    fn cleanup_context_failure_abandons_group_and_allows_new_generation() -> Result<()> {
        struct Lost {
            abandoned: Rc<Cell<bool>>,
        }
        impl GpuResources for Lost {
            fn release(self, _: RenderContext<'_>) {
                panic!("lost context must use abandon");
            }
            fn release_outputs(&mut self, _: RenderContext<'_>, _: &[OutputKey]) {
                panic!("lost context must use abandon");
            }
            fn abandon(self) {
                self.abandoned.set(true);
            }
        }
        let mut host = WaylandHost::<Lost>::connect(30)?;
        let name = host.outputs().into_iter().find_map(|o| o.name).unwrap();
        let old = host.open_smoke(&name, (16, 16))?;
        configured(&mut host, old)?;
        let abandoned = Rc::new(Cell::new(false));
        host.install_resources(old, |_| {
            Ok(Lost {
                abandoned: abandoned.clone(),
            })
        })?;
        let generation = host.generation();
        host.prepare(
            "#version 330 core\nvoid main(){gl_Position=vec4(0);}".into(),
            "#version 330 core\nout vec4 c;void main(){c=vec4(1);}".into(),
        )?;
        host.close(old);
        assert!(
            host.release_retired_with(|_| Err("injected EGL_CONTEXT_LOST".into()))
                .is_err()
        );
        assert!(abandoned.get());
        assert!(host.worker.is_none());
        assert!(host.generation().is_none());
        assert!(host.drawables.is_empty());
        let next = host.open_smoke(&name, (16, 16))?;
        configured(&mut host, next)?;
        host.render(next, |_, _, _| Ok(()))?;
        assert_ne!(host.generation(), generation);
        host.close(next);
        host.release_retired()?;
        Ok(())
    }
    #[test]
    #[ignore = "requires authorized niri desktop; own tiny background surface only"]
    fn binding_rejects_wrong_current_and_released_generation() -> Result<()> {
        let mut host = WaylandHost::<()>::connect(30)?;
        let name = host.outputs().into_iter().find_map(|o| o.name).unwrap();
        let key = host.open_smoke(&name, (16, 16))?;
        configured(&mut host, key)?;
        let binding = host.render(key, |proof, _, _| {
            let binding = proof.binding();
            binding.validate(&proof)?;
            let foreign =
                super::super::RenderBinding(Rc::new(super::super::binding::BindingState {
                    eg: binding.0.eg.clone(),
                    context: binding.0.context,
                    display: binding.0.display,
                    generation: binding.generation(),
                    alive: Cell::new(true),
                    lost: binding.0.lost.clone(),
                    native: binding.0.native.clone(),
                }));
            assert!(
                foreign.validate(&proof).is_err(),
                "same numeric generation is not identity"
            );
            proof.gpu.unbind()?;
            assert!(binding.validate(&proof).is_err());
            proof.gpu.current(None)?;
            binding.validate(&proof)?;
            Ok(binding)
        })?;
        host.close(key);
        host.release_retired()?;
        assert!(binding.validate_current().is_err());
        let next = host.open_smoke(&name, (16, 16))?;
        configured(&mut host, next)?;
        host.render(next, |proof, _, _| {
            assert_ne!(binding.generation(), proof.binding().generation());
            assert!(binding.validate(&proof).is_err());
            proof.binding().validate(&proof)
        })?;
        host.close(next);
        host.release_retired()?;
        Ok(())
    }

    #[test]
    #[ignore = "owned child process abort test; authorized niri desktop required"]
    fn native_context_loss_is_fatal_in_owned_child() -> Result<()> {
        const CHILD: &str = "LWE_OWNED_CONTEXT_LOSS_CHILD";
        if std::env::var_os(CHILD).is_none() {
            use std::os::unix::process::ExitStatusExt;
            let result = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "wayland::host::desktop_tests::native_context_loss_is_fatal_in_owned_child",
                    "--ignored",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()?;
            assert_eq!(result.status.signal(), Some(6), "{:?}", result);
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("refusing invalid native free")
            );
            // Erroring stderr must not turn fatal termination into unwinding.
            for mode in ["worker", "gl"] {
                let status = std::process::Command::new(std::env::current_exe()?)
                    .args([
                        "--exact",
                        "wayland::host::desktop_tests::native_context_loss_is_fatal_in_owned_child",
                        "--ignored",
                        "--nocapture",
                    ])
                    .env(CHILD, mode)
                    .stderr(std::fs::OpenOptions::new().write(true).open("/dev/full")?)
                    .stdout(std::process::Stdio::null())
                    .status()?;
                assert_eq!(status.signal(), Some(6));
            }
            return Ok(());
        }
        let mut host = WaylandHost::<()>::connect(30)?;
        let name = host.outputs().into_iter().find_map(|o| o.name).unwrap();
        let key = host.open_smoke(&name, (16, 16))?;
        configured(&mut host, key)?;
        host.render(key, |proof, _, _| {
            let binding = proof.binding();
            // Simulate an outstanding native destruction obligation at the EGL
            // error boundary. No real driver failure is induced.
            let _native = unsafe { binding.retain_native(&proof)? };
            let mode = std::env::var(CHILD).unwrap();
            if mode == "worker" || mode == "gl" {
                let lost = binding.0.lost.clone();
                let native = binding.0.native.clone();
                std::thread::spawn(move || {
                    if mode == "gl" {
                        let notify = |error: crate::egl::Error| {
                            super::super::binding::latch_worker_loss::<()>(
                                &Err(error.into()),
                                &lost,
                                &native,
                            )
                        };
                        let _ = crate::check_preparation_gl_errors(
                            || glow::CONTEXT_LOST,
                            &Cell::new(false),
                            Some(&notify),
                        );
                        panic!("GL loss with native resources must abort before returning");
                    }
                    super::super::binding::latch_worker_loss::<()>(
                        &Err(crate::egl::Error::ContextLost.into()),
                        &lost,
                        &native,
                    )
                })
                .join()
                .unwrap();
            }
            proof
                .gpu
                .check_egl::<()>(Err(crate::egl::Error::ContextLost))
        })?;
        panic!("native context loss must never return");
    }

    #[test]
    #[ignore = "authorized niri own-surface typed worker-loss injection"]
    fn worker_context_loss_latches_cpu_only_group() -> Result<()> {
        let mut host = WaylandHost::<()>::connect(30)?;
        let name = host.outputs().into_iter().find_map(|o| o.name).unwrap();
        let key = host.open_smoke(&name, (16, 16))?;
        configured(&mut host, key)?;
        let binding = host.render(key, |proof, _, _| Ok(proof.binding()))?;
        super::super::binding::latch_worker_loss::<()>(
            &Err(crate::egl::Error::ContextLost.into()),
            &binding.0.lost,
            &binding.0.native,
        );
        assert!(
            host.render(key, |_, _, _| Ok(()))
                .unwrap_err()
                .is::<super::super::ContextLost>()
        );
        assert!(host.generation().is_none());
        assert!(binding.validate_current().is_err());
        Ok(())
    }
    #[test]
    #[ignore = "authorized niri own-surface GL_CONTEXT_LOST injection, not driver failure"]
    fn gl_worker_loss_invalidates_group_before_render_or_cleanup() -> Result<()> {
        let mut host = WaylandHost::<()>::connect(30)?;
        let name = host.outputs().into_iter().find_map(|o| o.name).unwrap();
        let key = host.open_smoke(&name, (16, 16))?;
        configured(&mut host, key)?;
        host.install_resources(key, |_| Ok(()))?;
        let binding = host.render(key, |proof, _, _| Ok(proof.binding()))?;
        assert!(host.configured_resources(key).is_some());
        let lost = binding.0.lost.clone();
        let native = binding.0.native.clone();
        std::thread::spawn(move || {
            let notify = |error: crate::egl::Error| {
                super::super::binding::latch_worker_loss::<()>(&Err(error.into()), &lost, &native)
            };
            let result = crate::check_preparation_gl_errors(
                || glow::CONTEXT_LOST,
                &Cell::new(false),
                Some(&notify),
            );
            assert_eq!(
                result.unwrap_err().downcast_ref::<crate::egl::Error>(),
                Some(&crate::egl::Error::ContextLost)
            );
        })
        .join()
        .unwrap();
        assert!(binding.validate_current().is_err());
        assert!(host.configured_resources(key).is_none());
        assert!(
            host.render::<()>(key, |_, _, _| panic!("invalid group must not render"))
                .unwrap_err()
                .is::<super::super::ContextLost>()
        );
        assert!(host.generation().is_none());
        Ok(())
    }
    #[test]
    #[ignore = "authorized own 16px Wayland surface; local limits across full disconnect"]
    fn cache_local_limits_survive_all_outputs_closing() -> Result<()> {
        use crate::gpu_cache::{CacheLimits, ProgramArtifact};
        let mut host = WaylandHost::<()>::connect(30)?;
        let name = host.outputs().into_iter().find_map(|o| o.name).unwrap();
        let cpu = wallpaperengine_resources::Budget::default();
        let charge = cpu.reserve(4096)?;
        let artifact = ProgramArtifact::new(
            &cpu,
            "local-limits".into(),
            "#version 330 core\nvoid main(){gl_Position=vec4(0);}".into(),
            "#version 330 core\nout vec4 color;void main(){color=vec4(1);}".into(),
            "{}".into(),
            vec!["color".into()],
            charge,
        )?;
        let cases = [
            (
                "requests",
                CacheLimits {
                    requests: 0,
                    ..Default::default()
                },
            ),
            (
                "queue",
                CacheLimits {
                    queue_bytes: 0,
                    ..Default::default()
                },
            ),
            (
                "metadata",
                CacheLimits {
                    metadata_bytes: 0,
                    ..Default::default()
                },
            ),
            (
                "active",
                CacheLimits {
                    in_use_bytes: 0,
                    ..Default::default()
                },
            ),
            (
                "unused count",
                CacheLimits {
                    unused_programs: 0,
                    ..Default::default()
                },
            ),
            (
                "unused bytes",
                CacheLimits {
                    unused_bytes: 0,
                    ..Default::default()
                },
            ),
        ];
        for (label, limits) in cases {
            let key = host.open_smoke(&name, (16, 16))?;
            configured(&mut host, key)?;
            host.render(key, |_, _, _| Ok(()))?;
            host.configure_program_cache(limits)?;
            let old = host.generation();
            host.close(key);
            host.release_retired()?;
            assert!(host.generation().is_none());
            let key = host.open_smoke(&name, (16, 16))?;
            configured(&mut host, key)?;
            host.render(key, |_, _, _| Ok(()))?;
            assert_ne!(host.generation(), old);
            if label.starts_with("unused") {
                let request = host.request_program(artifact.clone())?;
                let deadline = Instant::now() + std::time::Duration::from_secs(10);
                let lease = loop {
                    host.poll_program_cache()?;
                    if let Some(result) = request.poll() {
                        break result?;
                    }
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                };
                drop(lease);
                host.poll_program_cache()?;
                assert_eq!(host.program_cache_stats().unused_programs, 0, "{label}");
            } else {
                assert!(
                    host.request_program(artifact.clone()).is_err(),
                    "lost {label} limit after reconnect"
                );
            }
            host.close(key);
            host.release_retired()?;
        }
        Ok(())
    }
    #[test]
    #[ignore = "authorized Wayland connection; configure before the first GPU generation"]
    fn cache_local_limits_can_be_configured_without_a_gpu_group() -> Result<()> {
        let mut host = WaylandHost::<()>::connect(30)?;
        assert!(host.generation().is_none());
        host.configure_program_cache(crate::gpu_cache::CacheLimits {
            requests: 0,
            ..Default::default()
        })?;
        assert!(host.generation().is_none());
        let name = host.outputs().into_iter().find_map(|o| o.name).unwrap();
        let key = host.open_smoke(&name, (16, 16))?;
        configured(&mut host, key)?;
        host.render(key, |_, _, _| Ok(()))?;
        let budget = wallpaperengine_resources::Budget::default();
        let charge = budget.reserve(64)?;
        let artifact = crate::gpu_cache::ProgramArtifact::new(
            &budget,
            "initial".into(),
            "vertex".into(),
            "fragment".into(),
            "{}".into(),
            vec![],
            charge,
        )?;
        assert!(host.request_program(artifact).is_err());
        assert_eq!(host.program_cache_stats().compile_jobs, 0);
        host.close(key);
        host.release_retired()?;
        Ok(())
    }
    #[test]
    #[ignore = "authorized own Wayland surface, cache loss/ack/reopen"]
    fn gpu_cache_loss_acknowledges_requests_and_reopens() -> Result<()> {
        let mut host = WaylandHost::<()>::connect(30)?;
        let gpu_budget = wallpaperengine_resources::Budget::new(1 << 20)?;
        host.set_program_gpu_budget(gpu_budget.clone())?;
        let name = host.outputs().into_iter().find_map(|o| o.name).unwrap();
        let key = host.open_smoke(&name, (16, 16))?;
        configured(&mut host, key)?;
        host.render(key, |_, _, _| Ok(()))?;
        let old = host.generation();
        let budget = wallpaperengine_resources::Budget::default();
        let artifact = crate::gpu_cache::ProgramArtifact::new(
            &budget,
            "loss".into(),
            String::from("#version 330 core\nvoid main(){gl_Position=vec4(0);}"),
            String::from("#version 330 core\nout vec4 color;void main(){color=vec4(1);}"),
            String::from("{}"),
            vec!["color".into()],
            budget.reserve(1 << 20).unwrap(),
        )?;
        let request = host.request_program(artifact.clone())?;
        assert_eq!(gpu_budget.used(), artifact.estimated_program_bytes());
        let binding = host.render(key, |proof, _, _| Ok(proof.binding()))?;
        super::super::binding::latch_worker_loss::<()>(
            &Err(crate::egl::Error::ContextLost.into()),
            &binding.0.lost,
            &binding.0.native,
        );
        assert!(
            host.poll_program_cache()
                .unwrap_err()
                .is::<super::super::ContextLost>()
        );
        assert!(request.is_acknowledged());
        assert!(request.poll().is_none());
        assert!(host.generation().is_none());
        assert_eq!(gpu_budget.used(), 0);
        let key = host.open_smoke(&name, (16, 16))?;
        configured(&mut host, key)?;
        host.render(key, |_, _, _| Ok(()))?;
        assert_ne!(host.generation(), old);
        gpu_budget.set_limit(1)?;
        assert!(host.request_program(artifact.clone()).is_err());
        gpu_budget.set_limit(1 << 20)?;
        let request = host.request_program(artifact.clone())?;
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        let lease = loop {
            host.poll_program_cache()?;
            if let Some(r) = request.poll() {
                break r?;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        host.render_program_lease(key, &lease, |proof, p, _| {
            assert_eq!(proof.binding().generation(), p.share_group());
            Ok(())
        })?;
        host.close(key);
        host.release_retired()?;
        assert!(lease.completed().is_err());
        assert_eq!(gpu_budget.used(), 0);
        drop(lease);
        let key = host.open_smoke(&name, (16, 16))?;
        configured(&mut host, key)?;
        let binding = host.render(key, |proof, _, _| Ok(proof.binding()))?;
        let request = host.request_program(artifact)?;
        assert!(gpu_budget.used() > 0);
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        let lease = loop {
            host.poll_program_cache()?;
            if let Some(r) = request.poll() {
                break r?;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        let reference = lease.completed()?;
        super::super::binding::latch_worker_loss::<()>(
            &Err(crate::egl::Error::ContextLost.into()),
            &binding.0.lost,
            &binding.0.native,
        );
        assert!(
            host.poll_program_cache()
                .unwrap_err()
                .is::<super::super::ContextLost>()
        );
        assert!(reference.program().is_err());
        assert_eq!(gpu_budget.used(), 0);
        assert!(host.generation().is_none());
        drop(lease);
        Ok(())
    }
}
