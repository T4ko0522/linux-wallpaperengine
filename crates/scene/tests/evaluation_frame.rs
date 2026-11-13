use glam::Vec3;
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use wallpaperengine_scene::{
    evaluation::{
        FrameEvaluationLimits, FrameKey, FrameObjectInput, FrameSnapshot, HierarchyLimits,
        LocalObjectSnapshot, PuppetLimits, SceneFrameEvaluator, SceneIdentity,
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
            local: local(3.0, true),
            layers: &[],
        },
        FrameObjectInput {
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
    let mut compared = 0;
    for (case, expected) in cases
        .as_array()
        .unwrap()
        .iter()
        .zip(expected.as_array().unwrap())
    {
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
            local: local(100.0, false),
            layers: &layers,
        }];
        let frame = evaluator
            .evaluate(
                FrameSnapshot {
                    key: FrameKey {
                        scene: identity(),
                        frame_id: compared,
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
    assert_eq!(compared, 29);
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
    }];
    let second = [AnimationLayerSnapshot {
        visible: false,
        ..first[0]
    }];
    let objects = [
        FrameObjectInput {
            local: local(0.0, true),
            layers: &first,
        },
        FrameObjectInput {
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
    let overflow = [AnimationLayerSnapshot {
        rate: f32::MAX,
        ..first[0]
    }];
    let invalid = [
        objects[0],
        FrameObjectInput {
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
    }];
    let invalid = [FrameObjectInput {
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
        }];
        let inputs = [FrameObjectInput {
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
