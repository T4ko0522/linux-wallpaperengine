use super::RenderContext;
use crate::{Egl, Result, egl};
use std::{
    cell::Cell,
    ffi::c_void,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

/// Loader and identity only: EGL context/display remain owned by WaylandHost.
/// Clones cannot keep a destroyed generation valid or move it to another thread.
/// ```compile_fail
/// fn send<T: Send>() {}
/// send::<wallpaperengine_platform::wayland::RenderBinding>();
/// ```
#[derive(Clone)]
pub struct RenderBinding(pub(super) Rc<BindingState>);
pub(super) struct BindingState {
    pub eg: Rc<Egl>,
    pub context: egl::Context,
    pub display: egl::Display,
    pub generation: u64,
    pub alive: Cell<bool>,
    pub lost: Arc<AtomicBool>,
    pub native: Arc<AtomicUsize>,
}
impl RenderBinding {
    pub fn generation(&self) -> u64 {
        self.0.generation
    }
    /// Validate identity, generation, liveness and actual current EGL context.
    pub fn validate(&self, proof: &RenderContext<'_>) -> Result<()> {
        if !Rc::ptr_eq(&self.0, &proof.binding().0)
            || self.generation() != proof.binding().generation()
        {
            return Err("foreign render binding generation".into());
        }
        self.validate_current()
    }
    pub(super) fn validate_current(&self) -> Result<()> {
        if !self.0.alive.get() || self.0.lost.load(Ordering::SeqCst) {
            return Err("render binding is released or context lost".into());
        }
        if self.0.eg.get_current_context() != Some(self.0.context)
            || self.0.eg.get_current_display() != Some(self.0.display)
        {
            return Err("render context is not current".into());
        }
        Ok(())
    }
    /// Validate the host identity/current context before borrowing a cached
    /// program for native attachment. Native Plan generation is supplied by the
    /// caller separately; it is not this binding's context generation.
    pub fn completed_program<'a>(
        &self,
        proof: &RenderContext<'_>,
        lease: &'a crate::gpu_cache::ProgramLease,
    ) -> Result<crate::gpu_cache::CompletedProgramRef<'a>> {
        self.validate(proof)?;
        if self.generation() != lease.share_group() {
            return Err("foreign program share group".into());
        }
        lease.completed()
    }
    /// Resolves through the owned EGL library. Calling a returned function is
    /// unsafe and requires a validated current context and the GL API contract.
    pub fn resolve(&self, name: &str) -> *mut c_void {
        self.0
            .eg
            .get_proc_address(name)
            .map_or(std::ptr::null_mut(), |p| p as *mut c_void)
    }
    /// Register native state that cannot be freed after context loss.
    ///
    /// # Safety
    /// Caller must validate a short RenderContext before construction and every
    /// native operation, and keep this guard until native GL destruction ends.
    /// No native state may survive guard destruction. A lost context with a live
    /// guard terminates the process, without invoking native destruction.
    pub unsafe fn retain_native(&self, proof: &RenderContext<'_>) -> Result<NativeLifetime> {
        self.validate(proof)?;
        self.0
            .native
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
                count.checked_add(1)
            })
            .map_err(|_| "native count overflow")?;
        let native = NativeLifetime(self.clone());
        // Pair with worker loss publication: either it observes our registered
        // obligation or this recheck observes loss before native construction.
        self.validate(proof)?;
        Ok(native)
    }
}
/// Non-Send ownership marker for a native object's GL destruction obligation.
/// Created only through the unsafe RenderBinding::retain_native contract.
pub struct NativeLifetime(RenderBinding);
impl NativeLifetime {
    /// Validate this obligation against the current host proof.
    pub fn validate(&self, proof: &RenderContext<'_>) -> Result<()> {
        self.0.validate(proof)
    }

    /// Publish an observed shared-context loss and terminate without native free.
    /// A live obligation makes CPU-only recovery unsafe.
    pub fn context_lost(&self) -> ! {
        self.0.0.lost.store(true, Ordering::SeqCst);
        fatal_native_loss()
    }

    /// Destructor fallback only. Ordinary native calls must validate a short
    /// RenderContext. Terminates before native free if the context is invalid.
    pub fn assert_current_for_release(&self) {
        if self.0.validate_current().is_err() {
            fatal_native_loss();
        }
    }
}
impl Drop for NativeLifetime {
    fn drop(&mut self) {
        self.0.0.native.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextLost;
impl std::fmt::Display for ContextLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EGL_CONTEXT_LOST")
    }
}
impl std::error::Error for ContextLost {}
pub(super) fn fatal_native_loss() -> ! {
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "fatal: EGL context unavailable with live native GL resources; refusing invalid native free; process must terminate (no automatic operation replay)"
    );
    std::process::abort()
}

pub(super) fn latch_worker_loss<T>(result: &Result<T>, lost: &AtomicBool, native: &AtomicUsize) {
    if result
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<egl::Error>())
        == Some(&egl::Error::ContextLost)
    {
        lost.store(true, Ordering::SeqCst);
        if native.load(Ordering::SeqCst) != 0 {
            fatal_native_loss();
        }
    }
}
