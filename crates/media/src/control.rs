use std::collections::VecDeque;
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Action {
    Load,
    LoadSource { source: usize, start: f64 },
    SoftwareDecode,
    Mute(bool),
    Volume(f64),
    Pause(bool),
    GetVolume,
    GetFrame,
}
#[derive(Default)]
pub(crate) struct Queue {
    waiting: VecDeque<Action>,
    flight: Option<(u64, Action)>,
    next_id: u64,
}
impl Queue {
    pub fn is_idle(&self) -> bool {
        self.waiting.is_empty() && self.flight.is_none()
    }

    pub fn enqueue<const N: usize>(&mut self, actions: [Action; N]) -> Result<(), String> {
        if self.waiting.len() + usize::from(self.flight.is_some()) + N > 64 {
            return Err("media control queue is full".into());
        }
        self.waiting.extend(actions);
        Ok(())
    }
    pub fn next(&mut self) -> Option<(u64, Action)> {
        if self.flight.is_some() {
            return None;
        }
        let action = self.waiting.pop_front()?;
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("control request id exhausted");
        let request = (self.next_id, action);
        self.flight = Some(request);
        Some(request)
    }
    pub fn complete(&mut self, id: u64) -> Option<Action> {
        if self.flight.is_some_and(|(expected, _)| expected == id) {
            self.flight.take().map(|(_, action)| action)
        } else {
            None
        }
    }
    pub fn discard_failed_source_command(&mut self) -> bool {
        if self
            .flight
            .is_some_and(|(_, action)| matches!(action, Action::LoadSource { .. }))
        {
            self.flight.take();
            true
        } else {
            false
        }
    }

    pub fn discard_queued_sources(&mut self) {
        self.waiting
            .retain(|action| !matches!(action, Action::LoadSource { .. }));
    }

    pub fn cancel(&mut self) {
        self.waiting.clear();
        self.flight = None;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delayed_and_out_of_order_replies_cannot_unmute_or_overtake_pause() {
        let mut queue = Queue::default();
        queue
            .enqueue([
                Action::Mute(true),
                Action::Volume(40.0),
                Action::Mute(false),
                Action::Pause(false),
                Action::Pause(true),
            ])
            .unwrap();
        let first = queue.next().unwrap();
        assert_eq!(first.1, Action::Mute(true));
        assert!(queue.next().is_none()); // delayed acknowledgment
        assert!(queue.complete(first.0 + 1).is_none()); // unsolicited future reply
        assert!(queue.next().is_none());
        assert_eq!(queue.complete(first.0), Some(Action::Mute(true)));
        let volume = queue.next().unwrap();
        assert_eq!(volume.1, Action::Volume(40.0));
        assert!(queue.complete(first.0).is_none()); // duplicate old reply
        assert!(queue.next().is_none());
        queue.complete(volume.0);
        for expected in [
            Action::Mute(false),
            Action::Pause(false),
            Action::Pause(true),
        ] {
            let (id, action) = queue.next().unwrap();
            assert_eq!(action, expected);
            queue.complete(id);
        }
        assert!(queue.next().is_none());
    }
    #[test]
    fn failure_discards_unmute_and_later_playback_requests() {
        let mut queue = Queue::default();
        queue
            .enqueue([
                Action::Mute(true),
                Action::Volume(40.0),
                Action::Mute(false),
                Action::Pause(false),
            ])
            .unwrap();
        let (id, _) = queue.next().unwrap();
        queue.complete(id);
        let (id, _) = queue.next().unwrap();
        queue.cancel(); // native error for volume, before it is acknowledged
        assert!(queue.complete(id).is_none());
        assert!(queue.next().is_none());
    }
}
