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

#[test]
#[ignore = "requires locally installed Workshop package 2844426226"]
fn coffee_break_authored_layers_move_single_bone_vertices() {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek, SeekFrom};
    use std::path::PathBuf;
    use wallpaperengine_scene::{
        evaluation::{PreparedPuppet, PuppetLayer, PuppetLimits},
        input::MdlVersion,
    };

    let steamapps = PathBuf::from(std::env::var_os("LWE_STEAMAPPS").expect("set LWE_STEAMAPPS"));
    let mut package =
        std::fs::File::open(steamapps.join("workshop/content/431960/2844426226/scene.pkg"))
            .unwrap();
    // Byte range of models/Character_puppet.mdl in the verified package.
    package.seek(SeekFrom::Start(10_640_905)).unwrap();
    let mut bytes = vec![0; 1_364_194];
    package.read_exact(&mut bytes).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(&bytes)),
        "65261d97dfe2e12c8159c5df79f737fb3ca9956c90800fb3923eb394e3bbc001"
    );
    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert_eq!(mdl.version, MdlVersion::V19);
    assert_eq!(
        (mdl.vertices.len(), mdl.indices.len(), mdl.bones.len()),
        (1036, 5229, 20)
    );
    assert_eq!(
        mdl.clips
            .iter()
            .map(|c| (c.id, c.fps, c.tracks[0].len()))
            .collect::<Vec<_>>(),
        [
            (628, 10., 101),
            (635, 18., 631),
            (797, 10., 1001),
            (526, 10., 21)
        ]
    );
    assert_eq!(mdl.bones[1].parent, 0);
    assert_eq!(mdl.vertices[718].bones[0], 1);
    assert_eq!(mdl.vertices[718].weights, [1., 0., 0., 0.]);
    let cancel = AtomicBool::new(false);
    let puppet = PreparedPuppet::compile(
        &mdl,
        PuppetLimits {
            max_vertices: 1036,
            max_indices: 5229,
            max_bones: 20,
            max_clips: 4,
            max_frames: 35_080,
            max_layers: 4,
            max_frame_work: 2048,
            max_output_bytes: 1036 * 12,
        },
        &cancel,
    )
    .unwrap();

    let movement = PuppetLayer {
        animation_id: 526,
        rate: 1.,
        blend: 1.,
        visible: true,
        additive: false,
    };
    let positions = puppet.evaluate(&[movement], 1., &cancel).unwrap();
    // Vertex 718 has weight 1 on bone 1, whose parent root is unchanged.
    // MDL offsets 57522, 97533 and 1350011 give the vertex, reference
    // transform and clip 526 frame 10.  Their translation difference gives
    // x=496.33325195+(23.61643982-22.83154297), and likewise for y.
    assert!((positions[718].x - 497.118_16).abs() < 0.001);
    assert!((positions[718].y - 606.589_97).abs() < 0.001);

    let layers = [
        (628, 1.2, 0.92),
        (635, 1.2, 1.),
        (797, 1.2, 0.95),
        (526, 0.46, 0.45),
    ]
    .map(|(animation_id, rate, blend)| PuppetLayer {
        animation_id,
        rate,
        blend,
        visible: true,
        additive: true,
    });
    let first = puppet.evaluate(&layers, 0., &cancel).unwrap();
    let later = puppet.evaluate(&layers, 1., &cancel).unwrap();
    // At time 0 only clip 628 changes bone 1. Its -0.03085 rad key,
    // weighted by 0.92, rotates this vertex around the bind-world pivot
    // (353.30810547, -627.79888916); output coordinates invert Y.
    assert!((first[718].x - 496.846_95).abs() < 0.002);
    assert!((first[718].y - 611.733_6).abs() < 0.002);
    assert!((first[718] - later[718]).length() > 1.);
}
fn parse(bytes: &[u8], limits: MdlLimits) -> Result<Mdl, ParseError> {
    let cancel = AtomicBool::new(false);
    let mut b = ReadBudget::new(bytes.len() as u64, &cancel);
    RawMdl::parse(&mut CheckedReader::new(Cursor::new(bytes), &mut b)?, limits)?.validate(&b)
}
fn fixture() -> Vec<u8> {
    include_bytes!("fixtures/input_mdl/0013-0001-0001.mdl").to_vec()
}

#[test]
fn mdlv0023_decodes_rigid_mesh_and_embedded_material() {
    let mut bytes = observed_mesh(b"MDLV0023", false);
    bytes.extend([0; 7]);
    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert_eq!(mdl.vertices.len(), 3);
    assert_eq!(mdl.indices, [0, 1, 2]);
    let cancel = AtomicBool::new(false);
    let budget = ReadBudget::new(0, &cancel);
    assert_eq!(
        mdl.material_reference(&budget).unwrap(),
        "materials/fixture.json"
    );
}

fn find(b: &[u8], s: &[u8]) -> usize {
    b.windows(s.len()).position(|x| x == s).unwrap()
}
fn put(b: &mut [u8], p: usize, n: u32) {
    b[p..p + 4].copy_from_slice(&n.to_le_bytes());
}

fn observed_mesh(version: &[u8; 8], skinned: bool) -> Vec<u8> {
    let mask: u32 = if skinned { 0x0180_000f } else { 0x0f };
    let mut bytes = version.to_vec();
    bytes.push(0);
    for word in [mask, 1, 1] {
        bytes.extend(word.to_le_bytes());
    }
    bytes.extend(b"materials/fixture.json\0");
    bytes.extend([0; 28]);
    bytes.extend(mask.to_le_bytes());
    let stride: u32 = if skinned { 80 } else { 48 };
    bytes.extend((3 * stride).to_le_bytes());
    for x in [1_f32, 2., 3.] {
        bytes.extend(x.to_le_bytes());
        bytes.extend([0; 36]);
        if skinned {
            bytes.extend([0; 16]);
            bytes.extend(1_f32.to_le_bytes());
            bytes.extend([0; 12]);
        }
        bytes.extend(0.25_f32.to_le_bytes());
        bytes.extend(0.75_f32.to_le_bytes());
    }
    bytes.extend(6_u32.to_le_bytes());
    bytes.extend([0, 0, 1, 0, 2, 0]);
    bytes
}

#[test]
fn mdlv0017_decodes_unskinned_mesh_using_its_attribute_mask() {
    let mut bytes = observed_mesh(b"MDLV0017", false);
    bytes.push(0);
    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert_eq!(mdl.indices, [0, 1, 2]);
    assert_eq!(mdl.vertices[2].position, [3., 0., 0.]);
    assert_eq!(mdl.vertices[2].uv, [0.25, 0.75]);
    assert_eq!(mdl.vertices[2].weights, [0.; 4]);
    assert!(mdl.bones.is_empty() && mdl.rig_diagnostic.is_none());
}

fn observed_rig() -> Vec<u8> {
    let mut bytes = observed_mesh(b"MDLV0019", true);
    bytes.extend(b"MDLS0002\0");
    let skeleton_end = bytes.len();
    bytes.extend([0; 4]);
    bytes.extend(1_u32.to_le_bytes());
    bytes.extend(b"root\0");
    for word in [0, u32::MAX, 64] {
        bytes.extend(word.to_le_bytes());
    }
    for word in glam::Mat4::IDENTITY.to_cols_array() {
        bytes.extend(word.to_le_bytes());
    }
    bytes.extend([0; 1 + 2 + 1 + 4 + 2 + 2]);
    bytes.push(1);
    bytes.extend([0; 76]);
    bytes.push(1);
    bytes.extend([0; 4]);
    let animation = bytes.len() as u32;
    put(&mut bytes, skeleton_end, animation);
    bytes.extend(b"MDLA0005\0");
    let animation_end = bytes.len();
    bytes.extend([0; 4]);
    bytes.extend(2_u32.to_le_bytes());
    for id in [355_u32, 373] {
        bytes.extend(id.to_le_bytes());
        bytes.extend([0; 4]);
        bytes.extend(b"fixture\0loop\0");
        bytes.extend(30_f32.to_le_bytes());
        for word in [1_u32, 0, 1, 0, 72] {
            bytes.extend(word.to_le_bytes());
        }
        for x in [0_f32, id as f32] {
            for value in [x, 0., 0., 0., 0., 0., 1., 1., 1.] {
                bytes.extend(value.to_le_bytes());
            }
        }
        bytes.extend([0; 34]);
    }
    let end = bytes.len() as u32;
    put(&mut bytes, animation_end, end);
    bytes.push(0);
    bytes
}

#[test]
fn mdlv0019_decodes_both_v5_clips_with_observed_tail_layout() {
    let bytes = observed_rig();
    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert!(mdl.rig_diagnostic.is_none(), "{:?}", mdl.rig_diagnostic);
    assert_eq!(mdl.vertices[0].weights, [1., 0., 0., 0.]);
    assert_eq!(mdl.bones.len(), 1);
    assert_eq!(mdl.bones[0].parent, -1);
    assert_eq!(mdl.clips.len(), 2);
    for (clip, id) in mdl.clips.iter().zip([355, 373]) {
        assert_eq!(clip.id, id);
        assert_eq!(clip.fps, 30.);
        assert!(clip.looped);
        assert_eq!(clip.tracks[0].len(), 2);
        assert_eq!(clip.tracks[0][1].position, [id as f32, 0., 0.]);
    }
    use wallpaperengine_scene::evaluation::{PreparedPuppet, PuppetLayer, PuppetLimits};
    let cancel = AtomicBool::new(false);
    let puppet = PreparedPuppet::compile(
        &mdl,
        PuppetLimits {
            max_vertices: 3,
            max_indices: 3,
            max_bones: 1,
            max_clips: 2,
            max_frames: 4,
            max_layers: 1,
            max_frame_work: 16,
            max_output_bytes: 36,
        },
        &cancel,
    )
    .unwrap();
    let layers = [PuppetLayer {
        animation_id: 355,
        rate: 1.,
        blend: 1.,
        visible: true,
        additive: false,
    }];
    let positions = puppet.evaluate(&layers, 1. / 60., &cancel).unwrap();
    // At half a frame, the identity-bind root translates each vertex by 355 / 2.
    for (position, x) in positions.iter().zip([178.5, 179.5, 180.5]) {
        assert!((position.x - x).abs() < 0.001);
        assert_eq!((position.y, position.z), (0., 0.));
    }
}

fn rig_with_reference_translation(x: f32) -> Vec<u8> {
    let mut bytes = observed_rig();
    let skeleton = find(&bytes, b"MDLS0002");
    let animation = find(&bytes, b"MDLA0005");
    let flag = animation - (4 + 1 + 76 + 1 + 8 + 1);
    assert_eq!(bytes[flag], 0);
    bytes[flag] = 1;
    let matrix = glam::Mat4::from_translation(glam::Vec3::X * x);
    bytes.splice(
        flag + 1..flag + 1,
        matrix
            .to_cols_array()
            .into_iter()
            .flat_map(f32::to_le_bytes),
    );
    put(&mut bytes, skeleton + 9, (animation + 64) as u32);
    let end = (bytes.len() - 1) as u32;
    put(&mut bytes, animation + 64 + 9, end);
    bytes
}

#[test]
fn mdlv0019_keeps_the_reference_matrix_separate_from_inverse_bind() {
    let bytes = rig_with_reference_translation(12.0);
    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert_eq!(mdl.bones[0].reference_local.unwrap()[12], 12.0);
    assert_eq!(
        mdl.bones[0].bind_local,
        glam::Mat4::IDENTITY.to_cols_array()
    );
    assert_eq!(
        mdl.bones[0].inverse_bind_world,
        glam::Mat4::IDENTITY.to_cols_array()
    );
}

#[test]
fn mdlv0019_additive_layers_measure_delta_from_the_reference_matrix() {
    use wallpaperengine_scene::evaluation::{PreparedPuppet, PuppetLayer, PuppetLimits};

    let mdl = parse(&rig_with_reference_translation(12.0), MdlLimits::default()).unwrap();
    let cancel = AtomicBool::new(false);
    let limits = PuppetLimits {
        max_vertices: 3,
        max_indices: 3,
        max_bones: 1,
        max_clips: 2,
        max_frames: 4,
        max_layers: 2,
        max_frame_work: 32,
        max_output_bytes: 36,
    };
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let base = PuppetLayer {
        animation_id: 355,
        rate: 1.0,
        blend: 1.0,
        visible: true,
        additive: false,
    };
    let additive = PuppetLayer {
        animation_id: 373,
        blend: 0.5,
        additive: true,
        ..base
    };
    // At time zero the ordinary layer is at x=0 and the additive sample
    // contributes (0 - 12) * 0.5 to the vertex initially at x=1.
    let vertices = puppet.evaluate(&[base, additive], 0.0, &cancel).unwrap();
    assert_eq!(vertices[0].x, -5.0);
    let partial = PuppetLayer { blend: 0.5, ..base };
    // Start at the reference translation, leaving half of it at this weight.
    let vertices = puppet.evaluate(&[partial], 0.0, &cancel).unwrap();
    assert_eq!(vertices[0].x, 7.0);
    let vertices = puppet.evaluate(&[additive], 0.0, &cancel).unwrap();
    assert_eq!(vertices[0].x, 7.0);

    let mut mdl = parse(&observed_rig(), MdlLimits::default()).unwrap();
    mdl.clips[1].tracks[0][0].position[0] = 12.0;
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let vertices = puppet.evaluate(&[additive], 0.0, &cancel).unwrap();
    assert_eq!(vertices[0].x, 7.0);
}

#[test]
fn mdlv0019_retains_v5_clip_markers_without_consuming_the_next_clip() {
    let mut bytes = observed_rig();
    let end = find(&bytes, b"MDLA0005") + 9;
    let second_clip = find(&bytes, &373_u32.to_le_bytes());
    let mut marker = 0.5_f32.to_le_bytes().to_vec();
    marker.extend_from_slice(b"cue\0");
    put(&mut bytes, second_clip - 4, 1);
    bytes.splice(second_clip..second_clip, marker);
    let final_nul = bytes.len() - 1;
    put(&mut bytes, end, final_nul as u32);

    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert!(mdl.rig_diagnostic.is_none());
    let marker = &mdl.clips[0].markers[0];
    assert_eq!(marker.position, 0.5);
    assert_eq!(
        &bytes[marker.name.start as usize..marker.name.end as usize],
        b"cue"
    );
    assert_eq!(mdl.clips[1].id, 373);
    assert!(mdl.clips[1].markers.is_empty());
}

#[test]
fn puppet_cues_follow_directed_half_open_intervals() {
    let mut bytes = observed_rig();
    let end = find(&bytes, b"MDLA0005") + 9;
    let next = find(&bytes, &373_u32.to_le_bytes());
    let mut events = Vec::new();
    for (time, event) in [
        (-0.0625_f32, "before-start"),
        (0.25, "end"),
        (0.125, "middle"),
        (0.0, "zero"),
        (0.125, "also-middle"),
        (0.3125, "past-end"),
    ] {
        events.extend(time.to_le_bytes());
        events.extend(format!(r#"{{"name":"{event}"}}"#).bytes());
        events.push(0);
    }
    put(&mut bytes, next - 4, 6);
    bytes.splice(next..next, events);
    let final_nul = bytes.len() - 1;
    put(&mut bytes, end, final_nul as u32);

    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    let marker_names = |previous, current, wrap| {
        wallpaperengine_scene::evaluation::puppet_event_payloads(&mdl, 0, previous, current, wrap)
            .map(|payload| {
                serde_json::from_str::<serde_json::Value>(payload).unwrap()["name"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(marker_names(0.0, 0.125, None), ["zero"]);
    assert_eq!(marker_names(0.125, 0.25, None), ["middle", "also-middle"]);
    assert_eq!(
        marker_names(0.0, 0.25, None),
        ["middle", "zero", "also-middle"]
    );
    assert_eq!(marker_names(0.25, 0.125, None), ["end"]);
    assert!(marker_names(0.125, 0.125, None).is_empty());
    assert!(marker_names(0.0, f32::INFINITY, Some(0.25)).is_empty());
    assert_eq!(marker_names(0.25, 0.375, Some(0.25)), ["end", "zero"]);
    assert_eq!(marker_names(0.0, -0.125, Some(0.25)), ["zero", "end"]);
    assert_eq!(
        marker_names(0.25, -0.01, None),
        ["end", "middle", "zero", "also-middle"]
    );
    assert_eq!(
        marker_names(0.125, 12.0, Some(0.25)),
        ["end", "middle", "also-middle", "zero"]
    );
    assert_eq!(
        marker_names(0.125, -12.0, Some(0.25)),
        ["middle", "zero", "also-middle", "end"]
    );
}

#[test]
fn legacy_v1_clip_retains_counted_events_with_an_explicit_section_end() {
    let mut bytes = fixture();
    let animation = find(&bytes, b"MDLA0001");
    // The first clip's two tracks end at 581, followed by the zero event count.
    let second = 585;
    let event = 0.01_f32
        .to_le_bytes()
        .into_iter()
        .chain(b"cue\0".iter().copied());
    put(&mut bytes, second - 4, 1);
    bytes.splice(second..second, event);
    let end = bytes.len() as u32;
    put(&mut bytes, animation + 9, end);
    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert_eq!(mdl.clips.len(), 2);
    assert_eq!(mdl.clips[0].markers.len(), 1);
    assert!(mdl.clips[1].markers.is_empty());
}

#[test]
fn mdlv0014_decodes_compact_mesh_with_bounded_v2_animation() {
    let mut bytes = observed_rig();
    let mesh = find(&bytes, &0x0180_000f_u32.to_le_bytes());
    let vertex_record = bytes[21..]
        .windows(4)
        .position(|word| word == 0x0180_000f_u32.to_le_bytes())
        .unwrap()
        + 21;
    let material_end = bytes[21..].iter().position(|&byte| byte == 0).unwrap() + 22;
    let mut compact = b"MDLV0014\0".to_vec();
    compact.extend_from_slice(&0x0180_0009_u32.to_le_bytes());
    compact.extend_from_slice(&bytes[mesh + 4..material_end]);
    compact.extend_from_slice(&0_u32.to_le_bytes());
    compact.extend_from_slice(&156_u32.to_le_bytes());
    for vertex in bytes[vertex_record + 8..vertex_record + 248].chunks_exact(80) {
        compact.extend_from_slice(&vertex[..12]);
        compact.extend_from_slice(&vertex[40..]);
    }
    let old_skeleton = find(&bytes, b"MDLS0002");
    compact.extend_from_slice(&bytes[vertex_record + 248..old_skeleton]);
    let skeleton = compact.len();
    let old_animation = find(&bytes, b"MDLA0005");
    compact.extend_from_slice(&bytes[old_skeleton..old_animation]);
    let animation = compact.len();
    put(&mut compact, skeleton + 9, animation as u32);
    bytes[old_animation + 7] = b'2';
    let second = find(&bytes, &373_u32.to_le_bytes());
    bytes.drain(second - 34..second - 4);
    let tail = bytes.len() - 35;
    bytes.drain(tail..tail + 30);
    compact.extend_from_slice(&bytes[old_animation..]);
    let final_nul = compact.len() - 1;
    put(&mut compact, animation + 9, final_nul as u32);

    let mdl = parse(&compact, MdlLimits::default()).unwrap();
    assert_eq!(mdl.version, wallpaperengine_scene::input::MdlVersion::V14);
    assert_eq!(mdl.vertices[0].weights, [1.0, 0.0, 0.0, 0.0]);
    assert_eq!(mdl.indices, [0, 1, 2]);
    assert_eq!(
        mdl.clips.iter().map(|clip| clip.id).collect::<Vec<_>>(),
        [355, 373]
    );
}

#[test]
fn mdls0004_preserves_variable_length_v6_auxiliary_tracks_and_clip_markers() {
    let mut bytes = include_bytes!("fixtures/input_mdl/0023-0003-0006.mdl").to_vec();
    let skeleton = find(&bytes, b"MDLS0003");
    bytes[skeleton + 7] = b'4';
    let animation = find(&bytes, b"MDLA0006");
    let mut skeleton_tail = vec![1, 0]; // One auxiliary record.
    skeleton_tail.extend_from_slice(b"auxiliary\0");
    skeleton_tail.extend([0; 8 + 64]); // Two u32s and a fixed matrix.
    skeleton_tail.extend([0; 9]); // Matrix flag and link, per-bone row and IK group counts.
    bytes.splice(animation..animation, skeleton_tail);
    let animation = find(&bytes, b"MDLA0006");
    put(&mut bytes, skeleton + 9, animation as u32);

    for (id, cue) in [(7_u32, Some(b"step\0".as_slice())), (256, None)] {
        let clip = bytes[animation + 17..]
            .windows(14)
            .position(|header| header[..4] == id.to_le_bytes() && &header[8..] == b"animat")
            .unwrap()
            + animation
            + 17;
        let tail = clip + 8 + 10 + 5 + 16 + 2 * (8 + 72);
        let mut track = 0_u32.to_le_bytes().to_vec();
        track.extend_from_slice(&72_u32.to_le_bytes());
        track.extend([0; 72]);
        bytes.splice(tail..tail, track);
        if let Some(name) = cue {
            let markers = tail + 8 + 72 + 31;
            put(&mut bytes, markers, 1);
            let mut record = 0.25_f32.to_le_bytes().to_vec();
            record.extend_from_slice(name);
            bytes.splice(markers + 4..markers + 4, record);
        }
    }
    let end = bytes.len();
    put(&mut bytes, animation + 9, end as u32);
    bytes.push(0);
    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert!(mdl.rig_diagnostic.is_none());
    assert_eq!(mdl.auxiliary_elements.len(), 1);
    assert_eq!(mdl.auxiliary_elements[0].reference_key, 0);
    assert_eq!(mdl.auxiliary_elements[0].kind, 0);
    assert_eq!(mdl.auxiliary_elements[0].bind_local, [0.0; 16]);
    assert_eq!(mdl.clips.len(), 2);
    let first = &mdl.clips[0];
    assert_eq!(first.auxiliary_tracks[0].flags, 0);
    let frames = &first.auxiliary_tracks[0].frame_bytes;
    assert_eq!(frames.end - frames.start, 72);
    assert_eq!(first.auxiliary_tracks[0].frames.len(), 2);
    assert_eq!(first.auxiliary_tracks[0].frames[0].position, [0.0; 3]);
    assert_eq!(first.markers[0].position, 0.25);
    assert_eq!(mdl.clips[1].id, 256);
    let frames = &mdl.clips[1].auxiliary_tracks[0].frame_bytes;
    assert_eq!(frames.end - frames.start, 72);
    assert!(mdl.clips[1].markers.is_empty());

    let limits = MdlLimits {
        max_frames: 10,
        ..MdlLimits::default()
    };
    assert_eq!(
        parse(&bytes, limits).unwrap_err().kind,
        ErrorKind::LimitExceeded
    );

    // A section-end that cuts the final clip trailer cannot consume later bytes.
    put(&mut bytes, animation + 9, end as u32 - 1);
    assert_eq!(
        parse(&bytes, MdlLimits::default()).unwrap_err().kind,
        ErrorKind::OutOfBounds
    );
}

#[test]
fn mdls0003_keeps_distinct_metadata_for_each_bone_before_the_clips() {
    let mut bytes = include_bytes!("fixtures/input_mdl/0023-0003-0006.mdl").to_vec();
    let original = br#"{"bone":"metadata"}"#;
    let positions: Vec<_> = bytes
        .windows(original.len())
        .enumerate()
        .filter_map(|(position, bytes)| (bytes == original).then_some(position))
        .collect();
    let expected = [br#"{"bone":"root____"}"#, br#"{"bone":"child___"}"#];
    assert_eq!(positions.len(), expected.len());
    for (&position, replacement) in positions.iter().zip(expected) {
        bytes[position..position + original.len()].copy_from_slice(replacement);
    }
    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert_eq!(mdl.bones.len(), expected.len());
    for ((bone, &position), metadata) in mdl.bones.iter().zip(&positions).zip(expected) {
        assert_eq!(bone.metadata.start as usize, position);
        assert_eq!(&bytes[position..bone.metadata.end as usize], metadata);
    }
    assert_eq!(mdl.bones[1].parent, 0);
    assert_eq!(mdl.clips.len(), 2);
}

#[test]
fn auxiliary_matrix_uses_rotation_and_translation_without_scale() {
    use wallpaperengine_scene::evaluation::{PreparedPuppet, PuppetLimits};
    use wallpaperengine_scene::input::{MdlAuxiliaryElement, MdlAuxiliaryTrack, MdlFrame};

    let bytes = include_bytes!("fixtures/input_mdl/0023-0003-0006.mdl");
    let mut mdl = parse(bytes, MdlLimits::default()).unwrap();
    mdl.auxiliary_elements.push(MdlAuxiliaryElement {
        name: 0..0,
        reference_key: 0,
        kind: 0,
        bind_local: [0.0; 16],
    });
    for clip in &mut mdl.clips {
        let frames = [2.0, 6.0].map(|x| MdlFrame {
            position: [x, 4.0, 0.0],
            rotation: [0.0, 0.0, std::f32::consts::FRAC_PI_2],
            scale: [2.0, 3.0, 4.0],
        });
        clip.auxiliary_tracks.push(MdlAuxiliaryTrack {
            flags: 0,
            frame_bytes: 0..0,
            frames: Vec::from(frames),
        });
    }
    let cancel = AtomicBool::new(false);
    let limits = PuppetLimits {
        max_vertices: 16,
        max_indices: 16,
        max_bones: 8,
        max_clips: 8,
        max_frames: 100,
        max_layers: 8,
        max_frame_work: 100,
        max_output_bytes: 4096,
    };
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let rows = puppet
        .sample_auxiliary_clip(mdl.clips[0].id, 0.5 / mdl.clips[0].fps, 1.0, &cancel)
        .unwrap()
        .unwrap();
    let matrix = rows[0].local;
    assert_eq!(matrix.w_axis.to_array(), [4.0, 4.0, 0.0, 1.0]);
    for (actual, expected) in matrix.to_cols_array()[..12]
        .iter()
        .zip([0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0])
    {
        assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
    }
}

#[test]
fn mdls0004_at_file_end_can_omit_the_animation_section() {
    let mut bytes = include_bytes!("fixtures/input_mdl/0023-0003-0006.mdl").to_vec();
    let skeleton = find(&bytes, b"MDLS0003");
    let animation = find(&bytes, b"MDLA0006");
    bytes[skeleton + 7] = b'4';
    bytes.truncate(animation);
    bytes.extend_from_slice(&[1, 0]);
    bytes.extend_from_slice(b"auxiliary\0");
    bytes.extend([0; 8 + 64]);
    bytes.extend([0; 9]); // Empty MDLS0004 metadata through the IK group count.
    let skeleton_end = bytes.len();
    bytes.push(0);
    put(&mut bytes, skeleton + 9, skeleton_end as u32);
    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert_eq!(mdl.vertices.len(), 3);
    assert_eq!(mdl.auxiliary_elements.len(), 1);
    assert!(mdl.bone_lengths.is_empty());
    assert!(mdl.clips.is_empty());
    assert!(mdl.rig_diagnostic.is_none());
}

#[test]
fn mdls0004_retains_length_rows_and_checks_the_section_bound() {
    let mut bytes = include_bytes!("fixtures/input_mdl/0023-0003-0006.mdl").to_vec();
    let skeleton = find(&bytes, b"MDLS0003");
    let animation = find(&bytes, b"MDLA0006");
    bytes[skeleton + 7] = b'4';
    bytes.truncate(animation);
    bytes.extend([0; 2 + 1 + 4]); // No auxiliary records, optional matrix or links.
    let row_count = bytes.len();
    bytes.extend(2u16.to_le_bytes());
    for length in [1.25_f32, 3.5] {
        bytes.extend(length.to_le_bytes());
    }
    bytes.extend([0; 4]); // Two empty direction lists.
    let groups = bytes.len();
    bytes.extend([0; 2]); // Zero IK groups.
    let end = bytes.len() as u32;
    put(&mut bytes, skeleton + 9, end);
    let mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert_eq!(mdl.bone_lengths, [1.25, 3.5]);
    assert_eq!(mdl.bone_directions.len(), 2);
    assert!(mdl.bone_directions.iter().all(Vec::is_empty));
    assert!(mdl.ik_groups.is_empty());

    bytes[row_count..row_count + 2].copy_from_slice(&3u16.to_le_bytes());
    assert_eq!(
        parse(&bytes, MdlLimits::default()).unwrap_err().kind,
        ErrorKind::OutOfBounds
    );

    bytes[row_count..row_count + 2].copy_from_slice(&2u16.to_le_bytes());
    bytes[groups - 2..groups].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        parse(&bytes, MdlLimits::default()).unwrap_err().kind,
        ErrorKind::OutOfBounds
    );
}

#[test]
fn structured_rig_rejects_short_sections_and_unknown_record_counts() {
    let bytes = observed_rig();
    let skeleton = find(&bytes, b"MDLS0002");
    let animation = find(&bytes, b"MDLA0005");
    let mut short_skeleton = bytes.clone();
    put(&mut short_skeleton, skeleton + 9, (animation - 1) as u32);
    let mut short_animation = bytes.clone();
    put(
        &mut short_animation,
        animation + 9,
        (bytes.len() - 2) as u32,
    );
    for input in [
        short_skeleton.as_slice(),
        &short_animation,
        &bytes[..bytes.len() - 2],
    ] {
        assert_eq!(
            parse(input, MdlLimits::default()).unwrap_err().kind,
            ErrorKind::OutOfBounds
        );
    }
    let mut unknown_records = bytes;
    let tail = find(&unknown_records, b"root\0") + 5 + 12 + 64 + 1;
    unknown_records[tail] = 1;
    assert_eq!(
        parse(&unknown_records, MdlLimits::default())
            .unwrap_err()
            .kind,
        ErrorKind::InvalidHeader
    );
}

#[test]
#[ignore = "requires locally installed Wallpaper Engine assets and Workshop packages"]
fn decodes_installed_0017_and_0019_models() {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek, SeekFrom};
    use std::path::PathBuf;
    use wallpaperengine_scene::{
        evaluation::{PreparedPuppet, PuppetLayer, PuppetLimits},
        input::MdlVersion,
    };

    let steamapps = PathBuf::from(std::env::var_os("LWE_STEAMAPPS").expect("set LWE_STEAMAPPS"));
    for (path, offset, len, hash, version, mesh, counts, clips) in [
        (
            "common/wallpaper_engine/assets/models/editor/camera/camera.mdl",
            0,
            36668,
            "fe23dea9add22aca27e63f9f51726b283bf287cf7fd79925638a5849aafa0e91",
            MdlVersion::V17,
            97,
            (692, 1671, 0),
            &[][..],
        ),
        (
            "workshop/content/431960/3232289987/scene.pkg",
            44719853,
            5227,
            "05b20eb310b55c0e9287a9b51ac91547887ca219b8d3f7cff52ade4bd127bcdf",
            MdlVersion::V19,
            71,
            (6, 12, 1),
            &[(775, 121)][..],
        ),
        (
            "workshop/content/431960/3250881746/scene.pkg",
            6900779,
            223629,
            "aab5367a23bc95150416b1a70defd67b2666b9b493e2a28e171e08a106678b05",
            MdlVersion::V19,
            69,
            (2048, 11235, 8),
            &[(355, 61), (373, 61)][..],
        ),
    ] {
        let mut file = std::fs::File::open(steamapps.join(path)).unwrap();
        file.seek(SeekFrom::Start(offset)).unwrap();
        let mut bytes = vec![0; len];
        file.read_exact(&mut bytes).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&bytes)), hash);
        let mdl = parse(&bytes, MdlLimits::default()).unwrap();
        assert_eq!(mdl.version, version);
        assert_eq!(mdl.mesh_offset, mesh);
        assert_eq!(
            (mdl.vertices.len(), mdl.indices.len(), mdl.bones.len()),
            counts
        );
        assert!(mdl.rig_diagnostic.is_none());
        assert_eq!(mdl.clips.len(), clips.len());
        if path.contains("3250881746") {
            assert_eq!(mdl.bones[4].reference_local.unwrap()[12], -259.63428);
            assert_eq!(mdl.bones[5].reference_local.unwrap()[12], -114.85834);
            assert_ne!(
                mdl.bones[4].bind_local,
                mdl.bones[4].reference_local.unwrap()
            );
            for (index, bone) in mdl.bones.iter().enumerate() {
                let reference = bone.reference_local.unwrap();
                for clip in &mdl.clips {
                    for (value, key) in reference[12..15].iter().zip(clip.tracks[index][0].position)
                    {
                        assert!((value - key).abs() < 0.001);
                    }
                }
            }
        }
        let cancel = AtomicBool::new(false);
        let puppet = PreparedPuppet::compile(
            &mdl,
            PuppetLimits {
                max_vertices: 2048,
                max_indices: 11235,
                max_bones: 8,
                max_clips: 2,
                max_frames: 976,
                max_layers: 1,
                max_frame_work: 4096,
                max_output_bytes: 2048 * 12,
            },
            &cancel,
        )
        .unwrap();
        for (clip, &(id, frames)) in mdl.clips.iter().zip(clips) {
            assert_eq!(clip.id, id);
            assert_eq!(clip.fps, 30.);
            assert!(clip.looped);
            assert_eq!(clip.tracks.len(), counts.2);
            assert!(clip.tracks.iter().all(|track| track.len() == frames));
            let layers = [PuppetLayer {
                animation_id: id,
                rate: 1.,
                blend: 1.,
                visible: true,
                additive: false,
            }];
            let first = puppet.evaluate(&layers, 0., &cancel).unwrap();
            let next = puppet.evaluate(&layers, 0.5, &cancel).unwrap();
            let check_vertex = |actual: glam::Vec3, x: f32, y: f32| {
                assert!((actual.x - x).abs() < 0.001, "{path} {id}: {actual:?}");
                assert!((actual.y - y).abs() < 0.001, "{path} {id}: {actual:?}");
                assert_eq!(actual.z, 0.0);
            };
            if id == 775 {
                // Vertex 0 has weight 1 on bone 0. Apply the translation from
                // inverse bind plus the mean of the two keys at frames 15 and 16.
                let half_key = puppet.evaluate(&layers, 15.5 / 30.0, &cancel).unwrap();
                check_vertex(next[0], -473.145_8, -258.515_93);
                check_vertex(half_key[0], -473.158_45, -258.654_9);
                let reverse = [PuppetLayer {
                    rate: -1.0,
                    ..layers[0]
                }];
                let reverse_pose = puppet.evaluate(&reverse, 0.5, &cancel).unwrap();
                check_vertex(reverse_pose[0], -473.164_3, -258.719_15);
            } else {
                // Vertex 0 has weight 1 on bone 5. The parent is unchanged;
                // its translation cancels in animation world * inverse bind.
                // X is -922.33331 + (-114.85834 - (-1106.36133)).
                check_vertex(first[0], 69.169_68, -208.333_31);
                check_vertex(next[0], 69.169_68, -208.333_31);
            }
            assert_ne!(first, next);
        }
        eprintln!("{path} {version:?} {counts:?} {clips:?}");
    }
}
#[test]
#[ignore = "requires the locally installed Workshop package 2832179930"]
fn decodes_installed_mdlv0014_models() {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek, SeekFrom};
    use std::path::PathBuf;
    use wallpaperengine_scene::input::MdlVersion;

    let steamapps = PathBuf::from(std::env::var_os("LWE_STEAMAPPS").expect("set LWE_STEAMAPPS"));
    let mut package =
        std::fs::File::open(steamapps.join("workshop/content/431960/2832179930/scene.pkg"))
            .unwrap();
    for (offset, length, counts, hash) in [
        (
            23_673_532,
            252_762,
            (3281, 19017, 3),
            "7c90678931c7f12eefe9f836867d9c7af8da961492ce6775bc5080756d7a07df",
        ),
        (
            24_527_961,
            141_429,
            (1749, 10311, 4),
            "0ef170619cef43ce3995bf91caf48b3f37a088c3d9fc8a25ffc358e11f75d537",
        ),
        (
            25_176_858,
            235_324,
            (2771, 16341, 4),
            "1bc9f1015afe8af86f28d547c28268b01ca7fb749c8cc31ff0091d96bb35bc25",
        ),
    ] {
        package.seek(SeekFrom::Start(offset)).unwrap();
        let mut bytes = vec![0; length];
        package.read_exact(&mut bytes).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&bytes)), hash);
        let mdl = parse(&bytes, MdlLimits::default()).unwrap();
        assert_eq!(mdl.version, MdlVersion::V14);
        assert_eq!(
            (mdl.vertices.len(), mdl.indices.len(), mdl.bones.len()),
            counts
        );
        assert_eq!(mdl.clips.len(), 1);
        assert!(mdl.rig_diagnostic.is_none());
    }
}

#[test]
#[ignore = "requires the locally installed Workshop package 3320489297"]
fn decodes_installed_yuuka_auxiliary_tracks() {
    use glam::{Mat4, Quat, Vec3};
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek, SeekFrom};
    use std::path::PathBuf;

    let steamapps = PathBuf::from(std::env::var_os("LWE_STEAMAPPS").expect("set LWE_STEAMAPPS"));
    let mut package =
        std::fs::File::open(steamapps.join("workshop/content/431960/3320489297/scene.pkg"))
            .unwrap();
    package.seek(SeekFrom::Start(17_115_253)).unwrap();
    let mut bytes = vec![0; 462_203];
    package.read_exact(&mut bytes).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(&bytes)),
        "3461e7b4803076f725aa4ceb7bc082bd8b388efa1c5c0cbeb0f5f52f871f569e"
    );
    let mut mdl = parse(&bytes, MdlLimits::default()).unwrap();
    assert!(mdl.rig_diagnostic.is_none(), "{:?}", mdl.rig_diagnostic);
    assert_eq!(mdl.bones.len(), 18);
    // The origin isolates the tip position. The second vertex tests its basis.
    let tip_bind = Mat4::from_cols_array(&mdl.bones[15].inverse_bind_world).inverse();
    mdl.vertices[0].position = tip_bind.w_axis.truncate().to_array();
    mdl.vertices[0].bones = [15, 0, 0, 0];
    mdl.vertices[0].weights = [1.0, 0.0, 0.0, 0.0];
    mdl.vertices[1].position = tip_bind.transform_point3(Vec3::X * 100.0).to_array();
    mdl.vertices[1].bones = [15, 0, 0, 0];
    mdl.vertices[1].weights = [1.0, 0.0, 0.0, 0.0];
    assert_eq!(mdl.bone_lengths.len(), mdl.bones.len());
    assert_eq!(mdl.bone_lengths[14].to_bits(), 958.58154_f32.to_bits());
    assert_eq!(mdl.bone_lengths[15].to_bits(), 1090.5319_f32.to_bits());
    let [edge] = mdl.bone_directions[13].as_slice() else {
        panic!("expected one direction from bone 13");
    };
    assert_eq!(edge.target_bone, 14);
    assert_eq!(edge.direction, [-0.43176946_f32, -0.9019841, 0.0]);
    let [edge] = mdl.bone_directions[14].as_slice() else {
        panic!("expected one direction from bone 14");
    };
    assert_eq!(edge.target_bone, 15);
    assert_eq!(edge.direction, [-0.55889213_f32, 0.8292403, 0.0]);
    assert!(mdl.bone_directions[15].is_empty());
    assert_eq!(mdl.auxiliary_elements.len(), 2);
    let [group] = mdl.ik_groups.as_slice() else {
        panic!("expected one Yuuka IK group");
    };
    assert_eq!(group.root_bone, 13);
    assert_eq!(group.auxiliary_indices, [1]);
    let [subgroup] = group.subgroups.as_slice() else {
        panic!("expected one Yuuka IK subgroup");
    };
    assert_eq!(subgroup.bone, 13);
    let [rule] = subgroup.rules.as_slice() else {
        panic!("expected one Yuuka IK rule");
    };
    assert_eq!((rule.reference_key, rule.flags), (15, 1));
    assert_eq!(rule.reach, mdl.bone_lengths[14] + mdl.bone_lengths[15]);
    assert_eq!(rule.minimum_distance, 0.0);
    assert_eq!(rule.chain, [13, 14, 15]);
    assert_eq!(rule.reach.to_bits(), 2049.1133_f32.to_bits());
    assert_eq!(
        (
            mdl.auxiliary_elements[0].reference_key,
            mdl.auxiliary_elements[0].kind
        ),
        (15, 1)
    );
    assert_eq!(
        (
            mdl.auxiliary_elements[1].reference_key,
            mdl.auxiliary_elements[1].kind
        ),
        (15, 0)
    );
    assert_eq!(
        &mdl.auxiliary_elements[0].bind_local[12..15],
        &[586.463_9, -699.84424, 0.0]
    );
    assert_eq!(
        &mdl.auxiliary_elements[1].bind_local[12..15],
        &[94.61987, -168.3125, 0.0]
    );
    assert_eq!(mdl.clips.len(), 1);
    let clip = &mdl.clips[0];
    assert_eq!(clip.id, 107);
    assert!(clip.tracks.iter().all(|track| track.len() == 271));
    assert_eq!(clip.auxiliary_tracks.len(), 2);
    assert_eq!(clip.auxiliary_tracks[0].flags, 1);
    assert_eq!(clip.auxiliary_tracks[0].frame_bytes, 441_478..451_234);
    assert_eq!(clip.auxiliary_tracks[1].flags, 0);
    assert_eq!(
        clip.auxiliary_tracks[1].frames[0].position,
        [94.61987, -168.3125, 0.0]
    );
    assert_eq!(
        clip.auxiliary_tracks[1].frames[100].position,
        [95.924194, -214.49524, 0.0]
    );
    assert_eq!(clip.auxiliary_tracks[1].frames[100].rotation, [0.0; 3]);
    assert_eq!(clip.auxiliary_tracks[1].frames[100].scale, [1.0; 3]);
    assert_eq!(clip.auxiliary_tracks[1].frame_bytes, 451_242..460_998);
    assert!(clip.markers.is_empty());

    use wallpaperengine_scene::evaluation::{PreparedPuppet, PuppetLimits};
    let cancel = AtomicBool::new(false);
    let limits = PuppetLimits {
        max_vertices: 65_536,
        max_indices: 3_000_000,
        max_bones: 256,
        max_clips: 64,
        max_frames: 1_000_000,
        max_layers: 128,
        max_frame_work: 100_000,
        max_output_bytes: 8 << 20,
    };
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    for (key, expected) in [
        (0, [94.61987, -168.3125, 0.0]),
        (1, [94.45801, -168.82825, 0.0]),
        (100, [95.924194, -214.49524, 0.0]),
    ] {
        let rows = puppet
            .sample_auxiliary_clip(107, key as f32 / 30.0, 1.0, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0].reference_key, rows[0].kind, rows[0].flags),
            (15, 1, 1)
        );
        assert_eq!(
            (rows[1].reference_key, rows[1].kind, rows[1].flags),
            (15, 0, 0)
        );
        assert_eq!(rows[1].local.w_axis.truncate().to_array(), expected);
        assert_eq!(rows[1].local.x_axis.to_array(), [1., 0., 0., 0.]);
    }

    // Reconstruct the uncorrected hierarchy at authored keys. The solver
    // compares the subgroup root and the kind-0 auxiliary target.
    let mut distances = Vec::new();
    let mut max_passes = 0;
    for frame in 0..clip.tracks[0].len() {
        let mut world: Vec<Mat4> = Vec::new();
        for (bone, track) in mdl.bones.iter().zip(&clip.tracks) {
            let key = &track[frame];
            let [x, y, z] = key.rotation;
            let rotation = Quat::from_euler(glam::EulerRot::ZYX, z, y, x);
            let local = Mat4::from_scale_rotation_translation(
                Vec3::from_array(key.scale),
                rotation,
                Vec3::from_array(key.position),
            );
            world.push(if bone.parent < 0 {
                local
            } else {
                world[bone.parent as usize] * local
            });
        }
        let root = world[subgroup.bone as usize].w_axis.truncate();
        let target = Vec3::from_array(clip.auxiliary_tracks[1].frames[frame].position);
        distances.push(root.distance(target));
        let chain = [13, 14, 15].map(|bone| world[bone].w_axis.truncate());
        let pole = Vec3::from_array(clip.auxiliary_tracks[0].frames[frame].position);
        let (solved, count) = solve_reference_chain(
            chain,
            [mdl.bone_lengths[14], mdl.bone_lengths[15]],
            target,
            pole,
        );
        assert_eq!(solved[0], root);
        assert!(solved.iter().all(|point| point.is_finite()));
        assert!((solved[0].distance(solved[1]) - mdl.bone_lengths[14]).abs() < 0.001);
        assert!((solved[1].distance(solved[2]) - mdl.bone_lengths[15]).abs() < 0.001);
        assert!(solved[2].distance_squared(target) <= 0.1, "frame {frame}");
        max_passes = max_passes.max(count);
        if frame == 100 {
            assert_eq!(count, 4);
            assert!(solved[1].distance(Vec3::new(744.639, -1090.8837, 0.0)) < 0.01);
        }
    }
    assert!(distances.iter().all(|&distance| distance < rule.reach));
    let min = distances.iter().copied().fold(f32::INFINITY, f32::min);
    let max = distances.iter().copied().fold(0.0, f32::max);
    assert!((min - 1005.4075).abs() < 0.01, "{min}");
    assert!((max - 1024.8319).abs() < 0.01, "{max}");
    assert_eq!(max_passes, 5);
    let time = 100.0 / (clip.fps * 0.7);
    let positions = puppet
        .evaluate(
            &[wallpaperengine_scene::evaluation::PuppetLayer {
                animation_id: 107,
                rate: 0.7,
                blend: 1.0,
                visible: true,
                additive: false,
            }],
            time,
            &cancel,
        )
        .unwrap();
    assert!(
        positions[0].distance_squared(Vec3::new(95.924194, 214.49524, 0.0)) <= 0.11,
        "{:?}",
        positions[0]
    );
    assert!(
        (positions[1] - positions[0]).distance(Vec3::X * 99.83081) <= 0.002,
        "{:?}",
        positions[1] - positions[0]
    );

    // Give the clip's first key a different position from the MDLS rest matrix.
    // At half weight the FK bones stay fixed and the IK target moves halfway.
    mdl.clips[0].auxiliary_tracks[1].frames[0].position[1] += 200.0;
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let positions = puppet
        .evaluate(
            &[wallpaperengine_scene::evaluation::PuppetLayer {
                animation_id: 107,
                rate: 0.7,
                blend: 0.5,
                visible: true,
                additive: true,
            }],
            time,
            &cancel,
        )
        .unwrap();
    assert!(
        positions[0].distance_squared(Vec3::new(95.27203, 191.40387, 0.0)) <= 0.11,
        "{:?}",
        positions[0]
    );

    // Make an ordinary child of the terminal joint. Its nonzero local offset
    // must follow the corrected world matrix before inverse-bind skinning.
    let child_local = Mat4::from_translation(Vec3::new(100.0, 0.0, 0.0));
    let child_bind = tip_bind * child_local;
    let child = &mut mdl.bones[17];
    child.parent = 15;
    child.flags = 0;
    child.bind_local = child_local.to_cols_array();
    child.inverse_bind_world = child_bind.inverse().to_cols_array();
    for frame in &mut mdl.clips[0].tracks[17] {
        frame.position = (Vec3::X * 100.0).to_array();
        frame.rotation = [0.0; 3];
        frame.scale = [1.0; 3];
    }
    mdl.vertices[2].position = child_bind.w_axis.truncate().to_array();
    mdl.vertices[2].bones = [17, 0, 0, 0];
    mdl.vertices[2].weights = [1.0, 0.0, 0.0, 0.0];
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let positions = puppet.evaluate(&[], 100.0 / 30.0, &cancel).unwrap();
    assert!(
        positions[2].distance_squared(Vec3::new(195.755, 214.49524, 0.0)) <= 0.11,
        "{:?}",
        positions[2]
    );

    // Remove the pole from the reference map and put the distance floor
    // beyond the combined bone lengths. The tip must lie on the extended ray.
    mdl.auxiliary_elements[0].reference_key = 0;
    let rule = &mut mdl.ik_groups[0].subgroups[0].rules[0];
    rule.minimum_distance = 2200.0;
    let mut root_world = Mat4::IDENTITY;
    let mut ancestors = Vec::new();
    let mut index = 13;
    loop {
        ancestors.push(index);
        let parent = mdl.bones[index].parent;
        if parent < 0 {
            break;
        }
        index = parent as usize;
    }
    for &bone in ancestors.iter().rev() {
        let key = &mdl.clips[0].tracks[bone][100];
        let [x, y, z] = key.rotation;
        root_world *= Mat4::from_scale_rotation_translation(
            Vec3::from_array(key.scale),
            Quat::from_euler(glam::EulerRot::ZYX, z, y, x),
            Vec3::from_array(key.position),
        );
    }
    let root = root_world.w_axis.truncate();
    let authored_target = Vec3::new(95.924194, -214.49524, 0.0);
    let expected = root + (authored_target - root).normalize() * 2049.1133;
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let positions = puppet.evaluate(&[], 100.0 / 30.0, &cancel).unwrap();
    assert!(
        positions[0].distance(Vec3::new(expected.x, -expected.y, 0.0)) < 0.01,
        "{:?}, expected {:?}",
        positions[0],
        expected
    );

    let metadata = mdl.bones[14].metadata.clone();
    let metadata = &mut bytes[metadata.start as usize..metadata.end as usize];
    let constrained = br#"{"ik":true,"ikce":true,"ikrminl":0,"ikrmaxl":0}"#;
    metadata.fill(b' ');
    metadata[..constrained.len()].copy_from_slice(constrained);
    let mut mdl = parse(&bytes, MdlLimits::default()).unwrap();
    mdl.vertices[0].position = tip_bind.w_axis.truncate().to_array();
    mdl.vertices[0].bones = [15, 0, 0, 0];
    mdl.vertices[0].weights = [1.0, 0.0, 0.0, 0.0];
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let positions = puppet.evaluate(&[], 100.0 / 30.0, &cancel).unwrap();
    let distance = positions[0].distance(Vec3::new(root.x, -root.y, 0.0));
    assert!((distance - 2049.1133).abs() < 0.01, "{distance}");
}

fn two_chain_ik_fixture() -> Mdl {
    use glam::{Mat4, Vec3};
    use wallpaperengine_scene::input::{
        MdlAuxiliaryElement, MdlAuxiliaryTrack, MdlBone, MdlBoneDirection, MdlFrame, MdlIkGroup,
        MdlIkRule, MdlIkSubgroup,
    };

    let mut mdl = parse(
        include_bytes!("fixtures/input_mdl/0023-0003-0006.mdl"),
        MdlLimits::default(),
    )
    .unwrap();
    mdl.bones.clear();
    mdl.clips.truncate(1);
    mdl.clips[0].tracks.clear();
    mdl.clips[0].auxiliary_tracks.clear();
    mdl.auxiliary_elements.clear();
    for vertex in &mut mdl.vertices {
        vertex.bones = [0; 4];
        vertex.weights = [0.0; 4];
    }
    let frame = |position: Vec3| MdlFrame {
        position: position.to_array(),
        rotation: [0.0; 3],
        scale: [1.0; 3],
    };
    for (index, target) in [Vec3::Y * 4.0, -Vec3::Y * 5.0].into_iter().enumerate() {
        let parent = (index * 4) as i32;
        let [root, joint, tip] = [parent + 1, parent + 2, parent + 3].map(|bone| bone as u32);
        for (parent, position) in [
            (-1, Vec3::ZERO),
            (parent, Vec3::ZERO),
            (root as i32, Vec3::X),
            (joint as i32, Vec3::X),
        ] {
            mdl.bones.push(MdlBone {
                parent,
                name: 0..0,
                metadata: 0..0,
                flags: if parent < 0 { 0 } else { 3 },
                bind_local: Mat4::from_translation(position).to_cols_array(),
                reference_local: None,
                inverse_bind_world: Mat4::IDENTITY.to_cols_array(),
            });
            mdl.clips[0].tracks.push(vec![frame(position)]);
        }
        mdl.auxiliary_elements.push(MdlAuxiliaryElement {
            name: 0..0,
            reference_key: tip,
            kind: 0,
            bind_local: Mat4::from_translation(target).to_cols_array(),
        });
        mdl.clips[0].auxiliary_tracks.push(MdlAuxiliaryTrack {
            flags: 0,
            frame_bytes: 0..0,
            frames: vec![frame(target)],
        });
        mdl.ik_groups.insert(
            0,
            MdlIkGroup {
                root_bone: root,
                auxiliary_indices: vec![index as u32],
                subgroups: vec![MdlIkSubgroup {
                    bone: root,
                    rules: vec![MdlIkRule {
                        reference_key: tip,
                        flags: 1,
                        reach: 2.0,
                        minimum_distance: 0.0,
                        chain: vec![root, joint, tip],
                    }],
                }],
            },
        );
        mdl.vertices[index].position = [0.0; 3];
        mdl.vertices[index].bones = [tip, 0, 0, 0];
        mdl.vertices[index].weights = [1.0, 0.0, 0.0, 0.0];
    }
    mdl.bone_lengths = vec![1.0; 8];
    mdl.bone_directions = (0..8)
        .map(|bone| match bone % 4 {
            1 | 2 => vec![MdlBoneDirection {
                target_bone: bone + 1,
                direction: Vec3::X.to_array(),
            }],
            _ => Vec::new(),
        })
        .collect();
    mdl
}

#[test]
fn disjoint_ik_groups_evaluate_both_tips_within_the_frame_budget() {
    use glam::Vec3;
    use wallpaperengine_scene::evaluation::{
        PreparedPuppet, PuppetError, PuppetLimit, PuppetLimits,
    };

    let mut mdl = two_chain_ik_fixture();
    let limits = PuppetLimits {
        max_vertices: 16,
        max_indices: 16,
        max_bones: 8,
        max_clips: 1,
        max_frames: 16,
        max_layers: 1,
        max_output_bytes: 4096,
        max_frame_work: mdl.vertices.len() + 104,
    };
    let cancel = AtomicBool::new(false);
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let both = puppet.evaluate(&[], 0.0, &cancel).unwrap();
    assert_eq!(
        both[..2],
        [Vec3::new(0.0, -2.0, 0.0), Vec3::new(0.0, 2.0, 0.0)]
    );

    let limited = PuppetLimits {
        max_frame_work: limits.max_frame_work - 1,
        ..limits
    };
    let puppet = PreparedPuppet::compile(&mdl, limited, &cancel).unwrap();
    assert_eq!(
        puppet.evaluate(&[], 0.0, &cancel).unwrap_err(),
        PuppetError::Limit(PuppetLimit::FrameWork)
    );

    // A group attached below the first tip intersects its descendant set.
    mdl.bones[4].parent = 3;
    let puppet = PreparedPuppet::compile(
        &mdl,
        PuppetLimits {
            max_frame_work: limits.max_frame_work + 16,
            ..limits
        },
        &cancel,
    )
    .unwrap();
    let overlapping = puppet.evaluate(&[], 0.0, &cancel).unwrap();
    assert!((overlapping[0] - Vec3::NEG_Y * 2.0).length() < 1e-6);
    assert!(overlapping[1].length() < 1e-6, "{:?}", overlapping[1]);
}

#[test]
fn the_last_ik_group_authored_for_a_root_runs() {
    use glam::Vec3;
    use wallpaperengine_scene::evaluation::{PreparedPuppet, PuppetLimits};

    let mut mdl = two_chain_ik_fixture();
    mdl.ik_groups.remove(0);
    mdl.clips[0].auxiliary_tracks[0].frames[0].position = [0.0, 1.0, 0.0];
    let mut extended = two_chain_ik_fixture().ik_groups.pop().unwrap();
    extended.subgroups[0].rules[0].minimum_distance = 3.0;
    let limits = PuppetLimits {
        max_vertices: 16,
        max_indices: 16,
        max_bones: 8,
        max_clips: 1,
        max_frames: 16,
        max_layers: 1,
        max_output_bytes: 4096,
        max_frame_work: 256,
    };
    let cancel = AtomicBool::new(false);
    let tip = |mdl: &Mdl| {
        PreparedPuppet::compile(mdl, limits, &cancel)
            .unwrap()
            .evaluate(&[], 0.0, &cancel)
            .unwrap()[0]
    };
    let bent = tip(&mdl);
    assert!(bent.distance(Vec3::NEG_Y) < 0.32, "{bent:?}");
    mdl.ik_groups.push(extended);
    assert_eq!(tip(&mdl), Vec3::NEG_Y * 2.0);
    mdl.ik_groups.reverse();
    assert_eq!(tip(&mdl), bent);
}

fn shared_ik_root_fixture() -> Mdl {
    use glam::Vec3;

    let mut mdl = two_chain_ik_fixture();
    let other = mdl.ik_groups.remove(0);
    let group = &mut mdl.ik_groups[0];
    let [mut rule]: [_; 1] = other
        .subgroups
        .into_iter()
        .next()
        .unwrap()
        .rules
        .try_into()
        .unwrap();
    rule.chain[0] = 1;
    group.subgroups[0].rules.push(rule);
    group.auxiliary_indices.push(1);
    mdl.bones[6].parent = 1;
    mdl.bones[5].flags = 0;
    mdl.bone_directions[1].push(wallpaperengine_scene::input::MdlBoneDirection {
        target_bone: 6,
        direction: Vec3::X.to_array(),
    });
    mdl.vertices[2].position = Vec3::X.to_array();
    mdl.vertices[2].bones = [1, 0, 0, 0];
    mdl.vertices[2].weights = [1.0, 0.0, 0.0, 0.0];
    mdl
}

#[test]
fn shared_ik_root_composes_rule_rotations_in_authored_order() {
    let mut mdl = shared_ik_root_fixture();
    use glam::Vec3;
    use wallpaperengine_scene::evaluation::{PreparedPuppet, PuppetLimits};
    let limits = PuppetLimits {
        max_vertices: 16,
        max_indices: 16,
        max_bones: 8,
        max_clips: 1,
        max_frames: 16,
        max_layers: 1,
        max_output_bytes: 4096,
        max_frame_work: 256,
    };
    let cancel = AtomicBool::new(false);
    for (reverse, y) in [(false, 1.0), (true, -1.0)] {
        if reverse {
            mdl.ik_groups[0].subgroups[0].rules.reverse();
        }
        let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
        let vertices = puppet.evaluate(&[], 0.0, &cancel).unwrap();
        assert_eq!(vertices[..2], [Vec3::Y * -2.0, Vec3::Y * 2.0]);
        let angle = std::f32::consts::FRAC_PI_8;
        assert!(
            vertices[2].distance(Vec3::new(angle.cos(), y * angle.sin(), 0.0)) < 1e-5,
            "{:?}",
            vertices[2]
        );
    }
}

#[test]
fn shared_ik_middle_uses_the_previous_rules_forward_position() {
    use glam::Vec3;
    use wallpaperengine_scene::evaluation::{
        PreparedPuppet, PuppetError, PuppetLimit, PuppetLimits,
    };

    let mut mdl = shared_ik_root_fixture();
    mdl.ik_groups[0].subgroups[0].rules[1].chain[1] = 2;
    mdl.bones[7].parent = 2;
    mdl.bones[6].flags = 0;
    mdl.bone_directions[2].push(wallpaperengine_scene::input::MdlBoneDirection {
        target_bone: 7,
        direction: Vec3::X.to_array(),
    });
    mdl.vertices[2].position = [0.0; 3];
    mdl.vertices[2].bones = [2, 0, 0, 0];
    let limits = PuppetLimits {
        max_vertices: 16,
        max_indices: 16,
        max_bones: 8,
        max_clips: 1,
        max_frames: 16,
        max_layers: 1,
        max_output_bytes: 4096,
        max_frame_work: mdl.vertices.len() + 113,
    };
    let cancel = AtomicBool::new(false);
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let vertices = puppet.evaluate(&[], 0.0, &cancel).unwrap();
    assert_eq!(vertices[..3], [Vec3::NEG_Y * 2.0, Vec3::ZERO, Vec3::NEG_Y]);

    // The last rule points from the shared middle toward the second tip.
    // An offset vertex distinguishes its basis from the first rule's basis.
    mdl.vertices[2].position = Vec3::X.to_array();
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let vertices = puppet.evaluate(&[], 0.0, &cancel).unwrap();
    assert!(vertices[2].length() < 1e-6, "{:?}", vertices[2]);
    let limited = PuppetLimits {
        max_frame_work: limits.max_frame_work - 1,
        ..limits
    };
    let puppet = PreparedPuppet::compile(&mdl, limited, &cancel).unwrap();
    assert_eq!(
        puppet.evaluate(&[], 0.0, &cancel).unwrap_err(),
        PuppetError::Limit(PuppetLimit::FrameWork),
    );
}

#[test]
fn shared_ik_tip_preserves_position_and_composes_both_root_rotations() {
    use glam::Vec3;
    use wallpaperengine_scene::evaluation::{PreparedPuppet, PuppetLimits};

    let mut mdl = shared_ik_root_fixture();
    let group = &mut mdl.ik_groups[0];
    group.subgroups[0].rules[1].chain = vec![1, 2, 3];
    group.subgroups[0].rules[1].reference_key = 3;
    group.auxiliary_indices.pop();
    mdl.bones[6].flags = 0;
    mdl.bones[7].flags = 0;
    mdl.vertices[1].position = Vec3::X.to_array();
    mdl.vertices[1].bones = [3, 0, 0, 0];
    let limits = PuppetLimits {
        max_vertices: 16,
        max_indices: 16,
        max_bones: 8,
        max_clips: 1,
        max_frames: 16,
        max_layers: 1,
        max_output_bytes: 4096,
        max_frame_work: 256,
    };
    let cancel = AtomicBool::new(false);
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let vertices = puppet.evaluate(&[], 0.0, &cancel).unwrap();
    assert_eq!(vertices[0], Vec3::NEG_Y * 2.0);
    assert!(vertices[1].distance(Vec3::new(0.9983081, -2.0, 0.0)) < 1e-6);
    let angle = 3.0 * std::f32::consts::FRAC_PI_8;
    assert!(vertices[2].distance(Vec3::new(angle.cos(), -angle.sin(), 0.0)) < 1e-6);
}

#[test]
fn ik_subgroups_only_restore_the_group_root() {
    use glam::Vec3;
    use wallpaperengine_scene::evaluation::{PreparedPuppet, PuppetLimits};

    let mut mdl = two_chain_ik_fixture();
    let other = mdl.ik_groups.remove(0);
    mdl.ik_groups[0].subgroups.extend(other.subgroups);
    mdl.ik_groups[0]
        .auxiliary_indices
        .extend(other.auxiliary_indices);
    mdl.bones[4].parent = 1;
    mdl.vertices[2].position = [0.0; 3];
    mdl.vertices[2].bones = [5, 0, 0, 0];
    mdl.vertices[2].weights = [1.0, 0.0, 0.0, 0.0];

    let limits = PuppetLimits {
        max_vertices: 16,
        max_indices: 16,
        max_bones: 8,
        max_clips: 1,
        max_frames: 16,
        max_layers: 1,
        max_output_bytes: 4096,
        max_frame_work: 256,
    };
    let cancel = AtomicBool::new(false);
    for reversed in [false, true] {
        if reversed {
            mdl.ik_groups[0].subgroups.reverse();
        }
        let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
        let vertices = puppet.evaluate(&[], 0.0, &cancel).unwrap();
        assert_eq!(
            vertices[..3],
            [Vec3::NEG_Y * 2.0, Vec3::Y * 5.0, Vec3::Y * 3.0]
        );
    }
}

#[test]
fn ik_subgroup_averages_its_backward_root_positions() {
    use glam::Vec3;
    use wallpaperengine_scene::evaluation::{PreparedPuppet, PuppetLimits};

    let mut mdl = shared_ik_root_fixture();
    // Bone zero is the group root. Both rules start on its child, bone one.
    mdl.ik_groups[0].root_bone = 0;
    for rule in &mut mdl.ik_groups[0].subgroups[0].rules {
        rule.reach = 1.0;
    }
    mdl.clips[0].auxiliary_tracks[1].frames[0].position = [0.0, 5.0, 0.0];
    mdl.vertices[2].position = [0.0; 3];
    let limits = PuppetLimits {
        max_vertices: 16,
        max_indices: 16,
        max_bones: 8,
        max_clips: 1,
        max_frames: 16,
        max_layers: 1,
        max_output_bytes: 4096,
        max_frame_work: 256,
    };
    let cancel = AtomicBool::new(false);
    let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
    let vertices = puppet.evaluate(&[], 0.0, &cancel).unwrap();
    // Backward produces root proposals at y=3 and y=2. Forward puts
    // both tips two units above the averaged anchor y=2.5.
    assert_eq!(
        vertices[..3],
        [Vec3::NEG_Y * 4.5, Vec3::NEG_Y * 4.5, Vec3::NEG_Y * 2.5]
    );
}

#[test]
fn ik_subgroups_share_joint_positions_in_authored_order() {
    use glam::Vec3;
    use wallpaperengine_scene::evaluation::{PreparedPuppet, PuppetLimits};

    let mut mdl = shared_ik_root_fixture();
    let group = &mut mdl.ik_groups[0];
    let mut rule = group.subgroups[0].rules.pop().unwrap();
    rule.chain = vec![2, 3, 7];
    group
        .subgroups
        .push(wallpaperengine_scene::input::MdlIkSubgroup {
            bone: 2,
            rules: vec![rule],
        });
    mdl.bones[6].flags = 0;
    mdl.bones[7].parent = 3;
    mdl.bone_directions[3].push(wallpaperengine_scene::input::MdlBoneDirection {
        target_bone: 7,
        direction: Vec3::X.to_array(),
    });
    mdl.clips[0].auxiliary_tracks[1].frames[0].position = [0.0, 5.0, 0.0];
    let limits = PuppetLimits {
        max_vertices: 16,
        max_indices: 16,
        max_bones: 8,
        max_clips: 1,
        max_frames: 16,
        max_layers: 1,
        max_output_bytes: 4096,
        max_frame_work: 256,
    };
    let cancel = AtomicBool::new(false);
    // The first subgroup can pull the second anchor back to y=1.
    // Applying that pull after the second forward pass leaves its tip at y=5.
    for (reverse, tip) in [(false, 3.0), (true, 5.0)] {
        if reverse {
            mdl.ik_groups[0].subgroups.reverse();
        }
        let puppet = PreparedPuppet::compile(&mdl, limits, &cancel).unwrap();
        let vertices = puppet.evaluate(&[], 0.0, &cancel).unwrap();
        assert_eq!(vertices[..2], [Vec3::NEG_Y * 2.0, Vec3::NEG_Y * tip]);
    }
}

// Reference for the fixed-root, three-bone branch with a pole target.
// These inputs use two equal positive lengths or the authored Yuuka lengths.
// Direction constraints stored in the runtime bone flags are assumed disabled.
fn solve_reference_chain(
    mut points: [glam::Vec3; 3],
    lengths: [f32; 2],
    target: glam::Vec3,
    pole: glam::Vec3,
) -> ([glam::Vec3; 3], usize) {
    let root = points[0];
    for pass in 1..=10 {
        let axis = (target - points[0]).normalize();
        let pole_direction = (pole - target).reject_from_normalized(axis);
        let normal = axis.cross(pole_direction);
        points[2] = target;
        let mut covered = 0.0;
        for index in (0..2).rev() {
            let mut direction = points[index] - points[index + 1];
            let length = lengths[index];
            if index == 1 || covered + length < 0.5 * (lengths[0] + lengths[1]) {
                if normal.length_squared() > 0.01 {
                    direction = direction.reject_from_normalized(normal.normalize());
                }
                let dot = direction.dot(pole_direction);
                if dot < 0.0 {
                    direction -= 2.0 * dot * pole_direction;
                }
            }
            points[index] = points[index + 1] + direction.normalize() * length;
            covered += length;
        }
        points[0] = root;
        for (index, length) in lengths.into_iter().enumerate() {
            points[index + 1] =
                points[index] + (points[index + 1] - points[index]).normalize() * length;
        }
        if points[2].distance_squared(target) <= 0.1 {
            return (points, pass);
        }
    }
    (points, 10)
}

#[test]
fn reachable_three_bone_reference_reverses_a_bend_away_from_the_pole() {
    use glam::Vec3;

    let root = Vec3::ZERO;
    let target = Vec3::new(6.0, 0.0, 0.0);
    let (positions, passes) = solve_reference_chain(
        [root, Vec3::new(3.0, -4.0, 0.0), target],
        [5.0, 5.0],
        target,
        Vec3::new(6.0, 1.0, 0.0),
    );
    assert_eq!(passes, 1);
    assert_eq!(positions, [root, Vec3::new(3.0, 4.0, 0.0), target]);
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
