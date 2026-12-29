//! CPU → shared GPU worker → CPU validation → current render attachment.
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resize_deferral_requires_a_capacity_failure_and_an_existing_frame() {
        let id = wallpaperengine_runtime::session::SessionLease::allocate()
            .unwrap()
            .id();
        let mut report = FrameReport::default();
        let failure = Budget::gpu(1).unwrap().reserve(2).unwrap_err();
        assert!(!report.defer_resize(id, false, &failure));
        assert!(!report.defer_resize(id, true, &std::io::Error::other("framebuffer incomplete")));
        assert!(report.defer_resize(id, true, &failure));
        assert_eq!(report.deferred_resize, vec![(id, failure.to_string())]);
    }
    #[test]
    fn frame_report_retains_the_failed_session_and_render_error() {
        let session = wallpaperengine_runtime::session::SessionLease::allocate()
            .unwrap()
            .id();
        let mut report = FrameReport::default();
        report
            .record(
                session,
                Err("texture allocation exceeded GPU budget".into()),
            )
            .unwrap();
        assert_eq!(
            report.failed,
            vec![(session, "texture allocation exceeded GPU budget".to_owned())]
        );
        assert!(report.current_size.is_empty());
    }

    #[test]
    fn frame_report_propagates_context_loss_to_the_output_owner() {
        let session = wallpaperengine_runtime::session::SessionLease::allocate()
            .unwrap()
            .id();
        let mut report = FrameReport::default();
        let error = report
            .record(
                session,
                Err(wallpaperengine_platform::wayland::ContextLost.into()),
            )
            .unwrap_err();
        assert!(error.is::<wallpaperengine_platform::wayland::ContextLost>());
        assert!(report.failed.is_empty());
    }

    #[test]
    fn scaled_web_capture_preserves_premultiplied_rgba_and_orientation() {
        let cpu = Budget::default();
        let source = CapturePixels {
            rgba: vec![128, 0, 0, 128, 0, 0, 255, 255],
            width: 1,
            height: 2,
            top_left: true,
            cpu: cpu.clone(),
            _reservation: cpu.reserve(8).unwrap(),
        };
        let size = BufferSize::new((2, 4), 1).unwrap();
        let image = resize_web_capture(source, size).unwrap();
        assert_eq!((image.width, image.height), (2, 4));
        assert!(image.top_left);
        assert_eq!(&image.rgba[..4], &[128, 0, 0, 128]);
        assert_eq!(&image.rgba[8..12], &[96, 0, 64, 160]);
        assert_eq!(&image.rgba[24..28], &[0, 0, 255, 255]);
    }

    #[test]
    fn native_scene_context_is_exclusive_until_last_owner_releases() {
        let first = SceneContext::acquire(123).unwrap();
        let second = SceneContext::acquire(123).unwrap();
        assert!(SceneContext::acquire(456).is_err());
        assert!(
            std::thread::spawn(|| SceneContext::acquire(123).is_err())
                .join()
                .unwrap()
        );
        drop(first);
        assert!(SceneContext::acquire(456).is_err());
        drop(second);
        assert!(SceneContext::acquire(456).is_ok());
    }
    #[test]
    fn artifact_admission_precedes_json_copy() {
        let budget = Budget::new(8).unwrap();
        assert!(make_artifact("large invalid JSON", &budget).is_err());
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn artifacts_use_declared_fragment_outputs_and_compiler_identity() {
        let budget = Budget::default();
        let json = r#"{"compiler_identity":"compiler-a","variant_id":"variant-a","vertex":"vertex source","fragment":"fragment source","connections":[{"storage":"fragment_output","name":"color"}]}"#;
        let artifact = make_artifact(json, &budget).unwrap();
        assert_eq!(
            artifact.key(),
            wallpaperengine_scene::content_key("compiler-a", "variant-a")
        );
        assert_eq!(artifact.conversion_json(), json);
        assert_eq!(budget.used(), artifact.retained_bytes());
        let clone = artifact.clone();
        drop(artifact);
        assert!(
            budget.used() > 0,
            "artifact clones must retain their allocation charge"
        );
        drop(clone);
        assert_eq!(budget.used(), 0);
    }
}

use scene_ffi::{Frame, Options, ProgramDescriptor, Text, ValidatedProgramSet};
use std::sync::Arc;
use wallpaperengine_platform::{
    Extent, Result,
    gpu_cache::{ProgramArtifact, ProgramLease, ProgramQueueFull, ProgramRequest},
    wayland::{
        BufferSize, GpuResources, NativeLifetime, OutputKey, RenderBinding, RenderContext,
        WaylandHost,
    },
    xwayland_window::{FrameWriter, ReleaseFence},
};
use wallpaperengine_runtime::session::SessionId;
use wallpaperengine_scene::{
    Budget, CleanupReceipt, Continuation, Preparation, PreparedScene, ReadyPlan, Reservation,
};

type CpuError = wallpaperengine_scene::Error;
fn cpu_error(error: impl std::fmt::Display) -> CpuError {
    CpuError::Native(error.to_string())
}

/// Adapter payload; each shared artifact owns its CPU allocation reservation.
pub struct SceneArtifacts {
    shaders: Vec<Shader>,
    generation: u64,
    _storage: Reservation,
}
struct Shader {
    pass: String,
    variant: String,
    artifact: Arc<ProgramArtifact>,
}
pub(super) fn make_artifact(
    json: &str,
    budget: &Budget,
) -> std::result::Result<Arc<ProgramArtifact>, CpuError> {
    // Bound transient JSON nodes/strings before parsing, including short tokens.
    let charge = budget.reserve(
        json.len()
            .checked_mul(64)
            .and_then(|n| n.checked_add(1024))
            .ok_or(CpuError::InvalidMetadata)?,
    )?;
    let value: serde_json::Value = serde_json::from_str(json).map_err(cpu_error)?;
    let string = |name: &str| value[name].as_str().ok_or(CpuError::InvalidMetadata);
    let connections = value["connections"]
        .as_array()
        .ok_or(CpuError::InvalidMetadata)?;
    if connections.len() > 16384 {
        return Err(CpuError::InvalidMetadata);
    }
    let outputs = connections
        .iter()
        .filter(|c| c["storage"] == "fragment_output")
        .map(|c| {
            c["name"]
                .as_str()
                .map(str::to_owned)
                .ok_or(CpuError::InvalidMetadata)
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let key =
        wallpaperengine_scene::content_key(string("compiler_identity")?, string("variant_id")?);
    let vertex = string("vertex")?.to_owned();
    let fragment = string("fragment")?.to_owned();
    let conversion = json.to_owned();
    drop(value);
    let artifact = ProgramArtifact::new(budget, key, vertex, fragment, conversion, outputs, charge)
        .map_err(cpu_error)?;
    Ok(artifact)
}
/// Must be called from the control/render owner; all parsing runs on the
/// existing bounded CPU workers. Keep Preparation alive until jobs are reaped.
pub fn prepare_scene<'a>(
    service: &'a Preparation,
    prepared: &PreparedScene,
    budget: Budget,
) -> std::result::Result<Continuation<'a, SceneArtifacts>, CpuError> {
    service.continue_plan(prepared, move |prepared, _| {
        let bytes = prepared
            .shaders()
            .len()
            .checked_mul(
                std::mem::size_of::<Shader>()
                    + std::mem::size_of::<Option<ProgramRequest>>()
                    + std::mem::size_of::<Option<ProgramLease>>()
                    + std::mem::size_of::<ProgramLease>()
                    + std::mem::size_of::<wallpaperengine_platform::gpu_cache::ProgramSnapshot>()
                    + std::mem::size_of::<ProgramDescriptor>()
                    + std::mem::size_of::<scene_ffi::raw::CompletedProgram>(),
            )
            .and_then(|n| {
                prepared.shaders().iter().try_fold(n, |n, s| {
                    n.checked_add(s.pass_id.len() + s.variant_id.len())
                })
            })
            .ok_or(CpuError::InvalidMetadata)?;
        let storage = budget.reserve(bytes)?;
        let mut shaders = Vec::with_capacity(prepared.shaders().len());
        for shader in prepared.shaders() {
            let artifact = make_artifact(&shader.conversion, &budget)?;
            shaders.push(Shader {
                pass: shader.pass_id.clone(),
                variant: shader.variant_id.clone(),
                artifact,
            });
        }
        Ok(SceneArtifacts {
            shaders,
            generation: prepared.generation(),
            _storage: storage,
        })
    })
}
/// Holds the render-affine leases while CPU metadata can cross worker threads.
pub struct SceneShaders<'a> {
    ready: ReadyPlan<'a, SceneArtifacts>,
    group: u64,
    // Entries preserve pass order. Consumed completions release their waiter
    // while the corresponding program lease stays live.
    requests: Vec<Option<ProgramRequest>>,
    leases: Vec<Option<ProgramLease>>,
}
impl<'a> SceneShaders<'a> {
    pub fn submit(
        ready: ReadyPlan<'a, SceneArtifacts>,
        host: &mut SceneHost,
    ) -> std::result::Result<Self, ScenePreparationError> {
        let group = match ready
            .check_current()
            .map_err(Into::into)
            .and_then(|()| host.generation().ok_or_else(|| "no GPU generation".into()))
        {
            Ok(group) => group,
            Err(error) => {
                return Err(ScenePreparationError {
                    error,
                    cleanup: SceneCancellation {
                        cleanup: ready.discard(),
                        requests: Vec::new(),
                    },
                });
            }
        };
        let passes = ready.data().shaders.len();
        let mut shaders = Self {
            ready,
            group,
            requests: Vec::with_capacity(passes),
            leases: (0..passes).map(|_| None).collect(),
        };
        if let Err(error) = shaders.admit_pending(host) {
            return Err(ScenePreparationError {
                error,
                cleanup: shaders.cancel(),
            });
        }
        Ok(shaders)
    }

    fn admit_pending(&mut self, host: &mut SceneHost) -> Result<()> {
        if host.generation() != Some(self.group) {
            return Err("GPU generation expired".into());
        }
        for shader in &self.ready.data().shaders[self.requests.len()..] {
            match host.host.request_program(shader.artifact.clone()) {
                Ok(request) => self.requests.push(Some(request)),
                Err(error) if error.is::<ProgramQueueFull>() => break,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
    /// Host polling drives compilation and fence completion; never waits for it.
    /// On error, consume this job with cancel() and wait for its receipt before
    /// reporting terminal failure. An error alone does not acknowledge cleanup.
    pub fn poll(&mut self, host: &mut SceneHost) -> Result<bool> {
        self.ready.check_current()?;
        host.poll_program_cache()?;
        for (request, lease) in self.requests.iter_mut().zip(&mut self.leases) {
            if let Some(result) = request.as_ref().and_then(ProgramRequest::poll) {
                *request = None;
                *lease = Some(result?);
            }
        }
        self.admit_pending(host)?;
        Ok(self.leases.iter().all(Option::is_some))
    }
    pub fn cancel(self) -> SceneCancellation {
        for request in self.requests.iter().flatten() {
            request.cancel();
        }
        SceneCancellation {
            cleanup: self.ready.discard(),
            requests: self.requests,
        }
    }
    pub fn validate(self) -> std::result::Result<SceneValidation<'a>, ScenePreparationError> {
        let snapshots = (|| -> Result<Vec<_>> {
            self.ready.check_current()?;
            self.leases
                .iter()
                .map(|lease| {
                    lease
                        .as_ref()
                        .ok_or("GPU programs are not ready")?
                        .completed()?
                        .cpu_snapshot()
                })
                .collect()
        })();
        let snapshots = match snapshots {
            Ok(s) => s,
            Err(error) => {
                return Err(ScenePreparationError {
                    error,
                    cleanup: self.cancel(),
                });
            }
        };
        let group = self.group;
        let leases: Vec<_> = self.leases.into_iter().map(Option::unwrap).collect();
        let continuation = self.ready.continue_with(move |data, plan| {
            let descriptors = data
                .shaders
                .iter()
                .zip(&snapshots)
                .map(|(shader, snapshot)| {
                    if snapshot.share_group != group {
                        return Err(CpuError::InvalidMetadata);
                    }
                    Ok(ProgramDescriptor {
                        program: snapshot.program,
                        generation: data.generation,
                        share_group: group,
                        pass_id: Text::new(&shader.pass).map_err(cpu_error)?,
                        variant_id: Text::new(&shader.variant).map_err(cpu_error)?,
                        conversion_json: snapshot.artifact.conversion_json(),
                        reflection_json: snapshot.reflection.native_json(),
                    })
                })
                .collect::<std::result::Result<Vec<_>, CpuError>>()?;
            plan.validate_programs(group, &descriptors)
        });
        Ok(SceneValidation {
            continuation,
            leases: Some(leases),
        })
    }
}
/// Failure retains acknowledgments for every admitted CPU/GPU operation.
/// Poll the host cache and wait for cleanup.is_done() before terminal failure.
pub struct ScenePreparationError {
    pub error: Box<dyn std::error::Error + Send + Sync>,
    pub cleanup: SceneCancellation,
}
impl std::fmt::Debug for ScenePreparationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::fmt::Display for ScenePreparationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for ScenePreparationError {}
// Cleanup contains render-affine GPU requests; callers retain it on that thread.
pub struct SceneCancellation {
    cleanup: CleanupReceipt,
    requests: Vec<Option<ProgramRequest>>,
}
impl SceneCancellation {
    pub fn is_done(&self) -> bool {
        self.cleanup.is_done()
            && self
                .requests
                .iter()
                .flatten()
                .all(ProgramRequest::is_acknowledged)
    }
}
pub struct SceneValidation<'a> {
    continuation: Continuation<'a, ValidatedProgramSet>,
    leases: Option<Vec<ProgramLease>>,
}
impl<'a> SceneValidation<'a> {
    pub fn cancel(&self) {
        self.continuation.cancel();
    }
    pub fn poll(&mut self) -> Option<Result<SceneAttachment<'a>>> {
        self.continuation.poll().map(|result| match result {
            Ok(ready) => Ok(SceneAttachment {
                ready,
                leases: self.leases.take().expect("single completion"),
            }),
            Err(error) => {
                self.leases.take();
                Err(error.into())
            }
        })
    }
}
pub struct SceneAttachment<'a> {
    ready: ReadyPlan<'a, ValidatedProgramSet>,
    leases: Vec<ProgramLease>,
}
pub struct SceneAttachError {
    pub error: Box<dyn std::error::Error + Send + Sync>,
    pub cleanup: CleanupReceipt,
}
impl std::fmt::Debug for SceneAttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SceneAttachError")
            .field(&self.error)
            .finish()
    }
}
impl std::fmt::Display for SceneAttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for SceneAttachError {}
impl SceneAttachment<'_> {
    pub fn cancel(self) -> CleanupReceipt {
        self.ready.discard()
    }
    fn attach(
        self,
        proof: &RenderContext<'_>,
        options: &Options<'_>,
        audio: Option<&super::scene_audio::Bridge>,
    ) -> std::result::Result<OwnedScene, SceneAttachError> {
        let binding = proof.binding();
        let validate = || -> Result<()> {
            self.ready.check_current()?;
            if options.audio_enabled && audio.is_none() {
                return Err("audio-enabled Scene requires the process-main audio service".into());
            }
            binding.validate(proof)?;
            if self.ready.data().share_group() != binding.generation() {
                return Err("foreign Scene share group".into());
            }
            // Lease checks are CPU-only; retain_native revalidates the context before attach.
            for lease in &self.leases {
                if lease.share_group() != binding.generation() {
                    return Err("foreign program share group".into());
                }
                lease.completed()?;
            }
            Ok(())
        };
        if let Err(error) = validate() {
            return Err(SceneAttachError {
                error,
                cleanup: self.ready.discard(),
            });
        }
        let context = match SceneContext::acquire(binding.generation()) {
            Ok(context) => context,
            Err(error) => {
                return Err(SceneAttachError {
                    error,
                    cleanup: self.ready.discard(),
                });
            }
        };
        let native = match unsafe { binding.retain_native(proof) } {
            Ok(n) => n,
            Err(error) => {
                return Err(SceneAttachError {
                    error,
                    cleanup: self.ready.discard(),
                });
            }
        };
        let loader = binding.clone();
        let resolver = move |name: &std::ffi::CStr| {
            name.to_str()
                .map_or(std::ptr::null_mut(), |s| loader.resolve(s))
        };
        let attached = unsafe {
            match audio {
                Some(audio) => {
                    self.ready
                        .attach_owned_managed_audio(options, resolver, &audio.raw())
                }
                None => self.ready.attach_owned(options, resolver),
            }
        };
        match attached {
            Ok(scene) => Ok(OwnedScene {
                scene: Some(scene),
                leases: self.leases,
                native: Some(native),
                binding,
                context: Some(context),
                audio_enabled: options.audio_enabled,
                generation: options.generation,
            }),
            Err(error) => Err(SceneAttachError {
                error: error.error.into(),
                cleanup: error.cleanup,
            }),
        }
    }
}
struct OwnedScene {
    scene: Option<scene_ffi::OwnedScene>,
    leases: Vec<ProgramLease>,
    native: Option<NativeLifetime>,
    binding: RenderBinding,
    context: Option<SceneContext>,
    audio_enabled: bool,
    generation: u64,
}
impl OwnedScene {
    fn set_evaluator(
        &mut self,
        proof: &RenderContext<'_>,
        evaluation: super::scene_evaluation::PreparedEvaluation,
    ) -> Result<()> {
        let generation = self.generation;
        let (layout, runtime, uniforms) = evaluation.into_runtime();
        let runtime = std::rc::Rc::new(runtime);
        self.call(proof, |scene| unsafe {
            let frames = runtime.clone();
            scene.set_evaluator(generation, &layout, move |input, output| {
                frames.evaluate(input, output)
            })?;
            if runtime.has_effect_visibility_timelines() {
                scene.set_effect_visibility_evaluator(
                    generation,
                    move |image, effect, time, current| {
                        runtime.sample_effect_visibility(image, effect, time, current)
                    },
                )?;
            }
            if !uniforms.is_empty() {
                scene.set_uniform_evaluator(generation, move |id, pass, name, time| {
                    uniforms
                        .get(&id)
                        .and_then(|passes| passes.get(pass))
                        .and_then(|constants| constants.get(name))
                        .map(|track| track.sample(time))
                        .transpose()
                        .map_err(super::scene_evaluation::callback_error)
                })?;
            }
            use wallpaperengine_scene::evaluation as eval;
            scene.set_texture_animation_evaluator(
                generation,
                eval::select_texture_animation_frame,
            )?;
            scene.set_timeline_event_selector(generation, eval::select_timeline_events)?;
            scene
                .set_particle_animation_evaluator(generation, eval::evaluate_particle_animation)?;
            scene.set_particle_evaluator(
                generation,
                scene_ffi::ParticleEvaluator {
                    evaluate: eval::evaluate_particle,
                    step: eval::advance_particles,
                    curve: eval::evaluate_particle_curve,
                    oscillate: eval::evaluate_particle_oscillation,
                    events: eval::evaluate_child_events,
                    follow: eval::evaluate_child_follow,
                    initialize: eval::evaluate_particle_initializer,
                },
            )
        })
    }

    fn set_gain(&mut self, proof: &RenderContext<'_>, gain: f32) -> Result<()> {
        if self.audio_enabled {
            let generation = self.generation;
            self.call(proof, |s| unsafe {
                s.set_audio_gain(generation, gain, false)
            })?;
        }
        Ok(())
    }
    fn call<T>(
        &mut self,
        proof: &RenderContext<'_>,
        op: impl FnOnce(&mut scene_ffi::OwnedScene) -> std::result::Result<T, scene_ffi::Error>,
    ) -> Result<T> {
        self.binding.validate(proof)?;
        let result = op(self.scene.as_mut().ok_or("Scene released")?);
        let graphics = scene_gl_result(proof);
        let value = result?;
        graphics?;
        Ok(value)
    }
    pub fn update(&mut self, proof: &RenderContext<'_>, frame: &Frame<'_>) -> Result<()> {
        self.call(proof, |s| unsafe { s.update(frame) })
    }
    pub fn resize(&mut self, proof: &RenderContext<'_>, width: u32, height: u32) -> Result<()> {
        self.call(proof, |s| unsafe { s.resize(width, height) })
    }
    pub fn set_property(
        &mut self,
        proof: &RenderContext<'_>,
        name: Text<'_>,
        value: Text<'_>,
    ) -> Result<()> {
        self.call(proof, |s| unsafe { s.set_property(name, value) })
    }
    fn set_properties(
        &mut self,
        proof: &RenderContext<'_>,
        values: &[(Text<'_>, Text<'_>)],
    ) -> Result<()> {
        self.call(proof, |scene| unsafe { scene.set_properties(values) })
    }
    pub fn render_output(&mut self, proof: &RenderContext<'_>, size: BufferSize) -> Result<()> {
        self.resize(proof, size.pixels.0 as u32, size.pixels.1 as u32)?;
        self.call(proof, |s| unsafe { s.render(0, false) })
    }
    fn trim_render_targets(&mut self, proof: &RenderContext<'_>) -> Result<()> {
        self.call(proof, |scene| unsafe { scene.trim_render_targets() })
    }
    fn set_audio_paused(&mut self, proof: &RenderContext<'_>, paused: bool) -> Result<()> {
        let generation = self.generation;
        self.call(proof, |scene| unsafe {
            scene.set_audio_paused(generation, paused)
        })
    }
    /// # Safety
    /// FBO must be complete, of the configured Scene extent, in this context.
    pub unsafe fn render_fbo(
        &mut self,
        proof: &RenderContext<'_>,
        fbo: u32,
        flip: bool,
    ) -> Result<()> {
        self.call(proof, |s| unsafe { s.render(fbo, flip) })
    }
    pub fn stop(&mut self, proof: &RenderContext<'_>) -> Result<()> {
        self.binding.validate(proof)?;
        self.release_current();
        Ok(())
    }
    fn release_current(&mut self) {
        if let Some(native) = &self.native {
            native.assert_current_for_release();
        }
        if let Some(scene) = self.scene.as_mut() {
            let get_error = self.binding.resolve("glGetError");
            if get_error.is_null() {
                fatal_scene();
            }
            // The native lifetime above verifies the current owning context,
            // including when this common release path is entered from Drop.
            let get_error: unsafe extern "system" fn() -> u32 =
                unsafe { std::mem::transmute(get_error) };
            let destroyed = unsafe { scene.destroy() };
            // Ordinary destruction flags belong to the released Scene. Consume
            // them before another Scene runs, retaining the context-loss fatal path.
            let _ = drain_scene_gl_errors(|| unsafe { get_error() });
            if destroyed.is_err() {
                fatal_scene();
            }
        }
        self.scene.take();
        self.leases.clear();
        self.native.take();
        self.context.take();
    }
}
fn scene_gl_result(proof: &RenderContext<'_>) -> Result<()> {
    use glow::HasContext;
    drain_scene_gl_errors(|| unsafe { proof.get_error() })
}
fn drain_scene_gl_errors(mut get_error: impl FnMut() -> u32) -> Result<()> {
    let mut failed = false;
    // A context can have multiple distinct error flags. Drain every one before
    // visiting another Scene, even if the native ABI already returned an error.
    loop {
        let error = get_error();
        if error == glow::NO_ERROR {
            break;
        }
        if error == glow::CONTEXT_LOST {
            fatal_scene();
        }
        failed = true;
    }
    if failed {
        Err("Scene native operation GL error".into())
    } else {
        Ok(())
    }
}
impl Drop for OwnedScene {
    fn drop(&mut self) {
        self.release_current();
    }
}
impl GpuResources for OwnedScene {
    fn release(mut self, proof: RenderContext<'_>) {
        if self.stop(&proof).is_err() {
            fatal_scene();
        }
    }
    fn release_outputs(&mut self, proof: RenderContext<'_>, _: &[OutputKey]) {
        if self.native.is_some() && self.binding.validate(&proof).is_err() {
            fatal_scene();
        }
    }
    fn abandon(self) {
        if self.native.is_some() {
            fatal_scene();
        }
    }
}
fn fatal_scene() -> ! {
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "fatal: native Scene cleanup could not complete"
    );
    std::process::abort()
}

// GLEW's process-global state requires every live native Scene to use one
// render context/thread, even when callers create multiple Wayland hosts.
static SCENE_CONTEXT: std::sync::Mutex<Option<(u64, std::thread::ThreadId, usize)>> =
    std::sync::Mutex::new(None);
struct SceneContext;
impl SceneContext {
    fn acquire(group: u64) -> Result<Self> {
        let mut owner = SCENE_CONTEXT.lock().unwrap_or_else(|p| p.into_inner());
        let thread = std::thread::current().id();
        match owner.as_mut() {
            Some((active, thread_id, count)) if *active == group && *thread_id == thread => {
                *count = count
                    .checked_add(1)
                    .ok_or("Scene context reference overflow")?
            }
            Some(_) => return Err("another native Scene render context is active".into()),
            None => *owner = Some((group, thread, 1)),
        }
        Ok(Self)
    }
}
impl Drop for SceneContext {
    fn drop(&mut self) {
        let mut owner = SCENE_CONTEXT.lock().unwrap_or_else(|p| p.into_inner());
        let (_, _, count) = owner.as_mut().expect("Scene context ownership");
        *count -= 1;
        if *count == 0 {
            *owner = None;
        }
    }
}

/// ```compile_fail
/// use wallpaperengine_app::render::scene::SceneAttachment;
/// use wallpaperengine_platform::wayland::RenderContext;
/// fn escape(a: SceneAttachment<'_>, p: &RenderContext<'_>, o: &scene_ffi::Options<'_>) {
///     let native_owner = a.attach(p, o);
///     drop(native_owner);
/// }
/// ```
/// Stores no borrowed current proof. All GL operations validate a fresh proof.
/// Native owners stay inside this host; callbacks expose borrowed operations only.
/// ```compile_fail
/// fn send<T: Send>() {}
/// send::<wallpaperengine_app::render::scene::SceneHost>();
/// ```
/// ```compile_fail
/// use wallpaperengine_app::render::scene::SceneHost;
/// use wallpaperengine_platform::wayland::OutputKey;
/// fn escape(host: &mut SceneHost, key: OutputKey) {
///     let owner = host.access_resources(key, |_, scenes| Ok(scenes));
///     drop(owner);
/// }
/// ```
pub struct SceneHost {
    host: WaylandHost<SceneCollection>,
    av_trace: Option<super::scene_backend::av_trace::AvTrace>,
}
struct SceneCollection {
    scenes: Vec<OwnedScene>,
    scene_textures: super::scene_tex_cache::SceneTextureCache,
    slots: std::collections::BTreeMap<wallpaperengine_runtime::session::SessionId, WallpaperSlot>,
    compositor: Option<super::compositor::Compositor>,
    window_buffers: std::collections::BTreeMap<SessionId, (Extent, FrameWriter)>,
    video_cleanup: std::collections::BTreeMap<
        wallpaperengine_runtime::session::SessionId,
        super::VideoCleanup,
    >,
}
enum WallpaperSlot {
    Scene(Box<SceneSlot>),
    RustScene(Box<RustSceneSlot>),
    Web(super::compositor::WebTexture),
    Video(Box<super::video_session::VideoSlot>),
}
struct SceneSlot {
    scene: OwnedScene,
    targets_trimmed: bool,
    target: super::compositor::Target,
}
struct RustSceneSlot {
    image: super::rust_scene::RustScene,
    dirty: bool,
    target: super::compositor::Target,
}

impl RustSceneSlot {
    fn render(
        &mut self,
        proof: &RenderContext<'_>,
        size: BufferSize,
        budget: &Budget,
        frame: &SceneFrame,
        report: &mut FrameReport,
    ) -> Result<bool> {
        if frame.paused {
            return Ok(self.target.size() == size);
        }
        self.dirty |= self.image.advance(proof, frame.time)?;
        if self.target.size() == size {
            if self.dirty {
                self.image.draw(proof, &self.target)?;
                self.dirty = false;
            }
            return Ok(true);
        }
        let next = match super::compositor::Target::new(proof, size, budget) {
            Ok(next) => next,
            Err(error)
                if report.defer_resize(frame.session, frame.preserve_resize, error.as_ref()) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        if let Err(error) = self.image.draw(proof, &next) {
            if error.is::<wallpaperengine_platform::wayland::ContextLost>() {
                next.abandon();
            } else {
                next.release(proof);
            }
            return Err(error);
        }
        std::mem::replace(&mut self.target, next).release(proof);
        self.dirty = false;
        Ok(true)
    }
}

pub(crate) struct CapturePixels {
    pub(crate) rgba: Vec<u8>,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) top_left: bool,
    pub(crate) cpu: Budget,
    pub(super) _reservation: wallpaperengine_scene::Reservation,
}
/// Resize a Web readback without flattening its premultiplied alpha.
fn resize_web_capture(source: CapturePixels, size: BufferSize) -> Result<CapturePixels> {
    let (width, height) = size.pixels;
    let bytes = usize::try_from(width)?
        .checked_mul(usize::try_from(height)?)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or("capture size overflow")?;
    let reservation = source.cpu.reserve(bytes)?;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(bytes)?;
    rgba.resize(bytes, 0);
    let source_width = source.width as usize;
    let source_height = source.height as usize;
    let output_width = width as usize;
    let output_height = height as usize;
    for y in 0..output_height {
        let sy = ((y as f64 + 0.5) * source_height as f64 / output_height as f64 - 0.5)
            .clamp(0.0, (source_height - 1) as f64);
        let y0 = sy as usize;
        let y1 = (y0 + 1).min(source_height - 1);
        let fy = sy - y0 as f64;
        for x in 0..output_width {
            let sx = ((x as f64 + 0.5) * source_width as f64 / output_width as f64 - 0.5)
                .clamp(0.0, (source_width - 1) as f64);
            let x0 = sx as usize;
            let x1 = (x0 + 1).min(source_width - 1);
            let fx = sx - x0 as f64;
            for channel in 0..4 {
                let sample = |px, py| source.rgba[(py * source_width + px) * 4 + channel] as f64;
                let top = sample(x0, y0) * (1.0 - fx) + sample(x1, y0) * fx;
                let bottom = sample(x0, y1) * (1.0 - fx) + sample(x1, y1) * fx;
                rgba[(y * output_width + x) * 4 + channel] =
                    (top * (1.0 - fy) + bottom * fy).round() as u8;
            }
        }
    }
    Ok(CapturePixels {
        rgba,
        width,
        height,
        top_left: source.top_left,
        cpu: source.cpu.clone(),
        _reservation: reservation,
    })
}

impl SceneSlot {
    fn render(
        &mut self,
        proof: &RenderContext<'_>,
        size: BufferSize,
        frame: &SceneFrame,
        budget: &Budget,
        report: &mut FrameReport,
    ) -> Result<bool> {
        if frame.paused {
            return Ok(self.target.size() == size);
        }
        if self.target.size() != size {
            match super::compositor::Target::new(proof, size, budget) {
                Ok(next) => {
                    if let Err(error) =
                        self.scene
                            .resize(proof, size.pixels.0 as u32, size.pixels.1 as u32)
                    {
                        next.release(proof);
                        return Err(error);
                    }
                    std::mem::replace(&mut self.target, next).release(proof);
                }
                Err(error)
                    if report.defer_resize(
                        frame.session,
                        frame.preserve_resize,
                        error.as_ref(),
                    ) => {}
                Err(error) => return Err(error),
            }
        }
        self.target.begin_scene(proof)?;
        let (width, height) = self.target.size().pixels;
        let output_pointer = |pointer: ScenePointer| {
            pointer.map_or(
                scene_ffi::PointerSample {
                    x: -1.,
                    y: -1.,
                    buttons: 0,
                },
                |(x, y, buttons)| scene_ffi::PointerSample {
                    x: x * width as f32,
                    y: (1.0 - y) * height as f32,
                    buttons,
                },
            )
        };
        let pointer = output_pointer(frame.mouse);
        let samples: Vec<_> = frame
            .pointer_samples
            .iter()
            .copied()
            .map(output_pointer)
            .collect();
        let mut update = Frame {
            generation: frame.generation,
            time: frame.time,
            delta_time: frame.delta,
            daytime: frame.wall.daytime(),
            unix_time_ms: frame.wall.unix_time_ms(),
            bands: frame.bands,
            mouse_x: pointer.x,
            mouse_y: pointer.y,
            mouse_buttons: pointer.buttons,
            pointer_samples: &samples,
            ..Default::default()
        };
        if let Some(media) = &frame.media {
            media.apply_to(&mut update);
        }
        self.scene.update(proof, &update)?;
        // Match the legacy Wayland Scene orientation before compositing or cropping.
        unsafe {
            self.scene
                .render_fbo(proof, self.target.framebuffer(), true)?;
        }
        Ok(self.target.size() == size)
    }
}
impl WallpaperSlot {
    fn texture(&self) -> Option<super::compositor::TextureView<'_>> {
        match self {
            Self::Scene(slot) => Some(slot.target.texture().view()),
            Self::RustScene(slot) => Some(slot.target.texture().view()),
            Self::Web(web) => Some(web.texture.view()),
            Self::Video(slot) => slot.texture(),
        }
    }
    fn layer(&self, source: CompositionLayer) -> Option<super::compositor::Layer<'_>> {
        Some(super::compositor::Layer {
            texture: self.texture()?,
            opacity: source.opacity,
            scale: match self {
                Self::Video(video) => video.uv_scale(source.canvas),
                _ => [1., 1.],
            },
            crop: source.crop,
        })
    }
    fn release(self, proof: &RenderContext<'_>) {
        match self {
            Self::Scene(mut slot) => {
                if slot.scene.stop(proof).is_err() {
                    fatal_scene();
                }
                slot.target.release(proof);
            }
            Self::RustScene(slot) => {
                slot.image.release(proof);
                slot.target.release(proof);
            }
            Self::Web(web) => web.texture.release(proof),
            Self::Video(slot) => slot.release(proof),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WebUpload {
    Uploaded,
    Retained,
    NeedsFull,
}
pub(super) struct SessionAttachError {
    pub error: Box<dyn std::error::Error + Send + Sync>,
    pub cleanup: Option<CleanupReceipt>,
}

pub(super) struct SceneSessionResources<'a> {
    pub outgoing: Option<wallpaperengine_runtime::session::SessionId>,
    pub audio: Option<&'a super::scene_audio::Bridge>,
    pub evaluation: super::scene_evaluation::PreparedEvaluation,
    pub canvas: BufferSize,
}
pub(super) type ScenePointer = Option<(f32, f32, u32)>;

#[derive(Clone)]
pub(super) struct SceneFrame {
    pub session: wallpaperengine_runtime::session::SessionId,
    pub generation: u64,
    pub time: f32,
    pub delta: f32,
    pub mix: wallpaperengine_runtime::session::Mix,
    pub preserve_resize: bool,
    pub web_render_scale: wallpaperengine_protocol::WebRenderScale,
    /// Keep the attached target without evaluating SceneScript or advancing animation.
    pub paused: bool,
    pub audio_suppressed: bool,
    pub wall: super::scene_clock::WallClockSnapshot,
    pub bands: scene_ffi::AudioBands,
    /// Top-left-origin normalized canvas position and left/right button mask.
    pub mouse: ScenePointer,
    pub pointer_samples: std::collections::VecDeque<ScenePointer>,
    pub media: Option<std::rc::Rc<scene_ffi::media::Snapshot>>,
}
#[derive(Default)]
pub(super) struct FrameReport {
    pub failed: Vec<(SessionId, String)>,
    pub current_size: Vec<wallpaperengine_runtime::session::SessionId>,
    pub deferred_resize: Vec<(SessionId, String)>,
}
impl FrameReport {
    fn defer_resize(
        &mut self,
        session: SessionId,
        preserve: bool,
        error: &(dyn std::error::Error + 'static),
    ) -> bool {
        if preserve && error.is::<wallpaperengine_scene::BudgetError>() {
            self.deferred_resize.push((session, error.to_string()));
            return true;
        }
        false
    }
    fn record(&mut self, session: SessionId, result: Result<bool>) -> Result<()> {
        match result {
            Ok(true) => self.current_size.push(session),
            Ok(false) => (),
            Err(error) if error.is::<wallpaperengine_platform::wayland::ContextLost>() => {
                return Err(error);
            }
            Err(error) => self.failed.push((session, error.to_string())),
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct CompositionLayer {
    pub session: SessionId,
    pub opacity: f32,
    pub canvas: BufferSize,
    pub crop: [f32; 4],
}

impl SceneFrame {
    pub(super) fn composition_layer(&self, canvas: BufferSize, crop: [f32; 4]) -> CompositionLayer {
        CompositionLayer {
            session: self.session,
            opacity: self.mix.opacity,
            canvas,
            crop,
        }
    }
}
impl SceneCollection {
    fn new(scenes: Vec<OwnedScene>) -> Self {
        Self {
            scenes,
            scene_textures: Default::default(),
            slots: Default::default(),
            compositor: None,
            window_buffers: Default::default(),
            video_cleanup: Default::default(),
        }
    }
}
impl GpuResources for SceneCollection {
    fn release(mut self, proof: RenderContext<'_>) {
        for (_, writer) in std::mem::take(&mut self.window_buffers).into_values() {
            writer
                .release(&proof)
                .expect("release Xwayland window buffer");
        }
        for scene in &mut self.scenes {
            if scene.stop(&proof).is_err() {
                fatal_scene();
            }
        }
        for (_, slot) in std::mem::take(&mut self.slots) {
            slot.release(&proof);
        }
        for cleanup in self.video_cleanup.values() {
            assert!(
                cleanup
                    .poll_gpu(&proof)
                    .expect("release retired Video renderers")
            );
        }
        if let Some(compositor) = self.compositor.take() {
            compositor.release(&proof);
        }
    }
    fn release_outputs(&mut self, proof: RenderContext<'_>, keys: &[OutputKey]) {
        let _ = keys;
        for scene in &mut self.scenes {
            if scene.native.is_some() && scene.binding.validate(&proof).is_err() {
                fatal_scene();
            }
        }
    }
    fn abandon(self) {
        for (_, writer) in self.window_buffers.into_values() {
            writer.abandon();
        }
        if self.scenes.iter().any(|s| s.native.is_some()) {
            fatal_scene();
        }
        for (_, slot) in self.slots {
            match slot {
                WallpaperSlot::Scene(_) => fatal_scene(),
                WallpaperSlot::RustScene(slot) => {
                    slot.image.abandon();
                    slot.target.abandon();
                }
                WallpaperSlot::Web(web) => web.texture.abandon(),
                WallpaperSlot::Video(_) => fatal_scene(),
            }
        }
        if let Some(compositor) = self.compositor {
            compositor.abandon();
        }
    }
}
/// Borrowed operations, never access to the native owner or its container.
pub struct SceneViews<'a>(&'a mut [OwnedScene]);
impl SceneViews<'_> {
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn scene(&mut self, index: usize) -> SceneView<'_> {
        SceneView(&mut self.0[index])
    }
}
pub struct SceneView<'a>(&'a mut OwnedScene);
impl SceneView<'_> {
    pub fn update(&mut self, p: &RenderContext<'_>, f: &Frame<'_>) -> Result<()> {
        self.0.update(p, f)
    }
    pub fn resize(&mut self, p: &RenderContext<'_>, w: u32, h: u32) -> Result<()> {
        self.0.resize(p, w, h)
    }
    pub fn set_property(
        &mut self,
        p: &RenderContext<'_>,
        name: Text<'_>,
        value: Text<'_>,
    ) -> Result<()> {
        self.0.set_property(p, name, value)
    }
    pub fn render_output(&mut self, p: &RenderContext<'_>, size: BufferSize) -> Result<()> {
        self.0.render_output(p, size)
    }
    /// # Safety
    /// FBO must be complete and of the configured extent in the current context.
    pub unsafe fn render_fbo(&mut self, p: &RenderContext<'_>, fbo: u32, flip: bool) -> Result<()> {
        unsafe { self.0.render_fbo(p, fbo, flip) }
    }
    pub fn stop(&mut self, p: &RenderContext<'_>) -> Result<()> {
        self.0.stop(p)
    }
}
impl SceneHost {
    pub(super) fn attach_video(
        &mut self,
        key: OutputKey,
        id: wallpaperengine_runtime::session::SessionId,
        prepared: wallpaperengine_media::PreparedVideo,
        cleanup: super::VideoCleanup,
        programs: super::video::VideoPrograms,
        presentation: wallpaperengine_protocol::PresentationOptions,
    ) -> Result<()> {
        let mut pending = Some(prepared);
        let result = self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("wallpaper collection absent")?;
            if collection.slots.contains_key(&id) || collection.video_cleanup.contains_key(&id) {
                return Err("Video slot already occupied".into());
            }
            collection.video_cleanup.insert(id, cleanup.clone());
            let video = super::OwnedVideo::attach_with_clamp(
                &proof,
                pending.take().unwrap(),
                cleanup.clone(),
                programs,
                presentation.clamp,
            )?;
            collection.slots.insert(
                id,
                WallpaperSlot::Video(Box::new(super::video_session::VideoSlot::new(
                    video,
                    presentation,
                ))),
            );
            Ok(())
        });
        if let Some(prepared) = pending {
            cleanup.push(prepared.shutdown());
        }
        result
    }

    pub(super) fn pump_video(&mut self, programs: &super::video::VideoPrograms) -> Result<()> {
        programs.pump(&mut self.host)
    }

    pub(super) fn set_scene_audio_gain(
        &mut self,
        key: OutputKey,
        id: SessionId,
        gain: f32,
    ) -> Result<()> {
        let trace = &mut self.av_trace;
        self.host.access_resources(key, |proof, collection| {
            let slot = match collection.and_then(|c| c.slots.get_mut(&id)) {
                Some(WallpaperSlot::Scene(slot)) => slot,
                Some(WallpaperSlot::RustScene(_)) => return Ok(()),
                _ => return Err("Scene audio slot absent".into()),
            };
            let result = slot.scene.set_gain(&proof, gain);
            if let Some(trace) = trace {
                trace.record("scene_audio_control", || serde_json::json!({"session": format!("{id:?}"), "gain": gain, "accepted": result.is_ok()}));
            }
            result
        })
    }

    pub(super) fn set_scene_audio_paused(
        &mut self,
        key: OutputKey,
        id: SessionId,
        paused: bool,
    ) -> Result<()> {
        self.host.access_resources(key, |proof, collection| {
            if let Some(WallpaperSlot::Scene(slot)) = collection.and_then(|c| c.slots.get_mut(&id))
            {
                slot.scene.set_audio_paused(&proof, paused)?;
            }
            Ok(())
        })
    }

    pub(super) fn can_replace_video_asset(&self, key: OutputKey, id: SessionId) -> bool {
        self.host
            .configured_resources(key)
            .and_then(|(collection, _)| collection.slots.get(&id))
            .is_some_and(
                |slot| matches!(slot, WallpaperSlot::Video(video) if video.can_replace_asset()),
            )
    }

    pub(super) fn replace_video_asset(
        &mut self,
        key: OutputKey,
        id: SessionId,
        source: super::video::proxy_job::PreparedSource,
    ) -> Result<()> {
        self.host.access_resources(key, |proof, collection| {
            let Some(WallpaperSlot::Video(video)) = collection.and_then(|c| c.slots.get_mut(&id))
            else {
                return Err("Video replacement slot absent".into());
            };
            video.replace_asset(&proof, source)
        })
    }

    pub(super) fn update_video_controls(
        &mut self,
        key: OutputKey,
        id: SessionId,
        playback: super::video_session::Playback,
    ) -> Result<()> {
        self.host.access_resources(key, |proof, collection| {
            let Some(WallpaperSlot::Video(video)) = collection.and_then(|c| c.slots.get_mut(&id))
            else {
                return Err("Video controls slot absent".into());
            };
            video.update_controls(&proof, playback).map(|_| ())
        })
    }

    pub(super) fn update_video(
        &mut self,
        key: OutputKey,
        id: wallpaperengine_runtime::session::SessionId,
        playback: super::video_session::Playback,
        size: BufferSize,
        budget: &Budget,
    ) -> Result<super::video_session::VideoUpdate> {
        if let Some((collection, generation)) = self.host.configured_resources(key)
            && let Some(WallpaperSlot::Video(video)) = collection.slots.get(&id)
            && let Some(update) = video.idle_update(generation, size, &playback)
        {
            return Ok(update);
        }
        let trace = &mut self.av_trace;
        self.host
            .access_framebuffer_resources(key, |proof, collection| {
                let slot = collection.and_then(|c| c.slots.get_mut(&id));
                let Some(WallpaperSlot::Video(video)) = slot else {
                    return Err("Video slot absent".into());
                };
                let previous = video.decode_extent();
                let update = video.update(&proof, size, playback, budget)?;
                if let Some(trace) = trace
                    && let Some(extent) = video.decode_extent()
                    && Some(extent) != previous
                {
                    trace.record(
                        "video_decode_extent",
                        || serde_json::json!({"session": id.get(), "pixels": extent}),
                    );
                }
                Ok(update)
            })
    }

    pub(super) fn poll_video_cleanup(
        &mut self,
        id: wallpaperengine_runtime::session::SessionId,
    ) -> Result<()> {
        self.host.access_group_resources(|proof, collection| {
            if let Some(cleanup) = collection.video_cleanup.get(&id)
                && cleanup.poll_gpu(&proof)?
            {
                collection.video_cleanup.remove(&id);
            }
            Ok(())
        })?;
        Ok(())
    }

    pub(super) fn report_video_presented(
        &mut self,
        key: OutputKey,
        frames: &[SceneFrame],
        current_size: &[wallpaperengine_runtime::session::SessionId],
    ) -> Result<()> {
        self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("wallpaper collection absent")?;
            for frame in frames.iter().filter(|frame| frame.mix.opacity > 0.) {
                if let Some(WallpaperSlot::Video(video)) = collection.slots.get_mut(&frame.session)
                {
                    video.presented(&proof, current_size.contains(&frame.session))?;
                }
            }
            Ok(())
        })
    }

    pub(super) fn report_reassignment_video_presented(
        &mut self,
        key: OutputKey,
        outgoing: CompositionLayer,
    ) -> Result<()> {
        self.host.access_resources(key, |proof, collection| {
            if let Some(WallpaperSlot::Video(video)) =
                collection.and_then(|collection| collection.slots.get_mut(&outgoing.session))
            {
                video.presented(&proof, video.current_size(outgoing.canvas))?;
            }
            Ok(())
        })
    }

    pub(super) fn video_gain_accepted(
        &mut self,
        key: OutputKey,
        id: wallpaperengine_runtime::session::SessionId,
        volume: u8,
        gain: f32,
        muted: bool,
    ) -> Result<bool> {
        self.host.access_resources(key, |_, collection| {
            match collection.and_then(|c| c.slots.get(&id)) {
                Some(WallpaperSlot::Video(video)) => Ok(video.gain_accepted(volume, gain, muted)),
                _ => Err("Video slot absent".into()),
            }
        })
    }

    pub(super) fn set_av_trace(&mut self, trace: Option<super::scene_backend::av_trace::AvTrace>) {
        self.av_trace = trace;
    }

    pub(super) fn set_session_properties(
        &mut self,
        key: OutputKey,
        id: wallpaperengine_runtime::session::SessionId,
        properties: &[wallpaperengine_protocol::RawProperty],
    ) -> Result<bool> {
        self.host.access_resources(key, |proof, collection| {
            match collection.and_then(|collection| collection.slots.get_mut(&id)) {
                Some(WallpaperSlot::Scene(slot)) => {
                    let values = properties
                        .iter()
                        .map(|property| {
                            Ok((
                                Text::new(property.name.as_str())?,
                                Text::new(&property.value)?,
                            ))
                        })
                        .collect::<std::result::Result<Vec<_>, scene_ffi::Error>>()?;
                    slot.scene.set_properties(&proof, &values).map(|()| true)
                }
                Some(WallpaperSlot::RustScene(slot)) => {
                    let changed = slot.image.set_properties(properties)?;
                    slot.dirty |= changed;
                    Ok(changed)
                }
                _ => Err("Scene slot absent".into()),
            }
        })
    }

    pub(super) fn stop_session(
        &mut self,
        id: wallpaperengine_runtime::session::SessionId,
    ) -> Result<()> {
        self.host.access_group_resources(|proof, collection| {
            if let Some(slot) = collection.slots.remove(&id) {
                slot.release(&proof);
            }
            Ok(())
        })?;
        Ok(())
    }
    /// CEF needs a new connection to the same compositor. Use the renderer's
    /// connected socket, including when Wayland was opened using an inherited FD.
    pub(super) fn web_dma_display(&self) -> Option<std::path::PathBuf> {
        use std::os::unix::{fs::FileTypeExt, net::UnixStream};

        if !self.host.supports_web_dmabuf() {
            return None;
        }
        let connection = UnixStream::from(self.host.connection_fd().try_clone_to_owned().ok()?);
        let address = connection.peer_addr().ok()?;
        let path = address.as_pathname()?;
        (path.is_absolute() && path.metadata().ok()?.file_type().is_socket())
            .then(|| path.to_owned())
    }

    /// Upload a parent-owned frame after the caller has checked its generation.
    /// A resize charges the new texture while preserving the previous image.
    pub(super) fn upload_web(
        &mut self,
        key: OutputKey,
        id: wallpaperengine_runtime::session::SessionId,
        frame: &wallpaperengine_media::web::Frame,
        budget: &Budget,
    ) -> Result<WebUpload> {
        use super::compositor::WebTexture;
        use std::collections::btree_map::Entry;
        self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("wallpaper collection absent")?;
            match collection.slots.entry(id) {
                Entry::Occupied(mut entry) => {
                    let WallpaperSlot::Web(web) = entry.get_mut() else {
                        return Err("cannot upload Web frame into a Scene slot".into());
                    };
                    let extent = frame.extent();
                    if web.is_shared()
                        && web.texture.pixels()
                            == (
                                i32::try_from(extent.width())?,
                                i32::try_from(extent.height())?,
                            )
                    {
                        web.update(&proof, frame)?;
                    } else {
                        let next = match WebTexture::new(&proof, frame, budget) {
                            Ok(next) => next,
                            Err(error) if error.is::<wallpaperengine_scene::BudgetError>() => {
                                return Ok(WebUpload::Retained);
                            }
                            Err(error) => return Err(error),
                        };
                        std::mem::replace(web, next).texture.release(&proof);
                    }
                }
                Entry::Vacant(entry) => {
                    entry.insert(WallpaperSlot::Web(WebTexture::new(&proof, frame, budget)?));
                }
            }
            Ok(WebUpload::Uploaded)
        })
    }
    pub(super) fn upload_web_dmabuf(
        &mut self,
        key: OutputKey,
        id: SessionId,
        paint: wallpaperengine_media::web::DmaPaint<'_>,
        budget: &Budget,
    ) -> Result<WebUpload> {
        use super::compositor::WebTexture;
        let extent = paint.extent();
        let pixels = (
            i32::try_from(extent.width())?,
            i32::try_from(extent.height())?,
        );
        let result = self
            .host
            .access_framebuffer_resources(key, |proof, collection| {
                let collection = collection.ok_or("wallpaper collection absent")?;
                if let Some(slot) = collection.slots.get_mut(&id) {
                    let WallpaperSlot::Web(web) = slot else {
                        return Err("cannot upload Web frame into a Scene slot".into());
                    };
                    if !web.is_shared() && web.texture.pixels() == pixels {
                        web.copy_dma(&proof, &paint)?;
                        return Ok(WebUpload::Uploaded);
                    }
                }
                let mut next = match WebTexture::dma_target(&proof, pixels, budget) {
                    Ok(next) => next,
                    Err(error) if error.is::<wallpaperengine_scene::BudgetError>() => {
                        return Ok(WebUpload::Retained);
                    }
                    Err(error) => return Err(error),
                };
                if let Err(error) = next.copy_dma(&proof, &paint) {
                    next.texture.release(&proof);
                    return Err(error);
                }
                if let Some(previous) = collection.slots.insert(id, WallpaperSlot::Web(next)) {
                    previous.release(&proof);
                }
                Ok(WebUpload::Uploaded)
            })?;
        if result == WebUpload::Uploaded {
            paint.release_after_copy()?;
        } else {
            paint.discard()?;
        }
        Ok(result)
    }

    pub(super) fn upload_web_patch(
        &mut self,
        key: OutputKey,
        id: SessionId,
        patch: &wallpaperengine_media::web::FramePatch,
    ) -> Result<WebUpload> {
        self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("wallpaper collection absent")?;
            if let Some(WallpaperSlot::Web(web)) = collection.slots.get_mut(&id)
                && web.update_patch(&proof, patch)?
            {
                return Ok(WebUpload::Uploaded);
            }
            Ok(WebUpload::NeedsFull)
        })
    }

    pub(super) fn upload_web_mapped(
        &mut self,
        key: OutputKey,
        id: SessionId,
        frame: &wallpaperengine_media::web::MappedFrame,
    ) -> Result<WebUpload> {
        self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("wallpaper collection absent")?;
            if let Some(WallpaperSlot::Web(web)) = collection.slots.get_mut(&id)
                && web.update_mapped(&proof, frame)?
            {
                return Ok(WebUpload::Uploaded);
            }
            Ok(WebUpload::NeedsFull)
        })
    }
    pub(super) fn render_sessions(
        &mut self,
        key: OutputKey,
        frames: &[SceneFrame],
        size: BufferSize,
        budget: &Budget,
    ) -> Result<FrameReport> {
        let av_trace = &mut self.av_trace;
        self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("wallpaper collection absent")?;
            let mut report = FrameReport::default();
            // Apply Scene gains before drawing any native Scene. Web gains
            // use the same Mix through the independent playback worker.
            for frame in frames {
                if let Some(WallpaperSlot::Scene(slot)) = collection.slots.get_mut(&frame.session) {
                    let result = slot.scene.set_gain(&proof, frame.mix.gain);
                    if let Some(trace) = av_trace {
                        trace.record("scene_setter", || {
                            serde_json::json!({
                                "session": format_args!("{:?}", frame.session).to_string(),
                                "generation": slot.scene.generation,
                                "gain": frame.mix.gain,
                                "enabled": slot.scene.audio_enabled,
                                "accepted": result.is_ok(),
                            })
                        });
                    }
                    report.record(frame.session, result.map(|()| false))?;
                }
            }
            for frame in frames {
                let Some(slot) = collection.slots.get_mut(&frame.session) else {
                    continue;
                };
                if report
                    .failed
                    .iter()
                    .any(|(session, _)| *session == frame.session)
                {
                    continue;
                }
                let result = match slot {
                    WallpaperSlot::Scene(slot) => {
                        // Keep the outgoing final image for compositing and rollback.
                        // Its intermediate targets can be recreated when it runs again.
                        let outgoing = matches!(frames, [old, new]
                            if frame.session == old.session
                                && (slot.targets_trimmed || new.mix.opacity > 0.0));
                        if outgoing {
                            if !slot.targets_trimmed {
                                slot.scene.trim_render_targets(&proof)?;
                                slot.targets_trimmed = true;
                            }
                            // The compositor samples normalized UVs, so the
                            // retained image remains usable on a resized canvas.
                            Ok(true)
                        } else {
                            slot.targets_trimmed = false;
                            slot.render(&proof, size, frame, budget, &mut report)
                        }
                    }
                    WallpaperSlot::RustScene(slot) => {
                        slot.render(&proof, size, budget, frame, &mut report)
                    }
                    WallpaperSlot::Web(web) => Ok(web.texture.pixels()
                        == (
                            frame.web_render_scale.scale_dimension(size.pixels.0 as u32) as i32,
                            frame.web_render_scale.scale_dimension(size.pixels.1 as u32) as i32,
                        )),
                    WallpaperSlot::Video(video) => Ok(video.current_size(size)),
                };
                report.record(frame.session, result)?;
            }
            if let [old, new] = frames {
                if report
                    .failed
                    .iter()
                    .any(|(session, _)| *session == new.session)
                    && !report
                        .failed
                        .iter()
                        .any(|(session, _)| *session == old.session)
                {
                    if let Some(WallpaperSlot::Scene(slot)) = collection.slots.get_mut(&old.session)
                    {
                        let gain =
                            if old.audio_suppressed || old.mix.gain == 0.0 && new.mix.gain == 0.0 {
                                0.0
                            } else {
                                1.0
                            };
                        slot.scene.set_gain(&proof, gain)?;
                    }
                    if let Some(WallpaperSlot::Scene(slot)) = collection.slots.get_mut(&new.session)
                    {
                        slot.scene.set_gain(&proof, 0.0)?;
                    }
                }
            }
            Ok(report)
        })
    }
    #[cfg(test)]
    pub(super) fn composite(
        &mut self,
        key: OutputKey,
        frames: &[SceneFrame],
        canvas: BufferSize,
        crop: [f32; 4],
        read_pixel: bool,
    ) -> Result<Option<[u8; 4]>> {
        self.composite_layers(
            key,
            frames
                .iter()
                .map(|frame| frame.composition_layer(canvas, crop)),
            read_pixel,
        )
    }

    pub(super) fn composite_layers(
        &mut self,
        key: OutputKey,
        layers: impl IntoIterator<Item = CompositionLayer>,
        read_pixel: bool,
    ) -> Result<Option<[u8; 4]>> {
        use glow::HasContext;
        self.host.render(key, |proof, collection, size| {
            let collection = collection.ok_or("wallpaper collection absent")?;
            let layers: Vec<_> = layers
                .into_iter()
                .filter_map(|layer| {
                    collection
                        .slots
                        .get(&layer.session)
                        .and_then(|slot| slot.layer(layer))
                })
                .collect();
            collection
                .compositor
                .as_mut()
                .ok_or("compositor not ready")?
                .draw(&proof, size, &layers, None)?;
            if read_pixel {
                let mut pixel = [0; 4];
                unsafe {
                    proof.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                    proof.read_pixels(
                        size.pixels.0 / 2,
                        size.pixels.1 / 2,
                        1,
                        1,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::Slice(Some(&mut pixel)),
                    );
                }
                return Ok(Some(pixel));
            }
            Ok(None)
        })
    }
    pub(super) fn read_capture(
        &mut self,
        key: OutputKey,
        id: wallpaperengine_runtime::session::SessionId,
        canvas: BufferSize,
        cpu: &Budget,
        gpu: &Budget,
    ) -> Result<CapturePixels> {
        self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("capture collection missing")?;
            let slot = collection.slots.get(&id).ok_or("capture texture missing")?;
            if let WallpaperSlot::Web(web) = slot
                && web.texture.pixels() != canvas.pixels
            {
                return resize_web_capture(web.texture.view().read_rgba(&proof, cpu)?, canvas);
            }
            if let WallpaperSlot::Video(video) = slot
                && let Some(size) = video.target_size()
                && (video.uv_scale(size) != [1., 1.]
                    || video
                        .texture()
                        .is_some_and(|texture| texture.pixels != size.pixels))
            {
                let layer = slot
                    .layer(CompositionLayer {
                        session: id,
                        opacity: 1.,
                        canvas: size,
                        crop: [0., 0., 1., 1.],
                    })
                    .ok_or("capture texture missing")?;
                let compositor = collection
                    .compositor
                    .as_mut()
                    .ok_or("compositor not ready")?;
                let target = super::compositor::Target::new(&proof, size, gpu)?;
                let result = compositor
                    .draw(&proof, size, &[layer], Some(target.name()))
                    .and_then(|()| target.texture().view().read_rgba(&proof, cpu));
                if result.as_ref().is_err_and(|error| {
                    error.is::<wallpaperengine_platform::wayland::ContextLost>()
                }) {
                    target.abandon();
                } else {
                    target.release(&proof);
                }
                result
            } else {
                slot.texture()
                    .ok_or("capture texture missing")?
                    .read_rgba(&proof, cpu)
            }
        })
    }

    pub(super) fn publish_window_frame(
        &mut self,
        key: OutputKey,
        writer_id: SessionId,
        frames: &[SceneFrame],
        size: BufferSize,
        gpu: &Budget,
    ) -> Result<wallpaperengine_platform::xwayland_window::Frame> {
        let extent = Extent::new(size.logical.0, size.logical.1)?;
        self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("wallpaper collection absent")?;
            let layers = frames
                .iter()
                .map(|frame| {
                    collection
                        .slots
                        .get(&frame.session)
                        .and_then(|slot| {
                            slot.layer(frame.composition_layer(size, [0., 0., 1., 1.]))
                        })
                        .ok_or("window texture missing")
                })
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let buffers = &mut collection.window_buffers;
            if buffers
                .get(&writer_id)
                .is_none_or(|(previous, _)| *previous != extent)
            {
                let next = FrameWriter::new(&proof, extent, gpu)?;
                if let Some((_, old)) = buffers.insert(writer_id, (extent, next)) {
                    old.release(&proof)?;
                }
            }
            let (_, writer) = buffers.get_mut(&writer_id).unwrap();
            let target = writer.framebuffer(&proof)?;
            collection
                .compositor
                .as_mut()
                .ok_or("compositor not ready")?
                .draw(&proof, size, &layers, Some(target))?;
            writer.publish(&proof)
        })
    }

    pub(super) fn acknowledge_window_frame(
        &mut self,
        key: OutputKey,
        session: SessionId,
        fence: ReleaseFence,
    ) -> Result<()> {
        self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("wallpaper collection absent")?;
            let (_, writer) = collection
                .window_buffers
                .get_mut(&session)
                .ok_or("window buffer missing")?;
            writer.wait_release(&proof, fence)?;
            Ok(())
        })
    }

    pub(super) fn report_window_videos_presented(
        &mut self,
        key: OutputKey,
        ids: &[SessionId],
        size: BufferSize,
    ) -> Result<Vec<SessionId>> {
        self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("wallpaper collection absent")?;
            let mut current = Vec::with_capacity(ids.len());
            for id in ids {
                let is_current = match collection.slots.get_mut(id) {
                    Some(WallpaperSlot::Video(video)) => {
                        let is_current = video.current_size(size);
                        video.presented(&proof, is_current)?;
                        is_current
                    }
                    Some(WallpaperSlot::Scene(slot)) if slot.targets_trimmed => true,
                    Some(slot) => slot
                        .texture()
                        .is_some_and(|texture| texture.pixels == size.pixels),
                    None => false,
                };
                if is_current {
                    current.push(*id);
                }
            }
            Ok(current)
        })
    }

    pub(super) fn release_window_buffer(&mut self, writer_id: SessionId) -> Result<()> {
        self.host.access_group_resources(|proof, collection| {
            if let Some((_, writer)) = collection.window_buffers.remove(&writer_id) {
                writer.release(&proof)?;
            }
            Ok(())
        })?;
        Ok(())
    }
    pub(super) fn install_empty(&mut self, key: OutputKey) -> Result<()> {
        self.host
            .install_resources(key, |_| Ok(SceneCollection::new(Vec::new())))
    }
    pub(super) fn request_program(
        &mut self,
        artifact: Arc<ProgramArtifact>,
    ) -> Result<ProgramRequest> {
        self.host.request_program(artifact)
    }
    pub(super) fn install_compositor(
        &mut self,
        key: OutputKey,
        lease: ProgramLease,
        budget: &Budget,
    ) -> Result<()> {
        self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("Scene collection absent")?;
            if collection.compositor.is_some() {
                return Err("compositor already installed".into());
            }
            collection.compositor =
                Some(super::compositor::Compositor::new(&proof, lease, budget)?);
            Ok(())
        })
    }
    pub(super) fn attach_rust_scene(
        &mut self,
        key: OutputKey,
        id: SessionId,
        prepared: super::rust_scene::PreparedRustScene,
        leases: Vec<ProgramLease>,
        size: BufferSize,
        gpu: &Budget,
    ) -> Result<()> {
        self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("Scene collection absent")?;
            if collection.slots.contains_key(&id) {
                return Err("wallpaper slot is already occupied".into());
            }
            let target = super::compositor::Target::new(&proof, size, gpu)?;
            let context_lost = |error: &(dyn std::error::Error + Send + Sync + 'static)| {
                error.is::<wallpaperengine_platform::wayland::ContextLost>()
            };
            let mut image = match super::rust_scene::RustScene::new(
                &proof,
                prepared,
                leases,
                &mut collection.scene_textures,
                gpu,
            ) {
                Ok(image) => image,
                Err(error) => {
                    if context_lost(error.as_ref()) {
                        target.abandon();
                    } else {
                        target.release(&proof);
                    }
                    return Err(error);
                }
            };
            if let Err(error) = image.draw(&proof, &target) {
                if context_lost(error.as_ref()) {
                    image.abandon();
                    target.abandon();
                } else {
                    image.release(&proof);
                    target.release(&proof);
                }
                return Err(error);
            }
            collection.slots.insert(
                id,
                WallpaperSlot::RustScene(Box::new(RustSceneSlot {
                    image,
                    dirty: false,
                    target,
                })),
            );
            Ok(())
        })
    }

    pub(super) fn attach_session(
        &mut self,
        key: OutputKey,
        id: wallpaperengine_runtime::session::SessionId,
        attachment: SceneAttachment<'_>,
        options: &Options<'_>,
        budget: &Budget,
        resources: SceneSessionResources<'_>,
    ) -> std::result::Result<(), SessionAttachError> {
        let validity = attachment.ready.request_validity();
        let mut pending = Some(attachment);
        let mut cleanup = None;
        let result = self.host.access_resources(key, |proof, collection| {
            let collection = collection.ok_or("Scene collection absent")?;
            if collection.slots.contains_key(&id) {
                return Err("wallpaper slot is already occupied".into());
            }
            // Trim before allocating the incoming target, including zero-duration
            // replacements. A failed attach leaves the outgoing target usable.
            if let Some(outgoing) = resources.outgoing
                && let Some(WallpaperSlot::Scene(old)) = collection.slots.get_mut(&outgoing)
                && !old.targets_trimmed
            {
                old.scene.trim_render_targets(&proof)?;
                old.targets_trimmed = true;
            }
            let size = resources.canvas;
            let target = super::compositor::Target::new(&proof, size, budget)?;
            let options = Options {
                width: size.pixels.0 as u32,
                height: size.pixels.1 as u32,
                ..options.clone()
            };
            let mut scene = match pending
                .take()
                .unwrap()
                .attach(&proof, &options, resources.audio)
            {
                Ok(scene) => scene,
                Err(error) => {
                    // Failed native construction must not leave sticky flags for
                    // the healthy Scene's next update or compositor pass.
                    let _ = scene_gl_result(&proof);
                    target.release(&proof);
                    cleanup = Some(error.cleanup);
                    return Err(error.error);
                }
            };
            let first = (|| -> Result<()> {
                scene_gl_result(&proof)?;
                scene.set_evaluator(&proof, resources.evaluation)?;
                scene.set_gain(&proof, 0.0)?;
                target.begin_scene(&proof)?;
                scene.update(
                    &proof,
                    &Frame {
                        generation: options.generation,
                        daytime: options.initial_daytime,
                        unix_time_ms: options.unix_time_ms,
                        ..Default::default()
                    },
                )?;
                unsafe {
                    scene.render_fbo(&proof, target.framebuffer(), true)?;
                }
                validity.check_current()?;
                Ok(())
            })();
            if let Err(error) = first {
                if scene.stop(&proof).is_err() {
                    fatal_scene();
                }
                target.release(&proof);
                return Err(error);
            }
            collection.slots.insert(
                id,
                WallpaperSlot::Scene(Box::new(SceneSlot {
                    scene,
                    target,
                    targets_trimmed: false,
                })),
            );
            Ok(())
        });
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                if let Some(pending) = pending {
                    cleanup = Some(pending.cancel());
                }
                // Successful native attach consumed all CPU owners synchronously.
                Err(SessionAttachError { error, cleanup })
            }
        }
    }
    pub fn connect(fps: u32) -> Result<Self> {
        Ok(Self {
            host: WaylandHost::connect(fps)?,
            av_trace: None,
        })
    }
    pub fn output_names(&self) -> Vec<String> {
        self.host
            .outputs()
            .into_iter()
            .filter_map(|o| o.name)
            .collect()
    }
    pub(super) fn validate_layer(
        &self,
        layer: wallpaperengine_platform::wayland::Layer,
    ) -> Result<()> {
        self.host.validate_layer(layer)
    }
    pub(super) fn set_layer(
        &mut self,
        key: OutputKey,
        layer: wallpaperengine_platform::wayland::Layer,
    ) -> Result<()> {
        self.host.set_layer(key, layer)
    }
    pub(super) fn desktop_idle(&self) -> bool {
        self.host.desktop_idle()
    }
    pub(super) fn fullscreen_unavailable_reason(&self) -> Option<&str> {
        self.host.fullscreen_unavailable_reason()
    }
    pub(super) fn fullscreen_pause_requested(&self, only_active: bool, ignored: &[String]) -> bool {
        self.host.fullscreen_pause_requested(only_active, ignored)
    }
    pub(super) fn fullscreen_pause_on_outputs(
        &self,
        only_active: bool,
        ignored: &[String],
        outputs: &[String],
    ) -> bool {
        self.host
            .fullscreen_pause_on_outputs(only_active, ignored, outputs)
    }
    pub fn open_output(&mut self, name: &str) -> Result<OutputKey> {
        self.host.open_output(name)
    }
    pub(super) fn open_offscreen(&mut self) -> Result<OutputKey> {
        self.host.open_offscreen()
    }
    pub fn open_smoke(&mut self, name: &str, size: (u32, u32)) -> Result<OutputKey> {
        self.host.open_smoke(name, size)
    }
    pub fn snapshot(&self, key: OutputKey) -> Option<&wallpaperengine_platform::wayland::Output> {
        self.host.snapshot(key)
    }
    pub fn take_pointer_input(
        &mut self,
        key: OutputKey,
    ) -> Vec<wallpaperengine_platform::wayland::PointerInput> {
        self.host.take_pointer_input(key)
    }
    pub fn poll_events(&mut self) -> Result<Vec<wallpaperengine_platform::wayland::Event>> {
        self.host.poll_events()
    }

    pub(super) fn dispatch_revision(&self) -> u64 {
        self.host.dispatch_revision()
    }

    pub(super) fn wait_for_activity(
        &mut self,
        notification: std::os::fd::BorrowedFd<'_>,
        previous_dispatch: Option<u64>,
        deadline: Option<std::time::Instant>,
        frame_sources: &[std::os::fd::BorrowedFd<'_>],
    ) -> Result<Option<bool>> {
        if self.host.has_pending_program_work() {
            return Ok(None);
        }
        if previous_dispatch.is_some_and(|revision| revision != self.host.dispatch_revision()) {
            // A later route may have dispatched events for one already processed.
            return Ok(Some(false));
        }
        self.host
            .wait_for_activity(notification, frame_sources, deadline)
            .map(Some)
    }

    pub(super) fn frame_deadline(&self, surface: OutputKey) -> Option<std::time::Instant> {
        self.host.frame_deadline(surface)
    }
    pub fn ready_outputs(&self) -> Vec<OutputKey> {
        self.host.ready_outputs()
    }
    pub fn graphics_info(&mut self, key: OutputKey) -> Result<String> {
        self.host.graphics_info(key)
    }
    /// Query the GPU backing this wallpaper, including allocations by other
    /// applications. Never create a drawable or context just to take a sample.
    pub(super) fn free_vram_mib(&mut self) -> Option<u32> {
        use glow::HasContext;
        const GPU_MEMORY_INFO_CURRENT_AVAILABLE_VIDMEM_NVX: u32 = 0x9049;
        // The last drawable can be out of date after a scale change while
        // suspended. Sampling must still work before another frame is drawn.
        self.host
            .access_group_resources(|proof, _| {
                if !proof
                    .supported_extensions()
                    .contains("GL_NVX_gpu_memory_info")
                {
                    return Ok(None);
                }
                // glGetIntegerv leaves the destination unchanged on error.
                // Keep that distinct from a successful reading of zero KiB.
                let mut kib = [-1];
                unsafe {
                    proof.get_parameter_i32_slice(
                        GPU_MEMORY_INFO_CURRENT_AVAILABLE_VIDMEM_NVX,
                        &mut kib,
                    );
                }
                scene_gl_result(&proof)?;
                Ok(u32::try_from(kib[0]).ok().map(|n| n / 1024))
            })
            .ok()?
            .flatten()
    }
    pub fn generation(&self) -> Option<u64> {
        self.host.generation()
    }
    pub fn set_program_gpu_budget(&mut self, budget: Budget) -> Result<()> {
        self.host.set_program_gpu_budget(budget)
    }
    pub(super) fn set_program_wakeup(&mut self, wakeup: wallpaperengine_media::VideoWake) {
        self.host.set_program_wakeup(Some(wakeup));
    }
    pub fn configure_program_cache(
        &mut self,
        limits: wallpaperengine_platform::gpu_cache::CacheLimits,
    ) -> Result<()> {
        self.host.configure_program_cache(limits)
    }
    pub fn program_cache_stats(&self) -> wallpaperengine_platform::gpu_cache::CacheStats {
        self.host.program_cache_stats()
    }
    pub fn poll_program_cache(&mut self) -> Result<()> {
        self.host.poll_program_cache()
    }
    pub fn resize_smoke(&mut self, key: OutputKey, size: (u32, u32)) -> Result<()> {
        self.host.resize_smoke(key, size)
    }
    pub fn close(&mut self, key: OutputKey) {
        self.host.close(key)
    }
    pub fn release_retired(&mut self) -> Result<()> {
        self.host.release_retired()
    }
    pub fn present(&mut self, key: OutputKey) -> Result<bool> {
        self.host.present(key)
    }
    pub(super) fn present_frame(
        &mut self,
        key: OutputKey,
        started: std::time::Instant,
        feedback: bool,
    ) -> Result<Option<wallpaperengine_platform::wayland::FrameSubmission>> {
        self.host.present_frame(key, started, feedback)
    }
    pub fn take_presentation_feedback(
        &mut self,
    ) -> wallpaperengine_platform::wayland::PresentationBatch {
        self.host.take_presentation_feedback()
    }
    /// Attach and retain all native owners inside this host. Failed partial
    /// construction is destroyed while this host context is still current.
    pub fn install(
        &mut self,
        key: OutputKey,
        attachments: Vec<SceneAttachment<'_>>,
        options: &Options<'_>,
    ) -> std::result::Result<(), SceneInstallError> {
        // Preserve every request identity before consuming any plan. Independent
        // tokens may have equal numeric generations and remain valid batch inputs.
        let validity: Vec<_> = attachments
            .iter()
            .map(|attachment| attachment.ready.request_validity())
            .collect();
        let mut pending = attachments.into_iter();
        let mut cleanup = Vec::new();
        let result = self.host.install_resources(key, |proof| {
            let mut scenes = Vec::with_capacity(pending.len());
            for attachment in pending.by_ref() {
                match attachment.attach(&proof, options, None) {
                    Ok(scene) => scenes.push(scene),
                    Err(error) => {
                        cleanup.push(error.cleanup);
                        // Already constructed scenes drop on the current host context.
                        return Err(error.error);
                    }
                }
            }
            // No native construction follows this final publication check. An
            // earlier member may have expired while a later member was built.
            // On failure, all scenes drop here with this host context current,
            // before any native guard or program lease can escape the batch.
            for request in &validity {
                request.check_current()?;
            }
            Ok(SceneCollection::new(scenes))
        });
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                cleanup.extend(pending.map(SceneAttachment::cancel));
                Err(SceneInstallError { error, cleanup })
            }
        }
    }
    pub fn access_resources<T>(
        &mut self,
        key: OutputKey,
        op: impl FnOnce(RenderContext<'_>, SceneViews<'_>) -> Result<T>,
    ) -> Result<T> {
        self.host.access_resources(key, |proof, scenes| {
            op(
                proof,
                SceneViews(&mut scenes.ok_or("Scenes not installed")?.scenes),
            )
        })
    }
    pub fn render<T>(
        &mut self,
        key: OutputKey,
        op: impl FnOnce(RenderContext<'_>, SceneViews<'_>, BufferSize) -> Result<T>,
    ) -> Result<T> {
        self.host.render(key, |proof, scenes, size| {
            op(
                proof,
                SceneViews(&mut scenes.ok_or("Scenes not installed")?.scenes),
                size,
            )
        })
    }
}

/// Wait for every unconsumed plan, including attachments skipped after failure,
/// before reporting a failed installation as fully reclaimed.
#[derive(Debug)]
pub struct SceneInstallError {
    pub error: Box<dyn std::error::Error + Send + Sync>,
    cleanup: Vec<CleanupReceipt>,
}
impl SceneInstallError {
    pub fn is_done(&self) -> bool {
        self.cleanup.iter().all(CleanupReceipt::is_done)
    }
}
impl std::fmt::Display for SceneInstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for SceneInstallError {}

#[cfg(test)]
mod web_gpu_tests;
