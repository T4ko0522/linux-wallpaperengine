//! Render-owner bridge; compilation and deletion belong to the shared host cache.
use std::{
    cell::RefCell,
    num::{NonZeroU32, NonZeroU64},
    rc::Rc,
    sync::Arc,
};
use wallpaperengine_media::{AllocationKind, CompileOutcome, ShaderSource, VideoCompiler};
use wallpaperengine_platform::{
    Result,
    gpu_cache::{
        ProgramArtifact, ProgramLease, ProgramQueueFull, ProgramRequest, VideoProgramSource,
    },
    wayland::{GpuResources, WaylandHost},
};
use wallpaperengine_resources::{Budget, Reservation};
const MAX_LEASES: usize = 4096;
enum Lease {
    Program(ProgramLease),
    Allocation(Reservation),
}
struct Pending {
    artifact: Arc<ProgramArtifact>,
    request: ProgramRequest,
    cancelled: bool,
    result: Option<std::result::Result<ProgramLease, String>>,
}
struct State {
    cpu: Budget,
    gpu: Budget,
    gpu_identity: Reservation,
    _metadata: Reservation,
    generation: Option<u64>,
    queued: Option<Arc<ProgramArtifact>>,
    pending: Option<Pending>,
    leases: Vec<(NonZeroU64, Lease)>,
    next_id: u64,
    stopping: bool,
    error: Option<String>,
}
/// Retain this handle outside the host's resources and pump it from the owner
/// event loop. Never call pump from a libmpv callback.
#[derive(Clone)]
pub struct VideoPrograms(Rc<RefCell<State>>);
impl VideoPrograms {
    pub fn new(cpu: Budget, gpu: Budget) -> Result<Self> {
        let metadata = cpu.reserve(MAX_LEASES * std::mem::size_of::<(NonZeroU64, Lease)>())?;
        let mut leases = Vec::new();
        leases.try_reserve_exact(MAX_LEASES)?;
        if leases.capacity() * std::mem::size_of::<(NonZeroU64, Lease)>() > metadata.bytes() {
            return Err("video lease metadata exceeded reservation".into());
        }
        Ok(Self(Rc::new(RefCell::new(State {
            cpu,
            gpu_identity: gpu.reserve(0)?,
            gpu,
            _metadata: metadata,
            generation: None,
            queued: None,
            pending: None,
            leases,
            next_id: 0,
            stopping: false,
            error: None,
        }))))
    }
    pub(super) fn bind(&self, generation: u64, gpu: &Budget) -> Result<()> {
        let mut s = self.0.borrow_mut();
        if !s.gpu_identity.belongs_to(gpu) {
            return Err("video and shared program cache must use the same GPU ledger".into());
        }
        if s.generation.is_some() {
            return Err("video programs already attached".into());
        }
        s.generation = Some(generation);
        Ok(())
    }
    /// Poll shared work even while no new native video frame is available.
    pub fn pump<R: GpuResources>(&self, host: &mut WaylandHost<R>) -> Result<()> {
        host.poll_program_cache()?;
        let mut s = self.0.borrow_mut();
        s.collect();
        if !s.stopping
            && s.error.is_none()
            && s.pending.is_none()
            && let Some(artifact) = s.queued.take()
        {
            if s.generation != host.generation() {
                s.fail("video program host generation changed".into());
            } else {
                match host.request_program(artifact.clone()) {
                    Ok(request) => {
                        s.pending = Some(Pending {
                            artifact,
                            request,
                            cancelled: false,
                            result: None,
                        })
                    }
                    Err(error) if error.is::<ProgramQueueFull>() => s.queued = Some(artifact),
                    Err(error) => s.fail(error.to_string()),
                }
            }
        }
        // A newly submitted request starts at the next nonblocking cache poll.
        drop(s);
        host.poll_program_cache()?;
        self.0.borrow_mut().collect();
        Ok(())
    }
    pub(super) fn gpu_budget(&self) -> Budget {
        self.0.borrow().gpu.clone()
    }
    pub fn pending(&self) -> bool {
        let s = self.0.borrow();
        s.queued.is_some() || s.pending.is_some()
    }
    pub fn cancel(&self) {
        let mut s = self.0.borrow_mut();
        s.stopping = true;
        s.queued = None;
        if let Some(p) = &mut s.pending {
            p.cancelled = true;
            p.request.cancel();
            p.result = None;
        }
        s.collect();
    }
    /// Acknowledgment includes the old submitted job; dropping a handle is not ack.
    pub fn is_drained(&self) -> bool {
        let mut s = self.0.borrow_mut();
        s.collect();
        s.pending.is_none() && s.queued.is_none()
    }
    pub fn live_leases(&self) -> usize {
        self.0.borrow().leases.len()
    }
    pub fn error(&self) -> Option<String> {
        self.0.borrow().error.clone()
    }
}
impl State {
    fn fail(&mut self, e: String) {
        self.error.get_or_insert(e);
        self.queued = None;
        if let Some(p) = &mut self.pending {
            p.cancelled = true;
            p.request.cancel();
            p.result = None;
        }
    }
    fn collect(&mut self) {
        if let Some(p) = &mut self.pending {
            if p.result.is_none() {
                p.result = p.request.poll();
            }
            if p.cancelled && p.request.is_acknowledged() {
                self.pending = None;
            }
        }
    }
    fn insert(&mut self, lease: Lease) -> std::result::Result<NonZeroU64, String> {
        if self.leases.len() == MAX_LEASES {
            return Err("video native lease table full".into());
        }
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or("video lease ID exhausted")?;
        let id = NonZeroU64::new(self.next_id).unwrap();
        self.leases.push((id, lease));
        Ok(id)
    }
    fn take(&mut self, id: NonZeroU64) -> Lease {
        let i = self
            .leases
            .iter()
            .position(|(key, _)| *key == id)
            .expect("native released an unknown video lease");
        self.leases.swap_remove(i).1
    }
    fn compile(&mut self, source: VideoProgramSource<'_>) -> CompileOutcome {
        if self.stopping {
            return CompileOutcome::Failed("video is stopping".into());
        }
        if let Some(e) = &self.error {
            return CompileOutcome::Failed(e.clone());
        }
        self.collect();
        if let Some(p) = &mut self.pending {
            if !p.cancelled && p.artifact.matches_video(source) {
                if let Some(result) = p.result.take() {
                    self.pending = None;
                    return match result {
                        Ok(lease) => {
                            if Some(lease.share_group()) != self.generation {
                                return CompileOutcome::Failed(
                                    "foreign video program group".into(),
                                );
                            }
                            let program = match lease.completed().and_then(|p| p.program()) {
                                Ok(p) => NonZeroU32::new(p).unwrap(),
                                Err(e) => return CompileOutcome::Failed(e.to_string()),
                            };
                            match self.insert(Lease::Program(lease)) {
                                Ok(lease) => CompileOutcome::Ready { program, lease },
                                Err(e) => CompileOutcome::Failed(e),
                            }
                        }
                        Err(e) => {
                            self.fail(e.clone());
                            CompileOutcome::Failed(e)
                        }
                    };
                }
                return CompileOutcome::Pending;
            }
            p.cancelled = true;
            p.request.cancel();
            p.result = None;
        }
        if !self
            .queued
            .as_ref()
            .is_some_and(|a| a.matches_video(source))
        {
            match ProgramArtifact::new_video(&self.cpu, source) {
                Ok(a) => self.queued = Some(a),
                Err(e) => {
                    self.fail(e.to_string());
                    return CompileOutcome::Failed(e.to_string());
                }
            }
        }
        CompileOutcome::Pending
    }
}
impl VideoCompiler for VideoPrograms {
    fn compile(&mut self, source: ShaderSource<'_>) -> CompileOutcome {
        let mut attributes = [""; 32];
        if source.attributes.len() > attributes.len() {
            return CompileOutcome::Failed("too many video attributes".into());
        }
        for (out, input) in attributes.iter_mut().zip(source.attributes) {
            match input.to_str() {
                Ok(s) => *out = s,
                Err(e) => return CompileOutcome::Failed(e.to_string()),
            }
        }
        let input = match (source.vertex, source.fragment, source.compute) {
            (Some(v), Some(f), None) => match (v.to_str(), f.to_str()) {
                (Ok(vertex), Ok(fragment)) => VideoProgramSource::Raster {
                    vertex,
                    fragment,
                    attributes: &attributes[..source.attributes.len()],
                },
                _ => return CompileOutcome::Failed("invalid shader UTF-8".into()),
            },
            (None, None, Some(c)) if source.attributes.is_empty() => match c.to_str() {
                Ok(source) => VideoProgramSource::Compute { source },
                Err(e) => return CompileOutcome::Failed(e.to_string()),
            },
            _ => return CompileOutcome::Failed("invalid video shader stages".into()),
        };
        self.0.borrow_mut().compile(input)
    }
    fn release(&mut self, id: NonZeroU64) {
        match self.0.borrow_mut().take(id) {
            Lease::Program(p) => drop(p),
            Lease::Allocation(_) => panic!("wrong video program lease kind"),
        }
    }
    fn reserve(
        &mut self,
        _: AllocationKind,
        bytes: u64,
    ) -> std::result::Result<NonZeroU64, String> {
        let mut s = self.0.borrow_mut();
        if s.stopping {
            return Err("video is stopping".into());
        }
        if let Some(error) = &s.error {
            return Err(error.clone());
        }
        let result = usize::try_from(bytes)
            .map_err(|e| format!("video allocation size does not fit usize: {e}"))
            .and_then(|bytes| {
                s.gpu.reserve(bytes).map_err(|_| {
                    format!(
                        "GPU budget exhausted (used={} bytes, limit={} bytes)",
                        s.gpu.used(),
                        s.gpu.limit()
                    )
                })
            })
            .and_then(|r| s.insert(Lease::Allocation(r)));
        if let Err(error) = &result {
            s.fail(error.clone());
        }
        result
    }
    fn release_allocation(&mut self, id: NonZeroU64) {
        match self.0.borrow_mut().take(id) {
            Lease::Allocation(r) => drop(r),
            Lease::Program(_) => panic!("wrong video allocation lease kind"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn owner() -> VideoPrograms {
        VideoPrograms::new(Budget::new(1 << 20).unwrap(), Budget::new(128).unwrap()).unwrap()
    }
    #[test]
    fn attach_requires_the_shared_gpu_ledger() {
        let programs = owner();
        let gpu = programs.gpu_budget();
        assert!(
            programs
                .bind(7, &Budget::new(gpu.limit()).unwrap())
                .is_err()
        );
        assert!(programs.bind(7, &gpu).is_ok());
    }
    #[test]
    fn stopping_rejects_new_native_allocations_and_keeps_existing_charges() {
        let mut programs = owner();
        let id = programs.reserve(AllocationKind::Texture, 64).unwrap();
        programs.cancel();
        assert_eq!(
            programs.reserve(AllocationKind::Buffer, 1).unwrap_err(),
            "video is stopping"
        );
        assert_eq!(programs.0.borrow().gpu.used(), 64);
        programs.release_allocation(id);
        assert_eq!(programs.0.borrow().gpu.used(), 0);
    }

    #[test]
    fn gpu_budget_rejection_keeps_the_original_reason_and_existing_reservations() {
        let mut programs = owner();
        let id = programs.reserve(AllocationKind::Texture, 64).unwrap();
        let error = programs.reserve(AllocationKind::Buffer, 65).unwrap_err();
        assert_eq!(
            error,
            "GPU budget exhausted (used=64 bytes, limit=128 bytes)"
        );
        assert_eq!(programs.error().as_deref(), Some(error.as_str()));
        assert_eq!(
            programs.reserve(AllocationKind::Buffer, 1).unwrap_err(),
            error
        );
        assert_eq!(programs.gpu_budget().used(), 64);
        programs.release_allocation(id);
        assert_eq!(programs.gpu_budget().used(), 0);
    }

    #[test]
    fn lease_id_exhaustion_releases_the_unpublished_allocation() {
        let mut programs = owner();
        let id = programs.reserve(AllocationKind::Texture, 64).unwrap();
        programs.0.borrow_mut().next_id = u64::MAX;
        assert_eq!(
            programs.reserve(AllocationKind::Buffer, 1).unwrap_err(),
            "video lease ID exhausted"
        );
        assert_eq!(programs.live_leases(), 1);
        assert_eq!(programs.gpu_budget().used(), 64);
        programs.release_allocation(id);
        assert_eq!(programs.gpu_budget().used(), 0);
    }

    #[test]
    fn full_lease_table_releases_the_unpublished_allocation() {
        let mut programs = VideoPrograms::new(
            Budget::new(1 << 20).unwrap(),
            Budget::new(MAX_LEASES + 1).unwrap(),
        )
        .unwrap();
        let leases: Vec<_> = (0..MAX_LEASES)
            .map(|_| programs.reserve(AllocationKind::Texture, 1).unwrap())
            .collect();
        assert_eq!(
            programs.reserve(AllocationKind::Buffer, 1).unwrap_err(),
            "video native lease table full"
        );
        assert_eq!(programs.gpu_budget().used(), MAX_LEASES);
        for lease in leases {
            programs.release_allocation(lease);
        }
        assert_eq!(programs.gpu_budget().used(), 0);
    }
}
