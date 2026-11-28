use std::{cell::RefCell, rc::Rc};

use gpui_kit::{
    EntityId, HitboxBehavior, IntoElement, ScrollDelta, ScrollEvent, ScrollHandle, Styled, Window,
    canvas, px,
};

use crate::wheel_motion::WheelMotion;

#[derive(Clone, Default)]
pub(crate) struct SmoothWheel(Rc<RefCell<WheelState>>);

#[derive(Default)]
struct WheelState {
    motion: WheelMotion,
    frame_pending: bool,
}

impl SmoothWheel {
    pub(crate) fn cancel(&self) {
        self.0.borrow_mut().motion.cancel();
    }

    pub(crate) fn overlay(&self, handle: ScrollHandle) -> impl IntoElement {
        let wheel = self.clone();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let view = window.current_view();
                let line_height = f32::from(window.line_height());
                // Capture wheel notches before the viewport's native scroll handler.
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if !phase.capture() || !hitbox.should_handle_scroll(window) {
                        return;
                    }
                    let ScrollDelta::Lines(lines) = event.delta else {
                        wheel.cancel();
                        return;
                    };
                    if cx.reduce_motion() {
                        wheel.cancel();
                        return;
                    }
                    let lines = if lines.y == 0. { lines.x } else { lines.y };
                    let max = f32::from(handle.max_offset().y);
                    if lines == 0. || !lines.is_finite() || max <= 0. {
                        return;
                    }
                    wheel.0.borrow_mut().motion.retarget(
                        -f32::from(handle.offset().y),
                        -lines * line_height,
                        max,
                        cx.background_executor().now(),
                    );
                    wheel.request_frame(window, &handle, view);
                    cx.stop_propagation();
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn request_frame(&self, window: &Window, handle: &ScrollHandle, view: EntityId) {
        {
            let mut state = self.0.borrow_mut();
            if state.frame_pending || !state.motion.is_active() {
                return;
            }
            state.frame_pending = true;
        }

        let wheel = self.clone();
        let handle = handle.clone();
        window.on_next_frame(move |window, cx| {
            let mut state = wheel.0.borrow_mut();
            state.frame_pending = false;
            if cx.reduce_motion() {
                state.motion.cancel();
                return;
            }
            let max = f32::from(handle.max_offset().y);
            let Some(y) = state.motion.advance(max, cx.background_executor().now()) else {
                return;
            };
            drop(state);

            let mut offset = handle.offset();
            if offset.y != px(-y) {
                offset.y = px(-y);
                handle.set_offset(offset);
                cx.notify(view);
            }
            wheel.request_frame(window, &handle, view);
        });
    }
}
