//! Optional, nonblocking foreign-toplevel observations on the output connection.
use super::client::Client;
use smithay_client_toolkit::{
    reexports::protocols_wlr::foreign_toplevel::v1::client::{
        zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
        zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
    },
    registry::{ProvidesRegistryState, RegistryHandler},
};
use std::collections::{BTreeMap, BTreeSet};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, globals::GlobalList};

#[derive(Clone, Default)]
struct WindowState {
    fullscreen: bool,
    active: bool,
    app_id: String,
    outputs: BTreeSet<u32>,
}

impl WindowState {
    fn relevant_on_outputs(&self, only_active: bool, ignored: &[String], outputs: &[u32]) -> bool {
        self.relevant(only_active, ignored)
            && outputs.iter().any(|output| self.outputs.contains(output))
    }

    fn relevant(&self, only_active: bool, ignored: &[String]) -> bool {
        self.fullscreen
            && (!only_active || self.active)
            && !ignored.iter().any(|pattern| {
                !pattern.is_empty()
                    && self
                        .app_id
                        .as_bytes()
                        .windows(pattern.len())
                        .any(|part| part.eq_ignore_ascii_case(pattern.as_bytes()))
            })
    }
}

struct Window {
    handle: ZwlrForeignToplevelHandleV1,
    pending: WindowState,
    committed: WindowState,
}

pub(super) struct Fullscreen {
    manager: Option<ZwlrForeignToplevelManagerV1>,
    global: Option<u32>,
    windows: BTreeMap<u32, Window>,
    unavailable: Option<String>,
}

impl Fullscreen {
    pub(super) fn new(globals: &GlobalList, qh: &QueueHandle<Client>) -> Self {
        let (manager, unavailable) = match globals.bind(qh, 2..=3, ()) {
            Ok(manager) => (Some(manager), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let global = globals.contents().with_list(|globals| {
            globals
                .iter()
                .find(|global| global.interface == "zwlr_foreign_toplevel_manager_v1")
                .map(|global| global.name)
        });
        Self {
            manager,
            global,
            windows: BTreeMap::new(),
            unavailable,
        }
    }
    pub(super) fn supported(&self) -> bool {
        self.manager.as_ref().is_some_and(Proxy::is_alive)
    }
    pub(super) fn unavailable_reason(&self) -> Option<&str> {
        (!self.supported()).then(|| {
            self.unavailable
                .as_deref()
                .unwrap_or("foreign-toplevel manager disconnected")
        })
    }
    pub(super) fn should_pause(&self, only_active: bool, ignored: &[String]) -> bool {
        self.supported()
            && self
                .windows
                .values()
                .any(|window| window.committed.relevant(only_active, ignored))
    }
    pub(super) fn should_pause_on_outputs(
        &self,
        only_active: bool,
        ignored: &[String],
        outputs: &[u32],
    ) -> bool {
        self.supported()
            && self.windows.values().any(|window| {
                window
                    .committed
                    .relevant_on_outputs(only_active, ignored, outputs)
            })
    }
    fn clear(&mut self, reason: &str) {
        for (_, window) in std::mem::take(&mut self.windows) {
            if window.handle.is_alive() {
                window.handle.destroy();
            }
        }
        self.manager = None;
        self.global = None;
        self.unavailable = Some(reason.into());
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for Client {
    fn event(
        state: &mut Self,
        manager: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if !state
            .fullscreen
            .manager
            .as_ref()
            .is_some_and(|active| active.id() == manager.id())
        {
            if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
                toplevel.destroy();
            }
            return;
        }
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                state.fullscreen.windows.insert(
                    toplevel.id().protocol_id(),
                    Window {
                        handle: toplevel,
                        pending: WindowState::default(),
                        committed: WindowState::default(),
                    },
                );
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {
                state
                    .fullscreen
                    .clear("compositor ended foreign-toplevel observation");
            }
            _ => {}
        }
    }
    wayland_client::event_created_child!(Client, ZwlrForeignToplevelManagerV1, [
        0 => (ZwlrForeignToplevelHandleV1, ())
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for Client {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = handle.id().protocol_id();
        let Some(window) = state
            .fullscreen
            .windows
            .get_mut(&id)
            .filter(|window| window.handle.id() == handle.id())
        else {
            return;
        };
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::OutputEnter { output } => {
                window.pending.outputs.insert(output.id().protocol_id());
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputLeave { output } => {
                window.pending.outputs.remove(&output.id().protocol_id());
            }
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                window.pending.app_id = app_id
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state } => {
                window.pending.fullscreen = false;
                window.pending.active = false;
                for entry in state.chunks_exact(4) {
                    let value = u32::from_ne_bytes(entry.try_into().expect("four-byte state"));
                    window.pending.active |=
                        value == zwlr_foreign_toplevel_handle_v1::State::Activated as u32;
                    window.pending.fullscreen |=
                        value == zwlr_foreign_toplevel_handle_v1::State::Fullscreen as u32;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                window.committed = window.pending.clone()
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                state.fullscreen.windows.remove(&id);
                handle.destroy();
            }
            _ => {}
        }
    }
}

impl RegistryHandler<Client> for Fullscreen {
    fn new_global(
        state: &mut Client,
        _: &Connection,
        qh: &QueueHandle<Client>,
        name: u32,
        interface: &str,
        _: u32,
    ) {
        if interface == "zwlr_foreign_toplevel_manager_v1" && !state.fullscreen.supported() {
            match state.registry().bind_specific(qh, name, 2..=3, ()) {
                Ok(manager) => {
                    state.fullscreen.manager = Some(manager);
                    state.fullscreen.unavailable = None;
                }
                Err(error) => {
                    state.fullscreen.manager = None;
                    state.fullscreen.unavailable = Some(error.to_string());
                }
            }
            state.fullscreen.global = Some(name);
        }
    }
    fn remove_global(
        state: &mut Client,
        _: &Connection,
        _: &QueueHandle<Client>,
        name: u32,
        _: &str,
    ) {
        if state.fullscreen.global == Some(name) {
            if let Some(manager) = state
                .fullscreen
                .manager
                .as_ref()
                .filter(|manager| manager.is_alive())
            {
                manager.stop();
            }
            state
                .fullscreen
                .clear("compositor removed the foreign-toplevel global");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_membership_follows_committed_window_state() {
        let mut window = WindowState {
            fullscreen: true,
            ..Default::default()
        };
        window.outputs.insert(10);
        assert!(window.relevant_on_outputs(false, &[], &[10]));
        assert!(!window.relevant_on_outputs(false, &[], &[20]));
        window.outputs.remove(&10);
        window.outputs.insert(20);
        assert!(!window.relevant_on_outputs(false, &[], &[10]));
        assert!(window.relevant_on_outputs(false, &[], &[20]));
        assert!(!window.relevant_on_outputs(true, &[], &[20]));
        window.app_id = "game.player".into();
        assert!(!window.relevant_on_outputs(false, &["GAME".into()], &[20]));
    }
}
