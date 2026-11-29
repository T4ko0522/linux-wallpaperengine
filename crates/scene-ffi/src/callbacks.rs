use crate::{Error, raw};
use std::{
    cell::RefCell,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
};

type EvaluateVisibility = dyn FnMut(i32, u32, f32, bool) -> Result<Option<bool>, Error>;
pub(crate) struct EffectVisibilityEvaluator {
    evaluate: RefCell<Box<EvaluateVisibility>>,
    pub(crate) failure: CallbackFailure,
}
impl EffectVisibilityEvaluator {
    pub(crate) fn new(evaluate: Box<EvaluateVisibility>) -> Self {
        Self {
            evaluate: RefCell::new(evaluate),
            failure: CallbackFailure::default(),
        }
    }
}

#[derive(Default)]
pub(crate) struct CallbackFailure(RefCell<Option<Error>>);
impl CallbackFailure {
    pub(crate) fn capture<T>(
        &self,
        operation: &str,
        evaluate: impl FnOnce() -> Result<T, Error>,
    ) -> Result<T, ()> {
        let error = match catch_callback(evaluate) {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(error)) => error,
            Err(()) => Error {
                kind: crate::ErrorKind::CallbackPanicked,
                message: format!("{operation} evaluator panicked").into_bytes(),
            },
        };
        self.0.borrow_mut().get_or_insert(error);
        Err(())
    }
    pub(crate) fn take_error(&self) -> Option<Error> {
        self.0.borrow_mut().take()
    }
}
pub(crate) type ParticleAnimationEvaluator =
    fn(raw::ParticleAnimation, &mut [raw::ParticleAnimationRow]) -> bool;
pub(crate) type TextureAnimationEvaluator = fn(f64, &[f32], &[f32]) -> Option<u32>;

pub(crate) fn catch_callback<T>(callback: impl FnOnce() -> T) -> Result<T, ()> {
    match catch_unwind(AssertUnwindSafe(callback)) {
        Ok(value) => Ok(value),
        Err(payload) => {
            // Dropping an arbitrary payload can itself unwind. Reclaim the
            // original payload and contain a destructor panic at this boundary.
            if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(secondary);
            }
            Err(())
        }
    }
}

pub(crate) unsafe extern "C" fn evaluate_texture_animation(
    userdata: *mut c_void,
    time: f64,
    cycle: *const f32,
    cycle_count: u32,
    frames: *const f32,
    frame_count: u32,
    selected: *mut u32,
) -> i32 {
    if userdata.is_null()
        || selected.is_null()
        || (cycle.is_null() && cycle_count != 0)
        || (frames.is_null() && frame_count != 0)
    {
        return raw::INVALID_ARGUMENT;
    }
    let evaluate = unsafe { *userdata.cast::<TextureAnimationEvaluator>() };
    let cycle = if cycle_count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(cycle, cycle_count as usize) }
    };
    let frames = if frame_count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(frames, frame_count as usize) }
    };
    match catch_callback(|| evaluate(time, cycle, frames)) {
        Ok(frame) => {
            unsafe {
                *selected = frame.unwrap_or(u32::MAX);
            }
            raw::OK
        }
        Err(()) => raw::FAILED,
    }
}

pub(crate) unsafe extern "C" fn evaluate_particle_animation(
    userdata: *mut c_void,
    input: *const raw::ParticleAnimation,
    rows: *mut raw::ParticleAnimationRow,
    count: u32,
) -> i32 {
    if userdata.is_null() || input.is_null() || (rows.is_null() && count != 0) {
        return raw::INVALID_ARGUMENT;
    }
    // The render owner retains the callback and lends the rows for this call only.
    let evaluate = unsafe { *userdata.cast::<ParticleAnimationEvaluator>() };
    let input = unsafe { *input };
    let rows = if count == 0 {
        &mut []
    } else {
        unsafe { std::slice::from_raw_parts_mut(rows, count as usize) }
    };
    match catch_callback(|| evaluate(input, rows)) {
        Ok(true) => raw::OK,
        Ok(false) | Err(()) => raw::FAILED,
    }
}

pub(crate) unsafe extern "C" fn evaluate_effect_visibility(
    userdata: *mut c_void,
    image_id: i32,
    effect_index: u32,
    time: f32,
    current: u32,
    value: *mut u32,
    present: *mut u32,
) -> i32 {
    if userdata.is_null() || value.is_null() || present.is_null() || current > 1 {
        return raw::INVALID_ARGUMENT;
    }
    // The renderer invokes the callback synchronously with a retained Rc.
    let evaluator = unsafe { &*userdata.cast::<EffectVisibilityEvaluator>() };
    match evaluator.failure.capture("effect visibility", || {
        let mut evaluate = evaluator.evaluate.try_borrow_mut().map_err(|_| Error {
            kind: crate::ErrorKind::Native(raw::FAILED),
            message: b"effect visibility evaluator is already borrowed".to_vec(),
        })?;
        evaluate(image_id, effect_index, time, current == 1)
    }) {
        Ok(visibility) => {
            unsafe {
                present.write(u32::from(visibility.is_some()));
                if let Some(visibility) = visibility {
                    value.write(u32::from(visibility));
                }
            }
            raw::OK
        }
        Err(()) => raw::FAILED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        panic::panic_any,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[test]
    fn texture_animation_borrows_both_duration_tables_and_returns_the_selected_frame() {
        let evaluate: TextureAnimationEvaluator = |time, cycle, frames| {
            assert_eq!(time, 2.0);
            assert_eq!(cycle, [1.0, 2.0]);
            assert_eq!(frames, [0.5, 2.5]);
            Some(1)
        };
        let mut selected = u32::MAX;
        let status = unsafe {
            evaluate_texture_animation(
                std::ptr::from_ref(&evaluate).cast_mut().cast(),
                2.0,
                [1.0, 2.0].as_ptr(),
                2,
                [0.5, 2.5].as_ptr(),
                2,
                &mut selected,
            )
        };
        assert_eq!((status, selected), (raw::OK, 1));
    }

    #[test]
    fn texture_animation_reports_no_frame_and_catches_panics_without_writing_the_output() {
        let mut selected = 7;
        let mut evaluate: TextureAnimationEvaluator = |_, _, _| None;
        let invoke = |evaluate: &TextureAnimationEvaluator, selected: &mut u32| unsafe {
            evaluate_texture_animation(
                std::ptr::from_ref(evaluate).cast_mut().cast(),
                0.0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                selected,
            )
        };
        assert_eq!(invoke(&evaluate, &mut selected), raw::OK);
        assert_eq!(selected, u32::MAX);
        evaluate = |_, _, _| panic!("fixture panic");
        selected = 7;
        assert_eq!(invoke(&evaluate, &mut selected), raw::FAILED);
        assert_eq!(selected, 7);
    }

    #[test]
    fn texture_animation_rejects_a_missing_nonempty_duration_table() {
        let evaluate: TextureAnimationEvaluator = |_, _, _| panic!("unexpected callback");
        let mut selected = 7;
        let status = unsafe {
            evaluate_texture_animation(
                std::ptr::from_ref(&evaluate).cast_mut().cast(),
                0.0,
                std::ptr::null(),
                1,
                std::ptr::null(),
                0,
                &mut selected,
            )
        };
        assert_eq!((status, selected), (raw::INVALID_ARGUMENT, 7));
    }

    fn invoke(evaluator: &EffectVisibilityEvaluator, current: u32) -> (i32, u32, u32) {
        let userdata = std::ptr::from_ref(evaluator).cast_mut().cast();
        let (mut value, mut present) = (1, u32::MAX);
        let status = unsafe {
            evaluate_effect_visibility(userdata, 17, 2, 0.5, current, &mut value, &mut present)
        };
        (status, value, present)
    }

    #[test]
    fn returns_the_sampled_visibility_and_passes_the_current_value() {
        let evaluator: EffectVisibilityEvaluator =
            EffectVisibilityEvaluator::new(Box::new(|image, index, time, current| {
                assert_eq!((image, index, time, current), (17, 2, 0.5, true));
                Ok(Some(false))
            }));
        assert_eq!(invoke(&evaluator, 1), (raw::OK, 0, 1));
    }

    #[test]
    fn leaves_the_visibility_value_untouched_when_no_sample_is_present() {
        let evaluator: EffectVisibilityEvaluator =
            EffectVisibilityEvaluator::new(Box::new(|_, _, _, current| {
                assert!(!current);
                Ok(None)
            }));
        assert_eq!(invoke(&evaluator, 0), (raw::OK, 1, 0));
    }

    #[test]
    fn rejects_an_invalid_current_value_without_calling_the_evaluator() {
        let evaluator: EffectVisibilityEvaluator =
            EffectVisibilityEvaluator::new(Box::new(|_, _, _, _| panic!("unexpected callback")));
        assert_eq!(invoke(&evaluator, 2), (raw::INVALID_ARGUMENT, 1, u32::MAX));
    }

    #[test]
    fn maps_a_panic_to_callback_failure() {
        let evaluator: EffectVisibilityEvaluator =
            EffectVisibilityEvaluator::new(Box::new(|_, _, _, _| panic!("fixture panic")));
        assert_eq!(invoke(&evaluator, 1), (raw::FAILED, 1, u32::MAX));
    }

    #[test]
    fn effect_visibility_retains_the_original_evaluation_error() {
        let expected = Error {
            kind: crate::ErrorKind::Native(raw::FAILED),
            message: b"effect timeline sampler rejected the keyframe".to_vec(),
        };
        let failure = expected.clone();
        let evaluator =
            EffectVisibilityEvaluator::new(Box::new(move |_, _, _, _| Err(failure.clone())));
        assert_eq!(invoke(&evaluator, 1).0, raw::FAILED);
        assert_eq!(evaluator.failure.take_error(), Some(expected));
    }

    #[test]
    fn effect_visibility_reports_a_reentrant_evaluator_without_panicking() {
        let evaluator = EffectVisibilityEvaluator::new(Box::new(|_, _, _, _| Ok(None)));
        let _borrow = evaluator.evaluate.borrow_mut();
        assert_eq!(invoke(&evaluator, 1).0, raw::FAILED);
        let error = evaluator.failure.take_error().unwrap();
        assert_eq!(
            error.message,
            b"effect visibility evaluator is already borrowed"
        );
    }

    #[test]
    fn effect_visibility_retains_callback_panic_diagnostics() {
        let evaluator =
            EffectVisibilityEvaluator::new(Box::new(|_, _, _, _| panic!("fixture panic")));
        assert_eq!(invoke(&evaluator, 1).0, raw::FAILED);
        let failure = evaluator.failure.take_error().unwrap();
        assert_eq!(failure.kind, crate::ErrorKind::CallbackPanicked);
        assert_eq!(failure.message, b"effect visibility evaluator panicked");
    }

    struct CountedPayload(Arc<AtomicUsize>);

    impl Drop for CountedPayload {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn failed_callback_releases_its_panic_payload() {
        let drops = Arc::new(AtomicUsize::new(0));
        let payload_drops = drops.clone();
        let evaluator: EffectVisibilityEvaluator =
            EffectVisibilityEvaluator::new(Box::new(move |_, _, _, _| {
                panic_any(CountedPayload(payload_drops.clone()));
            }));

        assert_eq!(invoke(&evaluator, 1), (raw::FAILED, 1, u32::MAX));
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn failed_callback_contains_a_panic_from_payload_drop() {
        struct PanickingPayload {
            _payload: CountedPayload,
        }
        impl Drop for PanickingPayload {
            fn drop(&mut self) {
                panic!("panic in payload destructor");
            }
        }
        let drops = Arc::new(AtomicUsize::new(0));
        let payload_drops = drops.clone();
        let evaluator: EffectVisibilityEvaluator =
            EffectVisibilityEvaluator::new(Box::new(move |_, _, _, _| {
                panic_any(PanickingPayload {
                    _payload: CountedPayload(payload_drops.clone()),
                });
            }));

        assert_eq!(invoke(&evaluator, 1), (raw::FAILED, 1, u32::MAX));
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }
}
