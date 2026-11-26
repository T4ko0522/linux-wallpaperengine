use std::collections::VecDeque;

/// Surface-local logical coordinates and the complete currently pressed button mask.
/// Bits 0, 1 and 2 correspond to left, right and middle buttons.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PointerInput {
    pub sequence: u64,
    pub position: (f64, f64),
    pub buttons: u32,
    pub inside: bool,
}

#[derive(Default)]
pub(crate) struct PointerQueue {
    current: PointerInput,
    pending: VecDeque<PointerInput>,
}
impl PointerQueue {
    pub fn push(
        &mut self,
        sequence: u64,
        position: (f64, f64),
        inside: bool,
        button: Option<(u32, bool)>,
    ) {
        self.current.sequence = sequence;
        self.current.position = position;
        self.current.inside = inside;
        if let Some((button, down)) = button {
            let bit = match button {
                0x110 => 1,
                0x111 => 2,
                0x112 => 4,
                _ => 0,
            };
            if down {
                self.current.buttons |= bit;
            } else {
                self.current.buttons &= !bit;
            }
        }
        if !inside {
            self.current.buttons = 0;
        }
        if self.pending.len() >= 2
            && self
                .pending
                .iter()
                .rev()
                .take(2)
                .all(|last| last.buttons == self.current.buttons && last.inside == inside)
        {
            self.pending.pop_back();
        }
        // Keep input storage bounded even when no playback owner consumes it.
        // Complete masks let consumers recover the final button state after overflow.
        if self.pending.len() == 256 {
            self.pending.pop_front();
        }
        self.pending.push_back(self.current);
    }
    pub fn release(&mut self, sequence: u64) {
        self.push(sequence, self.current.position, false, None);
    }
    pub fn take(&mut self) -> Vec<PointerInput> {
        self.pending.drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn click_transitions_survive_motion_and_leave_releases_held_buttons() {
        let mut input = PointerQueue::default();
        input.push(1, (10.0, 20.0), true, None);
        input.push(2, (11.0, 21.0), true, Some((0x110, true)));
        input.push(3, (12.0, 22.0), true, None);
        input.push(4, (12.0, 22.0), false, None);
        let events = input.take();
        assert_eq!(
            events.iter().map(|event| event.buttons).collect::<Vec<_>>(),
            [0, 1, 1, 0]
        );
        assert_eq!(events[1].position, (11.0, 21.0));
        assert_eq!(events[2].position, (12.0, 22.0));
        assert!(!events[3].inside);
        assert!(input.take().is_empty());
    }
    #[test]
    fn an_unconsumed_surface_keeps_bounded_input_and_the_latest_button_mask() {
        let mut input = PointerQueue::default();
        for sequence in 0..1024 {
            input.push(
                sequence,
                (sequence as f64, 0.0),
                true,
                Some((0x111, sequence % 2 == 0)),
            );
        }
        let events = input.take();
        assert_eq!(events.len(), 256);
        assert_eq!(events.last().unwrap().buttons, 0);
        assert_eq!(events.last().unwrap().position, (1023.0, 0.0));
    }
}
