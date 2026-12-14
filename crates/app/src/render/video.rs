//! Video ownership: shared preparation, private candidates and deferred release.
#[path = "video/programs.rs"]
mod programs;
#[path = "video/proxy.rs"]
pub(super) mod proxy;
#[path = "video/proxy_job.rs"]
pub(super) mod proxy_job;
#[path = "video/shutdown.rs"]
mod shutdown;
#[path = "video/targets.rs"]
mod targets;
use super::compositor::TextureView;
pub use programs::VideoPrograms;
pub(super) use shutdown::StopWatchdog;
use std::{cell::RefCell, rc::Rc, time::Duration};
use targets::VideoTargets;
use wallpaperengine_media::{FrameStatus, PreparedVideo, State, StopReceipt, VideoSession};
use wallpaperengine_platform::{
    Result,
    wayland::{BufferSize, GpuResources, NativeLifetime, OutputKey, RenderBinding, RenderContext},
};
use wallpaperengine_protocol::Clamp;

#[derive(Default)]
struct CleanupState {
    cpu: Vec<StopReceipt>,
    gpu: Vec<RetiringVideo>,
}
/// Retain alongside the host until GPU draining and CPU shutdown are acknowledged.
/// Call poll_gpu with each live host proof before destroying that host.
#[derive(Clone, Default)]
pub struct VideoCleanup(Rc<RefCell<CleanupState>>);
impl VideoCleanup {
    pub(super) fn push(&self, receipt: StopReceipt) {
        self.0.borrow_mut().cpu.push(receipt);
    }
    pub fn pending(&self) -> usize {
        let s = self.0.borrow();
        s.cpu.len() + s.gpu.len()
    }
    pub(super) fn gpu_released(&self) -> bool {
        self.0.borrow().gpu.is_empty()
    }
    pub fn poll_gpu(&self, proof: &RenderContext<'_>) -> Result<bool> {
        let mut state = self.0.borrow_mut();
        let mut index = 0;
        while index < state.gpu.len() {
            let retiring = &mut state.gpu[index];
            if retiring.binding.generation() != proof.binding().generation() {
                index += 1;
                continue;
            }
            retiring.binding.validate(proof)?;
            if let Some(receipt) = retiring.finish() {
                state.cpu.push(receipt);
                state.gpu.swap_remove(index);
            } else {
                index += 1;
            }
        }
        Ok(state.gpu.is_empty())
    }
    /// CPU-only polling never destroys a retained GL renderer.
    pub fn poll(&self) -> Result<bool> {
        let mut state = self.0.borrow_mut();
        let mut index = 0;
        let mut error = None;
        while index < state.cpu.len() {
            match state.cpu[index].poll() {
                Ok(true) => {
                    drop(state.cpu.swap_remove(index));
                }
                Ok(false) => index += 1,
                Err(e) => {
                    error.get_or_insert(e);
                    index += 1;
                }
            }
        }
        if let Some(e) = error {
            Err(e.into())
        } else {
            Ok(state.cpu.is_empty() && state.gpu.is_empty())
        }
    }
}
struct RetiringVideo {
    session: Option<VideoSession<'static>>,
    native: Option<Rc<NativeLifetime>>,
    targets: Option<VideoTargets>,
    programs: VideoPrograms,
    binding: RenderBinding,
}
impl RetiringVideo {
    fn finish(&mut self) -> Option<StopReceipt> {
        if !self.programs.is_drained() {
            return None;
        }
        self.native.as_ref()?.assert_current_for_release();
        let receipt = self.session.take()?.into_stop_receipt();
        self.targets.take();
        self.native.take();
        // All native callbacks must have returned their borrowed objects.
        if self.programs.live_leases() != 0 {
            fatal_native_loss();
        }
        Some(receipt)
    }
}
impl Drop for RetiringVideo {
    fn drop(&mut self) {
        if self.session.is_some() {
            // A forgotten runtime cleanup owner cannot free native state while
            // a shared compiler still owns the request.
            if self.finish().is_none() {
                fatal_native_loss();
            }
        }
    }
}

/// Every native call requires a short proof. Compilation is queued through
/// VideoPrograms; a runtime must pump it independently of native frame events.
/// ```compile_fail
/// fn send<T: Send>() {}
/// send::<wallpaperengine_app::render::OwnedVideo>();
/// ```
pub struct OwnedVideo {
    session: Option<VideoSession<'static>>,
    native: Option<Rc<NativeLifetime>>,
    binding: RenderBinding,
    cleanup: VideoCleanup,
    programs: VideoPrograms,
    targets: Option<VideoTargets>,
    front_flip: bool,
}
impl OwnedVideo {
    pub fn attach(
        proof: &RenderContext<'_>,
        prepared: PreparedVideo,
        cleanup: VideoCleanup,
        programs: VideoPrograms,
    ) -> Result<Self> {
        Self::attach_with_clamp(proof, prepared, cleanup, programs, Clamp::Clamp)
    }

    pub(super) fn attach_with_clamp(
        proof: &RenderContext<'_>,
        prepared: PreparedVideo,
        cleanup: VideoCleanup,
        programs: VideoPrograms,
        clamp: Clamp,
    ) -> Result<Self> {
        let binding = proof.binding();
        if let Err(e) = binding
            .validate(proof)
            .and_then(|_| programs.bind(binding.generation(), proof.program_gpu_budget()))
        {
            cleanup.push(prepared.shutdown());
            return Err(e);
        }
        let native = match unsafe { binding.retain_native(proof) } {
            Ok(n) => Rc::new(n),
            Err(e) => {
                cleanup.push(prepared.shutdown());
                return Err(e);
            }
        };
        let session = match unsafe {
            prepared.attach_owned_with_compiler(
                binding.clone(),
                RenderBinding::resolve,
                programs.clone(),
            )
        } {
            Ok(s) => s,
            Err(e) => {
                programs.cancel();
                cleanup.push(e.cleanup);
                return Err(e.error.into());
            }
        };
        let mut video = Self {
            session: Some(session),
            native: Some(native.clone()),
            binding,
            cleanup,
            programs,
            targets: None,
            front_flip: false,
        };
        video.targets = Some(VideoTargets::new(
            proof,
            native,
            video.programs.gpu_budget(),
            clamp,
        )?);
        Ok(video)
    }
    pub fn generation(&self) -> u64 {
        self.binding.generation()
    }
    pub fn state(&self) -> State {
        self.session
            .as_ref()
            .map_or(State::Stopping, VideoSession::state)
    }
    pub fn error(&self) -> Option<&str> {
        self.session.as_ref().and_then(VideoSession::error)
    }
    pub fn frame_status(&self) -> FrameStatus {
        self.session
            .as_ref()
            .map_or(FrameStatus::NoFrame, VideoSession::frame_status)
    }
    pub(super) fn video_aspect(&self) -> Option<f32> {
        self.session.as_ref().and_then(VideoSession::video_aspect)
    }
    pub(super) fn video_pixel_extent(&self) -> Option<(i32, i32)> {
        self.session
            .as_ref()
            .and_then(VideoSession::video_pixel_extent)
    }
    pub(super) fn recovery_deadline(&self) -> Option<std::time::Instant> {
        self.session
            .as_ref()
            .and_then(VideoSession::recovery_deadline)
    }

    pub fn next_frame_delay(&self, proof: &RenderContext<'_>) -> Result<Option<Duration>> {
        self.binding.validate(proof)?;
        self.session
            .as_ref()
            .ok_or("video released")?
            .next_frame_delay()
            .map_err(Into::into)
    }
    fn call<T>(
        &mut self,
        proof: &RenderContext<'_>,
        operation: impl FnOnce(&mut VideoSession<'static>) -> wallpaperengine_media::Result<T>,
    ) -> Result<T> {
        self.binding.validate(proof)?;
        let result = operation(self.session.as_mut().ok_or("video already released")?);
        if self
            .session
            .as_ref()
            .is_some_and(|s| s.state() == State::Failed)
        {
            self.programs.cancel();
        }
        result.map_err(Into::into)
    }
    pub(super) fn can_skip_update(&self, generation: u64) -> bool {
        self.binding.generation() == generation
            && self
                .session
                .as_ref()
                .is_some_and(|video| !video.needs_update())
    }
    pub fn update(&mut self, proof: &RenderContext<'_>) -> Result<bool> {
        self.call(proof, VideoSession::update)
    }
    pub(super) fn asset_replacement_pending(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(VideoSession::asset_replacement_pending)
    }
    pub(super) fn replace_asset(
        &mut self,
        proof: &RenderContext<'_>,
        source: proxy_job::PreparedSource,
    ) -> Result<()> {
        self.call(proof, |video| {
            video.replace_asset(source.asset, source.duration)
        })
    }
    pub fn play(&mut self, proof: &RenderContext<'_>) -> Result<()> {
        self.call(proof, VideoSession::play)
    }
    pub fn pause(&mut self, proof: &RenderContext<'_>) -> Result<()> {
        self.call(proof, VideoSession::pause)
    }
    pub fn set_audio(
        &mut self,
        proof: &RenderContext<'_>,
        volume: f64,
        gain: f64,
        muted: bool,
    ) -> Result<()> {
        self.call(proof, |v| v.set_audio(volume, gain, muted))
    }
    pub(super) fn controls_idle(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(VideoSession::controls_idle)
    }
    /// Only Complete replaces the retained image; Pending never publishes its
    /// partially drawn candidate. False is not a new native presentation credit.
    pub fn render_output(&mut self, proof: &RenderContext<'_>, size: BufferSize) -> Result<bool> {
        unsafe { self.render_fbo(proof, 0, size.pixels.0, size.pixels.1, true) }
    }
    /// # Safety
    /// Destination must be complete and belong to this group's current context.
    pub unsafe fn render_fbo(
        &mut self,
        proof: &RenderContext<'_>,
        fbo: i32,
        width: i32,
        height: i32,
        flip: bool,
    ) -> Result<bool> {
        let complete = self.prepare_frame(proof, width, height, flip)?;
        unsafe { self.copy_fbo(proof, fbo, width, height, flip)? };
        Ok(complete)
    }
    /// Advance libmpv into the private targets without submitting to an output.
    /// Keep a complete image until the clock output can swap it.
    pub fn prepare_frame(
        &mut self,
        proof: &RenderContext<'_>,
        width: i32,
        height: i32,
        flip: bool,
    ) -> Result<bool> {
        self.binding.validate(proof)?;
        let candidate = self
            .targets
            .as_mut()
            .ok_or("video targets released")?
            .prepare(proof, width, height)?;
        let result = self.call(proof, |v| unsafe {
            v.render_frame(candidate as i32, width, height, flip)
        });
        let targets = self.targets.as_mut().unwrap();
        match result {
            Ok(FrameStatus::Complete) => {
                targets.commit(proof)?;
                self.front_flip = flip;
                Ok(true)
            }
            Ok(_) => {
                targets.discard_candidate(proof)?;
                Ok(false)
            }
            Err(error) => {
                // Observe GL loss before returning the original native error.
                let _ = targets.discard_candidate(proof);
                Err(error)
            }
        }
    }
    pub fn has_frame(&self) -> bool {
        self.targets.as_ref().is_some_and(VideoTargets::has_front)
    }
    pub(super) fn texture(&self) -> Option<TextureView<'_>> {
        let (name, pixels) = self.targets.as_ref()?.front_texture()?;
        Some(TextureView {
            binding: &self.binding,
            name,
            pixels,
            top_left: !self.front_flip,
            read_format: glow::RGBA,
        })
    }
    /// Draw the retained frame into another output without advancing libmpv.
    pub fn copy_output(&self, proof: &RenderContext<'_>, size: BufferSize) -> Result<bool> {
        unsafe { self.copy_fbo(proof, 0, size.pixels.0, size.pixels.1, true) }
    }
    /// Draw the retained frame without consuming a frame or granting a swap credit.
    ///
    /// # Safety
    /// Destination must be complete and belong to this group's current context.
    pub unsafe fn copy_fbo(
        &self,
        proof: &RenderContext<'_>,
        fbo: i32,
        width: i32,
        height: i32,
        flip: bool,
    ) -> Result<bool> {
        self.binding.validate(proof)?;
        self.targets
            .as_ref()
            .ok_or("video targets released")?
            .copy_to(proof, fbo, width, height, self.front_flip != flip)
    }
    /// Call only after this Complete candidate actually reached the output.
    pub fn report_presented(&mut self, proof: &RenderContext<'_>) -> Result<()> {
        self.call(proof, |v| {
            v.report_presented();
            Ok(())
        })
    }
    /// Request cancellation. Reclamation completes only after shared jobs are
    /// acknowledged and VideoCleanup has released native and CPU resources.
    pub fn stop(&mut self, proof: &RenderContext<'_>) -> Result<()> {
        self.binding.validate(proof)?;
        self.release_current();
        self.cleanup.poll_gpu(proof)?;
        Ok(())
    }
    fn release_current(&mut self) {
        let Some(mut session) = self.session.take() else {
            return;
        };
        if let Some(n) = &self.native {
            n.assert_current_for_release();
        }
        let _ = session.begin_stop();
        self.programs.cancel();
        let mut retiring = RetiringVideo {
            session: Some(session),
            native: self.native.take(),
            targets: self.targets.take(),
            programs: self.programs.clone(),
            binding: self.binding.clone(),
        };
        if let Some(receipt) = retiring.finish() {
            self.cleanup.push(receipt);
        } else {
            self.cleanup.0.borrow_mut().gpu.push(retiring);
        }
    }
}
impl Drop for OwnedVideo {
    fn drop(&mut self) {
        self.release_current();
    }
}
impl GpuResources for OwnedVideo {
    fn release(mut self, proof: RenderContext<'_>) {
        if self.stop(&proof).is_err() {
            fatal_native_loss();
        }
    }
    fn release_outputs(&mut self, proof: RenderContext<'_>, _: &[OutputKey]) {
        if self.native.is_some() && self.binding.validate(&proof).is_err() {
            fatal_native_loss();
        }
    }
    fn abandon(self) {
        if self.native.is_some() {
            fatal_native_loss();
        }
    }
}
fn fatal_native_loss() -> ! {
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "fatal: native video cleanup cannot be verified; refusing unsafe free"
    );
    std::process::abort()
}
