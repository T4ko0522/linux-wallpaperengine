//! Desktop-wide idle observations, independent of wallpaper pointer input.
use super::client::Client;
use smithay_client_toolkit::{
    reexports::protocols::ext::idle_notify::v1::client::{
        ext_idle_notification_v1::{self, ExtIdleNotificationV1},
        ext_idle_notifier_v1::ExtIdleNotifierV1,
    },
    registry::{ProvidesRegistryState, RegistryHandler},
};
use std::collections::BTreeMap;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, globals::GlobalList, protocol::wl_seat::WlSeat,
};

const IDLE_TIMEOUT_MS: u32 = 10 * 60 * 1_000;

fn all_seats_idle(seats: impl Iterator<Item = bool>) -> bool {
    let mut seats = seats.peekable();
    seats.peek().is_some() && seats.all(|idle| idle)
}

#[derive(Default)]
pub(super) struct Idle {
    manager: Option<ExtIdleNotifierV1>,
    global: Option<u32>,
    seats: BTreeMap<u32, (ExtIdleNotificationV1, bool)>,
}

impl Idle {
    pub(super) fn new(globals: &GlobalList, qh: &QueueHandle<Client>) -> Self {
        Self {
            manager: globals.bind(qh, 1..=2, ()).ok(),
            global: globals.contents().with_list(|globals| {
                globals
                    .iter()
                    .find(|global| global.interface == "ext_idle_notifier_v1")
                    .map(|global| global.name)
            }),
            seats: BTreeMap::new(),
        }
    }
    pub(super) fn idle(&self) -> bool {
        self.manager.as_ref().is_some_and(Proxy::is_alive)
            && all_seats_idle(self.seats.values().map(|(_, idle)| *idle))
    }
    pub(super) fn observe(&mut self, seat: WlSeat, qh: &QueueHandle<Client>) {
        let Some(manager) = self.manager.as_ref().filter(|manager| manager.is_alive()) else {
            return;
        };
        let id = seat.id().protocol_id();
        if self.seats.contains_key(&id) {
            return;
        }
        let notification = if manager.version() >= 2 {
            manager.get_input_idle_notification(IDLE_TIMEOUT_MS, &seat, qh, id)
        } else {
            manager.get_idle_notification(IDLE_TIMEOUT_MS, &seat, qh, id)
        };
        self.seats.insert(id, (notification, false));
    }
    pub(super) fn remove_seat(&mut self, seat: &WlSeat) {
        if let Some((notification, _)) = self.seats.remove(&seat.id().protocol_id()) {
            notification.destroy();
        }
    }
    fn clear(&mut self) {
        for (_, (notification, _)) in std::mem::take(&mut self.seats) {
            notification.destroy();
        }
        if let Some(manager) = self.manager.take() {
            manager.destroy();
        }
        self.global = None;
    }
}

impl Dispatch<ExtIdleNotifierV1, ()> for Client {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotifierV1,
        _: smithay_client_toolkit::reexports::protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ExtIdleNotificationV1, u32> for Client {
    fn event(
        state: &mut Self,
        notification: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        seat: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some((_, idle)) = state
            .idle
            .seats
            .get_mut(seat)
            .filter(|(active, _)| active.id() == notification.id())
        {
            match event {
                ext_idle_notification_v1::Event::Idled => *idle = true,
                ext_idle_notification_v1::Event::Resumed => *idle = false,
                _ => {}
            }
        }
    }
}
impl RegistryHandler<Client> for Idle {
    fn new_global(
        state: &mut Client,
        _: &Connection,
        qh: &QueueHandle<Client>,
        name: u32,
        interface: &str,
        _: u32,
    ) {
        if interface == "ext_idle_notifier_v1" && state.idle.manager.is_none() {
            state.idle.manager = state.registry().bind_specific(qh, name, 1..=2, ()).ok();
            state.idle.global = Some(name);
            state.observe_idle_seats(qh);
        }
    }
    fn remove_global(
        state: &mut Client,
        _: &Connection,
        _: &QueueHandle<Client>,
        name: u32,
        _: &str,
    ) {
        if state.idle.global == Some(name) {
            state.idle.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_detector_or_any_active_seat_keeps_normal_playback() {
        assert!(!all_seats_idle([].into_iter()));
        assert!(!all_seats_idle([false].into_iter()));
        assert!(!all_seats_idle([true, false].into_iter()));
        assert!(all_seats_idle([true, true].into_iter()));
        assert!(!all_seats_idle([false, true].into_iter()));
    }
}
