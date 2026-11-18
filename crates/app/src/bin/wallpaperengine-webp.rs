use image_webp::WebPDecoder;
use std::io::{self, Cursor, Read, Write};

const MAX_BYTES: usize = 16 << 20;
const MAX_DIMENSION: u32 = 32_768;

fn main() -> io::Result<()> {
    decode(io::stdin().lock(), io::stdout().lock())
}

fn decode(source: impl Read, mut output: impl Write) -> io::Result<()> {
    let mut bytes = Vec::new();
    source.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(invalid("WebP input exceeds 16 MiB"));
    }

    let mut decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(io::Error::other)?;
    if decoder.is_animated() {
        return Err(invalid("animated WebP is unsupported"));
    }

    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(invalid("invalid WebP dimensions"));
    }
    let rgba_bytes = u64::from(width) * u64::from(height) * 4;
    if rgba_bytes > MAX_BYTES as u64 {
        return Err(invalid("WebP output exceeds 16 MiB"));
    }

    let rgba_bytes = rgba_bytes as usize;
    let decoded_bytes = decoder
        .output_buffer_size()
        .filter(|&bytes| bytes <= rgba_bytes)
        .ok_or_else(|| invalid("invalid WebP output size"))?;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(rgba_bytes)
        .map_err(io::Error::other)?;
    pixels.resize(rgba_bytes, 0);
    decoder
        .read_image(&mut pixels[..decoded_bytes])
        .map_err(io::Error::other)?;
    if !decoder.has_alpha() {
        // Move backwards because each output pixel takes more bytes than its input.
        for index in (0..rgba_bytes / 4).rev() {
            pixels.copy_within(index * 3..index * 3 + 3, index * 4);
            pixels[index * 4 + 3] = 255;
        }
    }
    output.write_all(&width.to_le_bytes())?;
    output.write_all(&height.to_le_bytes())?;
    output.write_all(&pixels)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Lossless WebP generated from the two RGBA pixels below.
    const WEBP: &[u8] = &[
        82, 73, 70, 70, 36, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 76, 23, 0, 0, 0, 47, 1, 0, 0, 16,
        15, 240, 16, 149, 47, 180, 221, 39, 249, 33, 96, 81, 138, 10, 68, 244, 63, 0, 0,
    ];

    #[test]
    fn writes_little_endian_dimensions_and_rgba_pixels() {
        let mut output = Vec::new();
        decode(WEBP, &mut output).unwrap();
        assert_eq!(
            output,
            [2, 0, 0, 0, 1, 0, 0, 0, 11, 42, 201, 33, 120, 75, 7, 129]
        );
    }

    #[test]
    fn adds_fully_opaque_alpha_to_rgb_pixels() {
        // Lossless WebP encoded from the same colors without an alpha channel.
        let input = [
            82, 73, 70, 70, 34, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 76, 22, 0, 0, 0, 47, 1, 0, 0,
            0, 15, 240, 16, 149, 47, 180, 221, 39, 121, 254, 163, 5, 21, 136, 232, 127, 0,
        ];
        let mut output = Vec::new();
        decode(input.as_slice(), &mut output).unwrap();
        assert_eq!(
            output,
            [2, 0, 0, 0, 1, 0, 0, 0, 11, 42, 201, 255, 120, 75, 7, 255]
        );
    }

    #[test]
    fn truncated_input_produces_no_output() {
        let mut output = Vec::new();
        assert!(decode(&WEBP[..20], &mut output).is_err());
        assert!(output.is_empty());
    }

    #[test]
    fn rejects_oversized_output_before_decoding_pixels() {
        let mut input = WEBP.to_vec();
        let width_minus_one = 2048u32;
        let height_minus_one = 2047u32;
        let header = width_minus_one | (height_minus_one << 14) | (1 << 28);
        input[21..25].copy_from_slice(&header.to_le_bytes());
        let mut output = Vec::new();
        let error = decode(input.as_slice(), &mut output).unwrap_err();
        assert_eq!(error.to_string(), "WebP output exceeds 16 MiB");
        assert!(output.is_empty());
    }
}
