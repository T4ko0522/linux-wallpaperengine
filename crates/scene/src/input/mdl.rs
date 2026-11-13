//! Known puppet MDL inputs, without animation evaluation or graphics resources.
use super::{CheckedReader, ErrorKind, ParseError, ReadBudget};
use glam::Mat4;
use std::{
    io::{Read, Seek},
    mem::size_of,
    ops::Range,
};

#[derive(Debug, Clone, Copy)]
pub struct MdlLimits {
    pub max_input_bytes: u64,
    /// Conservative cumulative output allocation requests, separate from input reads.
    pub max_output_bytes: u64,
    pub max_vertices: u32,
    pub max_indices: u32,
    /// Total frames across all tracks and clips, including discarded clips.
    pub max_frames: u32,
    pub max_string_bytes: u32,
    /// Bounds candidate scanning and repeated index checks on adversarial prefixes.
    pub max_scan_work: u64,
}
impl Default for MdlLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: 64 << 20,
            max_output_bytes: 128 << 20,
            max_vertices: 65536,
            max_indices: 3_000_000,
            max_frames: 1_000_000,
            max_string_bytes: 1 << 20,
            max_scan_work: 128 << 20,
        }
    }
}
#[derive(Debug)]
pub struct RawMdl {
    bytes: Vec<u8>,
    offset: u64,
    limits: MdlLimits,
}
impl RawMdl {
    /// Reads the remaining standalone file exactly once. Opaque fields, padding and
    /// trailing bytes remain available verbatim; no native-endian struct casts.
    pub fn parse<R: Read + Seek>(
        r: &mut CheckedReader<'_, '_, R>,
        limits: MdlLimits,
    ) -> Result<Self, ParseError> {
        let offset = r.position();
        let bytes = r.bytes(r.length() - offset, limits.max_input_bytes)?;
        Ok(Self {
            bytes,
            offset,
            limits,
        })
    }
    /// Use bytes already read and charged by the asset source.
    pub(super) fn from_read(
        bytes: Vec<u8>,
        limits: MdlLimits,
        budget: &ReadBudget<'_>,
    ) -> Result<Self, ParseError> {
        budget.checkpoint(0)?;
        if bytes.len() as u64 > limits.max_input_bytes {
            return Err(ParseError::new(0, ErrorKind::LimitExceeded));
        }
        Ok(Self {
            bytes,
            offset: 0,
            limits,
        })
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn offset(&self) -> u64 {
        self.offset
    }
    pub fn validate(self, budget: &ReadBudget<'_>) -> Result<Mdl, ParseError> {
        let mut c = Cursor {
            bytes: &self.bytes,
            pos: 0,
            base: self.offset,
            budget,
            limits: self.limits,
            output: 0,
            frames: 0,
            scan_work: 0,
        };
        let header = c.take(9)?;
        let (version, stride, skin) = match &header[..8] {
            b"MDLV0013" => (MdlVersion::V13, 52, 12),
            b"MDLV0021" => (MdlVersion::V21, 80, 40),
            b"MDLV0023" => (MdlVersion::V23, 80, 40),
            _ => return Err(c.invalid()),
        };
        let skeleton = c.find(9, b"MDLS")?;
        let end = skeleton.unwrap_or(c.bytes.len());
        let (mesh_offset, vertices, indices) = c.mesh(end, stride, skin)?;
        let mut rig = Rig::default();
        let mut rig_diagnostic = None;
        if let Some(offset) = skeleton {
            c.pos = offset;
            match c.rig(&vertices) {
                Ok(Some(parsed)) => rig = parsed,
                Ok(None) => {}
                Err(e) if e.kind == ErrorKind::InvalidHeader => rig_diagnostic = Some(e),
                Err(e) => return Err(e),
            }
        }
        budget.checkpoint(self.offset)?;
        let decode_output_bytes = c.output;
        Ok(Mdl {
            version,
            mesh_offset: self.offset + mesh_offset as u64,
            source: self,
            vertices,
            indices,
            bones: rig.bones,
            clips: rig.clips,
            rig_diagnostic,
            decode_output_bytes,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdlVersion {
    V13,
    V21,
    V23,
}
#[derive(Debug)]
pub struct MdlVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub bones: [u32; 4],
    pub weights: [f32; 4],
}
#[derive(Debug)]
pub struct MdlBone {
    pub parent: i32,
    pub bind_local: [f32; 16],
    pub inverse_bind_world: [f32; 16],
    /// Absolute byte ranges into the retained source (NUL excluded).
    pub name: Range<u64>,
    /// MDLS3 metadata excludes its NUL; MDLS1 retains the opaque separator byte.
    pub metadata: Range<u64>,
    pub flags: u32,
}
#[derive(Debug)]
pub struct MdlFrame {
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}
#[derive(Debug)]
pub struct MdlClip {
    pub id: u32,
    pub fps: f32,
    pub looped: bool,
    pub tracks: Vec<Vec<MdlFrame>>,
}
#[derive(Debug)]
pub struct Mdl {
    source: RawMdl,
    decode_output_bytes: u64,
    pub version: MdlVersion,
    pub mesh_offset: u64,
    pub vertices: Vec<MdlVertex>,
    pub indices: Vec<u16>,
    pub bones: Vec<MdlBone>,
    pub clips: Vec<MdlClip>,
    /// Semantic invalidity of an optional rig. Bounds/resources/cancellation are errors.
    pub rig_diagnostic: Option<ParseError>,
}
impl Mdl {
    pub fn source(&self) -> &RawMdl {
        &self.source
    }
    pub(super) fn decode_output_bytes(&self) -> u64 {
        self.decode_output_bytes
    }
}
#[derive(Default)]
struct Rig {
    bones: Vec<MdlBone>,
    clips: Vec<MdlClip>,
}
struct Cursor<'a, 'b> {
    bytes: &'a [u8],
    pos: usize,
    base: u64,
    budget: &'a ReadBudget<'b>,
    limits: MdlLimits,
    output: u64,
    frames: u64,
    scan_work: u64,
}
impl Cursor<'_, '_> {
    fn error(&self, kind: ErrorKind) -> ParseError {
        ParseError::new(self.base + self.pos as u64, kind)
    }
    fn invalid(&self) -> ParseError {
        self.error(ErrorKind::InvalidHeader)
    }
    fn check(&self) -> Result<(), ParseError> {
        self.budget.checkpoint(self.base + self.pos as u64)
    }
    fn take(&mut self, n: usize) -> Result<&[u8], ParseError> {
        self.check()?;
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| self.error(ErrorKind::Overflow))?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| self.error(ErrorKind::OutOfBounds))?;
        self.pos = end;
        Ok(slice)
    }
    fn u32(&mut self) -> Result<u32, ParseError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn float(&mut self) -> Result<f32, ParseError> {
        let v = f32::from_bits(self.u32()?);
        if !v.is_finite() {
            return Err(self.invalid());
        }
        Ok(v)
    }
    fn floats<const N: usize>(&mut self) -> Result<[f32; N], ParseError> {
        let mut v = [0.; N];
        for n in &mut v {
            *n = self.float()?;
        }
        Ok(v)
    }
    fn allocate<T>(&mut self, count: usize) -> Result<Vec<T>, ParseError> {
        let n = (count as u64)
            .checked_mul(size_of::<T>() as u64)
            .ok_or_else(|| self.error(ErrorKind::Overflow))?;
        self.output = self
            .output
            .checked_add(n)
            .ok_or_else(|| self.error(ErrorKind::Overflow))?;
        if self.output > self.limits.max_output_bytes {
            return Err(self.error(ErrorKind::LimitExceeded));
        }
        let mut v = Vec::new();
        v.try_reserve_exact(count)
            .map_err(|_| self.error(ErrorKind::Allocation))?;
        Ok(v)
    }
    fn work(&mut self, position: usize) -> Result<(), ParseError> {
        self.budget.checkpoint(self.base + position as u64)?;
        self.scan_work += 1;
        if self.scan_work > self.limits.max_scan_work {
            return Err(ParseError::new(
                self.base + position as u64,
                ErrorKind::LimitExceeded,
            ));
        }
        Ok(())
    }
    fn find(&mut self, start: usize, marker: &[u8]) -> Result<Option<usize>, ParseError> {
        for i in start..self.bytes.len().saturating_sub(marker.len() - 1) {
            self.work(i)?;
            if &self.bytes[i..i + marker.len()] == marker {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }
    fn string(&mut self) -> Result<Range<u64>, ParseError> {
        let start = self.pos;
        loop {
            let pos = self.pos;
            if self.take(1)?[0] == 0 {
                return Ok(self.base + start as u64..self.base + pos as u64);
            }
            if self.pos - start > self.limits.max_string_bytes as usize {
                return Err(self.error(ErrorKind::LimitExceeded));
            }
        }
    }
    fn mesh(
        &mut self,
        end: usize,
        stride: usize,
        skin: usize,
    ) -> Result<(usize, Vec<MdlVertex>, Vec<u16>), ParseError> {
        for offset in 9..end.saturating_sub(12) {
            self.pos = offset;
            self.work(offset)?;
            self.u32()?;
            let vb = self.u32()? as usize;
            if vb == 0 || vb % stride != 0 || vb > end - self.pos - 4 {
                continue;
            }
            let start = self.pos;
            self.pos += vb;
            let ib = self.u32()? as usize;
            if ib == 0 || ib % 6 != 0 || ib > end - self.pos {
                continue;
            }
            let index_start = self.pos;
            let count = vb / stride;
            let mut valid = true;
            for i in (index_start..index_start + ib).step_by(2) {
                self.work(i)?;
                if u16::from_le_bytes([self.bytes[i], self.bytes[i + 1]]) as usize >= count {
                    valid = false;
                    break;
                }
            }
            if !valid {
                continue;
            }
            if count > self.limits.max_vertices as usize
                || ib / 2 > self.limits.max_indices as usize
            {
                return Err(self.error(ErrorKind::LimitExceeded));
            }
            let mut vertices = self.allocate(count)?;
            let mut indices = self.allocate(ib / 2)?;
            for i in 0..count {
                self.pos = start + i * stride;
                let position = self.floats()?;
                self.pos = start + i * stride + skin;
                let bones = [self.u32()?, self.u32()?, self.u32()?, self.u32()?];
                let weights = self.floats::<4>()?;
                if weights.iter().any(|w| *w < 0.) {
                    return Err(self.invalid());
                }
                let uv = self.floats()?;
                vertices.push(MdlVertex {
                    position,
                    uv,
                    bones,
                    weights,
                });
            }
            self.pos = index_start;
            for _ in 0..ib / 2 {
                indices.push(u16::from_le_bytes(self.take(2)?.try_into().unwrap()));
            }
            return Ok((offset, vertices, indices));
        }
        Err(self.invalid())
    }
    fn rig(&mut self, vertices: &[MdlVertex]) -> Result<Option<Rig>, ParseError> {
        let marker = self.take(9)?;
        let metadata = match &marker[..8] {
            b"MDLS0001" => false,
            b"MDLS0003" => true,
            _ => return Err(self.invalid()),
        };
        self.u32()?;
        let count = self.u32()? as usize;
        if count == 0 || count > 256 {
            return Err(self.invalid());
        }
        // Every bone needs at least name NUL, flags, parent, matrix length, matrix, separator.
        if count > (self.bytes.len() - self.pos) / 78 {
            return Err(self.error(ErrorKind::OutOfBounds));
        }
        let mut bones = self.allocate::<MdlBone>(count)?;
        let mut world = [Mat4::IDENTITY; 256];
        for i in 0..count {
            let name = self.string()?;
            let flags = self.u32()?;
            let parent = self.u32()? as i32;
            let matrix_bytes = self.u32()? as usize;
            if matrix_bytes > self.bytes.len() - self.pos {
                return Err(self.error(ErrorKind::OutOfBounds));
            }
            if parent < -1 || parent >= i as i32 || matrix_bytes != 64 {
                return Err(self.invalid());
            }
            let bind_local = self.floats::<16>()?;
            let metadata = if metadata {
                self.string()?
            } else {
                let p = self.base + self.pos as u64;
                self.take(1)?;
                p..p + 1
            };
            let local = Mat4::from_cols_array(&bind_local);
            world[i] = if parent < 0 {
                local
            } else {
                world[parent as usize] * local
            };
            let determinant = world[i].determinant();
            if !world[i].is_finite() || !determinant.is_finite() || determinant == 0. {
                return Err(self.invalid());
            }
            let inverse = world[i].inverse();
            if !inverse.is_finite() {
                return Err(self.invalid());
            }
            bones.push(MdlBone {
                parent,
                bind_local,
                inverse_bind_world: inverse.to_cols_array(),
                name,
                metadata,
                flags,
            });
        }
        for v in vertices {
            self.check()?;
            for i in 0..4 {
                if v.weights[i] != 0. && v.bones[i] as usize >= count {
                    return Err(self.invalid());
                }
            }
        }
        let Some(anim) = self.find(self.pos, b"MDLA")? else {
            return Ok(None);
        };
        self.pos = anim;
        let marker = self.take(9)?;
        let padding = match &marker[..8] {
            b"MDLA0001" => 4,
            b"MDLA0006" => 35,
            _ => return Err(self.invalid()),
        };
        self.u32()?;
        let clips_count = self.u32()? as usize;
        if clips_count > 64 {
            return Err(self.invalid());
        }
        // id/flags/name/mode/fps/last/unknown/count, plus each empty track header.
        if clips_count > (self.bytes.len() - self.pos) / (26 + count * 8) {
            return Err(self.error(ErrorKind::OutOfBounds));
        }
        let mut clips = self.allocate(clips_count)?;
        for i in 0..clips_count {
            let id = self.u32()?;
            self.u32()?;
            self.string()?;
            let mode = self.string()?;
            let looped = &self.bytes
                [(mode.start - self.base) as usize..(mode.end - self.base) as usize]
                == b"loop";
            let fps = self.float()?;
            let fps = if fps > 0. { fps } else { 30. };
            self.u32()?;
            self.u32()?;
            if self.u32()? as usize != count {
                return Err(self.invalid());
            }
            if count > (self.bytes.len() - self.pos) / 8 {
                return Err(self.error(ErrorKind::OutOfBounds));
            }
            let mut tracks = self.allocate(count)?;
            for _ in 0..count {
                self.u32()?;
                let len = self.u32()? as usize;
                if len > self.bytes.len() - self.pos {
                    return Err(self.error(ErrorKind::OutOfBounds));
                }
                if len % 36 != 0 {
                    return Err(self.invalid());
                }
                let n = len / 36;
                self.frames += n as u64;
                if self.frames > self.limits.max_frames as u64 {
                    return Err(self.error(ErrorKind::LimitExceeded));
                }
                let mut frames = self.allocate(n)?;
                for _ in 0..n {
                    frames.push(MdlFrame {
                        position: self.floats()?,
                        rotation: self.floats()?,
                        scale: self.floats()?,
                    });
                }
                tracks.push(frames);
            }
            let n = tracks[0].len();
            if n > 0 && tracks.iter().all(|t| t.len() == n) {
                clips.push(MdlClip {
                    id,
                    fps,
                    looped,
                    tracks,
                });
            }
            if i + 1 < clips_count {
                self.take(padding)?;
            }
        }
        Ok(Some(Rig { bones, clips }))
    }
}
