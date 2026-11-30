use glam::Vec3;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use wallpaperengine_scene::{
    evaluation::{HierarchyError, HierarchyLimits, LocalObjectSnapshot, SceneHierarchy},
    input::{InputLimits, RawScene, ReadBudget, SceneInput},
};

fn parse(objects: Value) -> SceneInput {
    let scene = json!({
        "camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},
        "general":{},
        "objects":objects,
    });
    let bytes = serde_json::to_vec(&scene).unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(bytes.len() as u64, &cancel);
    RawScene::parse(
        &bytes,
        InputLimits {
            max_entries: 200_000,
            max_string_bytes: 16_384,
            max_table_bytes: 2_000_000,
            max_index_bytes: 32_000_000,
            max_asset_bytes: 2_000_000,
        },
        &mut budget,
    )
    .unwrap()
    .validate(&budget)
    .unwrap()
}

fn local(origin: Vec3, scale: Vec3, angle: f32, visible: bool) -> LocalObjectSnapshot {
    LocalObjectSnapshot {
        origin,
        scale,
        angles: Vec3::new(0.0, 0.0, angle),
        visible,
    }
}

#[test]
fn resolves_later_parent_and_uses_text_scale_without_text_local_rotation() {
    let scene = parse(json!([
        {"id":1,"name":"label","parent":2,"text":"example"},
        {"id":2,"name":"image","image":"models/a.json"},
    ]));
    let cancel = AtomicBool::new(false);
    let hierarchy = SceneHierarchy::compile(
        &scene,
        HierarchyLimits {
            max_nodes: 2,
            max_depth: 1,
        },
        &cancel,
    )
    .unwrap();
    let frame = hierarchy
        .evaluate(
            &[
                local(Vec3::new(3., 4., 5.), Vec3::new(2., 3., 4.), 4., true),
                local(
                    Vec3::new(10., 20., 30.),
                    Vec3::new(2., 3., 4.),
                    std::f32::consts::FRAC_PI_2,
                    false,
                ),
            ],
            &cancel,
        )
        .unwrap();
    assert!(frame[0].origin.abs_diff_eq(Vec3::new(-2., 26., 50.), 1e-5));
    assert_eq!(frame[0].scale, Vec3::new(4., 9., 16.));
    assert_eq!(frame[0].angle, std::f32::consts::FRAC_PI_2);
    assert!(!frame[0].visible);
}

fn bounds(max_nodes: usize, max_depth: usize) -> HierarchyLimits {
    HierarchyLimits {
        max_nodes,
        max_depth,
    }
}

#[test]
fn resolves_multiple_roots_with_fresh_locals_and_ancestor_visibility_each_frame() {
    let scene = parse(json!([
        {"id":1,"name":"image","parent":2,"image":"missing.json","origin":{"value":"9 9 9","script":"author()","user":"anchor"}},
        {"id":2,"name":"group","parent":4},
        {"id":3,"name":"independent","text":"label"},
        {"id":4,"name":"root"},
    ]));
    let cancel = AtomicBool::new(false);
    let hierarchy = SceneHierarchy::compile(&scene, bounds(4, 2), &cancel).unwrap();
    let mut locals = [
        local(Vec3::new(1., 1., 1.), Vec3::ONE, 0., true),
        local(Vec3::new(0., 2., 0.), Vec3::new(-1., 2., 1.), 0., true),
        local(Vec3::new(7., 8., 9.), Vec3::splat(2.), 9., true),
        local(Vec3::new(10., 20., 30.), Vec3::new(2., 3., 4.), 0., false),
    ];
    let hidden = hierarchy.evaluate(&locals, &cancel).unwrap();
    assert_eq!(hidden[0].origin, Vec3::new(8., 32., 34.));
    assert_eq!(hidden[0].scale, Vec3::new(-2., 6., 4.));
    assert!(!hidden[0].visible && !hidden[1].visible && !hidden[3].visible);
    assert!(hidden[2].visible);
    assert_eq!(hidden[2].origin, locals[2].origin);
    assert_eq!(hidden[2].angle, 0.);

    locals[3].origin.x = 20.;
    locals[3].visible = true;
    let shown = hierarchy.evaluate(&locals, &cancel).unwrap();
    assert_eq!(shown[0].origin, Vec3::new(18., 32., 34.));
    assert!(shown.iter().all(|slot| slot.visible));
    assert_eq!(hidden[0].origin, Vec3::new(8., 32., 34.));
    locals[1].visible = false;
    assert!(!hierarchy.evaluate(&locals, &cancel).unwrap()[0].visible);

    let authored = &scene.objects[0].common.origin;
    assert_eq!(authored.original_value, Some(json!("9 9 9")));
    assert_eq!(authored.script.as_deref(), Some("author()"));
    assert_eq!(authored.reference.as_ref().unwrap().name, "anchor");
}

#[test]
fn composes_nonuniform_scale_and_angles_instead_of_multiplying_matrices() {
    let scene = parse(json!([
        {"id":1,"parent":2,"image":"child"},
        {"id":2,"parent":3},
        {"id":3},
    ]));
    let cancel = AtomicBool::new(false);
    let hierarchy = SceneHierarchy::compile(&scene, bounds(3, 2), &cancel).unwrap();
    let frame = hierarchy
        .evaluate(
            &[
                local(Vec3::new(1., 2., 3.), Vec3::ONE, 0.25, true),
                local(
                    Vec3::new(4., 5., 6.),
                    Vec3::new(7., 8., 9.),
                    std::f32::consts::FRAC_PI_2,
                    true,
                ),
                local(Vec3::ZERO, Vec3::new(2., 3., 4.), 0., true),
            ],
            &cancel,
        )
        .unwrap();
    assert!(
        frame[0]
            .origin
            .abs_diff_eq(Vec3::new(-40., 29., 132.), 1e-5)
    );
    assert_eq!(frame[0].scale, Vec3::new(14., 24., 36.));
    assert_eq!(frame[0].angle, std::f32::consts::FRAC_PI_2 + 0.25);
}

#[test]
fn rejects_missing_self_ambiguous_and_cyclic_parents_with_slot_context() {
    let cancel = AtomicBool::new(false);
    for (objects, expected) in [
        (
            json!([{"id":3},{"id":7,"parent":99}]),
            HierarchyError::MissingParent {
                slot: 1,
                id: 7,
                parent_id: 99,
            },
        ),
        (
            json!([{"id":4},{"id":7,"parent":7}]),
            HierarchyError::SelfParent { slot: 1, id: 7 },
        ),
        (
            json!([{"id":5},{"id":5},{"id":7,"parent":5}]),
            HierarchyError::AmbiguousParent {
                slot: 2,
                id: 7,
                parent_id: 5,
            },
        ),
        (
            json!([{"id":4,"parent":7},{"id":7,"parent":8},{"id":8,"parent":7}]),
            HierarchyError::Cycle { slot: 1, id: 7 },
        ),
    ] {
        assert_eq!(
            SceneHierarchy::compile(&parse(objects), bounds(8, 32), &cancel).unwrap_err(),
            expected
        );
    }
}

#[test]
fn unreferenced_duplicate_ids_preserve_independent_slots() {
    let scene = parse(json!([
        {"id":7,"parent":3,"image":"a"},
        {"id":7,"image":"b"},
        {"id":3},
    ]));
    let cancel = AtomicBool::new(false);
    let hierarchy = SceneHierarchy::compile(&scene, bounds(3, 1), &cancel).unwrap();
    let frame = hierarchy
        .evaluate(
            &[
                local(Vec3::X, Vec3::ONE, 0., true),
                local(Vec3::Y, Vec3::ONE, 0., true),
                local(Vec3::new(7., 8., 9.), Vec3::ONE, 0., true),
            ],
            &cancel,
        )
        .unwrap();
    assert_eq!(frame[0].origin, Vec3::new(8., 8., 9.));
    assert_eq!(frame[1].origin, Vec3::Y);
}

#[test]
fn validates_limits_and_supports_deep_chains_without_recursion() {
    let cancel = AtomicBool::new(false);
    let empty = parse(json!([]));
    let empty = SceneHierarchy::compile(&empty, bounds(0, 0), &cancel).unwrap();
    assert!(empty.evaluate(&[], &cancel).unwrap().is_empty());

    let count = 5_000;
    let chain = parse(Value::Array(
        (0..count)
            .map(|slot| {
                if slot + 1 == count {
                    json!({"id":slot})
                } else {
                    json!({"id":slot,"parent":slot+1})
                }
            })
            .collect(),
    ));
    assert_eq!(
        SceneHierarchy::compile(&chain, bounds(count - 1, count - 1), &cancel).unwrap_err(),
        HierarchyError::NodeLimit {
            count,
            max: count - 1
        }
    );
    assert_eq!(
        SceneHierarchy::compile(&chain, bounds(count, 32), &cancel).unwrap_err(),
        HierarchyError::DepthLimit {
            slot: count - 34,
            id: (count - 34) as i32,
            max: 32
        }
    );
    let hierarchy = SceneHierarchy::compile(&chain, bounds(count, count - 1), &cancel).unwrap();
    let locals = vec![local(Vec3::X, Vec3::ONE, 0., true); count];
    let frame = hierarchy.evaluate(&locals, &cancel).unwrap();
    assert_eq!(frame[0].origin, Vec3::X * count as f32);
    assert_eq!(frame[count - 1].origin, Vec3::X);
}

#[test]
fn rejects_bad_snapshot_length_and_local_values_and_propagates_cancellation() {
    let scene = parse(json!([{"id":7,"text":"text"}]));
    let cancel = AtomicBool::new(false);
    let hierarchy = SceneHierarchy::compile(&scene, bounds(1, 0), &cancel).unwrap();
    let valid = local(Vec3::ZERO, Vec3::ONE, 0., true);
    assert_eq!(
        hierarchy.evaluate(&[], &cancel).unwrap_err(),
        HierarchyError::SnapshotLength {
            expected: 1,
            actual: 0
        }
    );
    assert_eq!(
        hierarchy.evaluate(&[valid, valid], &cancel).unwrap_err(),
        HierarchyError::SnapshotLength {
            expected: 1,
            actual: 2
        }
    );
    for invalid in [
        LocalObjectSnapshot {
            origin: Vec3::splat(f32::INFINITY),
            ..valid
        },
        LocalObjectSnapshot {
            scale: Vec3::splat(f32::NAN),
            ..valid
        },
        LocalObjectSnapshot {
            angles: Vec3::new(f32::NAN, 0., 0.),
            ..valid
        },
    ] {
        assert_eq!(
            hierarchy.evaluate(&[invalid], &cancel).unwrap_err(),
            HierarchyError::NonFiniteLocal { slot: 0, id: 7 }
        );
    }
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        hierarchy.evaluate(&[valid], &cancel).unwrap_err(),
        HierarchyError::Cancelled
    );
    assert_eq!(
        SceneHierarchy::compile(&scene, bounds(1, 0), &cancel).unwrap_err(),
        HierarchyError::Cancelled
    );
}

#[test]
fn rejects_derived_origin_scale_and_angle_overflow_without_retaining_state() {
    let scene = parse(json!([{"id":1,"parent":2,"image":"a"},{"id":2,"image":"b"}]));
    let cancel = AtomicBool::new(false);
    let hierarchy = SceneHierarchy::compile(&scene, bounds(2, 1), &cancel).unwrap();
    let valid = local(Vec3::ZERO, Vec3::ONE, 0., true);
    for snapshot in [
        [
            LocalObjectSnapshot {
                origin: Vec3::splat(f32::MAX),
                ..valid
            },
            LocalObjectSnapshot {
                origin: Vec3::splat(f32::MAX),
                ..valid
            },
        ],
        [
            LocalObjectSnapshot {
                scale: Vec3::splat(f32::MAX),
                ..valid
            },
            LocalObjectSnapshot {
                scale: Vec3::splat(2.),
                ..valid
            },
        ],
        [
            local(Vec3::ZERO, Vec3::ONE, f32::MAX, false),
            local(Vec3::ZERO, Vec3::ONE, f32::MAX, false),
        ],
    ] {
        assert_eq!(
            hierarchy.evaluate(&snapshot, &cancel).unwrap_err(),
            HierarchyError::NonFiniteResolved { slot: 0, id: 1 }
        );
    }
    let frame = hierarchy.evaluate(&[valid, valid], &cancel).unwrap();
    assert_eq!(frame[0].origin, Vec3::ZERO);
    assert!(frame[0].visible);
}

fn fixture_vec3(value: &Value) -> Vec3 {
    let [x, y, z] = value.as_array().unwrap().as_slice() else {
        panic!("expected a three-component fixture vector");
    };
    Vec3::new(fixture_float(x), fixture_float(y), fixture_float(z))
}

fn fixture_float(value: &Value) -> f32 {
    value.as_f64().unwrap() as f32
}

fn fixture_scene(case: &Value) -> SceneInput {
    if let Some(source) = case["source"].as_str() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(source);
        let scene: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(scene["objects"], case["authored_objects"], "{source}");
        parse(scene["objects"].clone())
    } else {
        parse(Value::Array(
            case["objects"]
                .as_array()
                .unwrap()
                .iter()
                .map(|object| {
                    let mut input = json!({"id":object["id"],"parent":object["parent"]});
                    match object["kind"].as_str().unwrap() {
                        "image" => input["image"] = json!("unresolved.json"),
                        "text" => input["text"] = json!("sample"),
                        "particle" => input["particle"] = json!("unresolved.json"),
                        "sound" => input["sound"] = json!([]),
                        "light" => input["light"] = json!(true),
                        "shape" => input["shape"] = json!(true),
                        "base" => {}
                        kind => panic!("unsupported fixture kind {kind}"),
                    }
                    input
                })
                .collect(),
        ))
    }
}

#[test]
fn transform_projection_matches_native_and_visibility_inherits_from_ancestors() {
    use wallpaperengine_scene::input::ObjectKind;
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/evaluation_hierarchy/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/evaluation_hierarchy/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    assert!(!cases.is_empty());
    let cancel = AtomicBool::new(false);
    for (case, expected) in cases.iter().zip(expected) {
        let input = fixture_scene(case);
        let objects = case["objects"].as_array().unwrap();
        assert_eq!(input.objects.len(), objects.len());
        let mut locals: Vec<_> = input
            .objects
            .iter()
            .zip(objects)
            .map(|(input, object)| {
                let kind = match input.kind() {
                    ObjectKind::Image => "image",
                    ObjectKind::Text => "text",
                    ObjectKind::Particle => "particle",
                    ObjectKind::Sound => "sound",
                    ObjectKind::Base => "base",
                    ObjectKind::Light => "light",
                    ObjectKind::Shape => "shape",
                };
                assert_eq!(object["kind"], kind);
                assert_eq!(object["id"], input.common.id);
                assert_eq!(object["parent"], json!(input.common.parent));
                local(
                    fixture_vec3(&object["origin"]),
                    fixture_vec3(&object["scale"]),
                    fixture_float(&object["angle"]),
                    object["visible"].as_bool().unwrap(),
                )
            })
            .collect();
        let hierarchy =
            SceneHierarchy::compile(&input, bounds(objects.len(), 32), &cancel).unwrap();
        let snapshots = case["snapshots"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let native = expected.as_array().unwrap();
        let visibility = case["rust_visibility"].as_array().unwrap();
        assert_eq!(native.len(), snapshots.len() + 1);
        assert_eq!(visibility.len(), native.len());
        for (index, (native, visibility)) in native.iter().zip(visibility).enumerate() {
            if index > 0 {
                for update in snapshots[index - 1]["updates"].as_array().unwrap() {
                    let slot = usize::try_from(update["slot"].as_u64().unwrap()).unwrap();
                    let local = &mut locals[slot];
                    if let Some(origin) = update.get("origin") {
                        local.origin = fixture_vec3(origin);
                    }
                    if let Some(scale) = update.get("scale") {
                        local.scale = fixture_vec3(scale);
                    }
                    if let Some(angle) = update.get("angle") {
                        local.angles.z = fixture_float(angle);
                    }
                    if let Some(visible) = update["visible"].as_bool() {
                        local.visible = visible;
                    }
                }
            }
            let frame = hierarchy.evaluate(&locals, &cancel).unwrap();
            let native = native.as_array().unwrap();
            let visibility = visibility.as_array().unwrap();
            assert_eq!(frame.len(), native.len());
            assert_eq!(frame.len(), visibility.len());
            for (slot, ((rust, native), visibility)) in
                frame.iter().zip(native).zip(visibility).enumerate()
            {
                let context = format!("{} frame {index} slot {slot}", case["name"]);
                let near = |actual: f32, expected: f32| {
                    assert!(
                        (actual - expected).abs() <= 1e-5 * (1.0 + expected.abs()),
                        "{context}: {actual} != {expected}"
                    );
                };
                assert_eq!(native["id"], input.objects[slot].common.id, "{context}");
                for (actual, expected) in [
                    (rust.origin, fixture_vec3(&native["origin"])),
                    (rust.scale, fixture_vec3(&native["scale"])),
                ] {
                    for (actual, expected) in actual.to_array().into_iter().zip(expected.to_array())
                    {
                        near(actual, expected);
                    }
                }
                near(rust.angle, fixture_float(&native["angle"]));
                // The native renderers check the local visibility. Rust applies
                // the documented ancestor rule using separate expectations.
                assert_eq!(native["visible"], locals[slot].visible, "{context}");
                assert_eq!(json!(rust.visible), *visibility, "{context}");
            }
        }
    }
}

#[test]
fn model_transforms_preserve_parent_nonuniform_scale_and_three_axis_rotation() {
    let scene = parse(json!([
        {"id": 1, "name": "model", "parent": 2},
        {"id": 2, "name": "group"}
    ]));
    let cancel = AtomicBool::new(false);
    let hierarchy = SceneHierarchy::compile(&scene, bounds(2, 1), &cancel).unwrap();
    let locals = [
        LocalObjectSnapshot {
            origin: Vec3::X,
            scale: Vec3::ONE,
            angles: Vec3::new(std::f32::consts::FRAC_PI_2, 0.0, 0.0),
            visible: true,
        },
        LocalObjectSnapshot {
            origin: Vec3::new(10.0, 20.0, 30.0),
            scale: Vec3::new(2.0, 3.0, 4.0),
            angles: Vec3::new(0.0, std::f32::consts::FRAC_PI_2, 0.0),
            visible: true,
        },
    ];
    let transforms = hierarchy
        .evaluate_model_transforms(&locals, &cancel)
        .unwrap();
    let point = transforms[0].transform_point3(Vec3::Y);
    assert!(
        point.abs_diff_eq(Vec3::new(14.0, 20.0, 28.0), 1e-5),
        "{point:?}"
    );
}
