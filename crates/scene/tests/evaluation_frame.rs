use glam::{Quat, Vec3};
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use wallpaperengine_scene::{
    evaluation::{
        FrameEvaluationLimits, FrameKey, FrameObjectInput, FrameSnapshot, HierarchyLimits,
        LocalObjectSnapshot, ObjectTrackInput, ObjectUpdateSources, PuppetLimits,
        SceneFrameEvaluator, SceneIdentity,
    },
    input::{
        AssetName, InputLimits, MdlLimits, ReadBudget, ResolveLimits, SceneAssetGraph,
        SceneAssetSources, load_scene_assets,
    },
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new(objects: serde_json::Value) -> Self {
        let path = std::env::temp_dir().join(format!(
            "lwe-frame-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(path.join("project")).unwrap();
        fs::create_dir_all(path.join("common")).unwrap();
        let f = Self(path);
        f.put("scene.json", serde_json::to_vec(&json!({
            "camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},"general":{},"objects":objects
        })).unwrap());
        f
    }
    fn put(&self, name: &str, bytes: impl AsRef<[u8]>) {
        let path = self.0.join("project").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    fn graph(&self) -> SceneAssetGraph {
        let cancel = AtomicBool::new(false);
        let mut budget = ReadBudget::new(16 << 20, &cancel);
        let input = InputLimits {
            max_entries: 10000,
            max_string_bytes: 16384,
            max_table_bytes: 1 << 20,
            max_index_bytes: 2 << 20,
            max_asset_bytes: 4 << 20,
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
                max_documents: 100,
                max_references: 100,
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
fn limits() -> FrameEvaluationLimits {
    FrameEvaluationLimits {
        hierarchy: HierarchyLimits {
            max_nodes: 100,
            max_depth: 32,
        },
        puppet: PuppetLimits {
            max_vertices: 10000,
            max_indices: 30000,
            max_bones: 1000,
            max_clips: 100,
            max_frames: 100000,
            max_layers: 100,
            max_frame_work: 1000000,
            max_output_bytes: 1 << 20,
        },
        max_pose_vertices: 10000,
        max_layers: 1000,
        max_mdl_hash_bytes: 16 << 20,
        max_timeline_keys: 1024,
    }
}
fn identity() -> SceneIdentity {
    SceneIdentity {
        scene_id: 7,
        generation: 9,
    }
}
fn local(x: f32, visible: bool) -> LocalObjectSnapshot {
    LocalObjectSnapshot {
        origin: Vec3::new(x, 0.0, 0.0),
        scale: Vec3::ONE,
        angles: Vec3::ZERO,
        visible,
    }
}
#[test]
fn evaluates_tagged_snapshot_in_authored_order_without_changing_input() {
    let fixture = Fixture::new(json!([
        {"id":2,"parent":1,"origin":"999 0 0"}, {"id":1,"origin":"888 0 0"}
    ]));
    let graph = fixture.graph();
    let before = format!("{:?}", graph.input());
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let objects = [
        FrameObjectInput {
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: Default::default(),
            local: local(3.0, true),
            layers: &[],
        },
        FrameObjectInput {
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: Default::default(),
            local: local(10.0, false),
            layers: &[],
        },
    ];
    let key = FrameKey {
        scene: identity(),
        frame_id: 42,
        revision: 0,
    };
    let result = evaluator
        .evaluate(
            FrameSnapshot {
                key,
                time: 1.0,
                objects: &objects,
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(result.key(), key);
    assert_eq!(result.objects()[0].id(), 2);
    assert_eq!(result.objects()[0].slot(), 0);
    assert_eq!(
        result.objects()[0].transform().origin,
        Vec3::new(13.0, 0.0, 0.0)
    );
    assert!(!result.objects()[0].transform().visible);
    assert!(result.objects()[0].puppet_positions().is_none());
    assert_eq!(format!("{:?}", graph.input()), before);
}

fn puppet_fixture(layers: &serde_json::Value, mdl: &str, copies: usize) -> Fixture {
    let objects: Vec<_> = (0..copies)
        .map(|slot| {
            json!({
                "id":slot+1,"image":"model.json","size":"1 1", "animationlayers":layers
            })
        })
        .collect();
    let fixture = Fixture::new(json!(objects));
    fixture.put(
        "model.json",
        br#"{"material":"material.json","puppet":"mesh.mdl"}"#,
    );
    fixture.put("material.json", br#"{"passes":[{"shader":"unused"}]}"#);
    fixture.put(
        "mesh.mdl",
        fs::read(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(mdl),
        )
        .unwrap(),
    );
    fixture
}
fn authored_layers(case: &serde_json::Value) -> serde_json::Value {
    json!(
        case["layers"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(id, layer)| json!({
                "id":id,"additive":layer["additive"],"animation":layer["animation_id"],
                "rate":layer["rate"],"blend":layer["blend"],"visible":layer["visible"]
            }))
            .collect::<Vec<_>>()
    )
}
fn layer_snapshots(
    case: &serde_json::Value,
) -> Vec<wallpaperengine_scene::evaluation::AnimationLayerSnapshot> {
    case["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(
            |layer| wallpaperengine_scene::evaluation::AnimationLayerSnapshot {
                animation_id: layer["animation_id"].as_u64().unwrap() as u32,
                rate: layer["rate"].as_f64().unwrap() as f32,
                blend: layer["blend"].as_f64().unwrap() as f32,
                visible: layer["visible"].as_bool().unwrap(),
                clip_time: None,
            },
        )
        .collect()
}
#[test]
fn graph_to_frame_preserves_native_puppet_positions_and_authored_layer_modes() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/evaluation_puppet/cases.json")).unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/evaluation_puppet/expected.json")).unwrap();
    let cancel = AtomicBool::new(false);
    let cases = cases.as_array().unwrap();
    let expected = expected.as_array().unwrap();
    assert_eq!(cases.len(), expected.len());
    let mut compared = 0;
    for (case, expected) in cases.iter().zip(expected) {
        let time = case["time"].as_f64().unwrap() as f32;
        if time < 0.0 {
            continue;
        } // ABI scene time is nonnegative; standalone sampling tests negative time.
        let fixture = puppet_fixture(&authored_layers(case), case["mdl"].as_str().unwrap(), 1);
        let graph = fixture.graph();
        let evaluator =
            SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
        let layers = layer_snapshots(case);
        let objects = [FrameObjectInput {
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: Default::default(),
            local: local(100.0, false),
            layers: &layers,
        }];
        let frame = evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id: compared as u64,
                        revision: 0,
                    },
                    time,
                    objects: &objects,
                },
                &cancel,
            )
            .unwrap();
        let positions = frame.objects()[0].puppet_positions().unwrap();
        assert_eq!(
            positions.len(),
            expected.as_array().unwrap().len(),
            "{}",
            case["name"]
        );
        for (actual, expected) in positions.iter().zip(expected.as_array().unwrap()) {
            assert_eq!(expected.as_array().unwrap().len(), 3);
            for (actual, expected) in actual.to_array().iter().zip(expected.as_array().unwrap()) {
                let expected = expected.as_f64().unwrap();
                assert!(
                    (f64::from(*actual) - expected).abs() <= 1e-5 * (1.0 + expected.abs()),
                    "{}: {actual} != {expected}",
                    case["name"]
                );
            }
        }
        // Returned positions stay in centered, y-up mesh coordinates; the transform is separate.
        assert_eq!(frame.objects()[0].transform().origin.x, 100.0);
        assert!(!frame.objects()[0].transform().visible);
        compared += 1;
    }
    assert_eq!(
        compared,
        cases
            .iter()
            .filter(|case| case["time"].as_f64().unwrap() >= 0.0)
            .count(),
    );
}
#[test]
fn bounds_pose_output_per_image_even_when_the_model_is_shared() {
    use wallpaperengine_scene::evaluation::FrameEvaluationError;
    let fixture = puppet_fixture(
        &json!([]),
        "tests/rewrite/fixtures/puppet-effects/models/card.mdl",
        2,
    );
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let mut cap = limits();
    cap.max_pose_vertices = 7;
    assert!(matches!(
        SceneFrameEvaluator::compile(&graph, identity(), cap, &cancel),
        Err(FrameEvaluationError::LimitExceeded)
    ));
    cap.max_pose_vertices = 8;
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), cap, &cancel).unwrap();
    let objects = [FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
        local: local(0.0, true),
        layers: &[],
    }; 2];
    let frame = evaluator
        .evaluate(
            FrameSnapshot {
                key: FrameKey {
                    scene: identity(),
                    frame_id: 0,
                    revision: 0,
                },
                time: 0.0,
                objects: &objects,
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(
        frame
            .objects()
            .iter()
            .map(|object| object.puppet_positions().unwrap().len())
            .sum::<usize>(),
        8
    );
}
#[test]
fn rejects_bad_identity_shape_time_and_cancellation_without_mutating_prior_results() {
    use wallpaperengine_scene::evaluation::FrameEvaluationError;
    let fixture = Fixture::new(json!([{"id":-1},{"id":-1}]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let objects = [FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
        local: local(1.0, true),
        layers: &[],
    }; 2];
    let snapshot = FrameSnapshot {
        key: FrameKey {
            scene: identity(),
            frame_id: 9,
            revision: 0,
        },
        time: 5.0,
        objects: &objects,
    };
    let prior = evaluator.evaluate(snapshot, &cancel).unwrap();
    let before = format!("{prior:?}");
    for scene in [
        SceneIdentity {
            scene_id: 8,
            ..identity()
        },
        SceneIdentity {
            generation: 10,
            ..identity()
        },
    ] {
        assert!(matches!(
            evaluator.evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene,
                        ..snapshot.key
                    },
                    ..snapshot
                },
                &cancel
            ),
            Err(FrameEvaluationError::WrongScene { .. })
        ));
    }
    assert!(matches!(
        evaluator.evaluate(
            FrameSnapshot {
                objects: &objects[..1],
                ..snapshot
            },
            &cancel
        ),
        Err(FrameEvaluationError::ObjectCount { .. })
    ));
    for time in [f32::NAN, f32::INFINITY, -1.0] {
        assert!(matches!(
            evaluator.evaluate(FrameSnapshot { time, ..snapshot }, &cancel),
            Err(FrameEvaluationError::InvalidTime)
        ));
    }
    cancel.store(true, Ordering::Relaxed);
    assert!(matches!(
        evaluator.evaluate(snapshot, &cancel),
        Err(FrameEvaluationError::Cancelled)
    ));
    assert!(matches!(
        SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel),
        Err(FrameEvaluationError::Cancelled)
    ));
    cancel.store(false, Ordering::Relaxed);
    // Caller tags are opaque: retry, repeated clock values, and rewind introduce no new scheduling policy.
    let retry = evaluator.evaluate(snapshot, &cancel).unwrap();
    let rewind = evaluator
        .evaluate(
            FrameSnapshot {
                time: 0.0,
                ..snapshot
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(retry.key(), rewind.key());
    assert_eq!(format!("{prior:?}"), before);
    assert_eq!(prior.objects()[0].id(), prior.objects()[1].id());
    assert_ne!(prior.objects()[0].slot(), prior.objects()[1].slot());
}

#[test]
fn shared_mesh_keeps_per_image_layers_and_failed_frame_does_not_replace_a_result() {
    use wallpaperengine_scene::evaluation::{AnimationLayerSnapshot, FrameEvaluationError};
    let fixture = puppet_fixture(
        &json!([{"id":0,"animation":7,"rate":1,"blend":1,"visible":true,"additive":false}]),
        "crates/scene/tests/fixtures/evaluation_puppet/layered.mdl",
        2,
    );
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let mut cap = limits();
    cap.max_layers = 1;
    assert!(matches!(
        SceneFrameEvaluator::compile(&graph, identity(), cap, &cancel),
        Err(FrameEvaluationError::LimitExceeded)
    ));
    cap.max_layers = 2;
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), cap, &cancel).unwrap();
    let first = [AnimationLayerSnapshot {
        animation_id: 7,
        rate: 1.0,
        blend: 1.0,
        visible: true,
        clip_time: None,
    }];
    let second = [AnimationLayerSnapshot {
        visible: false,
        ..first[0]
    }];
    let objects = [
        FrameObjectInput {
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: Default::default(),
            local: local(0.0, true),
            layers: &first,
        },
        FrameObjectInput {
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: Default::default(),
            local: local(0.0, true),
            layers: &second,
        },
    ];
    let snapshot = FrameSnapshot {
        key: FrameKey {
            scene: identity(),
            frame_id: 12,
            revision: 0,
        },
        time: 0.25,
        objects: &objects,
    };
    let frame = evaluator.evaluate(snapshot, &cancel).unwrap();
    assert_ne!(
        frame.objects()[0].puppet_positions(),
        frame.objects()[1].puppet_positions()
    );
    let before = format!("{frame:?}");
    let stopped = [AnimationLayerSnapshot {
        rate: 0.0,
        clip_time: Some(snapshot.time),
        ..first[0]
    }];
    let stopped_objects = [
        FrameObjectInput {
            layers: &stopped,
            ..objects[0]
        },
        objects[1],
    ];
    let stopped_pose = evaluator
        .evaluate(
            FrameSnapshot {
                time: 10.0,
                objects: &stopped_objects,
                ..snapshot
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(
        stopped_pose.objects()[0].puppet_positions(),
        frame.objects()[0].puppet_positions()
    );
    let overflow = [AnimationLayerSnapshot {
        rate: f32::MAX,
        ..first[0]
    }];
    let invalid = [
        objects[0],
        FrameObjectInput {
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: Default::default(),
            layers: &overflow,
            ..objects[1]
        },
    ];
    assert!(matches!(
        evaluator.evaluate(
            FrameSnapshot {
                time: 10.0,
                objects: &invalid,
                ..snapshot
            },
            &cancel
        ),
        Err(FrameEvaluationError::Puppet { slot: 1, .. })
    ));
    assert_eq!(format!("{frame:?}"), before);
    assert_eq!(
        format!("{:?}", evaluator.evaluate(snapshot, &cancel).unwrap()),
        before
    );
}

#[test]
fn requires_complete_finite_layers_even_for_an_image_without_a_puppet() {
    use wallpaperengine_scene::evaluation::{AnimationLayerSnapshot, FrameEvaluationError};
    let fixture = puppet_fixture(
        &json!([{"id":0,"animation":7}]),
        "tests/rewrite/fixtures/puppet-effects/models/card.mdl",
        1,
    );
    fixture.put("model.json", br#"{"material":"material.json"}"#);
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let objects = [FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
        local: local(0.0, true),
        layers: &[],
    }];
    let snapshot = FrameSnapshot {
        key: FrameKey {
            scene: identity(),
            frame_id: 0,
            revision: 0,
        },
        time: 0.0,
        objects: &objects,
    };
    assert!(matches!(
        evaluator.evaluate(snapshot, &cancel),
        Err(FrameEvaluationError::LayerCount {
            slot: 0,
            expected: 1,
            actual: 0
        })
    ));
    let layers = [AnimationLayerSnapshot {
        animation_id: 7,
        rate: 1.0,
        blend: f32::NAN,
        visible: false,
        clip_time: None,
    }];
    let invalid = [FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
        layers: &layers,
        ..objects[0]
    }];
    assert!(matches!(
        evaluator.evaluate(
            FrameSnapshot {
                objects: &invalid,
                ..snapshot
            },
            &cancel
        ),
        Err(FrameEvaluationError::NonFiniteLayer { slot: 0, layer: 0 })
    ));
    let valid_layers = [AnimationLayerSnapshot {
        blend: 1.0,
        ..layers[0]
    }];
    let valid = [FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
        layers: &valid_layers,
        ..objects[0]
    }];
    assert!(
        evaluator
            .evaluate(
                FrameSnapshot {
                    objects: &valid,
                    ..snapshot
                },
                &cancel
            )
            .unwrap()
            .objects()[0]
            .puppet_positions()
            .is_none()
    );
}

#[test]
fn clipless_instances_share_positions_across_frames_and_own_their_snapshot() {
    let fixture = puppet_fixture(
        &json!([]),
        "crates/scene/tests/fixtures/evaluation_puppet/mesh-only.mdl",
        2,
    );
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let input = |x, visible| FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
        local: local(x, visible),
        layers: &[],
    };
    let evaluate = |frame_id, time, x| {
        evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id,
                        revision: 0,
                    },
                    time,
                    objects: &[input(x, true), input(-x, false)],
                },
                &cancel,
            )
            .unwrap()
    };
    let first = evaluate(1, 1.0, 2.0);
    let second = evaluate(2, 0.25, 4.0);
    let first_visible = &first.objects()[0];
    let second_visible = &second.objects()[0];
    assert_eq!(first_visible.transform().origin.x, 2.0);
    assert_eq!(second_visible.transform().origin.x, 4.0);
    assert!(!second.objects()[1].transform().visible);
    let positions = first_visible.puppet_positions().unwrap();
    assert_eq!(positions, second_visible.puppet_positions().unwrap());
    assert!(std::ptr::eq(
        positions,
        second_visible.puppet_positions().unwrap()
    ));
    assert!(std::ptr::eq(
        positions,
        first.objects()[1].puppet_positions().unwrap()
    ));
    drop(evaluator);
    drop(graph);
    assert_eq!(positions.len(), 3);
    assert!(positions.iter().all(|position| position.z == 0.0));
}

#[test]
fn owned_evaluator_moves_between_threads_after_graph_drop() {
    use std::sync::Arc;
    use wallpaperengine_scene::{
        evaluation::{AnimationLayerSnapshot, TransportLimits, encode_frame},
        input::ObjectAssetLinks,
    };

    let (evaluator, key, expected) = std::thread::spawn(|| {
        let fixture = puppet_fixture(
            &json!([{"id":0,"animation":7,"additive":true}]),
            "crates/scene/tests/fixtures/evaluation_puppet/layered.mdl",
            2,
        );
        let graph = fixture.graph();
        let ObjectAssetLinks::Image { model, .. } = &graph.objects()[0] else {
            panic!("expected a resolved image");
        };
        let asset = Arc::downgrade(model.puppet().unwrap());
        let cancel = AtomicBool::new(false);
        let cap = limits();
        let borrowed = SceneFrameEvaluator::compile(&graph, identity(), cap, &cancel).unwrap();
        let owned = SceneFrameEvaluator::compile_owned(&graph, identity(), cap, &cancel).unwrap();
        assert_eq!(borrowed.assets().digest(), owned.assets().digest());
        let (key, expected) = owned_fixture_frame(&borrowed, &cancel);
        drop(borrowed);
        drop(graph);
        drop(fixture);
        // The existing shared MDL remains alive through the owned evaluator.
        assert_eq!(asset.strong_count(), 1);
        (owned, key, expected)
    })
    .join()
    .unwrap();

    let cancel = AtomicBool::new(false);
    let (actual_key, actual) = owned_fixture_frame(&evaluator, &cancel);
    assert_eq!(actual_key, key);
    assert_eq!(actual, expected);

    fn owned_fixture_frame(
        evaluator: &SceneFrameEvaluator<'_>,
        cancel: &AtomicBool,
    ) -> (FrameKey, Vec<u8>) {
        let key = FrameKey {
            scene: identity(),
            frame_id: 21,
            revision: 0,
        };
        let layers = [AnimationLayerSnapshot {
            animation_id: 7,
            rate: 1.,
            blend: 0.75,
            visible: true,
            clip_time: None,
        }];
        let inputs = [FrameObjectInput {
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: Default::default(),
            local: local(2., true),
            layers: &layers,
        }; 2];
        let frame = evaluator
            .evaluate(
                FrameSnapshot {
                    key,
                    time: 0.25,
                    objects: &inputs,
                },
                cancel,
            )
            .unwrap();
        assert_eq!(frame.objects()[0].puppet_positions().unwrap().len(), 3);
        let encoded = encode_frame(
            &frame,
            evaluator.assets(),
            key,
            TransportLimits {
                max_bytes: 4096,
                max_objects: 2,
                max_layers: 2,
                max_pose_vertices: 6,
            },
            cancel,
        )
        .unwrap();
        (key, encoded)
    }
}

#[test]
fn camera_projection_uses_the_last_visible_camera_and_respects_the_track_clock() {
    let fixture = Fixture::new(json!([
        {"id": 1, "camera": "default", "zoom": 1.25},
        {"id": 2},
        {"id": 3, "camera": "default", "parent": 2, "zoom": {"value": 1,
            "animation": {
                "c0": [{"frame": 0, "value": 1}, {"frame": 30, "value": 2}],
                "options": {"fps": 30, "length": 30, "mode": "single", "startpaused": true}
            }
        }}
    ]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let mut objects = [FrameObjectInput {
        local: local(0.0, true),
        layers: &[],
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
    }; 3];
    objects[0].object_tracks.zoom = 1.25;
    objects[0].local.origin = Vec3::new(-4.0, 8.0, 0.0);
    objects[0].local.angles.z = 0.125;
    objects[1].local.origin = Vec3::new(30.0, 20.0, 0.0);
    objects[2].local.origin = Vec3::new(2.0, -3.0, 0.0);
    objects[2].local.angles.z = 0.25;
    objects[1].local.visible = false;
    let view = |objects: &[FrameObjectInput<'_>]| {
        let frame = evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id: 1,
                        revision: 0,
                    },
                    time: 3.0,
                    objects,
                },
                &cancel,
            )
            .unwrap();
        (
            frame.camera_zoom(),
            frame.camera_origin(),
            frame.camera_orientation(),
            frame.camera_selected(),
        )
    };
    let assert_view = |objects: &[FrameObjectInput<'_>], zoom, origin, angle, selected| {
        let (actual_zoom, actual_origin, orientation, actual_selected) = view(objects);
        assert_eq!(
            (actual_zoom, actual_origin, actual_selected),
            (zoom, origin, selected)
        );
        assert!(orientation.abs_diff_eq(Quat::from_rotation_z(angle), 1e-6));
    };
    assert_view(&objects, 1.25, Vec3::new(-4.0, 8.0, 0.0), 0.125, true);
    objects[1].local.visible = true;
    assert_view(&objects, 1.0, Vec3::new(32.0, 17.0, 0.0), 0.25, true);
    objects[2].object_tracks.zoom_time = Some(0.5);
    assert_view(&objects, 1.5, Vec3::new(32.0, 17.0, 0.0), 0.25, true);
    objects[2].object_tracks.script_wrote_zoom = true;
    objects[1].local.angles.z = 0.5;
    objects[2].local.origin = Vec3::ZERO;
    assert_view(&objects, 1.0, Vec3::new(30.0, 20.0, 0.0), 0.75, true);
    objects[0].local.visible = false;
    objects[1].local.visible = false;
    assert_view(&objects, 1.0, Vec3::ZERO, 0.0, false);
}

#[test]
fn camera_orientation_comes_from_its_world_up_vector() {
    let fixture = Fixture::new(json!([
        {"id": 1},
        {"id": 2, "camera": "default", "parent": 1}
    ]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let mut objects = [FrameObjectInput {
        local: local(0.0, true),
        layers: &[],
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
    }; 2];
    objects[0].local.scale.x = 2.0;
    objects[1].local.angles.z = std::f32::consts::FRAC_PI_4;
    let frame = evaluator
        .evaluate(
            FrameSnapshot {
                key: FrameKey {
                    scene: identity(),
                    frame_id: 1,
                    revision: 0,
                },
                time: 0.0,
                objects: &objects,
            },
            &cancel,
        )
        .unwrap();
    // Rotating the camera up by 45° and then scaling X by two gives an
    // up direction proportional to (-2, 1).
    assert!(
        frame
            .camera_orientation()
            .abs_diff_eq(Quat::from_rotation_z(2.0_f32.atan()), 1e-6)
    );
}

#[test]
fn camera_world_orientation_composes_parent_yaw_and_local_pitch() {
    let fixture = Fixture::new(json!([
        {"id": 1},
        {"id": 2, "camera": "default", "parent": 1}
    ]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let mut objects = [FrameObjectInput {
        local: local(0.0, true),
        layers: &[],
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
    }; 2];
    objects[0].local.angles.y = std::f32::consts::FRAC_PI_2;
    objects[1].local.angles.x = std::f32::consts::FRAC_PI_2;
    objects[1].local.origin.z = 4.0;
    let frame = evaluator
        .evaluate(
            FrameSnapshot {
                key: FrameKey {
                    scene: identity(),
                    frame_id: 1,
                    revision: 0,
                },
                time: 0.0,
                objects: &objects,
            },
            &cancel,
        )
        .unwrap();
    assert!(frame.camera_origin().abs_diff_eq(Vec3::X * 4.0, 1e-6));
    let orientation = frame.camera_orientation();
    assert!((orientation * Vec3::X).abs_diff_eq(-Vec3::Z, 1e-6));
    assert!((orientation * Vec3::Y).abs_diff_eq(Vec3::X, 1e-6));
    assert!((orientation * Vec3::Z).abs_diff_eq(-Vec3::Y, 1e-6));
}

#[test]
fn camera_path_updates_zoom_and_eye_on_visible_frames_only() {
    let fixture = Fixture::new(json!([{
        "id": 1, "camera": "default", "path": "path.json", "zoom": 3
    }]));
    fixture.put(
        "path.json",
        json!({"paths": [{
            "options": {"fps": 2.5, "length": 5, "mode": "single"},
            "zoom": [{"frame": 0, "value": 1e100}]
        }, {
            "options": {"fps": 2.5, "length": 5, "mode": "single"},
            "eye": {"c0": [{"frame": 0, "value": 10}, {"frame": 5, "value": 30}]},
            "zoom": [{"frame": 0, "value": 1}, {"frame": 5, "value": 2}]
        }]})
        .to_string(),
    );
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let mut object = FrameObjectInput {
        local: LocalObjectSnapshot {
            origin: Vec3::new(2.0, 7.0, 15.0),
            ..local(0.0, true)
        },
        layers: &[],
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: ObjectTrackInput {
            zoom: 3.0,
            ..Default::default()
        },
    };
    let evaluate = |frame_id, revision, time, object| {
        evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id,
                        revision,
                    },
                    time,
                    objects: &[object],
                },
                &cancel,
            )
            .unwrap()
    };
    let start = evaluate(1, 0, 0.0, object);
    assert_eq!(
        (start.camera_origin(), start.camera_zoom()),
        (Vec3::new(10.0, 7.0, 15.0), 1.0)
    );
    let midpoint = evaluate(2, 0, 1.0, object);
    assert_eq!(
        (midpoint.camera_origin(), midpoint.camera_zoom()),
        (Vec3::new(20.0, 7.0, 15.0), 1.5)
    );
    assert_eq!(
        evaluate(2, 1, 1.0, object).camera_origin(),
        midpoint.camera_origin()
    );
    object.local.visible = false;
    assert!(!evaluate(3, 0, 8.0, object).camera_selected());
    object.local.visible = true;
    let end = evaluate(4, 0, 9.0, object);
    assert_eq!(
        (end.camera_origin(), end.camera_zoom()),
        (Vec3::new(30.0, 7.0, 15.0), 2.0)
    );
    assert_eq!(evaluate(4, 1, 9.0, object).camera_zoom(), 2.0);
    assert_eq!(evaluate(5, 0, 9.0, object).camera_zoom(), 1.0);
}

#[test]
fn camera_paths_support_default_random_cycles_and_start_paused_tracks() {
    let fixture = Fixture::new(json!([
        {"id": 1, "camera": "default", "path": "cycle.json"},
        {"id": 2, "camera": "default", "path": "paused.json"},
    ]));
    fixture.put(
        "cycle.json",
        json!({"paths": (2..=4).map(|zoom| json!({
            "options": {"fps": 1, "length": 1, "mode": "single"},
            "zoom": [{"frame": 0, "value": zoom}]
        })).collect::<Vec<_>>()})
        .to_string(),
    );
    fixture.put(
        "paused.json",
        json!({"paths": [{
            "options": {"fps": 1, "length": 2, "mode": "mirror", "startpaused": true},
            "zoom": [{"frame": 0, "value": 5}, {"frame": 2, "value": 7}]
        }]})
        .to_string(),
    );
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator =
        SceneFrameEvaluator::compile_owned(&graph, identity(), limits(), &cancel).unwrap();
    let mut objects = [FrameObjectInput {
        local: local(0.0, true),
        layers: &[],
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
    }; 2];
    objects[1].local.visible = false;
    let zoom = |frame_id, time, objects: &[FrameObjectInput<'_>]| {
        evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id,
                        revision: 0,
                    },
                    time,
                    objects,
                },
                &cancel,
            )
            .unwrap()
            .camera_zoom()
    };
    let first = zoom(1, 1.0, &objects);
    let second = zoom(2, 2.0, &objects);
    let third = zoom(3, 3.0, &objects);
    let fourth = zoom(4, 4.0, &objects);
    let mut cycle = [first, second, third];
    cycle.sort_by(f32::total_cmp);
    assert_eq!(cycle, [2.0, 3.0, 4.0]);
    assert_ne!(third, fourth);
    objects[1].local.visible = true;
    assert_eq!(zoom(5, 5.0, &objects), 5.0);
    assert_eq!(zoom(6, 25.0, &objects), 5.0);
}

#[test]
fn mirrored_camera_path_uses_the_next_direction_after_a_large_step() {
    let fixture = Fixture::new(json!([{"id": 1, "camera": "default", "path": "path.json"}]));
    fixture.put(
        "path.json",
        json!({"paths": [{
            "options": {"fps": 1, "length": 2, "mode": "mirror"},
            "zoom": [{"frame": 0, "value": 1}, {"frame": 2, "value": 3}]
        }]})
        .to_string(),
    );
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let objects = [FrameObjectInput {
        local: local(0.0, true),
        layers: &[],
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
    }];
    let zoom = |frame_id, time| {
        evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id,
                        revision: 0,
                    },
                    time,
                    objects: &objects,
                },
                &cancel,
            )
            .unwrap()
            .camera_zoom()
    };
    assert_eq!(zoom(1, 0.0), 1.0);
    // One update steps past two ends. The reference reverses direction once
    // and subtracts the remainder from the end (2 - 0.5).
    assert_eq!(zoom(2, 4.5), 2.5);
    assert_eq!(zoom(3, 5.0), 2.0);
    assert_eq!(zoom(4, 7.5), 2.5);
}

#[test]
fn camera_zoom_supplies_the_origin_timeline_clock() {
    let fixture = Fixture::new(json!([{
        "id": 3727, "camera": "default",
        "origin": {
            "value": "0 0 0",
            "animation": {
                "c0": [{"frame": 0, "value": 12}, {"frame": 90, "value": 0}],
                "options": {"fps": 18, "length": 90, "mode": "single", "parent": {"key":"zoom"}}
            }
        },
        "zoom": {
            "value": 4.5,
            "animation": {
                "c0": [{"frame": 0, "value": 3}, {"frame": 90, "value": 1}],
                "options": {"fps": 18, "length": 90, "mode": "single", "children": [{"key":"origin"}]}
            }
        }
    }]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let objects = [FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
        local: local(0.0, true),
        layers: &[],
    }];
    let frame = evaluator
        .evaluate(
            FrameSnapshot {
                key: FrameKey {
                    scene: identity(),
                    frame_id: 1,
                    revision: 0,
                },
                time: 2.5,
                objects: &objects,
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(frame.objects()[0].transform().origin.x, 6.0);
}

#[test]
#[ignore = "requires the locally installed Workshop package 3554161528"]
fn evaluates_authored_origin_linked_to_camera_zoom() {
    let steamapps = PathBuf::from(std::env::var_os("LWE_STEAMAPPS").expect("set LWE_STEAMAPPS"));
    let cancel = AtomicBool::new(false);
    let mut read = ReadBudget::new(16 << 20, &cancel);
    let input_limits = InputLimits {
        max_entries: 16_384,
        max_string_bytes: 16 << 10,
        max_table_bytes: 4 << 20,
        max_index_bytes: 8 << 20,
        max_asset_bytes: 8 << 20,
    };
    let mut sources = SceneAssetSources::open(
        &steamapps.join("workshop/content/431960/3554161528"),
        &steamapps.join("common/wallpaper_engine/assets"),
        None,
        input_limits,
        &mut read,
    )
    .unwrap();
    let scene = sources
        .read(&AssetName::new("scene.json").unwrap(), &mut read)
        .unwrap();
    let scene: serde_json::Value = serde_json::from_slice(&scene.bytes).unwrap();
    let camera = scene["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|object| object["id"] == 3727)
        .unwrap();
    let fixture = Fixture::new(json!([camera]));
    let graph = fixture.graph();
    let zoom = graph.input().objects[0].camera_zoom().unwrap();
    let zoom = wallpaperengine_scene::evaluation::PreparedTimeline::compile(zoom, 3, &read)
        .unwrap()
        .unwrap();
    assert_eq!(zoom.key_count(), 3);
    assert_eq!(zoom.sample(0.0).unwrap()[0], Some(3.0));
    assert_eq!(zoom.sample(5.0).unwrap()[0], Some(1.0));
    assert_eq!(zoom.sample(10.0).unwrap()[0], Some(1.0));
    let objects = [FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: ObjectTrackInput {
            zoom: 4.5,
            ..Default::default()
        },
        local: local(0.0, true),
        layers: &[],
    }];
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    for (index, (frame, expected)) in [
        (0, Vec3::new(-1319.3776, -709.4987, 0.0)),
        (41, Vec3::new(0.0, 188.24803, 0.0)),
        (90, Vec3::ZERO),
    ]
    .into_iter()
    .enumerate()
    {
        let frame = evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id: 1 + index as u64,
                        revision: 0,
                    },
                    time: frame as f32 / 18.0,
                    objects: &objects,
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(frame.objects()[0].transform().origin, expected);
        assert_eq!(frame.camera_origin(), expected);
        if index == 0 {
            assert_eq!(frame.camera_zoom(), 3.0);
        } else if index == 2 {
            assert_eq!(frame.camera_zoom(), 1.0);
        }
    }
}

#[test]
fn loop_pose_restarts_at_the_same_rounded_time_as_the_event_clock() {
    let fixture = Fixture::new(json!([{
        "id": 1,
        "origin": {
            "value": "10 0 0",
            "animation": {
                "c0": [{"frame": 0, "value": 10}, {"frame": 17, "value": 90}],
                "options": {"fps": 30, "length": 17, "mode": "loop"}
            }
        }
    }]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let objects = [FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
        local: local(10.0, true),
        layers: &[],
    }];
    let x_at = |time| {
        evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id: 1,
                        revision: 0,
                    },
                    time,
                    objects: &objects,
                },
                &cancel,
            )
            .unwrap()
            .objects()[0]
            .transform()
            .origin
            .x
    };
    for period in [1, 2] {
        let cue = (f64::from(period * 17) / 30.0) as f32;
        assert!(x_at(f32::from_bits(cue.to_bits() - 1)) > 89.0);
        assert_eq!(x_at(cue), 10.0);
        assert!(x_at(f32::from_bits(cue.to_bits() + 1)) < 11.0);
    }
}

#[test]
fn object_updates_follow_animated_ancestors_and_visibility_properties() {
    let fixture = Fixture::new(json!([
        {"id": 1, "parent": 2},
        {"id": 2, "parent": 3, "origin": {
            "value": "10 0 0",
            "animation": {
                "c0": [{"frame": 0, "value": 10}, {"frame": 30, "value": 30}],
                "options": {"fps": 30, "length": 30, "mode": "single"}
            }
        }},
        {"id": 3, "parent": 7},
        {"id": 4, "parent": 3},
        {"id": 5, "parent": 6},
        {"id": 6},
        {"id": 7}
    ]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let mut objects = [1.0, 10.0, 100.0, 4.0, 5.0, 6.0, 7.0].map(|x| FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
        local: local(x, true),
        layers: &[],
    });
    let key = FrameKey {
        scene: identity(),
        frame_id: 0,
        revision: 0,
    };
    let mut sources = [ObjectUpdateSources::default(); 7];
    sources[2].property_visibility = true;
    let (_, mut updates) = evaluator
        .prepare_object_updates(
            FrameSnapshot {
                key,
                time: 0.0,
                objects: &objects,
            },
            &sources,
            &cancel,
        )
        .unwrap();

    for (time, visibility_changed, expected_slots) in [
        (0.5, false, &[0, 1][..]),
        (0.5, true, &[0, 1, 2, 3]),
        (2.0, false, &[0, 1]),
        (0.0, false, &[0, 1]),
        (0.0, true, &[0, 1, 2, 3]),
    ] {
        if visibility_changed {
            objects[2].local.visible = !objects[2].local.visible;
        }
        let expected = evaluator
            .evaluate(
                FrameSnapshot {
                    key,
                    time,
                    objects: &objects,
                },
                &cancel,
            )
            .unwrap();
        let actual = updates
            .evaluate(
                &evaluator,
                time,
                visibility_changed,
                |slot| objects[slot],
                &cancel,
            )
            .unwrap();
        let mut slots: Vec<_> = actual.iter().map(|object| object.slot()).collect();
        slots.sort_unstable();
        assert_eq!(slots, expected_slots);
        for object in actual {
            let reference = &expected.objects()[object.slot()];
            assert_eq!(object.transform(), reference.transform());
            assert_eq!(object.alpha(), reference.alpha());
        }
    }
}

#[test]
fn alpha_updates_do_not_extend_to_children() {
    let fixture = Fixture::new(json!([
        {"id": 1, "text": "Parent", "alpha": {
            "value": 1.0,
            "animation": {
                "c0": [{"frame": 0, "value": 1}, {"frame": 30, "value": 0}],
                "options": {"fps": 30, "length": 30, "mode": "single"}
            }
        }},
        {"id": 2, "parent": 1}
    ]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let objects = [FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
        local: local(0.0, true),
        layers: &[],
    }; 2];
    let (_, mut updates) = evaluator
        .prepare_object_updates(
            FrameSnapshot {
                key: FrameKey {
                    scene: identity(),
                    frame_id: 0,
                    revision: 0,
                },
                time: 0.0,
                objects: &objects,
            },
            &[ObjectUpdateSources::default(); 2],
            &cancel,
        )
        .unwrap();
    for (time, alpha) in [(0.5, 0.5), (2.0, 0.0), (0.0, 1.0)] {
        let actual = updates
            .evaluate(&evaluator, time, false, |slot| objects[slot], &cancel)
            .unwrap();
        let [object] = actual.as_slice() else {
            panic!("only the Text object's alpha should change");
        };
        assert_eq!(object.slot(), 0);
        assert_eq!(object.alpha(), alpha);
    }
}

#[test]
fn single_linear_origin_timeline_runs_before_parent_transforms() {
    let fixture = Fixture::new(json!([
        {"id": 1, "origin": {
            "value": "10 2 3",
            "script": "export function applyUserProperties() {}",
            "animation": {
                "c0": [
                    {"frame": 0, "value": 10, "front": {"enabled": false, "x": 1, "y": 0}, "back": {"enabled": false, "x": -1, "y": 0}},
                    {"frame": 30, "value": 70, "front": {"enabled": false, "x": 1, "y": 0}, "back": {"enabled": false, "x": -1, "y": 0}}
                ],
                "options": {"fps": 30, "length": 30, "mode": "single"}
            }
        }},
        {"id": 2, "parent": 1, "origin": "4 0 0"}
    ]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator =
        SceneFrameEvaluator::compile_owned(&graph, identity(), limits(), &cancel).unwrap();
    drop(graph);
    assert!(evaluator.timeline_payload_bytes() > 0);
    let graph = fixture.graph();
    let mut capped = limits();
    capped.max_timeline_keys = 1;
    assert!(matches!(
        SceneFrameEvaluator::compile_owned(&graph, identity(), capped, &cancel),
        Err(
            wallpaperengine_scene::evaluation::FrameEvaluationError::Timeline {
                slot: 0,
                cause: wallpaperengine_scene::evaluation::TimelineError::LimitExceeded,
            }
        )
    ));
    let mut parent = local(10.0, true);
    parent.origin = Vec3::new(10.0, 2.0, 3.0);
    let objects = [
        FrameObjectInput {
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: Default::default(),
            local: parent,
            layers: &[],
        },
        FrameObjectInput {
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: Default::default(),
            local: local(4.0, true),
            layers: &[],
        },
    ];
    for (frame_id, time, x) in [(1, 0.0, 10.0), (2, 0.5, 40.0), (3, 2.0, 70.0)] {
        let frame = evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id,
                        revision: 0,
                    },
                    time,
                    objects: &objects,
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(
            frame.objects()[0].transform().origin,
            Vec3::new(x, 2.0, 3.0)
        );
        assert_eq!(
            frame.objects()[1].transform().origin,
            Vec3::new(x + 4.0, 2.0, 3.0)
        );
    }
    let sample_with_clock = |clock, script_wrote_origin| {
        let mut frame_objects = objects;
        frame_objects[0].origin_timeline_time = clock;
        frame_objects[0].script_wrote_origin = script_wrote_origin;
        evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id: 4,
                        revision: 0,
                    },
                    time: 2.0,
                    objects: &frame_objects,
                },
                &cancel,
            )
            .unwrap()
            .objects()[1]
            .transform()
            .origin
            .x
    };
    assert_eq!(sample_with_clock(Some(0.25), false), 29.0);
    assert_eq!(sample_with_clock(Some(0.25), true), 14.0);
    assert_eq!(objects[0].local.origin, Vec3::new(10.0, 2.0, 3.0));
    let mut updated = objects;
    updated[0].local.origin.x = 25.0;
    let frame = evaluator
        .evaluate(
            FrameSnapshot {
                key: FrameKey {
                    scene: identity(),
                    frame_id: 3,
                    revision: 1,
                },
                time: 2.0,
                objects: &updated,
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(
        frame.objects()[1].transform().origin,
        Vec3::new(29.0, 2.0, 3.0)
    );
}

#[test]
fn scale_and_rotation_timelines_run_before_child_transforms() {
    let timeline = |value, channel, from: f64, to: f64| {
        let mut animation = json!({"options": {"fps": 30, "length": 30, "mode": "single"}});
        animation[channel] = json!([{"frame": 0, "value": from}, {"frame": 30, "value": to}]);
        json!({"value": value, "animation": animation})
    };
    let fixture = Fixture::new(json!([
        {"id": 1, "origin": "0 0 0", "scale": timeline("1 1 1", "c0", 1.0, 3.0),
         "angles": timeline("0 0 0", "c2", 0.0, std::f64::consts::PI)},
        {"id": 2, "parent": 1, "origin": "4 0 0"}
    ]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let objects = [local(0.0, true), local(4.0, true)].map(|local| FrameObjectInput {
        local,
        layers: &[],
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
    });
    let frame = evaluator
        .evaluate(
            FrameSnapshot {
                key: FrameKey {
                    scene: identity(),
                    frame_id: 1,
                    revision: 0,
                },
                time: 0.5,
                objects: &objects,
            },
            &cancel,
        )
        .unwrap();
    let child = frame.objects()[1].transform();
    assert!(
        child.origin.abs_diff_eq(Vec3::new(0.0, 8.0, 0.0), 1e-5),
        "{child:?}"
    );
    assert_eq!(child.scale, Vec3::new(2.0, 1.0, 1.0));
    let mut written = objects;
    written[0].object_tracks.script_wrote_scale = true;
    written[0].object_tracks.angles_time = Some(0.0);
    let frame = evaluator
        .evaluate(
            FrameSnapshot {
                key: FrameKey {
                    scene: identity(),
                    frame_id: 1,
                    revision: 1,
                },
                time: 0.5,
                objects: &written,
            },
            &cancel,
        )
        .unwrap();
    let child = frame.objects()[1].transform();
    assert_eq!(child.origin, Vec3::new(4.0, 0.0, 0.0));
    assert_eq!(child.scale, Vec3::ONE);
}

#[test]
fn matching_linked_tracks_share_scene_time_before_parent_transforms() {
    // The rotation keeps the Z keys and playback options from Workshop
    // 3400879974. Add a linked scale channel so both values affect the child.
    let fixture = Fixture::new(json!([
        {"id": 1, "angles": {"value": "0 0 0.51225", "animation": {
            "relative": true,
            "c2": [
                {"frame": 0, "value": -0.51015973, "front": {"x": 0.51666665, "y": 0.0429582}},
                {"frame": 30, "value": -0.080577716, "back": {"x": -1, "y": -0.019366173}, "front": {"x": 0.75, "y": 0.038732346}},
                {"frame": 90, "value": -0.12283627, "back": {"x": -0.99166667, "y": 0.0429582}, "front": {"x": 1, "y": -0.042242233}},
                {"frame": 149, "value": -0.51015973, "back": {"x": -0.50847459, "y": 0.038732346}, "front": {"x": 1, "y": -0.00065648044}}
            ],
            "options": {"fps": 30, "length": 150, "mode": "loop", "wraploop": true,
                        "children": [{"key": "scale"}]}
        }}, "scale": {"value": "1 1 1", "animation": {
            "c0": [{"frame": 0, "value": 1}, {"frame": 30, "value": 2}],
            "options": {"fps": 30, "length": 150, "mode": "loop", "wraploop": true,
                        "parent": {"key": "angles"}}
        }}},
        {"id": 2, "parent": 1, "origin": "4 0 0"}
    ]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let mut parent = local(0.0, true);
    parent.angles.z = 0.51225;
    let mut objects = [parent, local(4.0, true)].map(|local| FrameObjectInput {
        local,
        layers: &[],
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
    });
    let sample = |time, objects: &[FrameObjectInput<'_>]| {
        evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id: 1,
                        revision: 0,
                    },
                    time,
                    objects,
                },
                &cancel,
            )
            .unwrap()
            .objects()[1]
            .transform()
            .origin
    };
    for (time, angle) in [
        (0.0, 0.51225_f32 - 0.51015973),
        // Calculated from the authored control polygon at frame 15.
        (0.5, 0.2808386),
        (1.0, 0.51225 - 0.080577716),
        (5.0, 0.51225 - 0.51015973),
        (5.5, 0.2808386),
        (6.0, 0.51225 - 0.080577716),
    ] {
        let radius = 4.0 * (1.0 + (time % 5.0_f32).min(1.0));
        let expected = Vec3::new(radius * angle.cos(), radius * angle.sin(), 0.0);
        let actual = sample(time, &objects);
        assert!(
            actual.abs_diff_eq(expected, 1e-5),
            "time {time}: {actual:?}"
        );
    }
    objects[0].object_tracks.script_wrote_angles = true;
    objects[0].object_tracks.script_wrote_scale = true;
    assert!(sample(1.0, &objects).abs_diff_eq(
        Vec3::new(4.0 * 0.51225_f32.cos(), 4.0 * 0.51225_f32.sin(), 0.0),
        1e-5,
    ));
}

#[test]
fn linked_descendants_wait_for_the_script_started_clock() {
    let fixture = Fixture::new(json!([{
        "id": 1,
        "origin": {"value": "0 0 0", "animation": {
            "c0": [{"frame": 0, "value": 0}, {"frame": 30, "value": 10}],
            "options": {"fps": 30, "length": 30, "mode": "single", "name": "move",
                        "startpaused": true, "parent": null, "children": [{"key": "scale"}]}
        }},
        "scale": {"value": "1 1 1", "animation": {
            "c0": [{"frame": 0, "value": 1}, {"frame": 30, "value": 3}],
            "options": {"fps": 30, "length": 30, "mode": "single",
                        "parent": {"key": "origin"}, "children": [{"key": "angles"}]}
        }},
        "angles": {"value": "0 0 0", "animation": {
            "c2": [{"frame": 0, "value": 0}, {"frame": 30, "value": 2}],
            "options": {"fps": 30, "length": 30, "mode": "single",
                        "parent": {"key": "scale"}}
        }}
    }]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    for (clock, expected_origin, expected_scale) in [(None, 0.0, 1.0), (Some(0.5), 5.0, 2.0)] {
        let input = FrameObjectInput {
            local: local(0.0, true),
            layers: &[],
            origin_timeline_time: clock,
            script_wrote_origin: false,
            object_tracks: ObjectTrackInput {
                scale_time: clock,
                angles_time: clock,
                ..Default::default()
            },
        };
        let frame = evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id: 1,
                        revision: 0,
                    },
                    time: 10.0,
                    objects: &[input],
                },
                &cancel,
            )
            .unwrap();
        let transform = frame.objects()[0].transform();
        assert_eq!(transform.origin.x, expected_origin);
        assert_eq!(transform.scale.x, expected_scale);
        assert_eq!(transform.angle, 2.0 * clock.unwrap_or_default());
    }
}

#[test]
fn visibility_timeline_hides_children_until_a_script_overrides_it() {
    let fixture = Fixture::new(json!([
        {"id": 1, "visible": {"value": true, "animation": {
            "c0": [{"frame": 0, "value": 1}, {"frame": 30, "value": 0}],
            "options": {"fps": 30, "length": 30, "mode": "single"}
        }}},
        {"id": 2, "parent": 1}
    ]));
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let mut objects = [FrameObjectInput {
        local: local(0.0, true),
        layers: &[],
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
    }; 2];
    let visible = |objects: &[FrameObjectInput<'_>]| {
        evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id: 1,
                        revision: 0,
                    },
                    time: 1.0,
                    objects,
                },
                &cancel,
            )
            .unwrap()
            .objects()[1]
            .transform()
            .visible
    };
    assert!(!visible(&objects));
    objects[0].object_tracks.script_wrote_visible = true;
    assert!(visible(&objects));
}

#[test]
fn effect_visibility_samples_authored_slots_without_mutating_the_current_value() {
    let fixture = Fixture::new(json!([{
        "id": 1, "image": "models/card.json", "effects": [
            {"id": 6, "file": "effects/card.json", "visible": true},
            {"id": 6, "file": "effects/card.json", "visible": {"value": false, "animation": {
                "c0": [
                    {"frame": 0, "value": 0.25},
                    {"frame": 30, "value": 0.5},
                    {"frame": 60, "value": 0}
                ],
                "options": {"fps": 30, "length": 60, "mode": "single", "startpaused": true}
            }}}
        ]
    }]));
    fixture.put("models/card.json", br#"{"material":"materials/card.json"}"#);
    fixture.put("materials/card.json", br#"{"passes":[]}"#);
    fixture.put("effects/card.json", br#"{"passes":[]}"#);
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let sample = |image, slot, elapsed, current| {
        evaluator
            .sample_effect_visibility(image, slot, elapsed, current)
            .unwrap()
    };
    assert_eq!(sample(1, 1, 0.0, false), Some(false));
    assert_eq!(sample(1, 1, 1.0, false), Some(true));
    assert_eq!(sample(1, 1, 2.0, false), Some(false));
    assert_eq!(sample(1, 1, 2.0, true), None);
    assert_eq!(sample(1, 0, 1.0, true), None);
    assert_eq!(sample(2, 1, 1.0, false), None);
}

#[test]
fn image_alpha_timeline_uses_the_track_clock_and_respects_script_writes() {
    let fixture = Fixture::new(json!([{
        "id": 1, "image": "models/card.json",
        "alpha": {"value": 1, "animation": {
            "c0": [{"frame": 0, "value": 1}, {"frame": 30, "value": 0}],
            "options": {"fps": 30, "length": 30, "mode": "single", "startpaused": true, "name": "fade"}
        }}
    }]));
    fixture.put("models/card.json", br#"{"material":"materials/card.json"}"#);
    fixture.put("materials/card.json", br#"{"passes":[]}"#);
    let graph = fixture.graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, identity(), limits(), &cancel).unwrap();
    let sample = |clock, written| {
        let inputs = [FrameObjectInput {
            local: local(0.0, true),
            layers: &[],
            origin_timeline_time: None,
            script_wrote_origin: false,
            object_tracks: wallpaperengine_scene::evaluation::ObjectTrackInput {
                alpha: 1.0,
                alpha_time: clock,
                script_wrote_alpha: written,
                ..Default::default()
            },
        }];
        evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id: 1,
                        revision: 0,
                    },
                    time: 1.0,
                    objects: &inputs,
                },
                &cancel,
            )
            .unwrap()
            .objects()[0]
            .alpha()
    };
    assert_eq!(sample(None, false), 1.0);
    assert_eq!(sample(Some(0.75), false), 0.25);
    assert_eq!(sample(Some(0.75), true), 1.0);
}
