use crate::{Error, ErrorKind, raw};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
};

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
    let result = catch_unwind(AssertUnwindSafe(|| {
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
    }));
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
        Err(_) => {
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
