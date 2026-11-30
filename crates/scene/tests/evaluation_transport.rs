use glam::Vec3;
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use wallpaperengine_scene::{
    evaluation::{
        AnimationLayerSnapshot, AssetLayout, EvaluatedFrame, FrameEvaluationError,
        FrameEvaluationLimits, FrameKey, FrameObjectInput, FrameSnapshot, HierarchyLimits,
        LocalObjectSnapshot, PuppetLimits, SceneFrameEvaluator, SceneIdentity, TransportError,
        TransportLimits, decode_frame, decode_frame_input, encode_frame, encode_frame_input,
        encode_frame_into,
    },
    input::{
        AssetName, InputLimits, MdlLimits, ObjectKind, ReadBudget, ResolveLimits, SceneAssetGraph,
        SceneAssetSources, load_scene_assets,
    },
};

fn transport_limits() -> TransportLimits {
    TransportLimits {
        max_bytes: 2 << 20,
        max_objects: 128,
        max_layers: 128,
        max_pose_vertices: 10000,
    }
}

#[test]
fn direct_frame_encoding_writes_exactly_the_canonical_packet() {
    let graph = Fixture::new().graph(Some(2), true, CARD);
    let cancel = AtomicBool::new(false);
    let limits = transport_limits();
    let evaluator =
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation_limits(), &cancel).unwrap();
    let layout = evaluator.assets();
    let frame = evaluated(&evaluator, &cancel);
    let packet = encode_frame(&frame, layout, KEY, limits, &cancel).unwrap();

    let mut output = vec![0x5a; packet.len() + 4];
    let bytes = encode_frame_into(&frame, layout, KEY, limits, &cancel, &mut output).unwrap();
    assert_eq!(bytes, packet.len());
    assert_eq!(&output[..bytes], packet);
    assert_eq!(&output[bytes..], &[0x5a; 4]);
    decode_frame(&output[..bytes], layout, KEY, limits, &cancel).unwrap();

    output.fill(0x5a);
    assert_eq!(
        encode_frame_into(
            &frame,
            layout,
            KEY,
            limits,
            &cancel,
            &mut output[..bytes - 1]
        ),
        Err(TransportError::Length)
    );
    assert!(output.iter().all(|&byte| byte == 0x5a));

    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        encode_frame_into(&frame, layout, KEY, limits, &cancel, &mut output),
        Err(TransportError::Cancelled)
    );
    assert!(output.iter().all(|&byte| byte == 0x5a));
}

#[test]
fn canonical_empty_layout_has_explicit_little_endian_header() {
    let mut packet = b"LWET\x03\0\x01\0".to_vec();
    packet.extend(36u64.to_le_bytes());
    packet.extend(7u64.to_le_bytes());
    packet.extend(9u64.to_le_bytes());
    packet.extend(0u32.to_le_bytes());
    let cancel = AtomicBool::new(false);
    let layout = AssetLayout::decode(&packet, transport_limits(), &cancel).unwrap();
    assert_eq!(layout.identity().scene_id, 7);
    assert_eq!(layout.identity().generation, 9);
    assert!(layout.objects().is_empty());
    assert_eq!(layout.encode(transport_limits(), &cancel).unwrap(), packet);
}

#[test]
fn registered_clipless_poses_are_absent_from_frame_packets() {
    let fixture = Fixture::new();
    let graph = fixture.graph(
        Some(2),
        true,
        include_bytes!("fixtures/evaluation_puppet/mesh-only.mdl"),
    );
    let cancel = AtomicBool::new(false);
    let limits = transport_limits();
    let evaluator =
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation_limits(), &cancel).unwrap();
    let layout_bytes = evaluator.assets().encode(limits, &cancel).unwrap();
    let layout = AssetLayout::decode(&layout_bytes, limits, &cancel).unwrap();
    let first = evaluated(&evaluator, &cancel);
    let key = FrameKey {
        frame_id: KEY.frame_id + 1,
        ..KEY
    };
    let next = evaluator
        .evaluate(
            FrameSnapshot {
                key,
                time: 0.25,
                ..example_snapshot()
            },
            &cancel,
        )
        .unwrap();
    let first_packet = encode_frame(&first, evaluator.assets(), KEY, limits, &cancel).unwrap();
    if let Some(dir) = std::env::var_os("LWE_EVALUATION_TRANSPORT_FIXTURE_DIR") {
        let path = PathBuf::from(dir).join("clipless");
        export_wire_fixture(
            &path,
            evaluator.assets(),
            &first,
            &layout_bytes,
            &first_packet,
            &cancel,
        );
    }
    for frame in [&first, &next] {
        let packet = encode_frame(frame, evaluator.assets(), frame.key(), limits, &cancel).unwrap();
        assert_eq!(packet.len(), 120 + 4 * 112);
        let decoded = decode_frame(&packet, &layout, frame.key(), limits, &cancel).unwrap();
        for slot in [0, 3] {
            let expected = frame.objects()[slot].puppet_positions().unwrap();
            assert_eq!(expected.len(), 3);
            assert_eq!(decoded.objects()[slot].puppet_positions(), Some(expected));
        }
    }
}

#[test]
fn registered_pose_layout_rejects_invalid_or_over_limit_vertices() {
    let graph = Fixture::new().graph(
        Some(2),
        true,
        include_bytes!("fixtures/evaluation_puppet/mesh-only.mdl"),
    );
    let cancel = AtomicBool::new(false);
    let limits = transport_limits();
    let evaluator =
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation_limits(), &cancel).unwrap();
    let packet = evaluator.assets().encode(limits, &cancel).unwrap();
    // First position follows the 36-byte prefix, 52-byte row and one layer flag.
    for (offset, value) in [(89, f32::NAN), (97, 1.0f32)] {
        let mut invalid = packet.clone();
        invalid[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert_eq!(
            AssetLayout::decode(&invalid, limits, &cancel).unwrap_err(),
            TransportError::InvalidPose { slot: 0, vertex: 0 }
        );
    }
    let mut truncated = packet.clone();
    truncated.pop();
    let length = truncated.len() as u64;
    truncated[8..16].copy_from_slice(&length.to_le_bytes());
    assert_eq!(
        AssetLayout::decode(&truncated, limits, &cancel).unwrap_err(),
        TransportError::Length
    );
    assert_eq!(
        AssetLayout::decode(
            &packet,
            TransportLimits {
                max_pose_vertices: 5,
                ..limits
            },
            &cancel,
        )
        .unwrap_err(),
        TransportError::LimitExceeded
    );
}

const CARD: &[u8] =
    include_bytes!("../../../tests/rewrite/fixtures/puppet-effects/models/card.mdl");
const KEY: FrameKey = FrameKey {
    scene: SceneIdentity {
        scene_id: 7,
        generation: 9,
    },
    frame_id: 17,
    revision: 3,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "lwe-wire-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("project")).unwrap();
        fs::create_dir(path.join("common")).unwrap();
        let fixture = Self(path);
        fixture.put("m.json", br#"{"material":"a.json","puppet":"card.mdl"}"#);
        fixture.put("a.json", br#"{"passes":[]}"#);
        fixture
    }

    fn put(&self, name: &str, bytes: &[u8]) {
        fs::write(self.0.join("project").join(name), bytes).unwrap();
    }

    fn graph(&self, parent: Option<i32>, additive: bool, mdl: &[u8]) -> SceneAssetGraph {
        self.put("card.mdl", mdl);
        self.put("scene.json", &serde_json::to_vec(&json!({
            "camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"}, "general":{},
            "objects":[
                {"id":-3,"parent":parent,"image":"m.json","animationlayers":[{"id":4,"additive":additive}]},
                {"id":2},
                {"id":-3,"parent":2,"text":"label"},
                {"id":4,"parent":2,"image":"m.json"}
            ]
        })).unwrap());
        self.load()
    }

    fn load(&self) -> SceneAssetGraph {
        let cancel = AtomicBool::new(false);
        let mut budget = ReadBudget::new(64 << 10, &cancel);
        let input = InputLimits {
            max_entries: 1000,
            max_string_bytes: 4096,
            max_asset_bytes: 16 << 10,
            max_table_bytes: 16 << 10,
            max_index_bytes: 64 << 10,
        };
        let mut sources = SceneAssetSources::open(
            &self.0.join("project"),
            &self.0.join("common"),
            None,
            input,
            &mut budget,
        )
        .unwrap();
        load_scene_assets(
            &mut sources,
            AssetName::new("scene.json").unwrap(),
            ResolveLimits {
                input,
                mdl: MdlLimits::default(),
                max_json_bytes: 16 << 20,
                max_mdl_output_bytes: 16 << 20,
                max_documents: 8,
                max_references: 8,
            },
            &mut budget,
        )
        .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn evaluation_limits() -> FrameEvaluationLimits {
    FrameEvaluationLimits {
        hierarchy: HierarchyLimits {
            max_nodes: 64,
            max_depth: 32,
        },
        puppet: PuppetLimits {
            max_vertices: 128,
            max_indices: 512,
            max_bones: 32,
            max_clips: 32,
            max_frames: 1000,
            max_layers: 16,
            max_frame_work: 1024,
            max_output_bytes: 2048,
        },
        max_pose_vertices: 16,
        max_layers: 8,
        // Two Image occurrences share the same source and charge this once.
        max_mdl_hash_bytes: CARD.len(),
        max_timeline_keys: 1024,
    }
}

fn example_snapshot() -> FrameSnapshot<'static> {
    const OBJECTS: [FrameObjectInput<'static>; 4] = [
        object(
            3.,
            4.,
            Vec3::ONE,
            0.25,
            true,
            &[AnimationLayerSnapshot {
                animation_id: 7,
                rate: 1.0,
                blend: 0.5,
                visible: true,
                clip_time: Some(-0.125),
            }],
        ),
        object(11., -7., Vec3::new(2., 3., 1.), 0., false, &[]),
        object(0., 1., Vec3::ONE, 2., true, &[]),
        object(1., 2., Vec3::ONE, 0., false, &[]),
    ];
    const fn object(
        x: f32,
        y: f32,
        scale: Vec3,
        angle: f32,
        visible: bool,
        layers: &[AnimationLayerSnapshot],
    ) -> FrameObjectInput<'_> {
        FrameObjectInput {
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: wallpaperengine_scene::evaluation::ObjectTrackInput {
                scale_time: Some(0.125),
                angles_time: None,
                script_wrote_scale: false,
                script_wrote_angles: true,
                visibility_time: Some(0.25),
                script_wrote_visible: true,
                alpha: 0.5,
                alpha_time: Some(0.375),
                script_wrote_alpha: true,
                zoom: 1.5,
                zoom_time: Some(0.75),
                script_wrote_zoom: true,
            },
            local: LocalObjectSnapshot {
                origin: Vec3::new(x, y, -0.0),
                scale,
                angles: Vec3::new(0., 0., angle),
                visible,
            },
            layers,
        }
    }
    FrameSnapshot {
        key: KEY,
        time: 0.25,
        objects: &OBJECTS,
    }
}

fn evaluated(evaluator: &SceneFrameEvaluator<'_>, cancel: &AtomicBool) -> EvaluatedFrame {
    evaluator.evaluate(example_snapshot(), cancel).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn export_projection(layout: &AssetLayout, frame: &EvaluatedFrame) -> Value {
    let objects: Vec<_> = frame
        .objects()
        .iter()
        .zip(layout.objects())
        .map(|(object, descriptor)| {
            let transform = object.transform();
            let kind = match descriptor.kind {
                ObjectKind::Base => 0,
                ObjectKind::Image => 1,
                ObjectKind::Sound => 2,
                ObjectKind::Particle => 3,
                ObjectKind::Text => 4,
                ObjectKind::Light => 5,
                ObjectKind::Shape => 6,
            };
            json!({
                "slot":object.slot(), "id":object.id(), "kind":kind,
                "parent":descriptor.parent, "layer_additive":descriptor.layer_additive(),
                "mdl_sha256":descriptor.puppet.map(|puppet| hex(&puppet.mdl_sha256)),
                "origin":transform.origin.to_array(), "scale":transform.scale.to_array(),
                "angle":transform.angle, "visible":transform.visible, "alpha":object.alpha(),
                "puppet_positions":object.puppet_positions().map(|points| {
                    points.iter().map(|point| point.to_array()).collect::<Vec<_>>()
                }),
            })
        })
        .collect();
    json!({
        "scene_id":frame.key().scene.scene_id,
        "generation":frame.key().scene.generation,
        "frame_id":frame.key().frame_id,
        "revision":frame.key().revision,
        "objects":objects,
    })
}

fn export_wire_fixture(
    path: &std::path::Path,
    layout: &AssetLayout,
    frame: &EvaluatedFrame,
    layout_bytes: &[u8],
    frame_bytes: &[u8],
    cancel: &AtomicBool,
) {
    fs::create_dir_all(path).unwrap();
    fs::write(path.join("layout.bin"), layout_bytes).unwrap();
    fs::write(path.join("frame.bin"), frame_bytes).unwrap();
    let input =
        encode_frame_input(example_snapshot(), layout, KEY, transport_limits(), cancel).unwrap();
    fs::write(path.join("input.bin"), input).unwrap();
    fs::write(
        path.join("expected.json"),
        serde_json::to_vec_pretty(&export_projection(layout, frame)).unwrap(),
    )
    .unwrap();
}

#[test]
fn owned_evaluated_frame_round_trips_and_exports_for_cpp() {
    use sha2::{Digest, Sha256};
    let graph = Fixture::new().graph(Some(2), true, CARD);
    let cancel = AtomicBool::new(false);
    let evaluator =
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation_limits(), &cancel).unwrap();
    let layout = evaluator.assets();
    let frame = evaluated(&evaluator, &cancel);
    let mut layout_bytes = layout.encode(transport_limits(), &cancel).unwrap();
    let original_frame = encode_frame(&frame, layout, KEY, transport_limits(), &cancel).unwrap();
    let mut frame_bytes = vec![0; original_frame.len()];
    assert_eq!(
        encode_frame_into(
            &frame,
            layout,
            KEY,
            transport_limits(),
            &cancel,
            &mut frame_bytes,
        ),
        Ok(original_frame.len())
    );
    let original_layout = layout_bytes.clone();
    let expected = export_projection(layout, &frame);
    if let Some(dir) = std::env::var_os("LWE_EVALUATION_TRANSPORT_FIXTURE_DIR") {
        export_wire_fixture(
            &PathBuf::from(dir),
            layout,
            &frame,
            &layout_bytes,
            &frame_bytes,
            &cancel,
        );
    }

    let owned_layout = AssetLayout::decode(&layout_bytes, transport_limits(), &cancel).unwrap();
    let owned_frame = decode_frame(
        &frame_bytes,
        &owned_layout,
        KEY,
        transport_limits(),
        &cancel,
    )
    .unwrap();
    layout_bytes.fill(0);
    frame_bytes.fill(0);
    drop(evaluator);
    drop(graph);

    let descriptor = &owned_layout.objects()[0];
    assert_eq!(descriptor.id, -3);
    assert_eq!(descriptor.kind, ObjectKind::Image);
    assert_eq!(descriptor.parent, Some(2));
    assert_eq!(descriptor.layer_additive(), [true]);
    assert_eq!(descriptor.puppet.unwrap().vertex_count, 4);
    let digest: [u8; 32] = Sha256::digest(CARD).into();
    assert_eq!(descriptor.puppet.unwrap().mdl_sha256, digest);
    assert_eq!(owned_layout.objects()[3].puppet.unwrap().mdl_sha256, digest);
    assert_eq!(owned_frame.objects()[2].id(), -3);
    assert_eq!(
        owned_frame.objects()[2].transform().origin,
        Vec3::new(11., -4., 0.)
    );
    assert!(!owned_frame.objects()[0].transform().visible);
    assert_eq!(export_projection(&owned_layout, &owned_frame), expected);
    assert_eq!(
        owned_layout.encode(transport_limits(), &cancel).unwrap(),
        original_layout
    );
    assert_eq!(
        encode_frame(
            &owned_frame,
            &owned_layout,
            KEY,
            transport_limits(),
            &cancel
        )
        .unwrap(),
        original_frame
    );
}

#[test]
fn same_roster_ids_do_not_hide_static_or_mdl_content_mismatches() {
    let fixture = Fixture::new();
    let graph = fixture.graph(Some(2), true, CARD);
    let cancel = AtomicBool::new(false);
    let evaluator =
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation_limits(), &cancel).unwrap();
    let frame = evaluated(&evaluator, &cancel);
    let packet =
        encode_frame(&frame, evaluator.assets(), KEY, transport_limits(), &cancel).unwrap();
    let mut changed = CARD.to_vec();
    // The opaque mesh prefix changes source identity without altering the rig.
    changed[9] ^= 1;
    for foreign in [
        fixture.graph(None, true, CARD),
        fixture.graph(Some(2), false, CARD),
        fixture.graph(Some(2), true, &changed),
    ] {
        let other = SceneFrameEvaluator::compile(&foreign, KEY.scene, evaluation_limits(), &cancel)
            .unwrap();
        let layout = other.assets();
        assert_ne!(layout.digest(), evaluator.assets().digest());
        assert_eq!(layout.objects()[0].id, -3);
        assert_eq!(layout.objects()[0].puppet.unwrap().vertex_count, 4);
        assert_eq!(
            encode_frame(&frame, layout, KEY, transport_limits(), &cancel).unwrap_err(),
            TransportError::WrongLayout
        );
        assert_eq!(
            decode_frame(&packet, layout, KEY, transport_limits(), &cancel).unwrap_err(),
            TransportError::WrongLayout
        );
    }
    let wrong_key = FrameKey {
        frame_id: KEY.frame_id + 1,
        ..KEY
    };
    assert_eq!(
        decode_frame(
            &packet,
            evaluator.assets(),
            wrong_key,
            transport_limits(),
            &cancel
        )
        .unwrap_err(),
        TransportError::WrongFrame {
            expected: wrong_key,
            actual: KEY
        }
    );
    let wrong_scene = SceneIdentity {
        generation: KEY.scene.generation + 1,
        ..KEY.scene
    };
    let other =
        SceneFrameEvaluator::compile(&graph, wrong_scene, evaluation_limits(), &cancel).unwrap();
    assert_eq!(
        decode_frame(&packet, other.assets(), KEY, transport_limits(), &cancel).unwrap_err(),
        TransportError::WrongScene
    );
}

#[test]
fn resolved_input_packet_owns_snapshot_and_rejects_another_evaluator_layout() {
    let fixture = Fixture::new();
    let graph = fixture.graph(Some(2), true, CARD);
    let cancel = AtomicBool::new(false);
    let evaluator =
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation_limits(), &cancel).unwrap();
    let mut packet = encode_frame_input(
        example_snapshot(),
        evaluator.assets(),
        KEY,
        transport_limits(),
        &cancel,
    )
    .unwrap();
    let owned = decode_frame_input(
        &packet,
        evaluator.assets(),
        KEY,
        transport_limits(),
        &cancel,
    )
    .unwrap();
    assert_eq!(owned.key(), KEY);
    assert_eq!(owned.time(), 0.25);
    packet.fill(0);
    let result = owned.evaluate(&evaluator, &cancel).unwrap();
    assert_eq!(
        export_projection(evaluator.assets(), &result),
        export_projection(evaluator.assets(), &evaluated(&evaluator, &cancel))
    );

    let foreign_graph = fixture.graph(None, true, CARD);
    let foreign =
        SceneFrameEvaluator::compile(&foreign_graph, KEY.scene, evaluation_limits(), &cancel)
            .unwrap();
    assert!(matches!(
        owned.evaluate(&foreign, &cancel),
        Err(FrameEvaluationError::Transport(TransportError::WrongLayout))
    ));
}

#[test]
fn rejects_noncanonical_headers_lengths_layout_rows_and_output_rows() {
    let graph = Fixture::new().graph(Some(2), true, CARD);
    let cancel = AtomicBool::new(false);
    let evaluator =
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation_limits(), &cancel).unwrap();
    let limits = transport_limits();
    let layout = evaluator.assets();
    let descriptor = layout.encode(limits, &cancel).unwrap();
    let frame = encode_frame(
        &evaluated(&evaluator, &cancel),
        layout,
        KEY,
        limits,
        &cancel,
    )
    .unwrap();

    for (offset, byte, expected) in [
        (0, b'X', TransportError::InvalidHeader),
        (4, 1, TransportError::UnsupportedVersion(1)),
        (
            6,
            2,
            TransportError::WrongPacketType {
                expected: 1,
                actual: 2,
            },
        ),
        (40, 7, TransportError::InvalidLayout { slot: 0 }), // kind
        (41, 3, TransportError::InvalidLayout { slot: 0 }), // invalid pose kind
        (42, 2, TransportError::InvalidLayout { slot: 0 }), // has parent
        (43, 2, TransportError::InvalidLayout { slot: 0 }), // reserved
        (48, 0, TransportError::InvalidLayout { slot: 0 }), // invalid zero vertices
        (88, 2, TransportError::InvalidLayout { slot: 0 }), // authored layer flag
    ] {
        let mut packet = descriptor.clone();
        packet[offset] = byte;
        assert_eq!(
            AssetLayout::decode(&packet, limits, &cancel).unwrap_err(),
            expected,
            "{offset}"
        );
    }
    for (offset, byte, expected) in [
        (4, 1, TransportError::UnsupportedVersion(1)),
        (
            6,
            1,
            TransportError::WrongPacketType {
                expected: 2,
                actual: 1,
            },
        ),
        (48, frame[48] ^ 1, TransportError::WrongLayout), // descriptor digest
        (84, 1, TransportError::InvalidObject { slot: 0 }), // explicit slot
        (88, 9, TransportError::InvalidObject { slot: 0 }), // signed id
        (120, 2, TransportError::InvalidObject { slot: 0 }), // visible
        (121, 0, TransportError::InvalidObject { slot: 0 }), // pose presence
        (122, 1, TransportError::InvalidObject { slot: 0 }), // reserved
        (124, 3, TransportError::InvalidObject { slot: 0 }), // pose count
    ] {
        let mut packet = frame.clone();
        packet[offset] = byte;
        assert_eq!(
            decode_frame(&packet, layout, KEY, limits, &cancel).unwrap_err(),
            expected,
            "{offset}"
        );
    }
    let mut invalid = frame.clone();
    invalid[92..96].copy_from_slice(&f32::INFINITY.to_le_bytes());
    assert_eq!(
        decode_frame(&invalid, layout, KEY, limits, &cancel).unwrap_err(),
        TransportError::InvalidObject { slot: 0 }
    );
    let mut invalid = frame.clone();
    invalid[128..132].copy_from_slice(&f32::NAN.to_le_bytes());
    assert_eq!(
        decode_frame(&invalid, layout, KEY, limits, &cancel).unwrap_err(),
        TransportError::InvalidObject { slot: 0 }
    );
    let mut invalid_matrix = frame.clone();
    invalid_matrix[132..136].copy_from_slice(&f32::NAN.to_le_bytes());
    assert_eq!(
        decode_frame(&invalid_matrix, layout, KEY, limits, &cancel).unwrap_err(),
        TransportError::InvalidObject { slot: 0 }
    );
    for z in [1.0, f32::NAN] {
        let mut invalid = frame.clone();
        invalid[204..208].copy_from_slice(&z.to_le_bytes());
        assert_eq!(
            decode_frame(&invalid, layout, KEY, limits, &cancel).unwrap_err(),
            TransportError::InvalidPose { slot: 0, vertex: 0 }
        );
    }
    let start = frame.len() - 20;
    for w in [0.0f32, f32::NAN, 2.0] {
        let mut invalid = frame.clone();
        invalid[start + 12..start + 16].copy_from_slice(&w.to_le_bytes());
        assert_eq!(
            decode_frame(&invalid, layout, KEY, limits, &cancel).unwrap_err(),
            TransportError::InvalidCameraOrientation
        );
    }

    for bytes in [&descriptor[..], &frame[..]] {
        let mut extra = bytes.to_vec();
        extra.push(0);
        let len = extra.len() as u64;
        extra[8..16].copy_from_slice(&len.to_le_bytes());
        if bytes[6] == 1 {
            assert_eq!(
                AssetLayout::decode(&extra, limits, &cancel).unwrap_err(),
                TransportError::Length
            );
            assert_eq!(
                AssetLayout::decode(&bytes[..bytes.len() - 1], limits, &cancel).unwrap_err(),
                TransportError::Length
            );
        } else {
            assert_eq!(
                decode_frame(&extra, layout, KEY, limits, &cancel).unwrap_err(),
                TransportError::Length
            );
            assert_eq!(
                decode_frame(&bytes[..bytes.len() - 1], layout, KEY, limits, &cancel).unwrap_err(),
                TransportError::Length
            );
        }
    }
}

#[test]
fn rejects_bad_resolved_input_values_counts_and_tags() {
    let graph = Fixture::new().graph(Some(2), true, CARD);
    let cancel = AtomicBool::new(false);
    let evaluator =
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation_limits(), &cancel).unwrap();
    let layout = evaluator.assets();
    let limits = transport_limits();
    let input = encode_frame_input(example_snapshot(), layout, KEY, limits, &cancel).unwrap();
    for (offset, byte, expected) in [
        (
            6,
            2,
            TransportError::WrongPacketType {
                expected: 3,
                actual: 2,
            },
        ),
        (48, input[48] ^ 1, TransportError::WrongLayout),
        (84, 3, TransportError::WrongLayout), // object count
        (88, 1, TransportError::InvalidObject { slot: 0 }), // slot
        (132, 2, TransportError::InvalidObject { slot: 0 }), // visible
        (133, 2, TransportError::InvalidObject { slot: 0 }), // timeline presence
        (134, 2, TransportError::InvalidObject { slot: 0 }), // script write
        (135, 32, TransportError::InvalidObject { slot: 0 }), // track write flags
        (152, 0, TransportError::InvalidObject { slot: 0 }), // layer count
        (184, 2, TransportError::InvalidLayer { slot: 0, layer: 0 }), // layer visible
        (185, 2, TransportError::InvalidLayer { slot: 0, layer: 0 }), // clip-time presence
        (187, 1, TransportError::InvalidLayer { slot: 0, layer: 0 }), // reserved
    ] {
        let mut invalid = input.clone();
        invalid[offset] = byte;
        assert_eq!(
            decode_frame_input(&invalid, layout, KEY, limits, &cancel).unwrap_err(),
            expected,
            "{offset}"
        );
    }
    for (offset, value, expected) in [
        (80, -1.0, TransportError::InvalidTime),
        (80, f32::NAN, TransportError::InvalidTime),
        (
            120,
            f32::INFINITY,
            TransportError::InvalidObject { slot: 0 },
        ), // angles
        (140, -0.5, TransportError::InvalidObject { slot: 0 }), // scale clock
        (156, f32::NAN, TransportError::InvalidObject { slot: 0 }), // alpha
        (160, -0.5, TransportError::InvalidObject { slot: 0 }), // alpha clock
        (164, f32::NAN, TransportError::InvalidObject { slot: 0 }), // zoom
        (168, -0.5, TransportError::InvalidObject { slot: 0 }), // zoom clock
        (
            176,
            f32::NAN,
            TransportError::InvalidLayer { slot: 0, layer: 0 },
        ), // rate
        (
            180,
            f32::INFINITY,
            TransportError::InvalidLayer { slot: 0, layer: 0 },
        ), // blend
        (
            188,
            f32::INFINITY,
            TransportError::InvalidLayer { slot: 0, layer: 0 },
        ), // clip time
    ] {
        let mut invalid = input.clone();
        invalid[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert_eq!(
            decode_frame_input(&invalid, layout, KEY, limits, &cancel).unwrap_err(),
            expected,
            "{offset}"
        );
    }
    let mut extra = input.clone();
    extra.push(0);
    let len = extra.len() as u64;
    extra[8..16].copy_from_slice(&len.to_le_bytes());
    assert_eq!(
        decode_frame_input(&extra, layout, KEY, limits, &cancel).unwrap_err(),
        TransportError::Length
    );
    assert_eq!(
        decode_frame_input(&input[..input.len() - 1], layout, KEY, limits, &cancel).unwrap_err(),
        TransportError::Length
    );
    assert_eq!(
        encode_frame_input(
            FrameSnapshot {
                time: f32::NAN,
                ..example_snapshot()
            },
            layout,
            KEY,
            limits,
            &cancel
        )
        .unwrap_err(),
        TransportError::InvalidTime
    );
    let wrong = FrameKey {
        frame_id: KEY.frame_id + 1,
        ..KEY
    };
    assert_eq!(
        decode_frame_input(&input, layout, wrong, limits, &cancel).unwrap_err(),
        TransportError::WrongFrame {
            expected: wrong,
            actual: KEY
        }
    );
}

#[test]
fn enforces_wire_totals_hash_limits_and_cancellation() {
    let graph = Fixture::new().graph(Some(2), true, CARD);
    let cancel = AtomicBool::new(false);
    let limits = transport_limits();
    let mut evaluation = evaluation_limits();
    evaluation.max_mdl_hash_bytes -= 1;
    assert!(matches!(
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation, &cancel),
        Err(FrameEvaluationError::LimitExceeded)
    ));
    let evaluator =
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation_limits(), &cancel).unwrap();
    let layout = evaluator.assets();
    let frame = evaluated(&evaluator, &cancel);
    let frame_packet = encode_frame(&frame, layout, KEY, limits, &cancel).unwrap();
    let layout_packet = layout.encode(limits, &cancel).unwrap();
    let input_packet =
        encode_frame_input(example_snapshot(), layout, KEY, limits, &cancel).unwrap();
    for bounds in [
        TransportLimits {
            max_bytes: 15,
            ..limits
        },
        TransportLimits {
            max_objects: 3,
            ..limits
        },
        TransportLimits {
            max_layers: 0,
            ..limits
        },
        TransportLimits {
            max_pose_vertices: 7,
            ..limits
        },
    ] {
        assert_eq!(
            layout.encode(bounds, &cancel).unwrap_err(),
            TransportError::LimitExceeded
        );
        assert_eq!(
            AssetLayout::decode(&layout_packet, bounds, &cancel).unwrap_err(),
            TransportError::LimitExceeded
        );
        assert_eq!(
            encode_frame(&frame, layout, KEY, bounds, &cancel).unwrap_err(),
            TransportError::LimitExceeded
        );
        assert_eq!(
            decode_frame(&frame_packet, layout, KEY, bounds, &cancel).unwrap_err(),
            TransportError::LimitExceeded
        );
        assert_eq!(
            encode_frame_input(example_snapshot(), layout, KEY, bounds, &cancel).unwrap_err(),
            TransportError::LimitExceeded
        );
        assert_eq!(
            decode_frame_input(&input_packet, layout, KEY, bounds, &cancel).unwrap_err(),
            TransportError::LimitExceeded
        );
    }
    let exact = |len| TransportLimits {
        max_bytes: len,
        max_objects: 4,
        max_layers: 1,
        max_pose_vertices: 8,
    };
    AssetLayout::decode(&layout_packet, exact(layout_packet.len()), &cancel).unwrap();
    decode_frame(
        &frame_packet,
        layout,
        KEY,
        exact(frame_packet.len()),
        &cancel,
    )
    .unwrap();
    decode_frame_input(
        &input_packet,
        layout,
        KEY,
        exact(input_packet.len()),
        &cancel,
    )
    .unwrap();

    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        layout.encode(limits, &cancel).unwrap_err(),
        TransportError::Cancelled
    );
    assert_eq!(
        AssetLayout::decode(&layout_packet, limits, &cancel).unwrap_err(),
        TransportError::Cancelled
    );
    assert_eq!(
        encode_frame(&frame, layout, KEY, limits, &cancel).unwrap_err(),
        TransportError::Cancelled
    );
    assert_eq!(
        decode_frame(&frame_packet, layout, KEY, limits, &cancel).unwrap_err(),
        TransportError::Cancelled
    );
    assert_eq!(
        encode_frame_input(example_snapshot(), layout, KEY, limits, &cancel).unwrap_err(),
        TransportError::Cancelled
    );
    assert_eq!(
        decode_frame_input(&input_packet, layout, KEY, limits, &cancel).unwrap_err(),
        TransportError::Cancelled
    );
}

#[test]
fn rejects_an_older_revision_of_the_same_frame() {
    use wallpaperengine_scene::evaluation::decode_frame_input_for_layout;
    let graph = Fixture::new().graph(Some(2), true, CARD);
    let cancel = AtomicBool::new(false);
    let evaluator =
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation_limits(), &cancel).unwrap();
    let layout = evaluator.assets();
    let limits = transport_limits();
    let newer = FrameKey {
        revision: KEY.revision + 1,
        ..KEY
    };
    let input = encode_frame_input(example_snapshot(), layout, KEY, limits, &cancel).unwrap();
    let owned = decode_frame_input_for_layout(&input, layout, limits, &cancel).unwrap();
    assert_eq!(owned.key(), KEY);
    let old = owned.evaluate(&evaluator, &cancel).unwrap();
    let old = encode_frame(&old, layout, KEY, limits, &cancel).unwrap();
    assert_eq!(
        decode_frame(&old, layout, newer, limits, &cancel).unwrap_err(),
        TransportError::WrongFrame {
            expected: newer,
            actual: KEY
        }
    );
    assert_eq!(
        decode_frame_input(&input, layout, newer, limits, &cancel).unwrap_err(),
        TransportError::WrongFrame {
            expected: newer,
            actual: KEY
        }
    );
}

#[test]
fn direct_model_frames_preserve_xyz_and_parent_matrix_across_transport() {
    let fixture = Fixture::new();
    let mut mdl = b"MDLV0023\0".to_vec();
    mdl.extend(15u32.to_le_bytes());
    mdl.extend(1u32.to_le_bytes());
    mdl.extend(1u32.to_le_bytes());
    mdl.extend(b"a.json\0");
    mdl.extend(0u32.to_le_bytes());
    mdl.extend([0u8; 24]);
    mdl.extend(15u32.to_le_bytes());
    mdl.extend(144u32.to_le_bytes());
    for position in [[1.0f32, 2.0, 3.0], [2.0, 2.0, 3.0], [1.0, 3.0, 3.0]] {
        for component in position {
            mdl.extend(component.to_le_bytes());
        }
        mdl.extend([0u8; 36]);
    }
    mdl.extend(6u32.to_le_bytes());
    for index in [0u16, 1, 2] {
        mdl.extend(index.to_le_bytes());
    }
    fixture.put("ring.mdl", &mdl);
    fixture.put(
        "scene.json",
        &serde_json::to_vec(&json!({
            "camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},
            "general":{},
            "objects":[
                {"id": 1, "name": "Ring", "model": "ring.mdl", "parent": 2},
                {"id": 2, "name": "Group"}
            ]
        }))
        .unwrap(),
    );
    let graph = fixture.load();
    let cancel = AtomicBool::new(false);
    let evaluator =
        SceneFrameEvaluator::compile(&graph, KEY.scene, evaluation_limits(), &cancel).unwrap();
    let objects = [
        FrameObjectInput {
            local: LocalObjectSnapshot {
                origin: Vec3::X,
                scale: Vec3::ONE,
                angles: Vec3::new(std::f32::consts::FRAC_PI_2, 0.0, 0.0),
                visible: true,
            },
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: Default::default(),
            layers: &[],
        },
        FrameObjectInput {
            local: LocalObjectSnapshot {
                origin: Vec3::new(10.0, 20.0, 30.0),
                scale: Vec3::new(2.0, 3.0, 4.0),
                angles: Vec3::new(0.0, std::f32::consts::FRAC_PI_2, 0.0),
                visible: true,
            },
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: Default::default(),
            layers: &[],
        },
    ];
    let frame = evaluator
        .evaluate(
            FrameSnapshot {
                key: KEY,
                time: 0.0,
                objects: &objects,
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(
        frame.objects()[0].puppet_positions().unwrap()[0],
        Vec3::new(1.0, 2.0, 3.0)
    );
    let layout_bytes = evaluator
        .assets()
        .encode(transport_limits(), &cancel)
        .unwrap();
    let layout = AssetLayout::decode(&layout_bytes, transport_limits(), &cancel).unwrap();
    assert!(layout.objects()[0].direct_mesh);
    let bytes = encode_frame(&frame, evaluator.assets(), KEY, transport_limits(), &cancel).unwrap();
    let decoded = decode_frame(&bytes, &layout, KEY, transport_limits(), &cancel).unwrap();
    let point = decoded.objects()[0]
        .model_transform()
        .transform_point3(Vec3::Y);
    assert!(
        point.abs_diff_eq(Vec3::new(14.0, 20.0, 28.0), 1e-5),
        "{point:?}"
    );
    assert_eq!(
        decoded.objects()[0].puppet_positions(),
        frame.objects()[0].puppet_positions()
    );
}
