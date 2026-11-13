//! TEX container bytes, before image decoding or GPU upload.
use super::{CheckedReader, ErrorKind, ParseError, ReadBudget};
use std::io::{Read, Seek};

#[derive(Debug, Clone, Copy)]
pub struct TexLimits {
    pub max_input_bytes: u64,
    pub max_images: u32,
    /// Total across every image, not per image.
    pub max_mipmaps: u32,
    pub max_dimension: u32,
    pub max_pixels: u64,
    pub max_stored_bytes: u64,
    pub max_expanded_bytes: u64,
    /// Total bytes of opaque NUL-terminated mipmap metadata.
    pub max_json_bytes: u64,
    pub max_frames: u32,
}
impl Default for TexLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: 256 << 20,
            max_images: 4096,
            max_mipmaps: 16384,
            max_dimension: 32768,
            max_pixels: 268_435_456,
            max_stored_bytes: 128 << 20,
            max_expanded_bytes: 256 << 20,
            max_json_bytes: 1 << 20,
            max_frames: 65536,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum TextureFormat {
    Unknown = u32::MAX,
    Argb8888 = 0,
    Rgb888 = 1,
    Rgb565 = 2,
    Dxt5 = 4,
    Dxt3 = 6,
    Dxt1 = 7,
    Rg88 = 8,
    R8 = 9,
    Rg1616f = 10,
    R16f = 11,
    Bc7 = 12,
    Rgba1010102 = 13,
    Rgba16161616f = 14,
    Rgb161616f = 15,
}
impl TextureFormat {
    fn from_raw(value: u32, offset: u64) -> Result<Self, ParseError> {
        Ok(match value {
            u32::MAX => Self::Unknown,
            0 => Self::Argb8888,
            1 => Self::Rgb888,
            2 => Self::Rgb565,
            4 => Self::Dxt5,
            6 => Self::Dxt3,
            7 => Self::Dxt1,
            8 => Self::Rg88,
            9 => Self::R8,
            10 => Self::Rg1616f,
            11 => Self::R16f,
            12 => Self::Bc7,
            13 => Self::Rgba1010102,
            14 => Self::Rgba16161616f,
            15 => Self::Rgb161616f,
            _ => return Err(invalid(offset)),
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexContainer {
    B1,
    B2,
    B3,
    B4,
}
/// Numeric FreeImage tags are restricted to 0..=36 by validation.
/// B4 tag 35 aliases MP4 in the legacy layout, unlike B3 tag 35 (WebP).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexEmbeddedFormat {
    Unknown,
    FreeImage(u8),
    Mp4,
}
#[derive(Debug)]
struct RawMipmap {
    width: u32,
    height: u32,
    compression: u32,
    expanded: u32,
    data: Vec<u8>,
    json: String,
    offset: u64,
}
#[derive(Debug)]
pub struct TexMipmap {
    pub width: u32,
    pub height: u32,
    /// Container-expanded bytes; may still be DXT, PNG, MP4, etc., never implied RGBA.
    pub data: Vec<u8>,
    pub json: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexAnimationVersion {
    S1,
    S2,
    S3,
}
#[derive(Debug)]
pub struct TexFrame {
    pub frame_number: u32,
    pub frametime: f32,
    pub x: f32,
    pub y: f32,
    pub width1: f32,
    pub width2: f32,
    pub height1: f32,
    pub height2: f32,
}
#[derive(Debug, Default)]
pub struct TexSpritesheet {
    pub cols: u32,
    pub rows: u32,
    pub frames: u32,
    pub duration: f32,
}
#[derive(Debug)]
pub struct TexAnimation {
    pub version: TexAnimationVersion,
    pub gif_width: u32,
    pub gif_height: u32,
    pub frames: Vec<TexFrame>,
    pub spritesheet: TexSpritesheet,
}
#[derive(Debug)]
pub struct Tex {
    pub format: TextureFormat,
    pub flags: u32,
    pub container: TexContainer,
    pub embedded_format: TexEmbeddedFormat,
    pub video_flag: bool,
    pub texture_width: u32,
    pub texture_height: u32,
    pub width: u32,
    pub height: u32,
    pub images: Vec<Vec<TexMipmap>>,
    pub animation: Option<TexAnimation>,
}
/// Bounded on-disk representation. Numeric tags are validated by `validate`.
#[derive(Debug)]
pub struct RawTex {
    offset: u64,
    format: u32,
    flags: u32,
    dimensions: [u32; 4],
    images: Vec<Vec<RawMipmap>>,
    container: TexContainer,
    fif: u32,
    video: bool,
    animation: Option<TexAnimation>,
}
fn invalid(offset: u64) -> ParseError {
    ParseError::new(offset, ErrorKind::InvalidHeader)
}
fn limit(offset: u64) -> ParseError {
    ParseError::new(offset, ErrorKind::LimitExceeded)
}
fn dimensions(w: u32, h: u32, limits: TexLimits, offset: u64) -> Result<(), ParseError> {
    if w == 0 || h == 0 {
        return Err(invalid(offset));
    }
    if w > limits.max_dimension
        || h > limits.max_dimension
        || u64::from(w) * u64::from(h) > limits.max_pixels
    {
        return Err(limit(offset));
    }
    Ok(())
}
fn reserve<T>(v: &mut Vec<T>, count: u32, offset: u64) -> Result<(), ParseError> {
    let n = usize::try_from(count).map_err(|_| ParseError::new(offset, ErrorKind::Overflow))?;
    v.try_reserve_exact(n)
        .map_err(|_| ParseError::new(offset, ErrorKind::Allocation))
}
fn magic<R: Read + Seek>(r: &mut CheckedReader<'_, '_, R>) -> Result<[u8; 9], ParseError> {
    let mut bytes = [0; 9];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}
impl RawTex {
    /// Read at the current position, bounding payloads before allocation. Trailing
    /// bytes are left unread, matching the standalone legacy container parser.
    /// `max_input_bytes` bounds the remaining source, including trailing bytes.
    pub fn parse<R: Read + Seek>(
        r: &mut CheckedReader<'_, '_, R>,
        limits: TexLimits,
    ) -> Result<Self, ParseError> {
        let offset = r.position();
        if r.length() - offset > limits.max_input_bytes {
            return Err(limit(offset));
        }
        if magic(r)? != *b"TEXV0005\0" || magic(r)? != *b"TEXI0001\0" {
            return Err(invalid(offset));
        }
        let format = r.u32()?;
        let flags = r.u32()?;
        let dims = [r.u32()?, r.u32()?, r.u32()?, r.u32()?];
        dimensions(dims[0], dims[1], limits, r.position() - 16)?;
        dimensions(dims[2], dims[3], limits, r.position() - 8)?;
        r.u32()?;
        let mut container = match &magic(r)? {
            b"TEXB0001\0" => TexContainer::B1,
            b"TEXB0002\0" => TexContainer::B2,
            b"TEXB0003\0" => TexContainer::B3,
            b"TEXB0004\0" => TexContainer::B4,
            _ => return Err(invalid(r.position() - 9)),
        };
        let count = r.u32()?;
        if count > limits.max_images {
            return Err(limit(r.position() - 4));
        }
        let fif = if matches!(container, TexContainer::B3 | TexContainer::B4) {
            r.u32()?
        } else {
            u32::MAX
        };
        let video = container == TexContainer::B4 && r.u32()? == 1;
        if container == TexContainer::B4 && fif != 35 && !(fif == u32::MAX && video) {
            container = TexContainer::B3;
        }
        r.check_available(u64::from(count) * 4)?;
        let mut images = Vec::new();
        reserve(&mut images, count, r.position())?;
        let mut mip_total = 0u64;
        let mut bytes_total = 0u64;
        let mut expanded_total = 0u64;
        let mut json_total = 0u64;
        for _ in 0..count {
            let count = r.u32()?;
            mip_total += u64::from(count);
            if mip_total > u64::from(limits.max_mipmaps) {
                return Err(limit(r.position() - 4));
            }
            let header_size = match container {
                TexContainer::B1 => 12,
                TexContainer::B4 => 33,
                _ => 20,
            };
            r.check_available(u64::from(count) * header_size)?;
            let mut mipmaps = Vec::new();
            reserve(&mut mipmaps, count, r.position())?;
            for _ in 0..count {
                let mip_offset = r.position();
                let json = if container == TexContainer::B4 {
                    r.u32()?;
                    r.u32()?;
                    let start = r.position();
                    let mut length = 0u64;
                    // First locate the terminator without allocating, then read exactly
                    // the required storage. Both passes count toward ReadBudget.
                    loop {
                        let mut byte = [0];
                        r.read_exact(&mut byte)?;
                        if byte[0] == 0 {
                            break;
                        }
                        json_total = json_total
                            .checked_add(1)
                            .ok_or_else(|| limit(r.position()))?;
                        if json_total > limits.max_json_bytes {
                            return Err(limit(r.position() - 1));
                        }
                        length += 1;
                    }
                    let end = r.position();
                    r.seek(start)?;
                    let bytes = r.bytes(length, limits.max_json_bytes)?;
                    r.seek(end)?;
                    r.u32()?;
                    String::from_utf8(bytes)
                        .map_err(|_| ParseError::new(start, ErrorKind::InvalidUtf8))?
                } else {
                    String::new()
                };
                let width = r.u32()?;
                let height = r.u32()?;
                dimensions(width, height, limits, r.position() - 8)?;
                let (compression, declared) = if container == TexContainer::B1 {
                    (0, 0)
                } else {
                    (r.u32()?, r.u32()?)
                };
                if compression > 1 || declared > i32::MAX as u32 {
                    return Err(invalid(r.position() - 8));
                }
                let size = r.u32()?;
                if size > i32::MAX as u32 {
                    return Err(invalid(r.position() - 4));
                }
                let expanded = if compression == 0 { size } else { declared };
                bytes_total = bytes_total
                    .checked_add(u64::from(size))
                    .ok_or_else(|| limit(r.position()))?;
                expanded_total = expanded_total
                    .checked_add(u64::from(expanded))
                    .ok_or_else(|| limit(r.position()))?;
                if bytes_total > limits.max_stored_bytes
                    || expanded_total > limits.max_expanded_bytes
                {
                    return Err(limit(r.position() - 4));
                }
                let data = r.bytes(u64::from(size), limits.max_stored_bytes)?;
                mipmaps.push(RawMipmap {
                    width,
                    height,
                    compression,
                    expanded,
                    data,
                    json,
                    offset: mip_offset,
                });
            }
            images.push(mipmaps);
        }
        let animation = if flags & 4 != 0 {
            Some(parse_animation(r, limits, dims[2], dims[3])?)
        } else {
            None
        };
        Ok(Self {
            offset,
            format,
            flags,
            dimensions: dims,
            images,
            container,
            fif,
            video,
            animation,
        })
    }
    /// Validate tags and expand raw LZ4 blocks. No further input bytes are charged.
    /// Cancellation is checked between mipmaps and around each bounded decode;
    /// a single LZ4 call cannot be interrupted. The caller owns returned storage.
    pub fn validate(self, budget: &ReadBudget<'_>) -> Result<Tex, ParseError> {
        budget.checkpoint(self.offset)?;
        let format = TextureFormat::from_raw(self.format, self.offset + 18)?;
        if self.flags >= 524335 {
            return Err(invalid(self.offset + 22));
        }
        let embedded_format = match self.fif {
            u32::MAX if self.container == TexContainer::B4 && self.video => TexEmbeddedFormat::Mp4,
            u32::MAX => TexEmbeddedFormat::Unknown,
            35 if self.container == TexContainer::B4 => TexEmbeddedFormat::Mp4,
            0..=36 => TexEmbeddedFormat::FreeImage(self.fif as u8),
            _ => return Err(invalid(self.offset + 59)),
        };
        if self.images.is_empty() {
            return Err(invalid(self.offset + 55));
        }
        let raw_pixels =
            embedded_format == TexEmbeddedFormat::Unknown && !self.video && self.flags & 32 == 0;
        let mut images = Vec::new();
        reserve(&mut images, self.images.len() as u32, self.offset)?;
        for image in self.images {
            if image.is_empty() {
                return Err(invalid(self.offset));
            }
            let mut mipmaps = Vec::new();
            reserve(&mut mipmaps, image.len() as u32, self.offset)?;
            for mip in image {
                budget.checkpoint(mip.offset)?;
                if raw_pixels
                    && pixel_bytes(format, mip.width, mip.height, mip.offset)?
                        != u64::from(mip.expanded)
                {
                    return Err(invalid(mip.offset));
                }
                let data = if mip.compression == 1 {
                    let size = usize::try_from(mip.expanded)
                        .map_err(|_| ParseError::new(mip.offset, ErrorKind::Overflow))?;
                    let mut output = Vec::new();
                    output
                        .try_reserve_exact(size)
                        .map_err(|_| ParseError::new(mip.offset, ErrorKind::Allocation))?;
                    output.resize(size, 0);
                    let written = lz4_flex::block::decompress_into(&mip.data, &mut output)
                        .map_err(|_| invalid(mip.offset))?;
                    if written != size {
                        return Err(invalid(mip.offset));
                    }
                    budget.checkpoint(mip.offset)?;
                    output
                } else {
                    mip.data
                };
                mipmaps.push(TexMipmap {
                    width: mip.width,
                    height: mip.height,
                    data,
                    json: mip.json,
                });
            }
            images.push(mipmaps);
        }
        budget.checkpoint(self.offset)?;
        let [texture_width, texture_height, width, height] = self.dimensions;
        Ok(Tex {
            format,
            flags: self.flags,
            container: self.container,
            embedded_format,
            video_flag: self.video,
            texture_width,
            texture_height,
            width,
            height,
            images,
            animation: self.animation,
        })
    }
}

fn float<R: Read + Seek>(r: &mut CheckedReader<'_, '_, R>) -> Result<f32, ParseError> {
    let value = f32::from_bits(r.u32()?);
    if !value.is_finite() {
        return Err(invalid(r.position() - 4));
    }
    Ok(value)
}
fn unsigned_float(value: f64, offset: u64) -> Result<u32, ParseError> {
    if !value.is_finite() || value < 0.0 || value > u32::MAX as f64 {
        return Err(invalid(offset));
    }
    Ok(value as u32)
}
fn parse_animation<R: Read + Seek>(
    r: &mut CheckedReader<'_, '_, R>,
    limits: TexLimits,
    width: u32,
    height: u32,
) -> Result<TexAnimation, ParseError> {
    let offset = r.position();
    let version = match &magic(r)? {
        b"TEXS0001\0" => TexAnimationVersion::S1,
        b"TEXS0002\0" => TexAnimationVersion::S2,
        b"TEXS0003\0" => TexAnimationVersion::S3,
        _ => return Err(invalid(offset)),
    };
    let count = r.u32()?;
    if count > limits.max_frames {
        return Err(limit(r.position() - 4));
    }
    if count == 0 && version != TexAnimationVersion::S3 {
        return Err(invalid(r.position() - 4));
    }
    let (mut gif_width, mut gif_height) = if version == TexAnimationVersion::S3 {
        (r.u32()?, r.u32()?)
    } else {
        (0, 0)
    };
    r.check_available(u64::from(count) * 32)?;
    let mut frames = Vec::new();
    reserve(&mut frames, count, r.position())?;
    for _ in 0..count {
        let frame_number = r.u32()?;
        let frametime = float(r)?;
        let (x, y, width1, width2, height2, height1) = if version == TexAnimationVersion::S1 {
            let x = r.u32()? as f32;
            let y = r.u32()? as f32;
            let width1 = r.u32()? as f32;
            r.u32()?;
            r.u32()?;
            (x, y, width1, 0.0, 0.0, r.u32()? as f32)
        } else {
            (
                float(r)?,
                float(r)?,
                float(r)?,
                float(r)?,
                float(r)?,
                float(r)?,
            )
        };
        frames.push(TexFrame {
            frame_number,
            frametime,
            x,
            y,
            width1,
            width2,
            height1,
            height2,
        });
    }
    let Some(first) = frames.first() else {
        dimensions(gif_width, gif_height, limits, offset)?;
        return Ok(TexAnimation {
            version,
            gif_width,
            gif_height,
            frames,
            spritesheet: TexSpritesheet::default(),
        });
    };
    if version != TexAnimationVersion::S3 {
        gif_width = unsigned_float(f64::from(first.width1), offset)?;
        gif_height = unsigned_float(f64::from(first.height1), offset)?;
    }
    dimensions(gif_width, gif_height, limits, offset)?;
    let mut spritesheet = TexSpritesheet::default();
    if first.width1 > 0.0 && first.height1 > 0.0 {
        let cols = unsigned_float((f64::from(width) / f64::from(first.width1)).round(), offset)?;
        let rows = unsigned_float(
            (f64::from(height) / f64::from(first.height1)).round(),
            offset,
        )?;
        // Avoid the legacy uint32 multiplication wrap and undefined float casts.
        let cells = cols
            .checked_mul(rows)
            .ok_or_else(|| ParseError::new(offset, ErrorKind::Overflow))?;
        if cols > 0 && rows > 0 && cells >= count {
            let duration = frames.iter().map(|f| f.frametime).sum::<f32>();
            if !duration.is_finite() {
                return Err(invalid(offset));
            }
            spritesheet = TexSpritesheet {
                cols,
                rows,
                frames: count,
                duration,
            };
        }
    }
    Ok(TexAnimation {
        version,
        gif_width,
        gif_height,
        frames,
        spritesheet,
    })
}

fn pixel_bytes(
    format: TextureFormat,
    width: u32,
    height: u32,
    offset: u64,
) -> Result<u64, ParseError> {
    use TextureFormat::*;
    let (width, height) = (u64::from(width), u64::from(height));
    let (units, bytes) = match format {
        Dxt1 => (width.div_ceil(4) * height.div_ceil(4), 8),
        Dxt3 | Dxt5 | Bc7 => (width.div_ceil(4) * height.div_ceil(4), 16),
        R8 => (width * height, 1),
        Rgb565 | Rg88 | R16f => (width * height, 2),
        Rgb888 => (width * height, 3),
        Argb8888 | Rg1616f | Rgba1010102 => (width * height, 4),
        Rgb161616f => (width * height, 6),
        Rgba16161616f => (width * height, 8),
        Unknown => return Err(invalid(offset)),
    };
    units
        .checked_mul(bytes)
        .ok_or_else(|| ParseError::new(offset, ErrorKind::Overflow))
}
impl Tex {
    /// Resolve the legacy frame number without using an unchecked array index.
    /// Out-of-range frame numbers select the first image, as CTexture does.
    pub fn image_for_frame(&self, frame_number: u32) -> Option<&[TexMipmap]> {
        usize::try_from(frame_number)
            .ok()
            .and_then(|i| self.images.get(i))
            .or_else(|| self.images.first())
            .map(Vec::as_slice)
    }
}
