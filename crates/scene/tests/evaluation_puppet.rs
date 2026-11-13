use glam::Vec3;
use serde_json::Value;
use std::{
    io::Cursor,
    sync::atomic::{AtomicBool, Ordering},
};
use wallpaperengine_scene::{
    evaluation::{PreparedPuppet, PuppetError, PuppetLayer, PuppetLimit, PuppetLimits},
    input::{CheckedReader, Mdl, MdlLimits, RawMdl, ReadBudget},
};

fn card() -> Mdl {
    parse(include_bytes!(
        "../../../tests/rewrite/fixtures/puppet-effects/models/card.mdl"
    ))
}

fn parse(bytes: &[u8]) -> Mdl {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(bytes.len() as u64, &cancel);
    let mut reader = CheckedReader::new(Cursor::new(bytes), &mut budget).unwrap();
    RawMdl::parse(&mut reader, MdlLimits::default())
        .unwrap()
        .validate(&budget)
        .unwrap()
}

fn limits() -> PuppetLimits {
    PuppetLimits {
        max_vertices: 65_536,
        max_indices: 3_000_000,
        max_bones: 256,
        max_clips: 64,
        max_frames: 1_000_000,
        max_layers: 128,
        max_frame_work: 100_000,
        max_output_bytes: 8 << 20,
    }
}

#[test]
fn visible_clip_animates_but_matching_hidden_layer_uses_flat_source_positions() {
    let mdl = card();
    let cancel = AtomicBool::new(false);
    let puppet = PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap();
    let active = PuppetLayer {
        animation_id: mdl.clips[0].id,
        rate: 1.,
        blend: 1.,
        visible: true,
        additive: false,
    };
    let hidden = puppet
        .evaluate(
            &[PuppetLayer {
                visible: false,
                ..active
            }],
            1.,
            &cancel,
        )
        .unwrap();
    let flat: Vec<_> = mdl
        .vertices
        .iter()
        .map(|v| Vec3::new(v.position[0], -v.position[1], 0.))
        .collect();
    assert_eq!(hidden, flat);
    let animated = puppet.evaluate(&[active], 1., &cancel).unwrap();
    assert_ne!(animated, flat);
    assert!(animated.iter().all(|position| position.z == 0.));
}

fn fixture_model(case: &Value) -> Mdl {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(case["mdl"].as_str().unwrap());
    parse(&std::fs::read(path).unwrap())
}

fn fixture_number(value: &Value) -> f32 {
    match value.as_str() {
        Some("nan") => f32::NAN,
        Some("inf") => f32::INFINITY,
        Some("-inf") => f32::NEG_INFINITY,
        _ => value.as_f64().unwrap() as f32,
    }
}

fn fixture_layers(case: &Value) -> Vec<PuppetLayer> {
    case["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|layer| PuppetLayer {
            animation_id: u32::try_from(layer["animation_id"].as_u64().unwrap()).unwrap(),
            rate: fixture_number(&layer["rate"]),
            blend: fixture_number(&layer["blend"]),
            visible: layer["visible"].as_bool().unwrap(),
            additive: layer["additive"].as_bool().unwrap(),
        })
        .collect()
}

#[test]
fn matches_real_cpp_skinning_projection() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/evaluation_puppet/cases.json")).unwrap();
    let expected: Vec<Vec<[f32; 3]>> =
        serde_json::from_str(include_str!("fixtures/evaluation_puppet/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    assert!(!cases.is_empty());
    let cancel = AtomicBool::new(false);
    for (case, expected) in cases.iter().zip(expected) {
        let mdl = fixture_model(case);
        let puppet = PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap();
        let frame = puppet
            .evaluate(
                &fixture_layers(case),
                fixture_number(&case["time"]),
                &cancel,
            )
            .unwrap_or_else(|error| panic!("{}: {error}", case["name"]));
        assert_eq!(frame.len(), expected.len(), "{}", case["name"]);
        for (vertex, (actual, expected)) in frame.iter().zip(expected).enumerate() {
            for (axis, (actual, expected)) in
                actual.to_array().into_iter().zip(expected).enumerate()
            {
                assert!(
                    (actual - expected).abs() <= 1e-5 * (1.0 + expected.abs()),
                    "{}: vertex {vertex} axis {axis}: {actual} != {expected}",
                    case["name"]
                );
            }
            assert_eq!(actual.z, 0.0, "{}", case["name"]);
        }
    }
}

#[test]
fn intentional_cpp_fallbacks_have_strict_rust_errors() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/evaluation_puppet/differences.json")).unwrap();
    assert!(!cases.is_empty());
    let cancel = AtomicBool::new(false);
    for case in cases {
        let mdl = fixture_model(&case);
        let puppet = PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap();
        let error = puppet
            .evaluate(
                &fixture_layers(&case),
                fixture_number(&case["time"]),
                &cancel,
            )
            .unwrap_err();
        match case["rust"].as_str().unwrap() {
            "NonFiniteTime" => assert_eq!(error, PuppetError::NonFiniteTime),
            "NonFiniteLayer" => assert_eq!(error, PuppetError::NonFiniteLayer { layer: 0 }),
            "NonFiniteFramePosition" => {
                assert!(matches!(error, PuppetError::NonFiniteFramePosition { .. }))
            }
            other => panic!("unexpected boundary tag {other}"),
        }
    }
}

#[test]
fn revalidates_public_mdl_structure_before_sampling() {
    let cancel = AtomicBool::new(false);
    let mut mdl = card();
    mdl.indices[0] = u16::MAX;
    assert_eq!(
        PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap_err(),
        PuppetError::InvalidIndex { index: 0 }
    );
    mdl.indices.pop();
    assert_eq!(
        PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap_err(),
        PuppetError::InvalidMesh
    );

    let mut mdl = card();
    mdl.vertices[0].weights[0] = 1.0;
    mdl.vertices[0].bones[0] = u32::MAX;
    assert_eq!(
        PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap_err(),
        PuppetError::InvalidVertex { vertex: 0 }
    );
    mdl.vertices[0].weights[0] = 0.0;
    assert!(PreparedPuppet::compile(&mdl, limits(), &cancel).is_ok());
    mdl.vertices[0].uv[0] = f32::NAN;
    assert_eq!(
        PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap_err(),
        PuppetError::InvalidVertex { vertex: 0 }
    );

    let mut mdl = card();
    mdl.bones[0].parent = 0;
    assert_eq!(
        PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap_err(),
        PuppetError::InvalidBone { bone: 0 }
    );
    mdl.bones[0].parent = -1;
    mdl.bones[0].inverse_bind_world[0] = f32::INFINITY;
    assert_eq!(
        PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap_err(),
        PuppetError::InvalidBone { bone: 0 }
    );

    let mut mdl = card();
    mdl.clips[0].tracks[0][0].scale[0] = f32::NAN;
    assert_eq!(
        PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap_err(),
        PuppetError::InvalidFrame {
            clip: 0,
            bone: 0,
            frame: 0
        }
    );
    mdl.clips[0].tracks[0][0].scale[0] = 1.0;
    mdl.clips[0].tracks[0].clear();
    assert_eq!(
        PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap_err(),
        PuppetError::InvalidClip { clip: 0 }
    );
    mdl.clips[0].tracks.clear();
    assert_eq!(
        PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap_err(),
        PuppetError::InvalidClip { clip: 0 }
    );
}

#[test]
fn bounds_preparation_counts_output_and_sample_work_and_honors_cancellation() {
    let mdl = card();
    let cancel = AtomicBool::new(false);
    let baseline = limits();
    for (bounds, limit) in [
        (
            PuppetLimits {
                max_vertices: 0,
                ..baseline
            },
            PuppetLimit::Vertices,
        ),
        (
            PuppetLimits {
                max_indices: 0,
                ..baseline
            },
            PuppetLimit::Indices,
        ),
        (
            PuppetLimits {
                max_bones: 0,
                ..baseline
            },
            PuppetLimit::Bones,
        ),
        (
            PuppetLimits {
                max_clips: 0,
                ..baseline
            },
            PuppetLimit::Clips,
        ),
        (
            PuppetLimits {
                max_frames: 0,
                ..baseline
            },
            PuppetLimit::Frames,
        ),
        (
            PuppetLimits {
                max_output_bytes: 0,
                ..baseline
            },
            PuppetLimit::OutputBytes,
        ),
    ] {
        assert_eq!(
            PreparedPuppet::compile(&mdl, bounds, &cancel).unwrap_err(),
            PuppetError::Limit(limit)
        );
    }
    let active = PuppetLayer {
        animation_id: mdl.clips[0].id,
        rate: 1.,
        blend: 1.,
        visible: true,
        additive: false,
    };
    let exact = mdl.vertices.len() + 1 + 2 * mdl.bones.len();
    let puppet = PreparedPuppet::compile(
        &mdl,
        PuppetLimits {
            max_layers: 1,
            max_frame_work: exact,
            max_output_bytes: mdl.vertices.len() * std::mem::size_of::<Vec3>(),
            ..baseline
        },
        &cancel,
    )
    .unwrap();
    assert_eq!(
        puppet.evaluate(&[active], 0., &cancel).unwrap().len(),
        mdl.vertices.len()
    );
    assert_eq!(
        puppet.evaluate(&[active, active], 0., &cancel).unwrap_err(),
        PuppetError::Limit(PuppetLimit::Layers)
    );
    assert_eq!(
        puppet
            .evaluate(
                &[PuppetLayer {
                    additive: true,
                    ..active
                }],
                0.,
                &cancel
            )
            .unwrap_err(),
        PuppetError::Limit(PuppetLimit::FrameWork)
    );
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        puppet.evaluate(&[active], 0., &cancel).unwrap_err(),
        PuppetError::Cancelled
    );
    assert_eq!(
        PreparedPuppet::compile(&mdl, baseline, &cancel).unwrap_err(),
        PuppetError::Cancelled
    );
}

#[test]
fn rejects_finite_intermediate_overflow_in_pose_and_skin_weights() {
    let cancel = AtomicBool::new(false);
    let mut mdl = card();
    let active = PuppetLayer {
        animation_id: mdl.clips[0].id,
        rate: 1.,
        blend: 1.,
        visible: true,
        additive: false,
    };
    mdl.vertices[0].weights = [f32::MAX; 4];
    mdl.vertices[0].bones = [0; 4];
    let puppet = PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap();
    assert_eq!(
        puppet.evaluate(&[active], 0., &cancel).unwrap_err(),
        PuppetError::NonFiniteVertex { vertex: 0 }
    );

    let mut mdl = card();
    mdl.clips[0].looped = false;
    mdl.clips[0].tracks[0][0].position[0] = -f32::MAX;
    mdl.clips[0].tracks[0][1].position[0] = f32::MAX;
    let time = mdl.clips[0].fps.recip();
    let puppet = PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap();
    assert_eq!(
        puppet
            .evaluate(
                &[PuppetLayer {
                    additive: true,
                    ..active
                }],
                time,
                &cancel
            )
            .unwrap_err(),
        PuppetError::NonFinitePose { bone: 0 }
    );

    let mut mdl = card();
    mdl.clips[0].looped = false;
    mdl.clips[0].tracks[0][0].scale[0] = 0.5;
    mdl.clips[0].tracks[0][1].scale[0] = f32::MAX;
    let puppet = PreparedPuppet::compile(&mdl, limits(), &cancel).unwrap();
    assert_eq!(
        puppet
            .evaluate(
                &[PuppetLayer {
                    additive: true,
                    ..active
                }],
                time,
                &cancel
            )
            .unwrap_err(),
        PuppetError::NonFinitePose { bone: 0 }
    );
}
