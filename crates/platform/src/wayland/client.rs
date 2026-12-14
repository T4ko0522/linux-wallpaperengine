use super::{BufferSize, FrameGate, FrameToken, SurfaceConfiguration, bind_version};
use super::{FrameSubmission, presentation::Presentation};
use crate::Result;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, SurfaceData},
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat,
    output::{OutputHandler, OutputInfo, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
};
use std::{collections::BTreeMap, time::Duration};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_callback, wl_output, wl_pointer, wl_seat, wl_surface},
};

/// Ephemeral layer generation, never a persistent assignment key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct OutputKey(pub(crate) u64);
impl OutputKey {
    pub fn generation(self) -> u64 {
        self.0
    }
}
#[derive(Debug, Clone)]
pub struct Output {
    pub key: OutputKey,
    /// Connector name supplied by wl_output v4 or xdg-output v2+. None means
    /// persistent assignment is unavailable; registry IDs are not a substitute.
    pub name: Option<String>,
    pub info: OutputInfo,
    pub size: Option<BufferSize>,
}
#[derive(Debug, Clone)]
pub enum Event {
    OutputChanged(Output),
    OutputRetired(OutputKey),
    AllOutputsLost {
        outputs: Vec<OutputKey>,
    },
    TopologyChanged,
    Input {
        output: OutputKey,
        position: (f64, f64),
        kind: PointerEventKind,
    },
    Diagnostic(String),
}
pub(crate) struct Surface {
    pub output: wl_output::WlOutput,
    pub layer: LayerSurface,
    pub snapshot: Output,
    pub gate: FrameGate,
    pub pending_callback: Option<wl_callback::WlCallback>,
    pub retired: bool,
    pub configuration: SurfaceConfiguration,
    pub requested: Option<(u32, u32)>,
    pub current_layer: Layer,
    pub pointer: super::pointer::PointerQueue,
}
pub(crate) struct Client {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    compositor: CompositorState,
    shell: LayerShell,
    pub surfaces: BTreeMap<OutputKey, Surface>,
    pointers: Vec<(wl_seat::WlSeat, wl_pointer::WlPointer)>,
    pub events: Vec<Event>,
    pub presentation: Presentation,
    pub(super) idle: super::idle::Idle,
    pub(super) fullscreen: super::fullscreen::Fullscreen,
    pub advertised: Vec<(String, u32)>,
    fps: u32,
    input_sequence: u64,
}
impl Client {
    pub fn connect(fps: u32) -> Result<(Connection, EventQueue<Self>, Self)> {
        Self::from_connection(Connection::connect_to_env()?, fps)
    }
    fn from_connection(conn: Connection, fps: u32) -> Result<(Connection, EventQueue<Self>, Self)> {
        FrameGate::new(0, fps)?;
        let (globals, mut queue) = registry_queue_init::<Self>(&conn)?;
        let qh = queue.handle();
        let advertised = globals.contents().with_list(|gs| {
            gs.iter()
                .map(|g| (g.interface.clone(), g.version))
                .collect::<Vec<_>>()
        });
        // SCTK negotiates min(advertised, supported), including hotplug globals.
        for (name, min, max) in [("wl_compositor", 3, 6), ("zwlr_layer_shell_v1", 1, 4)] {
            bind_version(
                name,
                advertised.iter().find(|(n, _)| n == name).map(|(_, v)| *v),
                min,
                max,
            )?;
        }
        let mut client = Self {
            registry: RegistryState::new(&globals),
            outputs: OutputState::new(&globals, &qh),
            seats: SeatState::new(&globals, &qh),
            compositor: CompositorState::bind(&globals, &qh)?,
            shell: LayerShell::bind(&globals, &qh)?,
            surfaces: BTreeMap::new(),
            pointers: vec![],
            input_sequence: 0,
            events: vec![],
            fullscreen: super::fullscreen::Fullscreen::new(&globals, &qh),
            idle: super::idle::Idle::new(&globals, &qh),
            presentation: Presentation::new(globals),
            advertised,
            fps,
        };
        client.observe_idle_seats(&qh);
        queue.roundtrip(&mut client)?;
        Ok((conn, queue, client))
    }
    pub(super) fn fullscreen_pause_on_outputs(
        &self,
        only_active: bool,
        ignored: &[String],
        names: &[String],
    ) -> bool {
        let outputs: Vec<_> = self
            .outputs
            .outputs()
            .filter(|output| {
                self.outputs
                    .info(output)
                    .and_then(|info| info.name)
                    .is_some_and(|name| names.contains(&name))
            })
            .map(|output| output.id().protocol_id())
            .collect();
        self.fullscreen
            .should_pause_on_outputs(only_active, ignored, &outputs)
    }
    pub fn enumerate(&self) -> Vec<OutputInfo> {
        self.outputs
            .outputs()
            .filter_map(|o| self.outputs.info(&o))
            .collect()
    }
    pub(super) fn observe_idle_seats(&mut self, qh: &QueueHandle<Self>) {
        for seat in self.seats.seats() {
            self.idle.observe(seat, qh);
        }
    }
    pub fn open(
        &mut self,
        name: &str,
        requested: Option<(u32, u32)>,
        qh: &QueueHandle<Self>,
    ) -> Result<OutputKey> {
        if self
            .surfaces
            .values()
            .any(|s| !s.retired && s.snapshot.name.as_deref() == Some(name))
        {
            return Err("output already open".into());
        }
        let found: Vec<_> = self
            .outputs
            .outputs()
            .filter_map(|o| {
                self.outputs
                    .info(&o)
                    .filter(|i| i.name.as_deref() == Some(name))
                    .map(|i| (o, i))
            })
            .collect();
        if found.len() != 1 {
            return Err(format!("output {name:?} unavailable or ambiguous; wl_output v4 or xdg-output v2 name required").into());
        }
        let (output, info) = found.into_iter().next().unwrap();
        if let Some(size) = requested {
            BufferSize::new(size, info.scale_factor)?;
        }
        let key = OutputKey(crate::NEXT_GROUP.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let surface = self.compositor.create_surface(qh);
        let layer = self.shell.create_layer_surface(
            qh,
            surface,
            Layer::Background,
            Some("linux-wallpaperengine"),
            Some(&output),
        );
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_exclusive_zone(-1);
        if let Some((w, h)) = requested {
            layer.set_anchor(Anchor::TOP | Anchor::LEFT);
            layer.set_size(w, h);
        } else {
            layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
            layer.set_size(0, 0);
        }
        layer.commit();
        self.surfaces.insert(
            key,
            Surface {
                output,
                layer,
                snapshot: Output {
                    key,
                    name: info.name.clone(),
                    info,
                    size: None,
                },
                gate: FrameGate::new(key.0, self.fps)?,
                pending_callback: None,
                retired: false,
                configuration: SurfaceConfiguration::default(),
                requested,
                current_layer: Layer::Background,
                pointer: super::pointer::PointerQueue::default(),
            },
        );
        Ok(key)
    }
    pub fn request_presentation(
        &mut self,
        key: OutputKey,
        token: FrameToken,
        qh: &QueueHandle<Self>,
    ) -> FrameSubmission {
        let surface = &self.surfaces[&key];
        self.presentation
            .request(key, token, &surface.output, surface.layer.wl_surface(), qh)
    }
    pub fn validate_layer(&self, layer: Layer) -> Result<()> {
        if layer != Layer::Background
            && !self
                .advertised
                .iter()
                .any(|(name, version)| name == "zwlr_layer_shell_v1" && *version >= 2)
        {
            return Err("changing output layers requires zwlr_layer_shell_v1 v2".into());
        }
        Ok(())
    }
    pub fn set_layer(&mut self, key: OutputKey, layer: Layer) -> Result<()> {
        self.validate_layer(layer)?;
        let surface = self
            .surfaces
            .get_mut(&key)
            .filter(|surface| !surface.retired)
            .ok_or("output is absent or retired")?;
        if surface.current_layer != layer {
            surface.layer.set_layer(layer);
            surface.layer.commit();
            surface.current_layer = layer;
        }
        Ok(())
    }

    pub fn retire(&mut self, key: OutputKey) {
        if let Some(s) = self.surfaces.get_mut(&key) {
            if s.retired {
                return;
            }
            s.retired = true;
            s.clear_callback();
            self.presentation.retire(key);
            self.events.push(Event::OutputRetired(key));
            if self.surfaces.values().all(|s| s.retired) {
                self.events.push(Event::AllOutputsLost {
                    outputs: self.surfaces.keys().copied().collect(),
                });
            }
        }
    }
    fn key(&self, surface: &wl_surface::WlSurface) -> Option<OutputKey> {
        self.surfaces
            .iter()
            .find(|(_, s)| !s.retired && s.layer.wl_surface() == surface)
            .map(|(k, _)| *k)
    }
    fn update_size(&mut self, key: OutputKey, logical: (u32, u32), scale: i32) {
        let surface = self.surfaces[&key].layer.wl_surface();
        // v6 preferred scale starts at 1. SCTK suppresses callbacks when a
        // preferred value equals that default, so callback history is insufficient.
        let configured = if surface.version() >= 6 {
            BufferSize::new(
                logical,
                surface
                    .data::<SurfaceData>()
                    .expect("SCTK surface data")
                    .scale_factor(),
            )
        } else {
            self.surfaces[&key].configuration.configure(logical, scale)
        };
        match configured {
            Ok(size) => {
                let s = self.surfaces.get_mut(&key).unwrap();
                s.snapshot.size = Some(size);
                self.events.push(Event::OutputChanged(s.snapshot.clone()));
            }
            Err(e) => {
                self.events.push(Event::Diagnostic(e.to_string()));
                self.retire(key);
            }
        }
    }
    pub fn ready(&self, now: Duration) -> Vec<OutputKey> {
        self.surfaces
            .iter()
            .filter(|(_, s)| !s.retired && s.snapshot.size.is_some() && s.gate.ready(now))
            .map(|(k, _)| *k)
            .collect()
    }
}
impl OutputHandler for Client {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        let _ = output;
        self.events.push(Event::TopologyChanged);
    }
    fn update_output(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.events.push(Event::TopologyChanged);
        if let Some(info) = self.outputs.info(&output) {
            let keys: Vec<_> = self
                .surfaces
                .iter()
                .filter(|(_, s)| !s.retired && s.output == output)
                .map(|(k, _)| *k)
                .collect();
            for key in keys {
                let s = self.surfaces.get_mut(&key).unwrap();
                s.snapshot.info = info.clone();
                s.snapshot.name = info.name.clone();
                if let Some(size) = s.snapshot.size {
                    self.update_size(key, size.logical, info.scale_factor);
                }
            }
        }
    }
    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.events.push(Event::TopologyChanged);
        let keys: Vec<_> = self
            .surfaces
            .iter()
            .filter(|(_, s)| s.output == output)
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            self.retire(key);
        }
    }
}
impl LayerShellHandler for Client {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if let Some(key) = self.key(layer.wl_surface()) {
            self.retire(key);
        }
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        // SCTK ACKs this serial before invoking us. EGL buffers are created only
        // after this callback; a configure is in surface logical units.
        if let Some(key) = self.key(layer.wl_surface()) {
            let s = &self.surfaces[&key];
            let fallback = s.requested.or(s
                .snapshot
                .info
                .logical_size
                .and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))));
            let (w, h) = configure.new_size;
            let logical = (
                if w == 0 {
                    fallback.map_or(0, |v| v.0)
                } else {
                    w
                },
                if h == 0 {
                    fallback.map_or(0, |v| v.1)
                } else {
                    h
                },
            );
            self.update_size(key, logical, s.snapshot.info.scale_factor);
        }
    }
}
impl CompositorHandler for Client {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        factor: i32,
    ) {
        if let Some(key) = self.key(surface) {
            if let Err(e) = self
                .surfaces
                .get_mut(&key)
                .unwrap()
                .configuration
                .preferred_scale(factor)
            {
                self.events.push(Event::Diagnostic(e.to_string()));
                self.retire(key);
                return;
            }
            if let Some(size) = self.surfaces[&key].snapshot.size {
                self.update_size(key, size.logical, factor);
            }
        }
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}
impl Dispatch<wl_callback::WlCallback, (OutputKey, FrameToken)> for Client {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        data: &(OutputKey, FrameToken),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(s) = state.surfaces.get_mut(&data.0) {
            if !s.retired && s.gate.complete(data.1) {
                s.pending_callback.take();
            }
        }
    }
}
impl SeatHandler for Client {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.idle.observe(seat, qh);
    }
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && !self.pointers.iter().any(|(s, _)| s == &seat) {
            match self.seats.get_pointer(qh, &seat) {
                Ok(p) => self.pointers.push((seat, p)),
                Err(e) => self.events.push(Event::Diagnostic(e.to_string())),
            }
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            self.remove_pointer(&seat);
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.idle.remove_seat(&seat);
        self.remove_pointer(&seat);
    }
}
impl Client {
    fn remove_pointer(&mut self, seat: &wl_seat::WlSeat) {
        self.input_sequence = self.input_sequence.saturating_add(1);
        for surface in self.surfaces.values_mut() {
            surface.pointer.release(self.input_sequence);
        }
        self.pointers.retain(|(s, p)| {
            if s == seat {
                if p.version() >= 3 {
                    p.release();
                }
                false
            } else {
                true
            }
        });
    }
}
impl PointerHandler for Client {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if let Some(output) = self.key(&event.surface) {
                let button = match event.kind {
                    PointerEventKind::Press { button, .. } => Some((button, true)),
                    PointerEventKind::Release { button, .. } => Some((button, false)),
                    _ => None,
                };
                self.input_sequence = self.input_sequence.saturating_add(1);
                if let Some(surface) = self.surfaces.get_mut(&output) {
                    surface.pointer.push(
                        self.input_sequence,
                        event.position,
                        !matches!(event.kind, PointerEventKind::Leave { .. }),
                        button,
                    );
                }
                self.events.push(Event::Input {
                    output,
                    position: event.position,
                    kind: event.kind.clone(),
                });
            }
        }
    }
}
delegate_compositor!(Client);
delegate_output!(Client);
delegate_layer!(Client);
delegate_seat!(Client);
delegate_pointer!(Client);
delegate_registry!(Client);
impl ProvidesRegistryState for Client {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![
        OutputState,
        SeatState,
        super::fullscreen::Fullscreen,
        super::idle::Idle
    ];
}

#[cfg(test)]
#[path = "wire_tests.rs"]
mod wire_tests;

impl Surface {
    fn clear_callback(&mut self) {
        if let Some(callback) = self.pending_callback.take() {
            if let Some(backend) = callback.backend().upgrade() {
                let _ = backend.destroy_object(&callback.id());
            }
        }
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        self.clear_callback();
    }
}
