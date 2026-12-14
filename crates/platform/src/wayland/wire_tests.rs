//! A tiny compositor at the socket boundary. These are synthetic protocol tests,
//! never evidence of monitor hotplug or compositor-specific desktop behavior.
use super::*;
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, mpsc},
    thread,
};

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}
fn string(s: &str) -> Vec<u8> {
    let mut bytes = words(&[s.len() as u32 + 1]);
    bytes.extend(s.as_bytes());
    bytes.push(0);
    while bytes.len() % 4 != 0 {
        bytes.push(0);
    }
    bytes
}
fn send(socket: &mut UnixStream, id: u32, opcode: u16, payload: Vec<u8>) {
    let mut msg = words(&[id, ((payload.len() as u32 + 8) << 16) | u32::from(opcode)]);
    msg.extend(payload);
    socket.write_all(&msg).unwrap();
}
fn global(socket: &mut UnixStream, registry: u32, name: u32, interface: &str, version: u32) {
    let mut payload = words(&[name]);
    payload.extend(string(interface));
    payload.extend(words(&[version]));
    send(socket, registry, 0, payload);
}
#[derive(Clone, Copy)]
enum Action {
    Remove,
    Add,
    Close,
    Scale,
    OutputScaleOnly,
    Frame,
    Present,
    Discard,
    Pointer,
    ToplevelState(bool, bool),
    ToplevelAppId(&'static str),
    ToplevelDone,
    ToplevelOutput(bool),
    ToplevelClosed,
    ToplevelFinished,
    Idle(bool),
    RemoveIdle,
}
struct Server {
    conn: Connection,
    action: mpsc::Sender<Action>,
    binds: Arc<Mutex<Vec<(String, u32)>>>,
    acks: Arc<Mutex<Vec<u32>>>,
    layers: Arc<Mutex<Vec<u32>>>,
}
impl Server {
    fn new(output_version: u32, xdg: bool, layer: bool) -> Self {
        Self::with_presentation(output_version, xdg, layer, None, 4, 3)
    }
    fn with_presentation(
        output_version: u32,
        xdg: bool,
        layer: bool,
        clock: Option<Option<u32>>,
        layer_version: u32,
        toplevel_version: u32,
    ) -> Self {
        Self::with_protocols(
            output_version,
            xdg,
            layer,
            clock,
            layer_version,
            toplevel_version,
            0,
        )
    }
    fn with_protocols(
        output_version: u32,
        xdg: bool,
        layer: bool,
        clock: Option<Option<u32>>,
        layer_version: u32,
        toplevel_version: u32,
        idle_version: u32,
    ) -> Self {
        let (client, mut socket) = UnixStream::pair().unwrap();
        let (action, rx) = mpsc::channel();
        let binds = Arc::new(Mutex::new(vec![]));
        let seen = binds.clone();
        let acks = Arc::new(Mutex::new(vec![]));
        let ack_seen = acks.clone();
        let layers = Arc::new(Mutex::new(vec![]));
        let layer_seen = layers.clone();
        thread::spawn(move || {
            let mut objects = BTreeMap::from([(1, String::from("wl_display"))]);
            let mut registry = 0;
            let mut toplevel_manager = 0;
            let toplevel = 0xff000000;
            let mut output = 0;
            let mut layer_id = 0;
            let mut frame = 0;
            let mut surface = 0;
            let mut pointer = 0;
            let mut idle_notification = 0;
            let mut pending_feedback = Vec::new();
            let mut committed_feedback = Vec::new();
            loop {
                let mut header = [0; 8];
                if socket.read_exact(&mut header).is_err() {
                    break;
                }
                let id = word(&header, 0);
                let code = word(&header, 4);
                let opcode = code & 65535;
                let mut p = vec![0; (code >> 16) as usize - 8];
                if socket.read_exact(&mut p).is_err() {
                    break;
                }
                match (objects.get(&id).map(String::as_str), opcode) {
                    (Some("wl_display"), 1) => {
                        registry = word(&p, 0);
                        objects.insert(registry, "wl_registry".into());
                        global(&mut socket, registry, 1, "wl_compositor", 6);
                        if layer {
                            global(
                                &mut socket,
                                registry,
                                2,
                                "zwlr_layer_shell_v1",
                                layer_version,
                            );
                        }
                        if xdg {
                            global(&mut socket, registry, 3, "zxdg_output_manager_v1", 3);
                        }
                        global(&mut socket, registry, 10, "wl_output", output_version);
                        global(&mut socket, registry, 13, "wl_seat", 8);
                        if toplevel_version > 0 {
                            global(
                                &mut socket,
                                registry,
                                14,
                                "zwlr_foreign_toplevel_manager_v1",
                                toplevel_version,
                            );
                        }
                        if idle_version > 0 {
                            global(
                                &mut socket,
                                registry,
                                15,
                                "ext_idle_notifier_v1",
                                idle_version,
                            );
                        }
                        if clock.is_some() {
                            global(&mut socket, registry, 12, "wp_presentation", 2);
                        }
                    }
                    (Some("wl_display"), 0) => {
                        while let Ok(action) = rx.try_recv() {
                            match action {
                                Action::Pointer => {
                                    send(
                                        &mut socket,
                                        pointer,
                                        0,
                                        words(&[1, surface, 100 * 256, 200 * 256]),
                                    );
                                    send(
                                        &mut socket,
                                        pointer,
                                        2,
                                        words(&[1, 110 * 256, 220 * 256]),
                                    );
                                    send(&mut socket, pointer, 3, words(&[2, 2, 0x110, 1]));
                                    send(
                                        &mut socket,
                                        pointer,
                                        2,
                                        words(&[3, 120 * 256, 230 * 256]),
                                    );
                                    send(&mut socket, pointer, 3, words(&[3, 4, 0x110, 0]));
                                    send(&mut socket, pointer, 1, words(&[4, surface]));
                                    send(&mut socket, pointer, 5, vec![]);
                                }
                                Action::Idle(idle) => send(
                                    &mut socket,
                                    idle_notification,
                                    if idle { 0 } else { 1 },
                                    vec![],
                                ),
                                Action::RemoveIdle => send(&mut socket, registry, 1, words(&[15])),
                                Action::ToplevelState(fullscreen, active) => {
                                    let mut values = Vec::new();
                                    if fullscreen {
                                        values.push(3);
                                    }
                                    if active {
                                        values.push(2);
                                    }
                                    let mut array = words(&[values.len() as u32 * 4]);
                                    array.extend(words(&values));
                                    send(&mut socket, toplevel, 4, array);
                                }
                                Action::ToplevelAppId(app) => {
                                    send(&mut socket, toplevel, 1, string(app))
                                }
                                Action::ToplevelOutput(enter) => send(
                                    &mut socket,
                                    toplevel,
                                    if enter { 2 } else { 3 },
                                    words(&[output]),
                                ),
                                Action::ToplevelDone => send(&mut socket, toplevel, 5, vec![]),
                                Action::ToplevelClosed => send(&mut socket, toplevel, 6, vec![]),
                                Action::ToplevelFinished => {
                                    send(&mut socket, toplevel_manager, 1, vec![])
                                }
                                Action::Remove => send(&mut socket, registry, 1, words(&[10])),
                                Action::Add => {
                                    global(&mut socket, registry, 11, "wl_output", output_version)
                                }
                                Action::Close => send(&mut socket, layer_id, 1, vec![]),
                                Action::Scale => {
                                    send(&mut socket, output, 3, words(&[2]));
                                    send(&mut socket, output, 2, vec![]);
                                    send(&mut socket, surface, 2, words(&[2]));
                                }
                                Action::OutputScaleOnly => {
                                    send(&mut socket, output, 3, words(&[2]));
                                    send(&mut socket, output, 2, vec![]);
                                    send(&mut socket, surface, 2, words(&[1]));
                                    send(&mut socket, layer_id, 0, words(&[78, 1080, 1920]));
                                }
                                Action::Present | Action::Discard => {
                                    for feedback in committed_feedback.drain(..) {
                                        if matches!(action, Action::Present) {
                                            send(&mut socket, feedback, 0, words(&[output]));
                                            send(
                                                &mut socket,
                                                feedback,
                                                1,
                                                words(&[1, 2, 345, 16_666_667, 3, 4, 5]),
                                            );
                                        } else {
                                            send(&mut socket, feedback, 2, vec![]);
                                        }
                                        send(&mut socket, 1, 1, words(&[feedback]));
                                    }
                                }
                                Action::Frame => {
                                    if frame != 0 {
                                        send(&mut socket, frame, 0, words(&[123]));
                                        send(&mut socket, 1, 1, words(&[frame]));
                                        frame = 0;
                                    }
                                }
                            }
                        }
                        let callback = word(&p, 0);
                        send(&mut socket, callback, 0, words(&[1]));
                        send(&mut socket, 1, 1, words(&[callback]));
                    }
                    (Some("wl_registry"), 0) => {
                        let len = word(&p, 4) as usize;
                        let interface = String::from_utf8(p[8..8 + len - 1].to_vec()).unwrap();
                        let offset = 8 + len.div_ceil(4) * 4;
                        let version = word(&p, offset);
                        let object = word(&p, offset + 4);
                        seen.lock().unwrap().push((interface.clone(), version));
                        objects.insert(object, interface.clone());
                        if interface == "zwlr_foreign_toplevel_manager_v1" {
                            toplevel_manager = object;
                            objects.insert(toplevel, "toplevel".into());
                            send(&mut socket, object, 0, words(&[toplevel]));
                            send(&mut socket, toplevel, 1, string("org.example.Player"));
                            send(&mut socket, toplevel, 4, words(&[0]));
                            send(&mut socket, toplevel, 5, vec![]);
                        }
                        if interface == "wp_presentation" {
                            assert_eq!(version, 1);
                            if let Some(Some(id)) = clock {
                                send(&mut socket, object, 0, words(&[id]));
                            }
                        }
                        if interface == "wl_seat" {
                            send(&mut socket, object, 0, words(&[1]));
                            send(&mut socket, object, 1, string("fixture-seat"));
                        }
                        if interface == "wl_output" {
                            output = object;
                            let mut geometry =
                                words(&[(-1080i32) as u32, (-840i32) as u32, 540, 300, 0]);
                            geometry.extend(string("Fixture"));
                            geometry.extend(string("Portrait"));
                            geometry.extend(words(&[1]));
                            send(&mut socket, object, 0, geometry);
                            send(&mut socket, object, 1, words(&[3, 1920, 1080, 60000]));
                            if version >= 2 {
                                send(&mut socket, object, 3, words(&[1]));
                            }
                            if version >= 4 {
                                send(&mut socket, object, 4, string("DP-fixture"));
                            }
                            if version >= 2 {
                                send(&mut socket, object, 2, vec![]);
                            }
                        }
                    }
                    (Some("zxdg_output_manager_v1"), 1) => {
                        let xdg = word(&p, 0);
                        send(
                            &mut socket,
                            xdg,
                            0,
                            words(&[(-1080i32) as u32, (-840i32) as u32]),
                        );
                        send(&mut socket, xdg, 1, words(&[1080, 1920]));
                        send(&mut socket, xdg, 3, string("DP-fixture"));
                        send(&mut socket, output, 2, vec![]);
                    }
                    (Some("ext_idle_notifier_v1"), 1 | 2) => {
                        idle_notification = word(&p, 0);
                        assert_eq!(word(&p, 4), 600_000);
                        assert_eq!(opcode, if idle_version >= 2 { 2 } else { 1 });
                        objects.insert(idle_notification, "ext_idle_notification_v1".into());
                    }
                    (Some("wl_seat"), 0) => {
                        pointer = word(&p, 0);
                        objects.insert(pointer, "wl_pointer".into());
                    }
                    (Some("wl_compositor"), 0) => {
                        surface = word(&p, 0);
                        objects.insert(surface, "wl_surface".into());
                    }
                    (Some("zwlr_layer_shell_v1"), 0) => {
                        layer_id = word(&p, 0);
                        layer_seen.lock().unwrap().push(word(&p, 12));
                        objects.insert(layer_id, "layer".into());
                    }
                    (Some("wl_surface"), 6) => {
                        committed_feedback.append(&mut pending_feedback);
                        send(&mut socket, layer_id, 0, words(&[77, 1080, 1920]));
                    }
                    (Some("wp_presentation"), 1) => {
                        assert_eq!(word(&p, 0), surface);
                        pending_feedback.push(word(&p, 4));
                    }
                    (Some("wl_surface"), 3) => {
                        frame = word(&p, 0);
                    }
                    (Some("layer"), 8) => {
                        layer_seen.lock().unwrap().push(word(&p, 0));
                    }
                    (Some("layer"), 6) => {
                        ack_seen.lock().unwrap().push(word(&p, 0));
                    }
                    _ => {}
                }
            }
        });
        Self {
            conn: Connection::from_socket(client).unwrap(),
            action,
            binds,
            acks,
            layers,
        }
    }
}
#[test]
fn actual_registry_v3_uses_xdg_names_without_overbinding() {
    let server = Server::new(3, true, true);
    let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 60).unwrap();
    queue.roundtrip(&mut client).unwrap();
    let output = client.enumerate().pop().unwrap();
    assert_eq!(output.name.as_deref(), Some("DP-fixture"));
    assert_eq!(output.logical_position, Some((-1080, -840)));
    assert_eq!(output.logical_size, Some((1080, 1920)));
    assert!(
        server
            .binds
            .lock()
            .unwrap()
            .contains(&("wl_output".into(), 3))
    );
    assert!(
        !server
            .binds
            .lock()
            .unwrap()
            .iter()
            .any(|(n, v)| n == "wl_output" && *v > 3)
    );
}
#[test]
fn missing_layer_shell_and_unavailable_stable_name_are_diagnosed() {
    let missing = Server::new(3, true, false);
    let error = Client::from_connection(missing.conn.clone(), 60)
        .err()
        .unwrap();
    assert!(error.to_string().contains("zwlr_layer_shell_v1"));
    let unnamed = Server::new(3, false, true);
    let (_, queue, mut client) = Client::from_connection(unnamed.conn.clone(), 60).unwrap();
    assert!(client.enumerate()[0].name.is_none());
    assert!(client.open("DP-fixture", None, &queue.handle()).is_err());
}
#[test]
fn configure_ack_scale_remove_readd_and_stale_callback_use_real_dispatch() {
    let server = Server::new(4, true, true);
    let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 60).unwrap();
    queue.roundtrip(&mut client).unwrap();
    let old = client.open("DP-fixture", None, &queue.handle()).unwrap();
    assert!(client.surfaces[&old].snapshot.size.is_none());
    queue.roundtrip(&mut client).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert_eq!(
        client.surfaces[&old].snapshot.size.unwrap().pixels,
        (1080, 1920)
    );
    assert!(server.acks.lock().unwrap().contains(&77));
    server.action.send(Action::Scale).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert_eq!(
        client.surfaces[&old].snapshot.size.unwrap().pixels,
        (2160, 3840)
    );
    let s = client.surfaces.get_mut(&old).unwrap();
    let token = s.gate.present(Duration::ZERO).unwrap();
    let callback = s.layer.wl_surface().frame(&queue.handle(), (old, token));
    s.pending_callback = Some(callback.clone());
    server.action.send(Action::Remove).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.surfaces[&old].retired);
    assert!(
        !callback.is_alive(),
        "pending callback without done must be destroyed on retirement"
    );
    assert!(!client.ready(Duration::from_secs(1)).contains(&old));
    assert!(
        client
            .events
            .iter()
            .any(|e| matches!(e,Event::AllOutputsLost{outputs} if outputs==&vec![old]))
    );
    client.surfaces.remove(&old);
    server.action.send(Action::Add).unwrap();
    for _ in 0..3 {
        queue.roundtrip(&mut client).unwrap();
    }
    let new = client.open("DP-fixture", None, &queue.handle()).unwrap();
    assert_ne!(old, new);
    queue.roundtrip(&mut client).unwrap();
    let s = client.surfaces.get_mut(&new).unwrap();
    let pending = s.gate.present(Duration::ZERO).unwrap();
    server.action.send(Action::Frame).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(
        !client.surfaces[&new].gate.ready(Duration::from_secs(1)),
        "old surface frame must not release new gate"
    );
    assert!(
        client
            .surfaces
            .get_mut(&new)
            .unwrap()
            .gate
            .complete(pending)
    );
    server.action.send(Action::Close).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.surfaces[&new].retired);
}

#[test]
fn v6_surface_preferred_one_overrides_output_two_without_changed_callback() {
    let server = Server::new(4, true, true);
    let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 60).unwrap();
    queue.roundtrip(&mut client).unwrap();
    let key = client.open("DP-fixture", None, &queue.handle()).unwrap();
    queue.roundtrip(&mut client).unwrap();
    server.action.send(Action::OutputScaleOnly).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert_eq!(client.surfaces[&key].snapshot.info.scale_factor, 2);
    assert_eq!(
        client.surfaces[&key].snapshot.size.unwrap().pixels,
        (1080, 1920)
    );
}

#[test]
fn presentation_matches_commit_and_delivers_clock_and_discard() {
    use crate::wayland::{FeedbackRequest, PresentationOutcome, PresentedFrame};
    let server = Server::with_presentation(4, false, true, Some(Some(1)), 4, 3);
    let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 60).unwrap();
    let key = client
        .open("DP-fixture", Some((64, 64)), &queue.handle())
        .unwrap();
    queue.roundtrip(&mut client).unwrap();
    let surface = client.surfaces[&key].layer.wl_surface().clone();
    let token = client
        .surfaces
        .get_mut(&key)
        .unwrap()
        .gate
        .present(Duration::ZERO)
        .unwrap();
    let submission = client.request_presentation(key, token, &queue.handle());
    assert_eq!(submission.feedback, FeedbackRequest::Requested);
    assert_eq!(submission.sequence, 1);
    server.action.send(Action::Present).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.presentation.take().feedback.is_empty());

    surface.commit();
    server.action.send(Action::Present).unwrap();
    queue.roundtrip(&mut client).unwrap();
    let batch = client.presentation.take();
    assert_eq!(batch.dropped, 0);
    assert_eq!(batch.feedback.len(), 1);
    assert_eq!(batch.feedback[0].submission, submission);
    assert_eq!(
        batch.feedback[0].outcome,
        PresentationOutcome::Presented(PresentedFrame {
            clock_id: Some(1),
            seconds: (1 << 32) | 2,
            nanoseconds: 345,
            refresh_ns: 16_666_667,
            sequence: (3 << 32) | 4,
            flags: 5,
            synchronized_to_output: Some(true),
        })
    );

    let gate = &mut client.surfaces.get_mut(&key).unwrap().gate;
    assert!(gate.complete(token));
    let token = gate.present(Duration::from_secs(1)).unwrap();
    let submission = client.request_presentation(key, token, &queue.handle());
    surface.commit();
    server.action.send(Action::Discard).unwrap();
    queue.roundtrip(&mut client).unwrap();
    let batch = client.presentation.take();
    assert_eq!(batch.feedback[0].submission, submission);
    assert_eq!(batch.feedback[0].outcome, PresentationOutcome::Discarded);
}

fn feedback_client(server: &Server) -> (EventQueue<Client>, Client, OutputKey) {
    let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 60).unwrap();
    let key = client
        .open("DP-fixture", Some((64, 64)), &queue.handle())
        .unwrap();
    queue.roundtrip(&mut client).unwrap();
    (queue, client, key)
}

fn request_feedback(
    client: &mut Client,
    queue: &EventQueue<Client>,
    key: OutputKey,
    second: u64,
) -> FrameSubmission {
    let gate = &mut client.surfaces.get_mut(&key).unwrap().gate;
    let token = gate.present(Duration::from_secs(second)).unwrap();
    assert!(gate.complete(token));
    client.request_presentation(key, token, &queue.handle())
}

#[test]
fn presentation_without_global_reports_unsupported() {
    use crate::wayland::FeedbackRequest;
    let server = Server::new(4, false, true);
    let (mut queue, mut client, key) = feedback_client(&server);
    let submission = request_feedback(&mut client, &queue, key, 0);
    assert_eq!(submission.feedback, FeedbackRequest::Unsupported);
    queue.roundtrip(&mut client).unwrap();
    assert!(
        !server
            .binds
            .lock()
            .unwrap()
            .iter()
            .any(|(name, _)| name == "wp_presentation")
    );
    assert!(client.presentation.take().feedback.is_empty());
}

#[test]
fn presentation_preserves_unknown_clock_and_retires_without_relabeling_late_feedback() {
    use crate::wayland::PresentationOutcome;
    let server = Server::with_presentation(4, false, true, Some(None), 4, 3);
    let (mut queue, mut client, old) = feedback_client(&server);
    let submission = request_feedback(&mut client, &queue, old, 0);
    client.surfaces[&old].layer.wl_surface().commit();
    server.action.send(Action::Present).unwrap();
    queue.roundtrip(&mut client).unwrap();
    let record = client.presentation.take().feedback.pop().unwrap();
    assert_eq!(record.submission, submission);
    let PresentationOutcome::Presented(frame) = record.outcome else {
        panic!("expected presented")
    };
    assert_eq!(frame.clock_id, None);
    assert_eq!(frame.timestamp(), None);
    assert_eq!(frame.nanoseconds, 345);

    let failed = request_feedback(&mut client, &queue, old, 1);
    let retiring = request_feedback(&mut client, &queue, old, 2);
    client.surfaces[&old].layer.wl_surface().commit();
    client.presentation.swap_failed(failed);
    client.retire(old);
    let batch = client.presentation.take();
    assert_eq!(
        batch
            .feedback
            .iter()
            .map(|record| (record.submission, record.outcome))
            .collect::<Vec<_>>(),
        [
            (failed, PresentationOutcome::SwapFailed),
            (retiring, PresentationOutcome::Retired),
        ]
    );
    client.surfaces.remove(&old);
    let new = client
        .open("DP-fixture", Some((64, 64)), &queue.handle())
        .unwrap();
    assert_ne!(old.generation(), new.generation());
    let requested = request_feedback(&mut client, &queue, new, 0);
    client.surfaces[&new].layer.wl_surface().commit();
    server.action.send(Action::Present).unwrap();
    queue.roundtrip(&mut client).unwrap();
    let batch = client.presentation.take();
    assert_eq!(batch.feedback.len(), 1);
    assert_eq!(batch.feedback[0].submission, requested);
    assert_eq!(requested.sequence, 1);
}

#[test]
fn presentation_bounds_outstanding_and_retained_results_independently() {
    use crate::wayland::{FeedbackRequest, PresentationOutcome};
    let server = Server::with_presentation(4, false, true, Some(Some(1)), 4, 3);
    let (mut queue, mut client, key) = feedback_client(&server);
    for round in 0..5 {
        for position in 0..64 {
            let second = round * 100 + position;
            assert_eq!(
                request_feedback(&mut client, &queue, key, second).feedback,
                FeedbackRequest::Requested
            );
        }
        assert_eq!(
            request_feedback(&mut client, &queue, key, round * 100 + 64).feedback,
            FeedbackRequest::AtCapacity
        );
        client.surfaces[&key].layer.wl_surface().commit();
        server.action.send(Action::Discard).unwrap();
        queue.roundtrip(&mut client).unwrap();
    }
    let batch = client.presentation.take();
    assert_eq!(batch.dropped, 64);
    assert_eq!(batch.feedback.len(), 256);
    assert!(
        batch
            .feedback
            .iter()
            .all(|record| record.outcome == PresentationOutcome::Discarded)
    );
    assert_eq!(batch.feedback[0].submission.sequence, 66);
    assert_eq!(client.presentation.take().dropped, 0);
}

#[test]
fn output_layer_changes_are_sent_once_to_the_compositor() {
    let server = Server::new(4, true, true);
    let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 60).unwrap();
    let key = client.open("DP-fixture", None, &queue.handle()).unwrap();
    queue.roundtrip(&mut client).unwrap();
    for layer in [Layer::Bottom, Layer::Top, Layer::Overlay, Layer::Background] {
        client.set_layer(key, layer).unwrap();
        client.set_layer(key, layer).unwrap();
        queue.roundtrip(&mut client).unwrap();
    }
    assert_eq!(*server.layers.lock().unwrap(), [0, 1, 2, 3, 0]);
    client.retire(key);
    assert!(client.set_layer(key, Layer::Top).is_err());
}

#[test]
fn unsupported_layer_changes_preserve_the_current_surface() {
    let server = Server::with_presentation(4, false, true, None, 1, 3);
    let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 60).unwrap();
    let key = client.open("DP-fixture", None, &queue.handle()).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.set_layer(key, Layer::Top).is_err());
    client.set_layer(key, Layer::Background).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert_eq!(*server.layers.lock().unwrap(), [0]);
    assert!(client.surfaces[&key].snapshot.size.is_some());
}

#[test]
fn seat_pointer_input_is_retained_after_global_events_are_drained() {
    let server = Server::new(4, true, true);
    let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 30).unwrap();
    let key = client.open("DP-fixture", None, &queue.handle()).unwrap();
    queue.roundtrip(&mut client).unwrap();
    server.action.send(Action::Pointer).unwrap();
    queue.roundtrip(&mut client).unwrap();
    client.events.clear();
    let input = client.surfaces.get_mut(&key).unwrap().pointer.take();
    let press = input.iter().find(|event| event.buttons == 1).unwrap();
    assert_eq!(press.position, (110.0, 220.0));
    assert!(press.inside);
    let released = input.last().unwrap();
    assert_eq!(released.buttons, 0);
    assert!(!released.inside);
    assert!(
        client
            .surfaces
            .get_mut(&key)
            .unwrap()
            .pointer
            .take()
            .is_empty()
    );
}

#[test]
fn desktop_idle_observes_global_activity_and_resumes_when_detector_disappears() {
    for version in [1, 2] {
        let server = Server::with_protocols(4, true, true, None, 4, 3, version);
        let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 60).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert!(!client.idle.idle());
        server.action.send(Action::Idle(true)).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert!(client.idle.idle());
        server.action.send(Action::Idle(false)).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert!(!client.idle.idle());
        server.action.send(Action::Idle(true)).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert!(client.idle.idle());
        server.action.send(Action::RemoveIdle).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert!(!client.idle.idle());
    }
    let server = Server::new(4, true, true);
    let (_, _, client) = Client::from_connection(server.conn.clone(), 60).unwrap();
    assert!(!client.idle.idle());
}

#[test]
fn fullscreen_pause_uses_committed_state_focus_and_app_id_exclusions() {
    let server = Server::new(4, true, true);
    let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 60).unwrap();
    assert!(client.fullscreen.supported());
    assert!(!client.fullscreen.should_pause(false, &[]));
    server
        .action
        .send(Action::ToplevelState(true, false))
        .unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(
        !client.fullscreen.should_pause(false, &[]),
        "state waits for done"
    );
    server.action.send(Action::ToplevelDone).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.fullscreen.should_pause(false, &[]));
    assert!(!client.fullscreen.should_pause(true, &[]));
    server
        .action
        .send(Action::ToplevelState(true, true))
        .unwrap();
    server.action.send(Action::ToplevelDone).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.fullscreen.should_pause(true, &[]));
    assert!(
        !client
            .fullscreen
            .should_pause(true, &["EXAMPLE.play".into()])
    );
    assert!(
        client
            .fullscreen
            .should_pause(true, &[String::new(), "Other".into()])
    );
    server
        .action
        .send(Action::ToplevelAppId("ignored.player"))
        .unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.fullscreen.should_pause(true, &["ignored".into()]));
    server.action.send(Action::ToplevelDone).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(!client.fullscreen.should_pause(true, &["ignored".into()]));
    server.action.send(Action::ToplevelClosed).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(!client.fullscreen.should_pause(false, &[]));
}

#[test]
fn missing_or_finished_fullscreen_protocol_resumes_playback() {
    for version in [0, 1] {
        let server = Server::with_presentation(4, true, true, None, 4, version);
        let (_, _, client) = Client::from_connection(server.conn.clone(), 60).unwrap();
        assert!(!client.fullscreen.supported());
        assert!(!client.fullscreen.should_pause(false, &[]));
    }
    let server = Server::new(4, true, true);
    let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 60).unwrap();
    server
        .action
        .send(Action::ToplevelState(true, true))
        .unwrap();
    server.action.send(Action::ToplevelDone).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.fullscreen.should_pause(false, &[]));
    server.action.send(Action::ToplevelFinished).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(!client.fullscreen.supported());
    assert!(!client.fullscreen.should_pause(false, &[]));
}

#[test]
fn fullscreen_output_membership_changes_only_on_done() {
    let server = Server::new(4, true, true);
    let (_, mut queue, mut client) = Client::from_connection(server.conn.clone(), 60).unwrap();
    queue.roundtrip(&mut client).unwrap();
    let name = client
        .enumerate()
        .into_iter()
        .find_map(|info| info.name)
        .unwrap();
    server
        .action
        .send(Action::ToplevelState(true, true))
        .unwrap();
    server.action.send(Action::ToplevelOutput(true)).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(!client.fullscreen_pause_on_outputs(false, &[], std::slice::from_ref(&name)));
    server.action.send(Action::ToplevelDone).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.fullscreen_pause_on_outputs(false, &[], std::slice::from_ref(&name)));
    assert!(!client.fullscreen_pause_on_outputs(false, &[], &["other-output".into()]));
    server.action.send(Action::ToplevelOutput(false)).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(client.fullscreen_pause_on_outputs(false, &[], std::slice::from_ref(&name)));
    server.action.send(Action::ToplevelDone).unwrap();
    queue.roundtrip(&mut client).unwrap();
    assert!(!client.fullscreen_pause_on_outputs(false, &[], &[name]));
}
