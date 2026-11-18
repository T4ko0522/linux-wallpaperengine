use std::{io::Cursor, sync::atomic::AtomicBool};
use wallpaperengine_scene::input::{CheckedReader, RawTex, ReadBudget, TexLimits, TextureFormat};

fn parse(bytes: &[u8]) -> wallpaperengine_scene::input::Tex {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1 << 20, &cancel);
    let mut reader = CheckedReader::new(Cursor::new(bytes), &mut budget).unwrap();
    let raw = RawTex::parse(&mut reader, TexLimits::default()).unwrap();
    raw.validate(&budget).unwrap()
}

#[test]
fn existing_rgba_container_preserves_authored_and_texture_dimensions() {
    let tex = parse(include_bytes!(
        "../../../tests/rewrite/fixtures/authored-size/materials/rectangle.tex"
    ));
    assert_eq!(tex.format, TextureFormat::Argb8888);
    assert_eq!([tex.width, tex.height], [8, 4]);
    assert_eq!([tex.texture_width, tex.texture_height], [8, 4]);
    assert_eq!(tex.images.len(), 1);
    assert_eq!([tex.images[0][0].width, tex.images[0][0].height], [8, 4]);
    assert_eq!(tex.images[0][0].data.len(), 128);
}

fn words(b: &mut Vec<u8>, values: &[u32]) {
    for value in values {
        b.extend(value.to_le_bytes());
    }
}
fn fixture(
    version: u8,
    fif: u32,
    video: u32,
    compression: u32,
    declared: u32,
    data: &[u8],
) -> Vec<u8> {
    let mut b = b"TEXV0005\0TEXI0001\0".to_vec();
    let raw_size = if compression == 1 {
        declared
    } else {
        data.len() as u32
    };
    let (w, h) = if version >= 3 || raw_size == 4 {
        (2, 2)
    } else {
        (1, raw_size.max(1))
    };
    words(&mut b, &[9, 0, w, h, w, h, 0]);
    b.extend(format!("TEXB000{version}\0").bytes());
    words(&mut b, &[1]);
    if version >= 3 {
        words(&mut b, &[fif]);
    }
    if version == 4 {
        words(&mut b, &[video]);
    }
    words(&mut b, &[1]);
    if version == 4 && (fif == 35 || (fif == u32::MAX && video == 1)) {
        words(&mut b, &[0, 0]);
        b.extend(b"{\"fps\":30}\0");
        words(&mut b, &[0]);
    }
    words(&mut b, &[w, h]);
    if version >= 2 {
        words(&mut b, &[compression, declared]);
    }
    words(&mut b, &[data.len() as u32]);
    b.extend(data);
    b
}
#[test]
fn b2_b3_b4_raw_payload_and_video_metadata_follow_cpp_layout() {
    use wallpaperengine_scene::input::{TexContainer, TexEmbeddedFormat};
    for (version, fif, video, container, encoding) in [
        (2, u32::MAX, 0, TexContainer::B2, TexEmbeddedFormat::Unknown),
        (3, 13, 0, TexContainer::B3, TexEmbeddedFormat::FreeImage(13)),
        (4, 13, 1, TexContainer::B3, TexEmbeddedFormat::FreeImage(13)),
        (4, u32::MAX, 1, TexContainer::B4, TexEmbeddedFormat::Mp4),
        (4, 35, 0, TexContainer::B4, TexEmbeddedFormat::FreeImage(35)),
        (4, 35, 1, TexContainer::B4, TexEmbeddedFormat::Mp4),
        (3, 35, 0, TexContainer::B3, TexEmbeddedFormat::FreeImage(35)),
    ] {
        let tex = parse(&fixture(version, fif, video, 0, 99, b"payload"));
        assert_eq!(tex.container, container);
        assert_eq!(tex.embedded_format, encoding);
        assert_eq!(tex.video_flag, video == 1);
        assert_eq!(tex.images[0][0].data, b"payload");
        assert_eq!(
            tex.images[0][0].json,
            if container == TexContainer::B4 {
                "{\"fps\":30}"
            } else {
                ""
            }
        );
    }
}
#[test]
fn lz4_expands_into_exact_declared_length_and_rejects_invalid_blocks() {
    // One literal-only raw LZ4 block, independent of the Rust encoder.
    let tex = parse(&fixture(2, u32::MAX, 0, 1, 5, b"\x50hello"));
    assert_eq!(tex.images[0][0].data, b"hello");
    for (size, data) in [
        (4, b"\x50hello".as_slice()),
        (6, b"\x50hello"),
        (5, b"\x50hell"),
        (9, b"\x00\x00\x00"),
    ] {
        assert!(
            result(
                &fixture(2, u32::MAX, 0, 1, size, data),
                TexLimits::default()
            )
            .is_err()
        );
    }
}
fn result(
    bytes: &[u8],
    limits: TexLimits,
) -> Result<wallpaperengine_scene::input::Tex, wallpaperengine_scene::input::ParseError> {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1 << 20, &cancel);
    let mut reader = CheckedReader::new(Cursor::new(bytes), &mut budget)?;
    let raw = RawTex::parse(&mut reader, limits)?;
    raw.validate(&budget)
}
fn animated(version: u8) -> Vec<u8> {
    let mut b = fixture(1, u32::MAX, 0, 0, 0, b"RGBA");
    b[22..26].copy_from_slice(&4u32.to_le_bytes());
    b.extend(format!("TEXS000{version}\0").bytes());
    words(&mut b, &[1]);
    if version == 3 {
        words(&mut b, &[2, 2]);
    }
    words(&mut b, &[0, 0.25f32.to_bits()]);
    if version == 1 {
        words(&mut b, &[0, 0, 2, 999, 999, 2]);
    } else {
        words(
            &mut b,
            &[
                0.0f32.to_bits(),
                0.0f32.to_bits(),
                2.0f32.to_bits(),
                0.0f32.to_bits(),
                0.0f32.to_bits(),
                2.0f32.to_bits(),
            ],
        );
    }
    b
}
#[test]
fn animation_versions_preserve_frames_and_infer_grid() {
    for version in 1..=3 {
        let tex = parse(&animated(version));
        let a = tex.animation.unwrap();
        assert_eq!([a.gif_width, a.gif_height], [2, 2]);
        assert_eq!(a.frames[0].frametime, 0.25);
        assert_eq!(a.frames[0].width2, 0.0);
        assert_eq!(a.frames[0].height2, 0.0);
        assert_eq!(
            [a.spritesheet.cols, a.spritesheet.rows, a.spritesheet.frames],
            [1, 1, 1]
        );
        assert_eq!(a.spritesheet.duration, 0.25);
    }
}
#[test]
fn every_truncated_prefix_is_rejected() {
    let inputs = [
        fixture(1, u32::MAX, 0, 0, 0, b"raw"),
        fixture(2, u32::MAX, 0, 1, 5, b"\x50hello"),
        fixture(4, u32::MAX, 1, 0, 7, b"payload"),
        animated(1),
        animated(2),
        animated(3),
    ];
    for input in inputs {
        for n in 0..input.len() {
            assert!(
                result(&input[..n], TexLimits::default()).is_err(),
                "accepted {n}/{}",
                input.len()
            );
        }
    }
}
#[test]
fn unknown_tags_negative_lengths_and_nonfinite_frames_are_rejected() {
    let base = fixture(2, u32::MAX, 0, 0, 3, b"raw");
    for (offset, value) in [
        (18, 3),
        (22, 524335),
        (26, u32::MAX),
        (55, u32::MAX),
        (59, u32::MAX),
        (71, 2),
        (75, u32::MAX),
        (79, u32::MAX),
    ] {
        let mut bytes = base.clone();
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert!(
            result(&bytes, TexLimits::default()).is_err(),
            "offset {offset}"
        );
    }
    for offset in [7, 16, 53] {
        let mut bytes = base.clone();
        bytes[offset] = b'9';
        assert!(result(&bytes, TexLimits::default()).is_err());
    }
    assert!(result(&fixture(3, 37, 0, 0, 3, b"raw"), TexLimits::default()).is_err());
    for index in 1..8 {
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut bytes = animated(2);
            let offset = bytes.len() - 32 + index * 4;
            bytes[offset..offset + 4].copy_from_slice(&value.to_bits().to_le_bytes());
            assert!(result(&bytes, TexLimits::default()).is_err());
        }
    }
}
#[test]
fn independent_input_counts_dimensions_payload_and_json_limits_are_enforced() {
    let raw = fixture(4, u32::MAX, 1, 0, 7, b"payload");
    for limits in [
        TexLimits {
            max_input_bytes: (raw.len() - 1) as u64,
            ..TexLimits::default()
        },
        TexLimits {
            max_images: 0,
            ..TexLimits::default()
        },
        TexLimits {
            max_mipmaps: 0,
            ..TexLimits::default()
        },
        TexLimits {
            max_dimension: 1,
            ..TexLimits::default()
        },
        TexLimits {
            max_pixels: 3,
            ..TexLimits::default()
        },
        TexLimits {
            max_stored_bytes: 6,
            ..TexLimits::default()
        },
        TexLimits {
            max_expanded_bytes: 6,
            ..TexLimits::default()
        },
        TexLimits {
            max_json_bytes: 9,
            ..TexLimits::default()
        },
    ] {
        assert_eq!(
            result(&raw, limits).unwrap_err().kind,
            wallpaperengine_scene::input::ErrorKind::LimitExceeded
        );
    }
    let exact = TexLimits {
        max_input_bytes: raw.len() as u64,
        max_images: 1,
        max_mipmaps: 1,
        max_dimension: 2,
        max_pixels: 4,
        max_stored_bytes: 7,
        max_expanded_bytes: 7,
        max_json_bytes: 10,
        max_frames: 1,
    };
    assert!(result(&raw, exact).is_ok());
    assert!(
        result(
            &animated(3),
            TexLimits {
                max_frames: 0,
                ..TexLimits::default()
            }
        )
        .is_err()
    );
    // Huge declared expansion is rejected before allocating or invoking LZ4.
    assert_eq!(
        result(
            &fixture(2, u32::MAX, 0, 1, i32::MAX as u32, b"\x50hello"),
            TexLimits::default()
        )
        .unwrap_err()
        .kind,
        wallpaperengine_scene::input::ErrorKind::LimitExceeded
    );
}
#[test]
fn partial_reads_offsets_budgets_and_cooperative_cancellation_are_preserved() {
    use std::io::{self, Read, Seek, SeekFrom};
    use std::sync::atomic::Ordering;
    use wallpaperengine_scene::input::ErrorKind;
    struct Chunks<'a> {
        cursor: Cursor<&'a [u8]>,
        cancel: &'a AtomicBool,
        interrupt_at: u64,
    }
    impl Read for Chunks<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.cursor.position() >= self.interrupt_at {
                self.cancel.store(true, Ordering::Relaxed);
            }
            let len = out.len().min(2);
            self.cursor.read(&mut out[..len])
        }
    }
    impl Seek for Chunks<'_> {
        fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
            self.cursor.seek(from)
        }
    }
    let bytes = fixture(2, u32::MAX, 0, 1, 5, b"\x50hello");
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(bytes.len() as u64, &cancel);
    let mut reader = CheckedReader::new(
        Chunks {
            cursor: Cursor::new(&bytes),
            cancel: &cancel,
            interrupt_at: u64::MAX,
        },
        &mut budget,
    )
    .unwrap();
    let raw = RawTex::parse(&mut reader, TexLimits::default()).unwrap();
    assert_eq!(reader.position(), bytes.len() as u64);
    assert_eq!(budget.remaining(), 0);
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        raw.validate(&budget).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    cancel.store(false, Ordering::Relaxed);
    let mut budget = ReadBudget::new(bytes.len() as u64, &cancel);
    let mut reader = CheckedReader::new(
        Chunks {
            cursor: Cursor::new(&bytes),
            cancel: &cancel,
            interrupt_at: 30,
        },
        &mut budget,
    )
    .unwrap();
    assert_eq!(
        RawTex::parse(&mut reader, TexLimits::default())
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    cancel.store(false, Ordering::Relaxed);
    let mut budget = ReadBudget::new(bytes.len() as u64 - 1, &cancel);
    let mut reader = CheckedReader::new(Cursor::new(&bytes), &mut budget).unwrap();
    assert_eq!(
        RawTex::parse(&mut reader, TexLimits::default())
            .unwrap_err()
            .kind,
        ErrorKind::LimitExceeded
    );
    let mut prefixed = b"prefix".to_vec();
    prefixed.extend(&bytes);
    let mut budget = ReadBudget::new(1000, &cancel);
    let mut reader = CheckedReader::new(Cursor::new(&prefixed), &mut budget).unwrap();
    reader.seek(6).unwrap();
    assert_eq!(
        RawTex::parse(&mut reader, TexLimits::default())
            .unwrap()
            .validate(&budget)
            .unwrap()
            .images[0][0]
            .data,
        b"hello"
    );
}
#[test]
fn cpp_oracle_metadata_frames_and_expanded_bytes_match() {
    use serde_json::{Value, json};
    use wallpaperengine_scene::input::{TexAnimationVersion, TexContainer, TexEmbeddedFormat};
    let golden: Value =
        serde_json::from_str(include_str!("fixtures/input_tex/golden.json")).unwrap();
    for (name, expected) in golden.as_object().unwrap() {
        let path = match name.as_str() {
            "rectangle.tex" => std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/rewrite/fixtures/authored-size/materials/rectangle.tex"),
            "stripes.tex" => std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/rewrite/fixtures/puppet-effects/materials/stripes.tex"),
            _ => std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/input_tex")
                .join(name),
        };
        let tex = parse(&std::fs::read(path).unwrap());
        let animation = tex.animation.map(|a| json!({
            "version": match a.version { TexAnimationVersion::S1 => 1, TexAnimationVersion::S2 => 2, TexAnimationVersion::S3 => 3 },
            "gif_width": a.gif_width, "gif_height": a.gif_height,
            "frames": a.frames.into_iter().map(|f| json!({"frame_number": f.frame_number, "frametime": f.frametime, "x": f.x, "y": f.y, "width1": f.width1, "width2": f.width2, "height1": f.height1, "height2": f.height2})).collect::<Vec<_>>(),
            "spritesheet": {"cols": a.spritesheet.cols, "rows": a.spritesheet.rows, "frames": a.spritesheet.frames, "duration": a.spritesheet.duration}
        }));
        let actual = json!({
            "container": match tex.container { TexContainer::B1 => 1, TexContainer::B2 => 2, TexContainer::B3 => 3, TexContainer::B4 => 4 },
            "format": tex.format as u32, "flags": tex.flags,
            "width": tex.width, "height": tex.height, "texture_width": tex.texture_width, "texture_height": tex.texture_height,
            "fif": match tex.embedded_format { TexEmbeddedFormat::Unknown => -1, TexEmbeddedFormat::FreeImage(n) => i32::from(n), TexEmbeddedFormat::Mp4 => 35 },
            "is_video_mp4": tex.video_flag,
            "images": tex.images.into_iter().map(|image| image.into_iter().map(|m| json!({"width": m.width, "height": m.height, "json": m.json, "data_hex": m.data.iter().map(|b| format!("{b:02x}")).collect::<String>()})).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "animation": animation,
        });
        let mut expected = expected.clone();
        for image in expected["images"].as_array_mut().unwrap() {
            for mip in image.as_array_mut().unwrap() {
                mip.as_object_mut().unwrap().remove("compression");
                mip.as_object_mut().unwrap().remove("stored_size");
            }
        }
        assert_eq!(actual, expected, "{name}");
    }
}
#[test]
fn totals_across_images_and_mipmaps_are_checked_before_expansion() {
    let bytes = include_bytes!("fixtures/input_tex/b2-mixed.tex");
    let tex = parse(bytes);
    let total: u64 = tex
        .images
        .iter()
        .flatten()
        .map(|m| m.data.len() as u64)
        .sum();
    for limits in [
        TexLimits {
            max_expanded_bytes: total - 1,
            ..TexLimits::default()
        },
        TexLimits {
            max_mipmaps: 3,
            ..TexLimits::default()
        },
    ] {
        let cancel = AtomicBool::new(false);
        let mut budget = ReadBudget::new(65536, &cancel);
        let mut reader = CheckedReader::new(Cursor::new(bytes), &mut budget).unwrap();
        assert_eq!(
            RawTex::parse(&mut reader, limits).unwrap_err().kind,
            wallpaperengine_scene::input::ErrorKind::LimitExceeded
        );
    }
    assert!(
        result(
            bytes,
            TexLimits {
                max_expanded_bytes: total,
                max_mipmaps: 4,
                ..TexLimits::default()
            }
        )
        .is_ok()
    );
}
#[test]
fn float_to_grid_conversion_rejects_unrepresentable_values() {
    let base = animated(3);
    for value in [f32::MIN_POSITIVE, 0.00001] {
        let mut bytes = base.clone();
        let offset = bytes.len() - 16;
        bytes[offset..offset + 4].copy_from_slice(&value.to_bits().to_le_bytes());
        let offset = bytes.len() - 4;
        bytes[offset..offset + 4].copy_from_slice(&value.to_bits().to_le_bytes());
        assert!(result(&bytes, TexLimits::default()).is_err());
    }
}
#[test]
fn s3_empty_frame_table_is_valid_but_s1_s2_need_first_frame() {
    for version in 1..=3 {
        let mut bytes = animated(version);
        bytes.truncate(bytes.len() - 32);
        let count_offset = bytes.len() - if version == 3 { 12 } else { 4 };
        bytes[count_offset..count_offset + 4].copy_from_slice(&0u32.to_le_bytes());
        let result = result(&bytes, TexLimits::default());
        if version == 3 {
            let a = result.unwrap().animation.unwrap();
            assert!(a.frames.is_empty());
            assert_eq!(a.spritesheet.frames, 0);
        } else {
            assert!(result.is_err());
        }
    }
}
#[test]
fn numeric_tags_are_validated_after_bounded_file_read() {
    let mut bytes = fixture(1, u32::MAX, 0, 0, 0, b"raw");
    bytes[18..22].copy_from_slice(&3u32.to_le_bytes());
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(65536, &cancel);
    let mut reader = CheckedReader::new(Cursor::new(&bytes), &mut budget).unwrap();
    let raw = RawTex::parse(&mut reader, TexLimits::default()).unwrap();
    assert_eq!(raw.validate(&budget).unwrap_err().offset, 18);
}
#[test]
fn mipmap_metadata_is_opaque_utf8_and_all_payload_limits_are_cumulative() {
    let original = fixture(4, u32::MAX, 1, 0, 7, b"payload");
    let mut bytes = original.clone();
    bytes[79..89].copy_from_slice(b"not-json!!");
    assert_eq!(parse(&bytes).images[0][0].json, "not-json!!");
    bytes[79] = 0xff;
    assert_eq!(
        result(&bytes, TexLimits::default()).unwrap_err().kind,
        wallpaperengine_scene::input::ErrorKind::InvalidUtf8
    );
    let mut bytes = original.clone();
    bytes[67..71].copy_from_slice(&2u32.to_le_bytes());
    bytes.extend(&original[71..]);
    for limits in [
        TexLimits {
            max_json_bytes: 19,
            ..TexLimits::default()
        },
        TexLimits {
            max_stored_bytes: 13,
            ..TexLimits::default()
        },
        TexLimits {
            max_expanded_bytes: 13,
            ..TexLimits::default()
        },
    ] {
        assert_eq!(
            result(&bytes, limits).unwrap_err().kind,
            wallpaperengine_scene::input::ErrorKind::LimitExceeded
        );
    }
    assert!(
        result(
            &bytes,
            TexLimits {
                max_json_bytes: 20,
                max_stored_bytes: 14,
                max_expanded_bytes: 14,
                ..TexLimits::default()
            }
        )
        .is_ok()
    );
}
#[test]
fn all_legacy_texture_and_free_image_tags_have_typed_representations() {
    for (format, size) in [
        (0u32, 4),
        (1, 3),
        (2, 2),
        (4, 16),
        (6, 16),
        (7, 8),
        (8, 2),
        (9, 1),
        (10, 4),
        (11, 2),
        (12, 16),
        (13, 4),
        (14, 8),
        (15, 6),
    ] {
        let mut bytes = fixture(1, u32::MAX, 0, 0, 0, &vec![0; size]);
        bytes[18..22].copy_from_slice(&format.to_le_bytes());
        for offset in [26, 30, 34, 38, 63, 67] {
            bytes[offset..offset + 4].copy_from_slice(&1u32.to_le_bytes());
        }
        assert_eq!(parse(&bytes).format as u32, format);
    }
    for fif in 0..=36 {
        assert_eq!(
            parse(&fixture(3, fif, 0, 0, 3, b"raw")).embedded_format,
            wallpaperengine_scene::input::TexEmbeddedFormat::FreeImage(fif as u8)
        );
    }
}
#[test]
fn validated_texture_rejects_empty_tables_and_short_raw_pixels() {
    let mut empty = fixture(1, u32::MAX, 0, 0, 0, &[0; 16]);
    empty[55..59].copy_from_slice(&0u32.to_le_bytes());
    empty.truncate(59);
    assert!(result(&empty, TexLimits::default()).is_err());
    let mut empty = fixture(1, u32::MAX, 0, 0, 0, &[0; 16]);
    empty[59..63].copy_from_slice(&0u32.to_le_bytes());
    empty.truncate(63);
    assert!(result(&empty, TexLimits::default()).is_err());
    let mut short = fixture(1, u32::MAX, 0, 0, 0, &[0]);
    short[18..22].copy_from_slice(&0u32.to_le_bytes());
    short[26..42].copy_from_slice(
        &[8u32, 4, 8, 4]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    short[63..71].copy_from_slice(
        &[8u32, 4]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    assert!(result(&short, TexLimits::default()).is_err());
}
#[test]
fn retained_metadata_capacity_stays_within_json_budget() {
    let mut one = fixture(4, u32::MAX, 1, 0, 7, b"payload");
    one.splice(79..89, b"x".iter().copied());
    let mut bytes = one.clone();
    bytes[67..71].copy_from_slice(&100u32.to_le_bytes());
    for _ in 1..100 {
        bytes.extend(&one[71..]);
    }
    let tex = result(
        &bytes,
        TexLimits {
            max_json_bytes: 100,
            ..TexLimits::default()
        },
    )
    .unwrap();
    assert_eq!(
        tex.images[0]
            .iter()
            .map(|m| m.json.capacity())
            .sum::<usize>(),
        100
    );
}
#[test]
fn raw_format_lengths_include_block_rounding_and_checked_arithmetic() {
    use wallpaperengine_scene::input::ErrorKind;
    for (format, expected) in [
        (0u32, 60usize),
        (1, 45),
        (2, 30),
        (4, 32),
        (6, 32),
        (7, 16),
        (8, 30),
        (9, 15),
        (10, 60),
        (11, 30),
        (12, 32),
        (13, 60),
        (14, 120),
        (15, 90),
    ] {
        for delta in [-1isize, 0, 1] {
            let mut bytes = fixture(
                1,
                u32::MAX,
                0,
                0,
                0,
                &vec![0; (expected as isize + delta) as usize],
            );
            bytes[18..22].copy_from_slice(&format.to_le_bytes());
            for (offset, value) in [(26, 5u32), (30, 3), (34, 5), (38, 3), (63, 5), (67, 3)] {
                bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            assert_eq!(
                result(&bytes, TexLimits::default()).is_ok(),
                delta == 0,
                "format {format} delta {delta}"
            );
        }
    }
    let mut bytes = fixture(1, u32::MAX, 0, 0, 0, b"raw");
    bytes[18..22].copy_from_slice(&14u32.to_le_bytes());
    for offset in [26, 30, 34, 38, 63, 67] {
        bytes[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    }
    assert_eq!(
        result(
            &bytes,
            TexLimits {
                max_dimension: u32::MAX,
                max_pixels: u64::MAX,
                ..TexLimits::default()
            }
        )
        .unwrap_err()
        .kind,
        ErrorKind::Overflow
    );
    let mut bytes = fixture(2, u32::MAX, 0, 1, i32::MAX as u32, b"\x50hello");
    for offset in [26, 30, 34, 38, 63, 67] {
        bytes[offset..offset + 4].copy_from_slice(&1u32.to_le_bytes());
    }
    assert_eq!(
        result(&bytes, TexLimits::default()).unwrap_err().kind,
        ErrorKind::LimitExceeded
    );
}
#[test]
fn legacy_out_of_range_frame_numbers_resolve_without_unchecked_indexing() {
    let mut bytes = animated(2);
    let offset = bytes.len() - 32;
    bytes[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    let tex = parse(&bytes);
    let number = tex.animation.as_ref().unwrap().frames[0].frame_number;
    assert_eq!(number, u32::MAX);
    assert_eq!(
        tex.image_for_frame(number).unwrap()[0].data,
        tex.images[0][0].data
    );
}
#[test]
fn metadata_scan_and_exact_read_both_charge_the_input_budget() {
    let bytes = fixture(4, u32::MAX, 1, 0, 7, b"payload");
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(bytes.len() as u64 + 10, &cancel);
    let mut reader = CheckedReader::new(Cursor::new(&bytes), &mut budget).unwrap();
    RawTex::parse(&mut reader, TexLimits::default())
        .unwrap()
        .validate(&budget)
        .unwrap();
    assert_eq!(budget.remaining(), 0);
}
