//! Bounded single-line glyph rasterization through the system FreeType library.
use std::{
    ffi::{CStr, CString, c_char, c_void},
    fs::File,
    io::Read,
    marker::PhantomData,
    os::unix::ffi::OsStrExt,
    path::Path,
    ptr::NonNull,
};
use wallpaperengine_platform::Result;
use wallpaperengine_scene::{Budget, Reservation};

pub(super) struct GlyphBitmap {
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) pixels: Vec<u8>,
    pub(super) offset: [f32; 2],
    _storage: Reservation,
}

pub(super) const MAX_FONT_BYTES: usize = 32 << 20;
const MAX_TEXT_BYTES: usize = 64 << 10;
const MAX_NATIVE_BYTES: usize = 32 << 20;
const MAX_BITMAP_BYTES: usize = 16 << 20;
const MAX_DIMENSION: i64 = 16_384;
const MAX_POINTSIZE: f32 = 256.0;

#[repr(C)]
#[derive(Default)]
struct NativeGlyph {
    advance: i64,
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    pitch: i32,
    buffer: *const u8,
}

unsafe extern "C" {
    fn lwe_text_ft_state_bytes() -> usize;
    fn lwe_text_ft_open(
        font: *const u8,
        length: usize,
        face_index: i64,
        pixels: u32,
        allocation_limit: usize,
        result: *mut *mut c_void,
    ) -> i32;
    fn lwe_text_ft_metrics(face: *mut c_void, ascender: *mut i64, descender: *mut i64);
    fn lwe_text_ft_load(face: *mut c_void, codepoint: u32, glyph: *mut NativeGlyph) -> i32;
    fn lwe_text_ft_close(face: *mut c_void);
    fn lwe_text_fc_match(
        family: *const c_char,
        codepoints: *const u32,
        count: usize,
        file: *mut *const c_char,
        face_index: *mut i32,
    ) -> *mut c_void;
    fn lwe_text_fc_close(matched: *mut c_void);
}

struct Face<'a> {
    native: NonNull<c_void>,
    _font: PhantomData<&'a [u8]>,
    _storage: Reservation,
}

impl<'a> Face<'a> {
    fn new(font: &'a [u8], index: i32, points_26_6: u32, cpu: &Budget) -> Result<Self> {
        // FreeType uses a capped allocator. Reserve its full capacity while the
        // library and face are alive, including the separately allocated state.
        let state_bytes = unsafe { lwe_text_ft_state_bytes() };
        let storage = cpu.reserve(MAX_NATIVE_BYTES + state_bytes)?;
        let mut native = std::ptr::null_mut();
        let status = unsafe {
            lwe_text_ft_open(
                font.as_ptr(),
                font.len(),
                i64::from(index),
                points_26_6,
                MAX_NATIVE_BYTES,
                &mut native,
            )
        };
        if status != 0 {
            return Err("could not load the Text font within its memory limit".into());
        }
        Ok(Self {
            native: NonNull::new(native).ok_or("FreeType returned a null face")?,
            _font: PhantomData,
            _storage: storage,
        })
    }

    fn load(&mut self, codepoint: char) -> Result<Option<NativeGlyph>> {
        let mut glyph = NativeGlyph::default();
        let status =
            unsafe { lwe_text_ft_load(self.native.as_ptr(), codepoint as u32, &mut glyph) };
        match status {
            0 => {}
            1 => return Ok(None),
            _ => return Err("unsupported or oversized Text glyph".into()),
        }
        if i64::from(glyph.width) > MAX_DIMENSION
            || i64::from(glyph.height) > MAX_DIMENSION
            || u64::from(glyph.width) * u64::from(glyph.height) > MAX_BITMAP_BYTES as u64
            || (glyph.width != 0 && glyph.height != 0 && glyph.pitch.unsigned_abs() < glyph.width)
        {
            return Err("Text glyph exceeds the bitmap limits".into());
        }
        Ok(Some(glyph))
    }
}

impl Drop for Face<'_> {
    fn drop(&mut self) {
        unsafe { lwe_text_ft_close(self.native.as_ptr()) };
    }
}

pub(super) fn rasterize(
    font: &[u8],
    text: &str,
    pointsize: f32,
    cpu: &Budget,
) -> Result<GlyphBitmap> {
    rasterize_face(font, 0, text, pointsize, cpu)
}

fn rasterize_face(
    font: &[u8],
    index: i32,
    text: &str,
    pointsize: f32,
    cpu: &Budget,
) -> Result<GlyphBitmap> {
    if font.is_empty() || font.len() > MAX_FONT_BYTES || text.len() > MAX_TEXT_BYTES {
        return Err("Text font or string exceeds the rasterization limits".into());
    }
    if !pointsize.is_finite() {
        return Err("unsupported Text point size".into());
    }
    if text.contains(['\n', '\r']) {
        return Err("multiline Text requires the native layout renderer".into());
    }
    let points_26_6 = (pointsize.clamp(1.0, MAX_POINTSIZE) * 64.0) as u32;
    let mut face = Face::new(font, index, points_26_6, cpu)?;
    let text = if text.is_empty() { " " } else { text };
    let mut pen = 0_i64;
    let mut min_x = 0_i64;
    let mut max_x = 0_i64;
    let mut ascent = 0_i64;
    let mut descent = 0_i64;
    for codepoint in text.chars() {
        let Some(glyph) = face.load(codepoint)? else {
            continue;
        };
        min_x = min_x.min(pen + i64::from(glyph.left));
        max_x = max_x.max(pen + i64::from(glyph.left) + i64::from(glyph.width));
        pen = advance_pen(pen, glyph.advance)?;
        max_x = max_x.max(pen);
        ascent = ascent.max(i64::from(glyph.top));
        descent = descent.max(i64::from(glyph.height) - i64::from(glyph.top));
    }
    let width = (max_x - min_x).max(1);
    if width > MAX_DIMENSION {
        return Err("Text bitmap exceeds the dimension limit".into());
    }
    let (mut font_ascent, mut font_descent) = (0, 0);
    unsafe { lwe_text_ft_metrics(face.native.as_ptr(), &mut font_ascent, &mut font_descent) };
    let height = ascent
        .checked_add(descent)
        .ok_or("Text height overflow")?
        .max(1);
    if height > MAX_DIMENSION {
        return Err("Text bitmap exceeds the dimension limit".into());
    }
    let bytes = usize::try_from(width * height)?;
    if bytes > MAX_BITMAP_BYTES {
        return Err("Text bitmap exceeds the byte limit".into());
    }
    let storage = cpu.reserve(bytes)?;
    let mut bitmap = Vec::new();
    bitmap.try_reserve_exact(bytes)?;
    bitmap.resize(bytes, 0);
    pen = 0;
    for codepoint in text.chars() {
        let Some(glyph) = face.load(codepoint)? else {
            continue;
        };
        let origin_x = pen + i64::from(glyph.left) - min_x;
        let origin_y = ascent - i64::from(glyph.top);
        for row in 0..glyph.height {
            let y = origin_y + i64::from(row);
            if y < 0 || y >= height || glyph.width == 0 {
                continue;
            }
            // FreeType owns the glyph buffer until the next load call and
            // defines pitch as the signed offset between successive rows.
            let source = unsafe {
                let offset = isize::try_from(i64::from(row) * i64::from(glyph.pitch))?;
                std::slice::from_raw_parts(glyph.buffer.offset(offset), glyph.width as usize)
            };
            for (column, value) in source.iter().enumerate() {
                let x = origin_x + column as i64;
                if x >= 0 && x < width {
                    let pixel = &mut bitmap[(y * width + x) as usize];
                    *pixel = (*pixel).max(*value);
                }
            }
        }
        pen = advance_pen(pen, glyph.advance)?;
    }
    Ok(GlyphBitmap {
        width: i32::try_from(width)?,
        height: i32::try_from(height)?,
        pixels: bitmap,
        offset: [
            -(width as f32) * 0.5,
            (font_ascent + font_descent) as f32 * 0.5 - ascent as f32,
        ],
        _storage: storage,
    })
}

pub(super) fn rasterize_system(
    family: &str,
    text: &str,
    pointsize: f32,
    cpu: &Budget,
) -> Result<GlyphBitmap> {
    if text.len() > MAX_TEXT_BYTES {
        return Err("Text string exceeds the rasterization limit".into());
    }
    let family_bytes = family
        .len()
        .checked_add(1)
        .ok_or("Text font family length overflow")?;
    let _family_storage = cpu.reserve(family_bytes)?;
    let family = CString::new(family)?;
    let printable = || text.chars().filter(|ch| *ch >= ' ' && *ch != '\u{7f}');
    let count = printable().count();
    let _character_storage = cpu.reserve(count * size_of::<u32>())?;
    let mut codepoints = Vec::new();
    codepoints.try_reserve_exact(count)?;
    codepoints.extend(printable().map(u32::from));
    let mut filename = std::ptr::null();
    let mut index = 0;
    let matched = unsafe {
        lwe_text_fc_match(
            family.as_ptr(),
            codepoints.as_ptr(),
            count,
            &mut filename,
            &mut index,
        )
    };
    let matched = FontMatch(NonNull::new(matched).ok_or("no usable system Text font found")?);
    if filename.is_null() {
        return Err("Fontconfig returned no font filename".into());
    }
    // Fontconfig's matching pattern owns this byte path until `matched` drops.
    let filename = unsafe { CStr::from_ptr(filename) }.to_bytes();
    let path = Path::new(std::ffi::OsStr::from_bytes(filename));
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    let length = usize::try_from(metadata.len())?;
    if !metadata.is_file() || length == 0 || length > MAX_FONT_BYTES {
        return Err("system Text font exceeds the font byte limit".into());
    }
    let _font_storage = cpu.reserve(length)?;
    let mut font = Vec::new();
    font.try_reserve_exact(length)?;
    font.resize(length, 0);
    file.read_exact(&mut font)?;
    if file.read(&mut [0])? != 0 {
        return Err("system Text font changed during reading".into());
    }
    drop(matched);
    rasterize_face(&font, index, text, pointsize, cpu)
}

struct FontMatch(NonNull<c_void>);

impl Drop for FontMatch {
    fn drop(&mut self) {
        unsafe { lwe_text_fc_close(self.0.as_ptr()) };
    }
}

fn advance_pen(pen: i64, advance: i64) -> Result<i64> {
    pen.checked_add(advance)
        .filter(|pen| (-MAX_DIMENSION..=MAX_DIMENSION).contains(pen))
        .ok_or_else(|| "Text width exceeds the dimension limit".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &[u8] = include_bytes!(
        "../../../../tests/rewrite/fixtures/parented-text/materials/fonts/fixture.ttf"
    );

    #[test]
    fn embedded_font_renders_the_authored_f_and_utf8_glyph() {
        let cpu = Budget::default();
        let reference = rasterize(FONT, "F", 12.0, &cpu).unwrap();
        assert_eq!((reference.width, reference.height), (50, 50));
        let unicode = rasterize(FONT, "脚", 12.0, &cpu).unwrap();
        assert_eq!(unicode.pixels, reference.pixels);
        assert_eq!(cpu.used(), 5000);
        drop(reference);
        drop(unicode);
        assert_eq!(cpu.used(), 0);
    }

    #[test]
    fn points_use_300_dpi_and_center_on_font_metrics() {
        let cpu = Budget::default();
        let glyph = rasterize(FONT, "F", 12.0, &cpu).unwrap();
        assert_eq!((glyph.width, glyph.height), (50, 50));
        assert_eq!(glyph.offset, [-25.0, -25.0]);
        let fractional = rasterize(FONT, "F", 3.84375, &cpu).unwrap();
        assert_eq!((fractional.width, fractional.height), (17, 17));
        assert_eq!(fractional.offset, [-8.5, -8.5]);
    }

    #[test]
    fn point_size_clamps_and_multiline_requires_layout() {
        let cpu = Budget::default();
        for (requested, expected) in [(0.0, 1.0), (300.0, 256.0)] {
            let actual = rasterize(FONT, "F", requested, &cpu).unwrap();
            let reference = rasterize(FONT, "F", expected, &cpu).unwrap();
            assert_eq!(
                (actual.width, actual.height),
                (reference.width, reference.height)
            );
            assert_eq!(actual.pixels, reference.pixels);
        }
        for content in ["F\nF", "F\rF"] {
            assert!(rasterize(FONT, content, 12.0, &cpu).is_err());
        }
    }

    #[test]
    fn blank_text_has_a_zero_coverage_bitmap() {
        let cpu = Budget::default();
        for text in ["", " "] {
            let glyph = rasterize(FONT, text, 3.84375, &cpu).unwrap();
            assert_eq!((glyph.width, glyph.height), (16, 1));
            assert_eq!(glyph.pixels, vec![0; 16]);
        }
        assert_eq!(cpu.used(), 0);
    }

    #[test]
    fn rasterization_releases_budget_on_failure_and_after_the_bitmap_drops() {
        let native_bytes = MAX_NATIVE_BYTES + unsafe { lwe_text_ft_state_bytes() };
        let cpu = Budget::new(native_bytes + 2499).unwrap();
        assert!(rasterize(FONT, "F", 12.0, &cpu).is_err());
        assert_eq!(cpu.used(), 0);
        cpu.set_limit(native_bytes + 2500).unwrap();
        let glyph = rasterize(FONT, "F", 12.0, &cpu).unwrap();
        assert_eq!(cpu.used(), 2500);
        drop(glyph);
        assert_eq!(cpu.used(), 0);

        assert!(rasterize(&FONT[..32], "F", 16.0, &cpu).is_err());
        assert_eq!(cpu.used(), 0);
        let oversized = "F".repeat(1025);
        assert!(rasterize(FONT, &oversized, 12.0, &cpu).is_err());
        assert_eq!(cpu.used(), 0);
    }

    #[test]
    fn unsupported_sizes_and_input_limits_are_rejected_before_rasterization() {
        let cpu = Budget::default();
        for size in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(rasterize(FONT, "F", size, &cpu).is_err());
        }
        assert!(rasterize(&[], "F", 16.0, &cpu).is_err());
        assert!(rasterize(FONT, &"F".repeat(MAX_TEXT_BYTES + 1), 16.0, &cpu).is_err());
        assert_eq!(cpu.used(), 0);
    }

    #[test]
    fn system_font_uses_fontconfig_family_and_collection_face_index() {
        use std::{fs, process::Command};

        if std::env::var_os("LWE_TEST_FONTCONFIG_CHILD").is_some() {
            let cpu = Budget::default();
            for text in ["F", "脚"] {
                let glyph = rasterize_system("Rewrite Fixture", text, 12.0, &cpu).unwrap();
                assert_eq!((glyph.width, glyph.height), (50, 50));
                assert!(glyph.pixels.iter().any(|pixel| *pixel == 255));
                assert_eq!(
                    glyph.pixels,
                    rasterize(FONT, text, 12.0, &Budget::default())
                        .unwrap()
                        .pixels
                );
                assert_eq!(cpu.used(), 2500);
            }
            assert_eq!(cpu.used(), 0);
            let space = rasterize_system("Rewrite Fixture", " ", 12.0, &cpu).unwrap();
            assert_eq!((space.width, space.height), (25, 1));
            drop(space);
            let unavailable = Budget::new(1).unwrap();
            assert!(rasterize_system("Rewrite Fixture", "F", 16.0, &unavailable).is_err());
            assert_eq!(unavailable.used(), 0);
            return;
        }
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("lwe-fontconfig-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("fixture.ttc"), fixture_collection()).unwrap();
        let directory = root.to_str().unwrap();
        let xml_directory = directory
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let config = format!(
            "<?xml version=\"1.0\"?><fontconfig><dir>{xml_directory}</dir><cachedir>{xml_directory}/cache</cachedir></fontconfig>"
        );
        fs::write(root.join("fonts.conf"), config).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "render::text_raster::tests::system_font_uses_fontconfig_family_and_collection_face_index", "--nocapture"])
            .env("LWE_TEST_FONTCONFIG_CHILD", "1")
            .env("FONTCONFIG_FILE", root.join("fonts.conf"))
            .env("FONTCONFIG_PATH", &root)
            .env_remove("FONTCONFIG_SYSROOT")
            .status().unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert!(status.success());
    }

    fn fixture_collection() -> Vec<u8> {
        // Put the requested family in face 1 with a half-width advance. Face 0
        // has a different family so ignoring Fontconfig's index changes pixels.
        let mut collection = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
        let offsets = [20_u32, 20 + FONT.len() as u32];
        for offset in offsets {
            collection.extend_from_slice(&offset.to_be_bytes());
        }
        for (index, base) in offsets.into_iter().enumerate() {
            let mut font = FONT.to_vec();
            if index == 0 {
                for (original, replacement) in [
                    (b"Rewrite Fixture".to_vec(), b"UnusedX Fixture".to_vec()),
                    (
                        "Rewrite Fixture"
                            .encode_utf16()
                            .flat_map(u16::to_be_bytes)
                            .collect(),
                        "UnusedX Fixture"
                            .encode_utf16()
                            .flat_map(u16::to_be_bytes)
                            .collect(),
                    ),
                ] {
                    for offset in 0..=font.len() - original.len() {
                        if font[offset..offset + original.len()] == original {
                            font[offset..offset + original.len()].copy_from_slice(&replacement);
                        }
                    }
                }
            }
            let tables = u16::from_be_bytes(font[4..6].try_into().unwrap());
            for table in 0..usize::from(tables) {
                let record = 12 + table * 16;
                let offset = u32::from_be_bytes(font[record + 8..record + 12].try_into().unwrap());
                if index == 1 && &font[record..record + 4] == b"hmtx" {
                    font[offset as usize..offset as usize + 2]
                        .copy_from_slice(&512_u16.to_be_bytes());
                }
                font[record + 8..record + 12].copy_from_slice(&(base + offset).to_be_bytes());
            }
            collection.extend_from_slice(&font);
        }
        collection
    }
}
