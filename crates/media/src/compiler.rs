use libmpv2::render::AsyncCompilerV1;
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    num::{NonZeroU32, NonZeroU64},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    slice,
};

/// Source and ordered attribute bindings borrowed for the compiler callback.
/// Copy the needed values before sending work to another thread.
pub struct ShaderSource<'a> {
    pub vertex: Option<&'a CStr>,
    pub fragment: Option<&'a CStr>,
    pub compute: Option<&'a CStr>,
    pub attributes: &'a [&'a CStr],
}

pub enum CompileOutcome {
    Pending,
    /// A completed program visible in the render context, held until release.
    Ready {
        program: NonZeroU32,
        lease: NonZeroU64,
    },
    Failed(String),
}

/// Native allocations charged to the GPU budget by the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocationKind {
    Texture,
    Buffer,
}

/// The host owns compilation, synchronization, cancellation and GL deletion.
/// Callbacks run on the owning render thread. They must return promptly,
/// must not reenter libmpv and must not panic. A lease ID is unique among the
/// renderer's live leases. Native code borrows the program until `release`.
pub trait VideoCompiler {
    fn compile(&mut self, source: ShaderSource<'_>) -> CompileOutcome;
    fn release(&mut self, lease: NonZeroU64);
    /// Retain the charge until release and return the specific rejection reason.
    fn reserve(&mut self, kind: AllocationKind, bytes: u64) -> Result<NonZeroU64, String>;
    fn release_allocation(&mut self, token: NonZeroU64);
}

struct CallbackState {
    compiler: Box<dyn VideoCompiler>,
    error: Option<String>,
}

/// Owns the stable userdata allocation without lending a Rust reference across
/// a native call that can reenter the allocation through its raw pointer.
pub(crate) struct CompilerCallbacks(NonNull<CallbackState>);

impl CompilerCallbacks {
    pub(crate) fn new(compiler: impl VideoCompiler + 'static) -> Self {
        let state = Box::new(CallbackState {
            compiler: Box::new(compiler),
            error: None,
        });
        Self(NonNull::new(Box::into_raw(state)).expect("Box is non-null"))
    }

    /// Caller retains this owner for the renderer's full lifetime.
    pub(crate) unsafe fn register<T>(
        &self,
        abi: AsyncCompilerV1,
        create: impl FnOnce() -> T,
    ) -> Result<T, String> {
        unsafe {
            abi.with_registration(
                compile,
                release,
                reserve,
                release_allocation,
                self.0.as_ptr().cast(),
                create,
            )
        }
    }

    pub(crate) fn error(&self) -> Option<&str> {
        unsafe { self.0.as_ref().error.as_deref() }
    }
}

impl Drop for CompilerCallbacks {
    fn drop(&mut self) {
        unsafe { drop(Box::from_raw(self.0.as_ptr())) };
    }
}

const MAX_ATTRIBUTES: usize = 32;

unsafe extern "C" fn compile(
    userdata: *mut c_void,
    vertex: *const c_char,
    fragment: *const c_char,
    compute: *const c_char,
    attributes: *const *const c_char,
    attribute_count: usize,
    program: *mut u32,
    lease: *mut u64,
) -> c_int {
    if userdata.is_null() || program.is_null() || lease.is_null() {
        return -1;
    }
    // Native invokes each callback only on the owning render thread and
    // never nests another callback for this owner.
    let callbacks = unsafe { &mut *userdata.cast::<CallbackState>() };
    unsafe {
        *program = 0;
        *lease = 0;
    }
    if callbacks.error.is_some() {
        return -1;
    }

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        // The fixed ABI guarantees readable, NUL-terminated input strings
        // for the duration of this callback, and a readable attributes array.
        let optional = |address: *const c_char| {
            (!address.is_null()).then(|| unsafe { CStr::from_ptr(address) })
        };
        let vertex = optional(vertex);
        let fragment = optional(fragment);
        let compute = optional(compute);
        if !matches!(
            (vertex, fragment, compute, attribute_count),
            (Some(_), Some(_), None, _) | (None, None, Some(_), 0)
        ) {
            return CompileOutcome::Failed("invalid shader stage combination from libmpv".into());
        }
        if attribute_count > MAX_ATTRIBUTES || (attribute_count != 0 && attributes.is_null()) {
            return CompileOutcome::Failed("invalid shader attribute count from libmpv".into());
        }
        let attributes = if attribute_count == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(attributes, attribute_count) }
        };
        let mut names = [c""; MAX_ATTRIBUTES];
        for (name, address) in names.iter_mut().zip(attributes) {
            let Some(value) = optional(*address) else {
                return CompileOutcome::Failed("null shader attribute name from libmpv".into());
            };
            *name = value;
        }
        let attributes = &names[..attribute_count];
        if [vertex, fragment, compute]
            .into_iter()
            .flatten()
            .chain(attributes.iter().copied())
            .any(|value| value.to_str().is_err())
        {
            return CompileOutcome::Failed("invalid UTF-8 in shader input from libmpv".into());
        }
        callbacks.compiler.compile(ShaderSource {
            vertex,
            fragment,
            compute,
            attributes,
        })
    }))
    .unwrap_or_else(|_| CompileOutcome::Failed("video shader compiler callback panicked".into()));

    match outcome {
        CompileOutcome::Pending => 0,
        CompileOutcome::Ready {
            program: ready_program,
            lease: ready_lease,
        } => {
            unsafe {
                *program = ready_program.get();
                *lease = ready_lease.get();
            }
            1
        }
        CompileOutcome::Failed(error) => {
            callbacks.error = Some(error);
            -1
        }
    }
}

unsafe extern "C" fn release(userdata: *mut c_void, lease: u64) {
    unsafe { release_token(userdata, lease, |compiler, lease| compiler.release(lease)) };
}

unsafe extern "C" fn reserve(userdata: *mut c_void, kind: u32, bytes: u64) -> u64 {
    if userdata.is_null() {
        return 0;
    }
    let callbacks = unsafe { &mut *userdata.cast::<CallbackState>() };
    if callbacks.error.is_some() {
        return 0;
    }
    if bytes == 0 {
        callbacks.error = Some(format!(
            "zero-byte GPU allocation from libmpv (kind={kind}, bytes={bytes})"
        ));
        return 0;
    }
    let kind = match kind {
        1 => AllocationKind::Texture,
        2 => AllocationKind::Buffer,
        _ => {
            callbacks.error = Some(format!(
                "unknown libmpv allocation kind {kind} ({bytes} bytes)"
            ));
            return 0;
        }
    };
    match catch_unwind(AssertUnwindSafe(|| callbacks.compiler.reserve(kind, bytes))) {
        Ok(Ok(token)) => token.get(),
        Ok(Err(error)) => {
            callbacks.error = Some(format!(
                "libmpv {kind:?} reservation failed ({bytes} bytes): {error}"
            ));
            0
        }
        Err(_) => {
            callbacks.error = Some(format!(
                "libmpv {kind:?} reservation failed ({bytes} bytes): video GPU reservation callback panicked"
            ));
            0
        }
    }
}

unsafe extern "C" fn release_allocation(userdata: *mut c_void, token: u64) {
    unsafe {
        release_token(userdata, token, |compiler, token| {
            compiler.release_allocation(token)
        })
    };
}

unsafe fn release_token(
    userdata: *mut c_void,
    lease: u64,
    release: impl FnOnce(&mut dyn VideoCompiler, NonZeroU64),
) {
    // A panic or invalid lease during release leaves ownership unconfirmed.
    // Do not resume native code with an indeterminate lease ledger.
    let Some(lease) = NonZeroU64::new(lease) else {
        std::process::abort();
    };
    if userdata.is_null() {
        std::process::abort();
    }
    let callbacks = unsafe { &mut *userdata.cast::<CallbackState>() };
    if catch_unwind(AssertUnwindSafe(|| {
        release(callbacks.compiler.as_mut(), lease)
    }))
    .is_err()
    {
        std::process::abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    struct Probe {
        outcomes: std::collections::VecDeque<CompileOutcome>,
        calls: Rc<RefCell<Vec<String>>>,
    }
    impl VideoCompiler for Probe {
        fn compile(&mut self, source: ShaderSource<'_>) -> CompileOutcome {
            assert_eq!(source.vertex, Some(c"vertex"));
            assert_eq!(source.fragment, Some(c"fragment"));
            assert_eq!(source.compute, None);
            assert_eq!(source.attributes, &[c"position", c"uv"]);
            self.calls.borrow_mut().push("compile".into());
            self.outcomes.pop_front().unwrap()
        }
        fn release(&mut self, lease: NonZeroU64) {
            self.calls.borrow_mut().push(format!("program {lease}"));
        }
        fn reserve(&mut self, kind: AllocationKind, bytes: u64) -> Result<NonZeroU64, String> {
            self.calls.borrow_mut().push(format!("{kind:?} {bytes}"));
            (bytes <= 64)
                .then_some(NonZeroU64::MIN)
                .ok_or_else(|| "probe allocation limit reached".into())
        }
        fn release_allocation(&mut self, token: NonZeroU64) {
            self.calls.borrow_mut().push(format!("allocation {token}"));
        }
    }

    fn compile_raster(
        callbacks: &CompilerCallbacks,
        attributes: &[*const c_char],
        compute: Option<&CStr>,
    ) -> (c_int, u32, u64) {
        let (mut program, mut lease) = (99, 99);
        let code = unsafe {
            compile(
                callbacks.0.as_ptr().cast(),
                c"vertex".as_ptr(),
                c"fragment".as_ptr(),
                compute.map_or(std::ptr::null(), CStr::as_ptr),
                attributes.as_ptr(),
                attributes.len(),
                &mut program,
                &mut lease,
            )
        };
        (code, program, lease)
    }

    #[test]
    fn native_callbacks_transfer_program_and_allocation_leases_separately() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let callbacks = CompilerCallbacks::new(Probe {
            calls: calls.clone(),
            outcomes: [
                CompileOutcome::Pending,
                CompileOutcome::Ready {
                    program: NonZeroU32::new(9).unwrap(),
                    lease: NonZeroU64::MIN,
                },
            ]
            .into(),
        });
        let names = [c"position".as_ptr(), c"uv".as_ptr()];
        assert_eq!(compile_raster(&callbacks, &names, None), (0, 0, 0));
        assert_eq!(compile_raster(&callbacks, &names, None), (1, 9, 1));
        let data = callbacks.0.as_ptr().cast();
        assert_eq!(unsafe { reserve(data, 1, 64) }, 1);
        unsafe {
            release(data, 1);
            release_allocation(data, 1);
        }
        assert_eq!(
            *calls.borrow(),
            [
                "compile",
                "compile",
                "Texture 64",
                "program 1",
                "allocation 1"
            ]
        );
        assert!(callbacks.error().is_none());
    }

    #[test]
    fn reservation_rejection_is_sticky_but_release_still_runs() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let callbacks = CompilerCallbacks::new(Probe {
            calls: calls.clone(),
            outcomes: [].into(),
        });
        let data = callbacks.0.as_ptr().cast();
        assert_eq!(unsafe { reserve(data, 2, 64) }, 1);
        assert_eq!(unsafe { reserve(data, 2, 65) }, 0);
        assert_eq!(
            callbacks.error(),
            Some("libmpv Buffer reservation failed (65 bytes): probe allocation limit reached")
        );
        let names = [c"position".as_ptr(), c"uv".as_ptr()];
        assert_eq!(compile_raster(&callbacks, &names, None), (-1, 0, 0));
        unsafe { release_allocation(data, 1) };
        assert_eq!(*calls.borrow(), ["Buffer 64", "Buffer 65", "allocation 1"]);
    }

    #[test]
    fn invalid_shader_input_never_reaches_the_owner() {
        for (name, compute, message) in [
            (c"position", Some(c"compute"), "stage combination"),
            (c"\xff", None, "UTF-8"),
        ] {
            let calls = Rc::new(RefCell::new(Vec::new()));
            let callbacks = CompilerCallbacks::new(Probe {
                calls: calls.clone(),
                outcomes: [].into(),
            });
            let names = [name.as_ptr(), c"uv".as_ptr()];
            assert_eq!(compile_raster(&callbacks, &names, compute), (-1, 0, 0));
            assert!(callbacks.error().unwrap().contains(message));
            assert!(calls.borrow().is_empty());
        }
    }
}
