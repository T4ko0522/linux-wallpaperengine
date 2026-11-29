use crate::{Error, ErrorKind, callbacks::catch_callback, raw};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
};

pub type EvaluateParticle = fn(raw::ParticleEvaluationInput) -> raw::ParticleEvaluationOutput;
pub type AdvanceParticles = fn(raw::ParticleStepInput, &mut [raw::ParticleStepRow]) -> bool;
pub type EvaluateOscillation =
    fn(raw::ParticleOscillation, &mut [raw::ParticleOscillationRow]) -> bool;
pub type EvaluateCurve = fn(raw::ParticleCurve, &mut [raw::ParticleCurveRow]) -> bool;
pub type EvaluateEvents = fn(bool, &mut [raw::ParticleEventRow], &mut dyn FnMut() -> f32);
pub type EvaluateFollow = fn(&[raw::ParticleFollowSource], &mut [raw::ParticleFollowRow]);
pub type EvaluateInitializer = fn(raw::ParticleInitializerInput) -> Option<[f32; 3]>;
pub(crate) type EvaluateUniform<'a> =
    dyn Fn(i32, &str, &str, f32) -> Result<Option<[f32; 4]>, Error> + 'a;

pub(crate) struct UniformEvaluator<'a> {
    evaluate: Box<EvaluateUniform<'a>>,
    pub(crate) failure: crate::callbacks::CallbackFailure,
}
impl<'a> UniformEvaluator<'a> {
    pub(crate) fn new(evaluate: Box<EvaluateUniform<'a>>) -> Self {
        Self {
            evaluate,
            failure: crate::callbacks::CallbackFailure::default(),
        }
    }
}

pub(crate) unsafe extern "C" fn evaluate_uniform(
    userdata: *mut c_void,
    object: i32,
    pass: raw::StringSlice,
    name: raw::StringSlice,
    time: f32,
    output: *mut f32,
    present: *mut u8,
) -> i32 {
    if userdata.is_null()
        || output.is_null()
        || present.is_null()
        || pass.data.is_null()
        || name.data.is_null()
    {
        return raw::INVALID_ARGUMENT;
    }
    let pass = unsafe { std::slice::from_raw_parts(pass.data.cast(), pass.size) };
    let name = unsafe { std::slice::from_raw_parts(name.data.cast(), name.size) };
    let (Ok(pass), Ok(name)) = (std::str::from_utf8(pass), std::str::from_utf8(name)) else {
        return raw::INVALID_ARGUMENT;
    };
    let evaluator = unsafe { &*userdata.cast::<UniformEvaluator<'_>>() };
    match evaluator
        .failure
        .capture("uniform", || (evaluator.evaluate)(object, pass, name, time))
    {
        Ok(values) => {
            unsafe {
                *present = u8::from(values.is_some());
                if let Some(values) = values {
                    output.cast::<[f32; 4]>().write(values);
                }
            }
            raw::OK
        }
        _ => raw::FAILED,
    }
}

pub struct ParticleEvaluator {
    pub evaluate: EvaluateParticle,
    pub step: AdvanceParticles,
    pub curve: EvaluateCurve,
    pub oscillate: EvaluateOscillation,
    pub events: EvaluateEvents,
    pub follow: EvaluateFollow,
    pub initialize: EvaluateInitializer,
}

pub(crate) unsafe extern "C" fn evaluate_initializer(
    userdata: *mut c_void,
    input: *const raw::ParticleInitializerInput,
    value: *mut [f32; 3],
) -> i32 {
    if userdata.is_null() || input.is_null() || value.is_null() {
        return raw::INVALID_ARGUMENT;
    }
    match catch_callback(|| unsafe { ((*userdata.cast::<ParticleEvaluator>()).initialize)(*input) })
    {
        Ok(Some(result)) => {
            unsafe { *value = result };
            raw::OK
        }
        Ok(None) => raw::INVALID_ARGUMENT,
        Err(()) => raw::FAILED,
    }
}

pub(crate) unsafe extern "C" fn evaluate_particle(
    userdata: *mut c_void,
    input: *const raw::ParticleEvaluationInput,
    output: *mut raw::ParticleEvaluationOutput,
) -> i32 {
    if userdata.is_null() || input.is_null() || output.is_null() {
        return raw::INVALID_ARGUMENT;
    }
    // Native only uses these buffers synchronously while the session owns the Rc.
    match catch_callback(|| unsafe { ((*userdata.cast::<ParticleEvaluator>()).evaluate)(*input) }) {
        Ok(result) => {
            unsafe { output.write(result) };
            raw::OK
        }
        Err(()) => raw::FAILED,
    }
}

pub(crate) unsafe extern "C" fn advance_particles(
    userdata: *mut c_void,
    input: *const raw::ParticleStepInput,
    rows: *mut raw::ParticleStepRow,
    count: u32,
) -> i32 {
    if userdata.is_null()
        || input.is_null()
        || rows.is_null()
        || count as usize > isize::MAX as usize / std::mem::size_of::<raw::ParticleStepRow>()
    {
        return raw::INVALID_ARGUMENT;
    }
    match catch_callback(|| unsafe {
        let rows = std::slice::from_raw_parts_mut(rows, count as usize);
        ((*userdata.cast::<ParticleEvaluator>()).step)(*input, rows)
    }) {
        Ok(true) => raw::OK,
        Ok(false) => raw::INVALID_ARGUMENT,
        Err(()) => raw::FAILED,
    }
}

pub(crate) unsafe extern "C" fn evaluate_curve(
    userdata: *mut c_void,
    input: *const raw::ParticleCurve,
    rows: *mut raw::ParticleCurveRow,
    count: u32,
) -> i32 {
    if userdata.is_null()
        || input.is_null()
        || rows.is_null()
        || count as usize > isize::MAX as usize / std::mem::size_of::<raw::ParticleCurveRow>()
    {
        return raw::INVALID_ARGUMENT;
    }
    match catch_callback(|| unsafe {
        let rows = std::slice::from_raw_parts_mut(rows, count as usize);
        ((*userdata.cast::<ParticleEvaluator>()).curve)(*input, rows)
    }) {
        Ok(true) => raw::OK,
        Ok(false) => raw::INVALID_ARGUMENT,
        Err(()) => raw::FAILED,
    }
}

pub(crate) unsafe extern "C" fn evaluate_oscillation(
    userdata: *mut c_void,
    input: *const raw::ParticleOscillation,
    rows: *mut raw::ParticleOscillationRow,
    count: u32,
) -> i32 {
    if userdata.is_null()
        || input.is_null()
        || rows.is_null()
        || count as usize > isize::MAX as usize / std::mem::size_of::<raw::ParticleOscillationRow>()
    {
        return raw::INVALID_ARGUMENT;
    }
    match catch_callback(|| unsafe {
        let rows = std::slice::from_raw_parts_mut(rows, count as usize);
        ((*userdata.cast::<ParticleEvaluator>()).oscillate)(*input, rows)
    }) {
        Ok(true) => raw::OK,
        Ok(false) => raw::INVALID_ARGUMENT,
        Err(()) => raw::FAILED,
    }
}

pub(crate) unsafe extern "C" fn child_events(
    userdata: *mut c_void,
    death: u32,
    rows: *mut raw::ParticleEventRow,
    count: u32,
    draw: Option<raw::ParticleDrawRandom>,
    random_context: *mut c_void,
) -> i32 {
    let Some(draw) = draw else {
        return raw::INVALID_ARGUMENT;
    };
    if userdata.is_null()
        || random_context.is_null()
        || rows.is_null()
        || death > 1
        || count as usize > isize::MAX as usize / std::mem::size_of::<raw::ParticleEventRow>()
    {
        return raw::INVALID_ARGUMENT;
    }
    match catch_callback(|| unsafe {
        let rows = std::slice::from_raw_parts_mut(rows, count as usize);
        ((*userdata.cast::<ParticleEvaluator>()).events)(death != 0, rows, &mut || {
            draw(random_context)
        });
    }) {
        Ok(()) => raw::OK,
        Err(()) => raw::FAILED,
    }
}

pub(crate) unsafe extern "C" fn child_follow(
    userdata: *mut c_void,
    sources: *const raw::ParticleFollowSource,
    source_count: u32,
    rows: *mut raw::ParticleFollowRow,
    count: u32,
) -> i32 {
    if userdata.is_null()
        || rows.is_null()
        || (source_count != 0 && sources.is_null())
        || source_count as usize
            > isize::MAX as usize / std::mem::size_of::<raw::ParticleFollowSource>()
        || count as usize > isize::MAX as usize / std::mem::size_of::<raw::ParticleFollowRow>()
    {
        return raw::INVALID_ARGUMENT;
    }
    match catch_callback(|| unsafe {
        let sources = if source_count == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(sources, source_count as usize)
        };
        let rows = std::slice::from_raw_parts_mut(rows, count as usize);
        ((*userdata.cast::<ParticleEvaluator>()).follow)(sources, rows);
    }) {
        Ok(()) => raw::OK,
        Err(()) => raw::FAILED,
    }
}

type Evaluator<'a> = dyn FnMut(&[u8], &mut [u8]) -> Result<usize, Error> + 'a;
pub(crate) struct EvaluationCallback<'a> {
    evaluator: RefCell<Box<Evaluator<'a>>>,
    panicked: Cell<bool>,
    error: RefCell<Option<Error>>,
}
impl<'a> EvaluationCallback<'a> {
    pub(crate) fn new(
        evaluator: impl FnMut(&[u8], &mut [u8]) -> Result<usize, Error> + 'a,
    ) -> Self {
        Self {
            evaluator: RefCell::new(Box::new(evaluator)),
            panicked: Cell::new(false),
            error: RefCell::new(None),
        }
    }
    pub(crate) fn check(&self) -> Result<(), Error> {
        if self.panicked.get() {
            Err(panic_error())
        } else {
            Ok(())
        }
    }
    pub(crate) fn take_error(&self) -> Option<Error> {
        self.error.borrow_mut().take()
    }
}
fn panic_error() -> Error {
    Error {
        kind: ErrorKind::CallbackPanicked,
        message: b"scene evaluator panicked".to_vec(),
    }
}
fn failed(message: &[u8]) -> Error {
    Error {
        kind: ErrorKind::Native(raw::FAILED),
        message: message.to_vec(),
    }
}

// Native invokes this synchronously on the owner thread with disjoint buffers.
pub(crate) unsafe extern "C" fn evaluate(
    userdata: *mut c_void,
    input: *const u8,
    input_size: usize,
    output: *mut u8,
    capacity: usize,
    written: *mut usize,
) -> i32 {
    if userdata.is_null()
        || input.is_null()
        || output.is_null()
        || written.is_null()
        || input_size > isize::MAX as usize
        || capacity > isize::MAX as usize
    {
        return raw::INVALID_ARGUMENT;
    }
    // SAFETY: the native installation retains the stable Rc pointer and buffers
    // for this call. Rust retains that Rc until native stop/destroy completes.
    let state = unsafe { &*userdata.cast::<EvaluationCallback<'_>>() };
    unsafe {
        *written = 0;
    }
    if state.panicked.get() {
        return raw::FAILED;
    }
    let result = catch_callback(|| {
        let mut evaluator = state
            .evaluator
            .try_borrow_mut()
            .map_err(|_| failed(b"scene evaluator reentered"))?;
        let input = unsafe { std::slice::from_raw_parts(input, input_size) };
        let output = unsafe { std::slice::from_raw_parts_mut(output, capacity) };
        let size = evaluator(input, output)?;
        if size > capacity {
            return Err(failed(b"scene evaluator exceeded output capacity"));
        }
        Ok(size)
    });
    match result {
        Ok(Ok(size)) => {
            unsafe {
                *written = size;
            }
            raw::OK
        }
        Ok(Err(error)) => {
            *state.error.borrow_mut() = Some(error);
            raw::FAILED
        }
        Err(()) => {
            state.panicked.set(true);
            *state.error.borrow_mut() = Some(panic_error());
            raw::FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uniform_callback_keeps_the_original_error_and_catches_panics() {
        for panic in [false, true] {
            let expected = failed(b"uniform timeline has an invalid curve");
            let failure = expected.clone();
            let evaluator = UniformEvaluator::new(Box::new(move |_, _, _, _| {
                assert!(!panic, "injected uniform panic");
                Err(failure.clone())
            }));
            let text = raw::StringSlice {
                data: b"color".as_ptr().cast(),
                size: 5,
            };
            let mut output = [42.; 4];
            let mut present = 9;
            let status = unsafe {
                evaluate_uniform(
                    std::ptr::from_ref(&evaluator).cast_mut().cast(),
                    7,
                    text,
                    text,
                    0.,
                    output.as_mut_ptr(),
                    &mut present,
                )
            };
            assert_eq!(status, raw::FAILED);
            assert_eq!(output, [42.; 4]);
            assert_eq!(present, 9);
            let actual = evaluator.failure.take_error().unwrap();
            if panic {
                assert_eq!(actual.kind, ErrorKind::CallbackPanicked);
                assert_eq!(actual.message, b"uniform evaluator panicked");
            } else {
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn copies_bounded_output_and_returns_owned_failure_without_unwinding() {
        let state = EvaluationCallback::new(|input, output| {
            output[..input.len()].copy_from_slice(input);
            Ok(input.len())
        });
        let mut output = [0; 4];
        let mut written = 99;
        let pointer = (&state as *const EvaluationCallback<'_>).cast_mut().cast();
        assert_eq!(
            unsafe {
                evaluate(
                    pointer,
                    b"abc".as_ptr(),
                    3,
                    output.as_mut_ptr(),
                    4,
                    &mut written,
                )
            },
            raw::OK
        );
        assert_eq!(&output[..written], b"abc");
        let state = EvaluationCallback::new(|_, _| panic!("fixture panic"));
        let pointer = (&state as *const EvaluationCallback<'_>).cast_mut().cast();
        assert_eq!(
            unsafe {
                evaluate(
                    pointer,
                    b"a".as_ptr(),
                    1,
                    output.as_mut_ptr(),
                    4,
                    &mut written,
                )
            },
            raw::FAILED
        );
        assert_eq!(written, 0);
        assert_eq!(
            state.take_error().unwrap().kind,
            ErrorKind::CallbackPanicked
        );
        assert!(state.check().is_err());
    }
    #[test]
    fn rejects_oversized_output_and_invalid_pointer() {
        let state = EvaluationCallback::new(|_, _| Ok(5));
        let mut output = [0; 4];
        let mut written = 99;
        let pointer = (&state as *const EvaluationCallback<'_>).cast_mut().cast();
        assert_eq!(
            unsafe {
                evaluate(
                    pointer,
                    b"a".as_ptr(),
                    1,
                    output.as_mut_ptr(),
                    4,
                    &mut written,
                )
            },
            raw::FAILED
        );
        assert_eq!(written, 0);
        assert!(state.take_error().is_some());
        assert!(state.check().is_ok());
        assert_eq!(
            unsafe {
                evaluate(
                    std::ptr::null_mut(),
                    b"a".as_ptr(),
                    1,
                    output.as_mut_ptr(),
                    4,
                    &mut written,
                )
            },
            raw::INVALID_ARGUMENT
        );
    }
}
