//! CPU preparation and completed-program borrowing. No synchronous compile fallback.
//! Attached sessions start at zero playback gain, even with audio enabled.
//! Call set_audio_gain from the host fade timeline to make them audible.
use crate::{Error, ErrorKind, NativeScene, OwnedScene, ResolverState, Text, raw};
use std::{
    ffi::{CStr, c_char, c_void},
    ptr,
    rc::Rc,
};

pub struct PlanOptions<'a> {
    pub generation: u64,
    pub project_directory: Text<'a>,
    pub assets_directory: Text<'a>,
    pub properties: &'a [(Text<'a>, Text<'a>)],
}

/// Immutable CPU snapshot. Owned inputs are copied by native create. There is
/// no asset resolver callback in plan ABI v1. Send/Sync allow CPU workers to
/// read/convert concurrently; consuming attach and Drop require exclusive ownership.
pub struct Plan {
    pub(crate) handle: *mut raw::Plan,
    mesh_storage: Option<Box<dyn Send + Sync>>,
}
impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plan")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}
// Native explicitly permits independent creation and concurrent immutable reads.
unsafe impl Send for Plan {}
unsafe impl Sync for Plan {}
impl Plan {
    pub fn create(options: &PlanOptions<'_>) -> Result<Self, Error> {
        Self::create_inner(options, None)
    }
    /// Prepare using the supplied LWMP v1 packet. Native borrows the bytes
    /// only for this call and owns the imported geometry thereafter.
    pub fn create_with_meshes(options: &PlanOptions<'_>, packet: &[u8]) -> Result<Self, Error> {
        Self::create_inner(options, Some(packet))
    }
    fn create_inner(options: &PlanOptions<'_>, packet: Option<&[u8]>) -> Result<Self, Error> {
        if options.properties.len() > 4096 {
            return Err(invalid("too many properties"));
        }
        let count =
            u32::try_from(options.properties.len()).map_err(|_| invalid("too many properties"))?;
        let mut properties = Vec::with_capacity(options.properties.len());
        for (name, value) in options.properties {
            properties.push(raw::PlanProperty {
                name: name.raw(),
                value: value.raw(),
            });
        }
        let input = raw::PlanOptions {
            struct_size: size_of::<raw::PlanOptions>() as u32,
            abi_version: raw::PLAN_VERSION,
            generation: options.generation,
            project_directory: options.project_directory.raw(),
            assets_directory: options.assets_directory.raw(),
            properties: properties.as_ptr(),
            property_count: count,
        };
        let mut plan = Self {
            handle: ptr::null_mut(),
            mesh_storage: None,
        };
        Error::from_status(unsafe {
            match packet {
                Some(packet) => raw::lwe_scene_plan_create_with_meshes_v1(
                    &input,
                    packet.as_ptr(),
                    packet.len(),
                    &mut plan.handle,
                ),
                None => raw::lwe_scene_plan_create(&input, &mut plan.handle),
            }
        })?;
        Ok(plan)
    }
    /// Keep the host accounting for imported mesh storage with the native
    /// plan and, after successful attachment, with the native Scene.
    pub fn retain_mesh_storage(&mut self, storage: impl Send + Sync + 'static) {
        assert!(self.mesh_storage.is_none());
        self.mesh_storage = Some(Box::new(storage));
    }
    pub fn count(&self) -> Result<u32, Error> {
        let mut count = 0;
        Error::from_status(unsafe { raw::lwe_scene_plan_count(self.handle, &mut count) })?;
        Ok(count)
    }
    pub fn variant(&self, index: u32) -> Result<String, Error> {
        copy_string(self.variant_size(index)?, |buffer| {
            self.copy_variant_into(index, buffer)
        })
    }
    /// Returns the required buffer size, including the trailing NUL.
    pub fn variant_size(&self, index: u32) -> Result<usize, Error> {
        self.copy_variant(index, None)
    }
    /// Copies the variant JSON and returns the bytes written, including the NUL.
    /// A short buffer is left unchanged.
    pub fn copy_variant_into(&self, index: u32, buffer: &mut [u8]) -> Result<usize, Error> {
        self.copy_variant(index, Some(buffer))
    }
    fn copy_variant(&self, index: u32, buffer: Option<&mut [u8]>) -> Result<usize, Error> {
        copy_bounded(buffer, |buffer, capacity, required| unsafe {
            raw::lwe_scene_plan_copy_variant(self.handle, index, buffer, capacity, required)
        })
    }
    pub fn convert(&self, index: u32) -> Result<Conversion, Error> {
        let mut conversion = Conversion {
            handle: ptr::null_mut(),
        };
        Error::from_status(unsafe {
            raw::lwe_scene_plan_convert(self.handle, index, &mut conversion.handle)
        })?;
        Ok(conversion)
    }
}
impl Drop for Plan {
    fn drop(&mut self) {
        unsafe {
            raw::lwe_scene_plan_destroy(&mut self.handle);
        }
    }
}
/// Owned immutable conversion artifact, independent of its source plan.
#[derive(Debug)]
pub struct Conversion {
    handle: *mut raw::Conversion,
}
unsafe impl Send for Conversion {}
unsafe impl Sync for Conversion {}
impl Conversion {
    pub fn copy(&self) -> Result<String, Error> {
        copy_string(self.copy_size()?, |buffer| self.copy_into(buffer))
    }
    /// Returns the required buffer size, including the trailing NUL.
    pub fn copy_size(&self) -> Result<usize, Error> {
        self.copy_bytes(None)
    }
    /// Copies the conversion JSON and returns the bytes written, including the
    /// NUL. A short buffer is left unchanged.
    pub fn copy_into(&self, buffer: &mut [u8]) -> Result<usize, Error> {
        self.copy_bytes(Some(buffer))
    }
    fn copy_bytes(&self, buffer: Option<&mut [u8]>) -> Result<usize, Error> {
        copy_bounded(buffer, |buffer, capacity, required| unsafe {
            raw::lwe_shader_conversion_copy(self.handle, buffer, capacity, required)
        })
    }
}
impl Drop for Conversion {
    fn drop(&mut self) {
        unsafe {
            raw::lwe_shader_conversion_destroy(&mut self.handle);
        }
    }
}
pub fn compiler_identity() -> Result<String, Error> {
    copy_string(compiler_identity_size()?, compiler_identity_into)
}
/// Returns the required compiler identity buffer size, including the NUL.
pub fn compiler_identity_size() -> Result<usize, Error> {
    copy_compiler_identity(None)
}
/// Copies the compiler identity and returns the bytes written, including the
/// NUL. A short buffer is left unchanged.
pub fn compiler_identity_into(buffer: &mut [u8]) -> Result<usize, Error> {
    copy_compiler_identity(Some(buffer))
}
fn copy_compiler_identity(buffer: Option<&mut [u8]>) -> Result<usize, Error> {
    copy_bounded(buffer, |buffer, capacity, required| unsafe {
        raw::lwe_shader_compiler_identity(buffer, capacity, required)
    })
}
fn invalid(message: &str) -> Error {
    Error {
        kind: ErrorKind::Native(raw::INVALID_ARGUMENT),
        message: message.as_bytes().to_vec(),
    }
}
fn copy_bounded(
    buffer: Option<&mut [u8]>,
    copy: impl FnOnce(*mut c_char, usize, *mut usize) -> i32,
) -> Result<usize, Error> {
    let (pointer, capacity) = buffer.map_or((ptr::null_mut(), 0), |buffer| {
        (buffer.as_mut_ptr().cast(), buffer.len())
    });
    let mut required = 0;
    Error::from_status(copy(pointer, capacity, &mut required))?;
    if required == 0 || (!pointer.is_null() && required > capacity) {
        return Err(invalid("invalid native string size"));
    }
    Ok(required)
}
fn copy_string(
    required: usize,
    copy: impl FnOnce(&mut [u8]) -> Result<usize, Error>,
) -> Result<String, Error> {
    let mut buffer = vec![0; required];
    if copy(&mut buffer)? != required {
        return Err(invalid("native string size changed during copy"));
    }
    if buffer.pop() != Some(0) {
        return Err(invalid("native string missing NUL"));
    }
    String::from_utf8(buffer).map_err(|_| invalid("native string is not UTF-8"))
}

/// Worker-produced description. JSON strings exclude the terminating NUL;
/// native preparation checks their 32 MiB per-string / 256 MiB aggregate bounds.
/// Numeric handles alone cannot establish provenance; see `CompletedProgram::borrow`.
pub struct ProgramDescriptor<'a> {
    pub program: u32,
    pub generation: u64,
    pub share_group: u64,
    pub pass_id: Text<'a>,
    pub variant_id: Text<'a>,
    pub conversion_json: &'a str,
    pub reflection_json: &'a str,
}

/// Attested completed GL program, borrowing its host-owned usage lease.
/// Metadata is borrowed only through CPU preparation; the lease is retained
/// through the resulting set and Scene. No GL object is deleted by this crate.
pub struct CompletedProgram<'lease, 'data> {
    descriptor: ProgramDescriptor<'data>,
    lease: std::marker::PhantomData<&'lease ()>,
}
impl<'lease, 'data> CompletedProgram<'lease, 'data> {
    /// # Safety
    /// `lease` must prevent deletion/relink of this exact program in the declared
    /// non-recycled share group until every borrow ends. The program must have
    /// been linked from the matching conversion pair, with an exact active GPU
    /// reflection snapshot. Compile completion and cross-context fence/flush/wait
    /// must finish before publication. Uniform mutation must be serialized with
    /// Scene calls; no external mutation is allowed while a Scene uses it.
    /// The lease owner may be thread-affine: this wrapper never accesses it and
    /// sends only immutable CPU metadata. Rendering still requires CurrentContext.
    pub unsafe fn borrow<T: ?Sized>(
        _lease: &'lease T,
        descriptor: ProgramDescriptor<'data>,
    ) -> Self {
        Self {
            descriptor,
            lease: std::marker::PhantomData,
        }
    }
}

/// CPU-validated compact manifest, bound to one exact plan instance. It owns
/// native metadata but only borrows host programs. Send/Sync permit CPU handoff;
/// attach consumes the set and retains its lease until Scene destruction.
/// Large JSON buffers are not retained or parsed by attach.
///
/// ```compile_fail
/// use legacy_scene::{CompletedProgram, Plan, ProgramDescriptor, ProgramSet};
/// fn escape<'a>(plan: &Plan, descriptor: ProgramDescriptor<'_>) -> ProgramSet<'a> {
///     let owner = String::from("host GPU usage reference");
///     let program = unsafe { CompletedProgram::borrow(&owner, descriptor) };
///     plan.prepare_programs(1, &[program]).unwrap()
/// }
/// ```
/// ```compile_fail
/// use legacy_scene::{CompletedProgram, Plan, ProgramDescriptor};
/// fn early_drop(plan: &Plan, descriptor: ProgramDescriptor<'_>) {
///     let owner = String::from("host GPU usage reference");
///     let program = unsafe { CompletedProgram::borrow(&owner, descriptor) };
///     let _set = plan.prepare_programs(1, &[program]).unwrap();
///     drop(owner);
/// }
/// ```
pub struct ProgramSet<'lease> {
    validated: ValidatedProgramSet,
    lease: std::marker::PhantomData<&'lease ()>,
}
impl Drop for ProgramSet<'_> {
    fn drop(&mut self) {
        // Keep the usage lease borrowed through implicit drop. The field's
        // destructor releases the native CPU metadata.
    }
}

/// Compact, immutable CPU metadata bound to one exact plan instance. Native
/// validation checks pass coverage, generation, group labels and metadata.
/// Holding this set grants no GL access and does not keep any program alive.
pub struct ValidatedProgramSet {
    handle: *mut raw::ProgramSet,
    share_group: u64,
}
// The handle owns only immutable CPU records. No GL or lease-owner operations
// are performed during preparation or destruction.
unsafe impl Send for ValidatedProgramSet {}
unsafe impl Sync for ValidatedProgramSet {}
impl ValidatedProgramSet {
    pub fn share_group(&self) -> u64 {
        self.share_group
    }
}
impl Drop for ValidatedProgramSet {
    fn drop(&mut self) {
        unsafe {
            raw::lwe_scene_program_set_destroy(&mut self.handle);
        }
    }
}
impl Plan {
    pub fn prepare_programs<'lease>(
        &self,
        share_group: u64,
        programs: &[CompletedProgram<'lease, '_>],
    ) -> Result<ProgramSet<'lease>, Error> {
        Ok(ProgramSet {
            validated: self.validate(share_group, programs.iter().map(|p| &p.descriptor))?,
            lease: std::marker::PhantomData,
        })
    }

    /// Validate descriptors on a CPU worker. Their source and reflection JSON
    /// need only remain available for this call. For GL provenance and lifetime
    /// requirements see `Plan::attach_owned`.
    pub fn validate_programs(
        &self,
        share_group: u64,
        programs: &[ProgramDescriptor<'_>],
    ) -> Result<ValidatedProgramSet, Error> {
        self.validate(share_group, programs.iter())
    }

    fn validate<'a, 'data: 'a>(
        &self,
        share_group: u64,
        programs: impl ExactSizeIterator<Item = &'a ProgramDescriptor<'data>>,
    ) -> Result<ValidatedProgramSet, Error> {
        let count = u32::try_from(programs.len()).map_err(|_| invalid("too many programs"))?;
        let records: Vec<_> = programs
            .map(|p| raw::CompletedProgram {
                struct_size: size_of::<raw::CompletedProgram>() as u32,
                program: p.program,
                generation: p.generation,
                share_group: p.share_group,
                pass_id: p.pass_id.raw(),
                variant_id: p.variant_id.raw(),
                conversion_json: slice(p.conversion_json),
                program_reflection_json: slice(p.reflection_json),
            })
            .collect();
        let mut set = ValidatedProgramSet {
            handle: ptr::null_mut(),
            share_group,
        };
        Error::from_status(unsafe {
            raw::lwe_scene_program_set_prepare(
                self.handle,
                share_group,
                records.as_ptr(),
                count,
                &mut set.handle,
            )
        })?;
        Ok(set)
    }
}
fn slice(s: &str) -> raw::StringSlice {
    raw::StringSlice {
        data: s.as_ptr().cast(),
        size: s.len(),
    }
}

/// Failed attach returns the usage lease in every case. `plan` is Some for
/// validation failures and None once native resource construction consumed it.
/// While the error retains its set it also retains the host lease borrow.
/// Dropping the error releases only CPU metadata, never host programs.
pub struct AttachError<'lease> {
    pub error: Error,
    pub plan: Option<Plan>,
    pub programs: ProgramSet<'lease>,
}
impl std::fmt::Debug for AttachError<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachError")
            .field("error", &self.error)
            .field("plan", &self.plan)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Display for AttachError<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for AttachError<'_> {}

/// Failed owned attachment after all native rollback has finished.
/// The plan is returned only if native construction did not consume it.
pub struct OwnedAttachError {
    pub error: Error,
    pub plan: Option<Plan>,
    pub programs: ValidatedProgramSet,
}
impl std::fmt::Debug for OwnedAttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnedAttachError")
            .field("error", &self.error)
            .field("plan", &self.plan)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Display for OwnedAttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for OwnedAttachError {}

impl Plan {
    /// Attach a CPU-validated manifest without compile/link/wait fallback.
    /// The current context must belong to the attested programs' share group
    /// (part of the unsafe host context/lease contracts). All strings in `options`
    /// are borrowed only for this call; paths are ignored by the native attach.
    ///
    /// ```compile_fail
    /// use legacy_scene::{CurrentContext, Plan, Options, CompletedProgram, ProgramDescriptor};
    /// fn example(context: &CurrentContext<'_>, plan: Plan, descriptor: ProgramDescriptor<'_>) {
    ///     let owner = String::from("GPU lease");
    ///     let p = unsafe { CompletedProgram::borrow(&owner, descriptor) };
    ///     let set = plan.prepare_programs(1, &[p]).unwrap();
    ///     let _scene = plan.attach(context, &Options::default(), set).unwrap();
    ///     drop(owner);
    ///     // The implicit Scene destructor still needs the programs.
    /// }
    /// ```
    pub fn attach<'context, 'host>(
        mut self,
        context: &'context crate::CurrentContext<'host>,
        options: &crate::Options<'_>,
        programs: ProgramSet<'context>,
    ) -> Result<crate::Scene<'context, 'host>, AttachError<'context>> {
        match self.attach_native(
            options,
            &programs.validated,
            NativeScene::new(context.resolver.clone()),
            None,
        ) {
            Ok(scene) => Ok(crate::Scene::new(scene)),
            Err(error) => Err(AttachError {
                error,
                plan: (!self.handle.is_null()).then_some(self),
                programs,
            }),
        }
    }

    /// Attach a CPU-validated manifest, retaining the host's owned GL resolver.
    /// Native attach copies the compact records and uses the already linked GL
    /// programs. The set is released after success and returned on failure.
    ///
    /// # Safety
    /// Supply the original, current render context with the requirements of
    /// `CurrentContext::borrow_current`. That context must remain alive and be
    /// current on the attaching thread for each operation and native destroy.
    /// All live native Scenes must use that same context and be serialized.
    /// The resolver must be correct for this context, own its loader, and never
    /// reenter the Scene ABI. Follow the host GL state contract in SCENE_ABI.md.
    ///
    /// The programs must be linked from the matching conversion pairs with
    /// exact GPU reflection and completed compile/link and shared-context
    /// synchronization before validation. The host must keep their leases and
    /// the native context lifetime guard until destroy succeeds or attachment
    /// rollback returns. Program handles must belong to this exact share group
    /// and must never be deleted, relinked or externally mutated while in use.
    pub unsafe fn attach_owned(
        mut self,
        options: &crate::Options<'_>,
        programs: ValidatedProgramSet,
        resolver: impl FnMut(&CStr) -> *mut c_void + 'static,
    ) -> Result<OwnedScene, OwnedAttachError> {
        let resolver = Rc::new(ResolverState::new(Box::new(resolver)));
        match self.attach_native(options, &programs, NativeScene::new(resolver), None) {
            Ok(scene) => Ok(OwnedScene(scene)),
            Err(error) => Err(OwnedAttachError {
                error,
                plan: (!self.handle.is_null()).then_some(self),
                programs,
            }),
        }
    }

    /// Attach with a host-managed audio device. The vtable is borrowed only for
    /// this call, copied by native code, and its context retained until native
    /// stop/destroy or failed-attach rollback releases it. No Rust owner is kept.
    ///
    /// # Safety
    /// All requirements of [`Plan::attach_owned`] apply, including GL context,
    /// program leases, resolver lifetime, serialization and rollback lifetime.
    /// Additionally follow `include/wallpaperengine/scene.h`'s managed contract:
    ///
    /// - Supply a nonnull context and every vtable function, even with audio
    ///   disabled. Retain must keep the context and service/function code alive
    ///   until release. Every vtable function must not panic, throw or reenter
    ///   Scene; retain/release run on the render owner and cannot fail.
    /// - Open/start/close synchronously proxy to the process main service. Reserve
    ///   close capacity before open, pump while the owner waits, and never join
    ///   that owner before devices close. Do not mix this service with audio-
    ///   enabled legacy create/attach/CLI calls while the service is alive.
    /// - Open initializes outputs to null/zero. Any returned nonnull device is
    ///   an owned close obligation, even on error. An error with null device
    ///   guarantees no callbacks or future completion. Abort uncertain outcomes;
    ///   never report an unknown open/close as completed.
    /// - No callbacks before start. Start publishes prior writes to the callback
    ///   thread and may invoke callbacks even when returning failure. Close OK
    ///   guarantees every callback finished and none can recur; native aborts
    ///   on close failure before freeing callback userdata/streams/context.
    /// - Obtain the requested 48000 Hz, native interleaved F32, stereo, 512-frame
    ///   spec, performing sink conversion in the bridge. Each callback has at
    ///   most obtained.frames frames and a writable frames*2-float buffer. Never
    ///   invoke it after close. Native starts at gain zero and closes before
    ///   destroying streams. Callback PCM reclamation semantics remain native.
    pub unsafe fn attach_owned_managed_audio(
        mut self,
        options: &crate::Options<'_>,
        programs: ValidatedProgramSet,
        resolver: impl FnMut(&CStr) -> *mut c_void + 'static,
        bridge: &raw::AudioBridge,
    ) -> Result<OwnedScene, OwnedAttachError> {
        let resolver = Rc::new(ResolverState::new(Box::new(resolver)));
        match self.attach_native(options, &programs, NativeScene::new(resolver), Some(bridge)) {
            Ok(scene) => Ok(OwnedScene(scene)),
            Err(error) => Err(OwnedAttachError {
                error,
                plan: (!self.handle.is_null()).then_some(self),
                programs,
            }),
        }
    }

    fn attach_native<'host>(
        &mut self,
        options: &crate::Options<'_>,
        set: &ValidatedProgramSet,
        mut scene: NativeScene<'host>,
        bridge: Option<&raw::AudioBridge>,
    ) -> Result<NativeScene<'host>, Error> {
        crate::callback_status(&scene.callback.resolver.panicked)?;
        let input = raw::AttachOptions {
            struct_size: size_of::<raw::AttachOptions>() as u32,
            abi_version: raw::ATTACH_VERSION,
            scene: options.raw(&scene.callback),
            share_group: set.share_group,
            program_set: set.handle,
        };
        let status = unsafe {
            match bridge {
                Some(bridge) => raw::lwe_scene_attach_managed_audio_v1(
                    &mut self.handle,
                    &input,
                    bridge,
                    &mut scene.handle,
                ),
                None => raw::lwe_scene_attach(&mut self.handle, &input, &mut scene.handle),
            }
        };
        if let Err(error) = scene.result(status) {
            // Native failure already rolled back. If the resolver panicked
            // during a successful native attach, destroy before releasing its
            // callback or returning control of the borrowed GL programs.
            scene.destroy_after_failed_attach();
            return Err(error);
        }
        scene.mesh_storage = self.mesh_storage.take();
        Ok(scene)
    }
}
