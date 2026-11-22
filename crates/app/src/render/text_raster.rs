//! Single-line FreeType coverage with the native Text advance and bearing rules.
use std::{
    ffi::c_void,
    io,
    ptr::NonNull,
    sync::atomic::{AtomicBool, Ordering},
};
use wallpaperengine_scene::{Budget, Reservation};

const NATIVE_BYTES: usize = 16 << 20;
const MAX_FONT_BYTES: usize = 32 << 20;
const MAX_PIXELS: usize = 16 << 20;
const MAX_EXTENT: i64 = 16384;
const MAX_CHARACTERS: usize = 16384;

#[repr(C)]
#[derive(Default)]
struct Glyph {
    pixels: *const u8,
    width: u32,
    rows: u32,
    pitch: i32,
    left: i32,
    top: i32,
    advance: i64,
    gray: u32,
}

unsafe extern "C" {
    fn lwe_text_face_create(
        font: *const u8,
        length: usize,
        pixel_size: u32,
        memory_limit: usize,
    ) -> *mut c_void;
    fn lwe_text_face_destroy(face: *mut c_void);
    fn lwe_text_face_load(face: *mut c_void, codepoint: u32, output: *mut Glyph) -> i32;
}

struct Face(NonNull<c_void>);
impl Drop for Face {
    fn drop(&mut self) {
        unsafe { lwe_text_face_destroy(self.0.as_ptr()) };
    }
}
impl Face {
    fn load(&self, character: char) -> Option<Glyph> {
        let mut glyph = Glyph::default();
        (unsafe { lwe_text_face_load(self.0.as_ptr(), character as u32, &mut glyph) } != 0)
            .then_some(glyph)
    }
}

pub(super) struct Bitmap {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pixels: Vec<u8>,
    _reservation: Reservation,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Text glyph bitmap exceeds supported bounds",
    )
}
fn checkpoint(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Text rasterization cancelled",
        ));
    }
    Ok(())
}

pub(super) fn rasterize(
    font: &[u8],
    text: &str,
    pixel_size: u32,
    budget: &Budget,
    cancel: &AtomicBool,
) -> io::Result<Bitmap> {
    checkpoint(cancel)?;
    if font.is_empty()
        || font.len() > MAX_FONT_BYTES
        || !(1..=2048).contains(&pixel_size)
        || text.chars().count() > MAX_CHARACTERS
    {
        return Err(invalid());
    }
    let _native = budget.reserve(NATIVE_BYTES).map_err(io::Error::other)?;
    let face = Face(
        NonNull::new(unsafe {
            lwe_text_face_create(font.as_ptr(), font.len(), pixel_size, NATIVE_BYTES)
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "FreeType could not open the embedded Text font",
            )
        })?,
    );
    let text = if text.is_empty() { " " } else { text };
    let (mut pen, mut ascent, mut descent) = (0_i64, 0_i64, 0_i64);
    for character in text.chars() {
        checkpoint(cancel)?;
        let Some(glyph) = face.load(character) else {
            continue;
        };
        pen = pen.checked_add(glyph.advance).ok_or_else(invalid)?;
        ascent = ascent.max(i64::from(glyph.top));
        descent = descent.max(i64::from(glyph.rows) - i64::from(glyph.top));
        if pen.abs() > MAX_EXTENT || ascent + descent > MAX_EXTENT {
            return Err(invalid());
        }
    }
    let width = pen.max(1) as u32;
    let height = (ascent + descent).max(1) as u32;
    let bytes = (width as usize)
        .checked_mul(height as usize)
        .filter(|bytes| *bytes <= MAX_PIXELS)
        .ok_or_else(invalid)?;
    let mut reservation = budget.reserve(bytes).map_err(io::Error::other)?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(bytes).map_err(io::Error::other)?;
    reservation
        .resize(pixels.capacity())
        .map_err(io::Error::other)?;
    pixels.resize(bytes, 0);
    pen = 0;
    for character in text.chars() {
        checkpoint(cancel)?;
        let Some(glyph) = face.load(character) else {
            continue;
        };
        if glyph.width > 0 && glyph.rows > 0 {
            if glyph.gray == 0
                || glyph.pixels.is_null()
                || glyph.pitch.unsigned_abs() < glyph.width
                || i64::from(glyph.width) > MAX_EXTENT
                || i64::from(glyph.rows) > MAX_EXTENT
            {
                return Err(invalid());
            }
            let origin_x = pen + i64::from(glyph.left);
            let origin_y = ascent - i64::from(glyph.top);
            for row in 0..glyph.rows {
                checkpoint(cancel)?;
                let y = origin_y + i64::from(row);
                if !(0..i64::from(height)).contains(&y) {
                    continue;
                }
                // FreeType pitch is the signed offset to the next logical row.
                let source = unsafe { glyph.pixels.offset(row as isize * glyph.pitch as isize) };
                for col in 0..glyph.width {
                    let x = origin_x + i64::from(col);
                    if (0..i64::from(width)).contains(&x) {
                        pixels[y as usize * width as usize + x as usize] =
                            unsafe { *source.add(col as usize) };
                    }
                }
            }
        }
        pen = pen.checked_add(glyph.advance).ok_or_else(invalid)?;
    }
    Ok(Bitmap {
        width,
        height,
        pixels,
        _reservation: reservation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn font() -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/rewrite/fixtures/parented-text/materials/fonts/fixture.ttf"),
        )
        .unwrap()
    }
    #[test]
    fn text_raster_draws_the_fixture_f_and_its_utf8_alias() {
        let budget = Budget::default();
        let cancel = AtomicBool::new(false);
        let bitmap = rasterize(&font(), "F脚", 16, &budget, &cancel).unwrap();
        assert_eq!((bitmap.width, bitmap.height), (32, 16));
        for y in 0..16 {
            for x in 0..32 {
                let expected = if x % 16 < 4 || y < 4 || (8..12).contains(&y) && x % 16 < 12 {
                    255
                } else {
                    0
                };
                assert_eq!(bitmap.pixels[y * 32 + x], expected, "({x}, {y})");
            }
        }
        assert_eq!(budget.used(), bitmap.pixels.capacity());
        drop(bitmap);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn text_raster_releases_budget_on_invalid_font_and_cancellation() {
        let budget = Budget::default();
        assert!(rasterize(b"invalid", "F", 16, &budget, &AtomicBool::new(false)).is_err());
        assert_eq!(budget.used(), 0);
        assert_eq!(
            rasterize(&font(), "F", 16, &budget, &AtomicBool::new(true))
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(budget.used(), 0);
        let small = Budget::new(NATIVE_BYTES).unwrap();
        assert!(rasterize(&font(), "F", 16, &small, &AtomicBool::new(false)).is_err());
        assert_eq!(small.used(), 0);
    }
}
