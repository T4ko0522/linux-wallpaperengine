use std::{io::Cursor, sync::atomic::AtomicBool};
use wallpaperengine_scene::input::{CheckedReader, MdlLimits, RawMdl, ReadBudget};
#[test]
fn reads_existing_card_without_gl() {
    let bytes = include_bytes!("../../../tests/rewrite/fixtures/puppet-effects/models/card.mdl");
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(bytes.len() as u64, &cancel);
    let raw = RawMdl::parse(
        &mut CheckedReader::new(Cursor::new(bytes), &mut budget).unwrap(),
        MdlLimits::default(),
    )
    .unwrap();
    let mdl = raw.validate(&budget).unwrap();
    assert!(!mdl.vertices.is_empty());
    assert!(!mdl.bones.is_empty());
    assert_eq!(budget.remaining(), 0);
}

use wallpaperengine_scene::input::{ErrorKind, Mdl, ParseError};
fn parse(bytes: &[u8], limits: MdlLimits) -> Result<Mdl, ParseError> {
    let cancel = AtomicBool::new(false);
    let mut b = ReadBudget::new(bytes.len() as u64, &cancel);
    RawMdl::parse(&mut CheckedReader::new(Cursor::new(bytes), &mut b)?, limits)?.validate(&b)
}
fn fixture() -> Vec<u8> {
    include_bytes!("fixtures/input_mdl/0013-0001-0001.mdl").to_vec()
}
fn find(b: &[u8], s: &[u8]) -> usize {
    b.windows(s.len()).position(|x| x == s).unwrap()
}
fn put(b: &mut [u8], p: usize, n: u32) {
    b[p..p + 4].copy_from_slice(&n.to_le_bytes());
}
fn snapshot(m: &Mdl) -> serde_json::Value {
    use serde_json::json;
    json!({"vertices":m.vertices.iter().map(|v|json!({"position":v.position,"uv":v.uv,"bones":v.bones,"weights":v.weights})).collect::<Vec<_>>(),
    "indices":m.indices,"bones":m.bones.iter().map(|b|json!({"parent":b.parent,"bind_local":b.bind_local,"inverse_bind_world":b.inverse_bind_world})).collect::<Vec<_>>(),
    "clips":m.clips.iter().map(|c|json!({"id":c.id,"fps":c.fps,"loop":c.looped,"tracks":c.tracks.iter().map(|t|t.iter().map(|f|json!({"position":f.position,"rotation":f.rotation,"scale":f.scale})).collect::<Vec<_>>()).collect::<Vec<_>>()})).collect::<Vec<_>>()})
}
fn compare(a: &serde_json::Value, b: &serde_json::Value) {
    use serde_json::Value::*;
    match (a, b) {
        (Number(a), Number(b)) if a.is_i64() && b.is_i64() => assert_eq!(a, b),
        (Number(a), Number(b)) if a.is_u64() && b.is_u64() => assert_eq!(a, b),
        (Number(a), Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            assert!((a - b).abs() <= 1e-5 * (1. + b.abs()), "{a} != {b}");
        }
        (Array(a), Array(b)) => {
            assert_eq!(a.len(), b.len());
            for (a, b) in a.iter().zip(b) {
                compare(a, b);
            }
        }
        (Object(a), Object(b)) => {
            assert_eq!(a.len(), b.len());
            for (k, v) in a {
                compare(v, &b[k]);
            }
        }
        _ => assert_eq!(a, b),
    }
}
#[test]
fn matches_cpp_oracle_all_versions_and_transformed_hierarchy() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/input_mdl");
    let mut checked = 0;
    for entry in std::fs::read_dir(&root).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let bytes = if path.file_stem().unwrap() == "card" {
            include_bytes!("../../../tests/rewrite/fixtures/puppet-effects/models/card.mdl")
                .to_vec()
        } else {
            std::fs::read(path.with_extension("mdl")).unwrap()
        };
        let mdl = parse(&bytes, MdlLimits::default()).unwrap();
        assert!(mdl.rig_diagnostic.is_none(), "{path:?}");
        assert_eq!(mdl.source().bytes(), bytes);
        compare(
            &snapshot(&mdl),
            &serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap(),
        );
        checked += 1;
    }
    assert_eq!(checked, 14);
}
#[test]
fn rejects_mesh_indices_nonfinite_negative_weights_and_unsupported_versions() {
    let original = fixture();
    let skeleton = find(&original, b"MDLS");
    for (p, n) in [
        (17, f32::INFINITY.to_bits()),
        (17 + 28, (-1f32).to_bits()),
        (skeleton - 2, 3),
    ] {
        let mut b = original.clone();
        if p == skeleton - 2 {
            b[p] = n as u8;
        } else {
            put(&mut b, p, n);
        }
        assert!(parse(&b, MdlLimits::default()).is_err());
    }
    for version in [b"MDLV0017", b"MDLV0019"] {
        let mut b = original.clone();
        b[..8].copy_from_slice(version);
        assert!(parse(&b, MdlLimits::default()).is_err());
    }
}
#[test]
fn semantic_optional_rig_errors_are_diagnosed_mesh_only() {
    let original = fixture();
    let root = find(&original, b"root\0");
    let child = find(&original, b"child\0");
    let fps = find(&original, b"loop\0") + 5;
    for (p, n) in [
        (child + 6 + 4, 1),
        (root + 5 + 12, 0),
        (fps, f32::NAN.to_bits()),
        (fps + 12, 3),
        (17 + 12, 99),
    ] {
        let mut b = original.clone();
        put(&mut b, p, n);
        let mdl = parse(&b, MdlLimits::default()).unwrap();
        assert_eq!(mdl.vertices.len(), 3);
        assert!(mdl.bones.is_empty());
        assert!(mdl.clips.is_empty());
        assert!(mdl.rig_diagnostic.is_some(), "offset {p}");
    }
}
#[test]
fn truncation_is_not_silently_accepted_as_optional_rig() {
    let b = fixture();
    let end = find(&b, b"MDLS");
    assert!(parse(&b[..end - 1], MdlLimits::default()).is_err());
    // Last clip's actual payload ends four bytes before its unused final padding.
    for len in [end + 4, end + 10, b.len() - 8] {
        assert_eq!(
            parse(&b[..len], MdlLimits::default()).unwrap_err().kind,
            ErrorKind::OutOfBounds
        );
    }
}
#[test]
fn enforces_input_output_frame_string_scan_and_count_limits() {
    let b = fixture();
    for limits in [
        MdlLimits {
            max_input_bytes: 1,
            ..MdlLimits::default()
        },
        MdlLimits {
            max_output_bytes: 1,
            ..MdlLimits::default()
        },
        MdlLimits {
            max_frames: 1,
            ..MdlLimits::default()
        },
        MdlLimits {
            max_string_bytes: 1,
            ..MdlLimits::default()
        },
        MdlLimits {
            max_scan_work: 1,
            ..MdlLimits::default()
        },
        MdlLimits {
            max_vertices: 2,
            ..MdlLimits::default()
        },
        MdlLimits {
            max_indices: 2,
            ..MdlLimits::default()
        },
    ] {
        assert_eq!(
            parse(&b, limits).unwrap_err().kind,
            ErrorKind::LimitExceeded
        );
    }
    let mut huge = b.clone();
    let p = find(&huge, b"MDLS") + 13;
    put(&mut huge, p, u32::MAX);
    let m = parse(&huge, MdlLimits::default()).unwrap();
    assert!(m.rig_diagnostic.is_some());
}
#[test]
fn cancellation_and_input_budget_propagate() {
    use std::sync::atomic::Ordering;
    let bytes = fixture();
    let cancel = AtomicBool::new(false);
    let mut b = ReadBudget::new(bytes.len() as u64, &cancel);
    let raw = RawMdl::parse(
        &mut CheckedReader::new(Cursor::new(&bytes), &mut b).unwrap(),
        MdlLimits::default(),
    )
    .unwrap();
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(raw.validate(&b).unwrap_err().kind, ErrorKind::Cancelled);
    cancel.store(false, Ordering::Relaxed);
    let mut b = ReadBudget::new(1, &cancel);
    assert_eq!(
        RawMdl::parse(
            &mut CheckedReader::new(Cursor::new(&bytes), &mut b).unwrap(),
            MdlLimits::default()
        )
        .unwrap_err()
        .kind,
        ErrorKind::LimitExceeded
    );
}
#[test]
fn preserves_raw_weights_and_defaults_nonpositive_fps() {
    let mut b = fixture();
    put(&mut b, 17 + 28, 0.5f32.to_bits());
    let fps = find(&b, b"loop\0") + 5;
    put(&mut b, fps, 0);
    let mdl = parse(&b, MdlLimits::default()).unwrap();
    assert_eq!(mdl.vertices[0].weights[0], 0.5);
    assert_eq!(mdl.clips[0].fps, 30.);
}

#[test]
fn oversized_unaligned_track_payload_is_bounds_error() {
    let mut b = fixture();
    let fps = find(&b, b"loop\0") + 5;
    put(&mut b, fps + 20, u32::MAX);
    assert_eq!(
        parse(&b, MdlLimits::default()).unwrap_err().kind,
        ErrorKind::OutOfBounds
    );
}
#[test]
fn inconsistent_or_empty_frames_discard_only_that_clip() {
    for removed in [36, 72] {
        let mut b = fixture();
        let fps = find(&b, b"loop\0") + 5;
        let len_pos = fps + 20;
        put(&mut b, len_pos, (72 - removed) as u32);
        b.drain(len_pos + 4..len_pos + 4 + removed);
        let mdl = parse(&b, MdlLimits::default()).unwrap();
        assert_eq!(mdl.bones.len(), 2);
        assert!(mdl.rig_diagnostic.is_none());
        assert_eq!(mdl.clips.len(), 1);
        assert_eq!(mdl.clips[0].id, 256);
    }
}

#[test]
fn rejects_nonfinite_derived_matrices_without_losing_mesh() {
    for scalar in [f32::MAX, f32::from_bits(1)] {
        let mut b = fixture();
        let root = find(&b, b"root\0") + 5 + 12;
        for i in [0, 5, 10] {
            put(&mut b, root + i * 4, scalar.to_bits());
        }
        let mdl = parse(&b, MdlLimits::default()).unwrap();
        assert!(mdl.bones.is_empty());
        assert!(mdl.rig_diagnostic.is_some());
    }
}
#[test]
fn missing_animation_keeps_legacy_mesh_only_contract() {
    let b = fixture();
    let end = find(&b, b"MDLA");
    let mdl = parse(&b[..end], MdlLimits::default()).unwrap();
    assert!(mdl.bones.is_empty());
    assert!(mdl.clips.is_empty());
    assert!(mdl.rig_diagnostic.is_none());
}
#[test]
fn retains_opaque_prefix_marker_byte_and_absolute_offsets() {
    let mut b = fixture();
    b[8] = 123;
    b.splice(9..9, [0xab; 7]);
    let prefix = [42; 19];
    let mut all = prefix.to_vec();
    all.extend(&b);
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(b.len() as u64, &cancel);
    let mut reader = CheckedReader::new(Cursor::new(all), &mut budget).unwrap();
    reader.seek(19).unwrap();
    let raw = RawMdl::parse(&mut reader, MdlLimits::default()).unwrap();
    let mdl = raw.validate(&budget).unwrap();
    assert_eq!(mdl.mesh_offset, 35);
    assert_eq!(mdl.source().offset(), 19);
    assert_eq!(mdl.source().bytes(), b);
    let name = &mdl.bones[0].name;
    assert_eq!(
        &b[(name.start - 19) as usize..(name.end - 19) as usize],
        b"root"
    );
}
#[test]
fn malformed_track_size_and_huge_clip_count_are_diagnosed() {
    let original = fixture();
    for (pos, n) in [
        (find(&original, b"loop\0") + 25, 71),
        (find(&original, b"MDLA") + 13, u32::MAX),
    ] {
        let mut b = original.clone();
        put(&mut b, pos, n);
        let m = parse(&b, MdlLimits::default()).unwrap();
        assert!(m.rig_diagnostic.is_some());
    }
}

#[test]
fn oversized_bone_matrix_payload_is_bounds_error() {
    let mut bytes = fixture();
    let length_offset = find(&bytes, b"root\0") + 5 + 8;
    put(&mut bytes, length_offset, u32::MAX);
    let result = parse(&bytes, MdlLimits::default());
    assert!(matches!(
        result,
        Err(ParseError {
            kind: ErrorKind::OutOfBounds,
            ..
        })
    ));
}

#[test]
fn in_bounds_nonstandard_bone_matrix_length_is_semantic_error() {
    let mut bytes = fixture();
    let length_offset = find(&bytes, b"root\0") + 5 + 8;
    put(&mut bytes, length_offset, 60);
    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert_eq!(mdl.vertices.len(), 3);
    assert!(mdl.bones.is_empty());
    assert_eq!(mdl.rig_diagnostic.unwrap().kind, ErrorKind::InvalidHeader);
}
