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
        let version = match &header[..8] {
            b"MDLV0013" => MdlVersion::V13,
            b"MDLV0014" if header[8] == 0 => MdlVersion::V14,
            b"MDLV0017" if header[8] == 0 => MdlVersion::V17,
            b"MDLV0019" if header[8] == 0 => MdlVersion::V19,
            b"MDLV0021" => MdlVersion::V21,
            b"MDLV0023" => MdlVersion::V23,
            _ => return Err(c.invalid()),
        };
        let structured = matches!(version, MdlVersion::V14 | MdlVersion::V17 | MdlVersion::V19)
            || version == MdlVersion::V23 && matches!(c.bytes.get(9..13), Some([9 | 15, 0, 0, 0]));
        let (mesh_offset, vertices, indices, skeleton, material_reference) = if structured {
            let (offset, vertices, indices, material_reference) = c.structured_mesh(version)?;
            let skeleton = match c.bytes.get(c.pos..) {
                Some([] | [0]) => None,
                Some(tail) if version == MdlVersion::V23 && tail == [0; 7] => None,
                Some(tail) if tail.starts_with(b"MDLS") => Some(c.pos),
                _ => return Err(c.invalid()),
            };
            (
                offset,
                vertices,
                indices,
                skeleton,
                Some(material_reference),
            )
        } else {
            let (stride, skin) = if version == MdlVersion::V13 {
                (52, 12)
            } else {
                (80, 40)
            };
            let skeleton = c.find(9, b"MDLS")?;
            let (offset, vertices, indices) =
                c.mesh(skeleton.unwrap_or(c.bytes.len()), stride, skin)?;
            (offset, vertices, indices, skeleton, None)
        };
        let mut rig = Rig::default();
        let mut rig_diagnostic = None;
        if let Some(offset) = skeleton {
            c.pos = offset;
            match c.rig(&vertices, structured) {
                Ok(Some(parsed)) => rig = parsed,
                Ok(None) => {}
                Err(e) if !structured && e.kind == ErrorKind::InvalidHeader => {
                    rig_diagnostic = Some(e)
                }
                Err(e) => return Err(e),
            }
        }
        budget.checkpoint(self.offset)?;
        let decode_output_bytes = c.output;
        Ok(Mdl {
            version,
            mesh_offset: self.offset + mesh_offset as u64,
            material_reference,
            source: self,
            vertices,
            indices,
            bones: rig.bones,
            bone_lengths: rig.bone_lengths,
            bone_directions: rig.bone_directions,
            auxiliary_elements: rig.auxiliary_elements,
            ik_groups: rig.ik_groups,
            clips: rig.clips,
            rig_diagnostic,
            decode_output_bytes,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdlVersion {
    V13,
    V14,
    V17,
    V19,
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
    /// Optional local reference matrix in the MDLS0002 tail.
    pub reference_local: Option<[f32; 16]>,
    pub inverse_bind_world: [f32; 16],
    /// Absolute byte ranges into the retained source (NUL excluded).
    pub name: Range<u64>,
    /// MDLS2–4 metadata excludes its NUL; MDLS1 retains the opaque separator byte.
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
pub struct MdlClipMarker {
    pub position: f32,
    /// NUL-terminated string in the source, excluding its terminator.
    pub name: Range<u64>,
}

#[derive(Debug)]
pub struct MdlAuxiliaryTrack {
    pub flags: u32,
    /// Absolute byte range of the packed 36-byte keys in the source.
    pub frame_bytes: Range<u64>,
    pub frames: Vec<MdlFrame>,
}

#[derive(Debug)]
pub struct MdlAuxiliaryElement {
    /// Absolute byte range in the retained source, excluding the terminator.
    pub name: Range<u64>,
    /// Reference key used to index the map selected by `kind`.
    pub reference_key: u32,
    /// Selects which reference map receives this element.
    pub kind: u32,
    pub bind_local: [f32; 16],
}

#[derive(Debug)]
pub struct MdlIkGroup {
    pub root_bone: u32,
    pub auxiliary_indices: Vec<u32>,
    pub subgroups: Vec<MdlIkSubgroup>,
}

#[derive(Debug)]
pub struct MdlIkSubgroup {
    pub bone: u32,
    pub rules: Vec<MdlIkRule>,
}

#[derive(Debug)]
pub struct MdlIkRule {
    pub reference_key: u32,
    pub flags: u32,
    /// Threshold for the chain extension branch.
    pub reach: f32,
    /// Lower bound on the distance from the subgroup bone to its target.
    pub minimum_distance: f32,
    pub chain: Vec<u32>,
}

#[derive(Debug)]
pub struct MdlBoneDirection {
    pub target_bone: u32,
    pub direction: [f32; 3],
}

#[derive(Debug)]
pub struct MdlClip {
    pub id: u32,
    pub fps: f32,
    pub looped: bool,
    pub tracks: Vec<Vec<MdlFrame>>,
    pub markers: Vec<MdlClipMarker>,
    pub auxiliary_tracks: Vec<MdlAuxiliaryTrack>,
}
#[derive(Debug)]
pub struct Mdl {
    source: RawMdl,
    material_reference: Option<Range<u64>>,
    decode_output_bytes: u64,
    pub version: MdlVersion,
    pub mesh_offset: u64,
    pub vertices: Vec<MdlVertex>,
    pub indices: Vec<u16>,
    pub bones: Vec<MdlBone>,
    /// Authored MDLS length table in bone-index order. Some models omit it.
    pub bone_lengths: Vec<f32>,
    /// Direction records grouped by their source bone, in authored order.
    pub bone_directions: Vec<Vec<MdlBoneDirection>>,
    pub auxiliary_elements: Vec<MdlAuxiliaryElement>,
    pub ik_groups: Vec<MdlIkGroup>,
    pub clips: Vec<MdlClip>,
    /// Semantic invalidity of an optional rig. Bounds/resources/cancellation are errors.
    pub rig_diagnostic: Option<ParseError>,
}
impl Mdl {
    pub fn source(&self) -> &RawMdl {
        &self.source
    }
    pub fn material_reference(&self, budget: &ReadBudget<'_>) -> Result<&str, ParseError> {
        if let Some(range) = &self.material_reference {
            budget.checkpoint(range.start)?;
            let start = (range.start - self.source.offset) as usize;
            let end = (range.end - self.source.offset) as usize;
            return std::str::from_utf8(&self.source.bytes[start..end])
                .map_err(|_| ParseError::new(range.start, ErrorKind::InvalidHeader));
        }
        let mut cursor = Cursor {
            bytes: &self.source.bytes,
            pos: 0,
            base: self.source.offset,
            budget,
            limits: self.source.limits,
            output: 0,
            frames: 0,
            scan_work: 0,
        };
        cursor.take(9)?;
        cursor.u32()?;
        if cursor.u32()? != 1 || cursor.u32()? != 1 {
            return Err(cursor.invalid());
        }
        let range = cursor.string()?;
        let start = (range.start - self.source.offset) as usize;
        let end = (range.end - self.source.offset) as usize;
        std::str::from_utf8(&self.source.bytes[start..end]).map_err(|_| cursor.invalid())
    }
    pub(crate) fn marker_payload(&self, marker: &MdlClipMarker) -> Option<&[u8]> {
        let start = usize::try_from(marker.name.start.checked_sub(self.source.offset())?).ok()?;
        let end = usize::try_from(marker.name.end.checked_sub(self.source.offset())?).ok()?;
        self.source.bytes().get(start..end)
    }
    pub(super) fn decode_output_bytes(&self) -> u64 {
        self.decode_output_bytes
    }
}
#[derive(Default)]
struct Rig {
    bones: Vec<MdlBone>,
    bone_lengths: Vec<f32>,
    bone_directions: Vec<Vec<MdlBoneDirection>>,
    auxiliary_elements: Vec<MdlAuxiliaryElement>,
    ik_groups: Vec<MdlIkGroup>,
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
    fn u16(&mut self) -> Result<u16, ParseError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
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
            let vertices = self.vertices(start, count, stride, Some(skin))?;
            self.pos = index_start;
            let indices = self.indices(ib, count)?;
            return Ok((offset, vertices, indices));
        }
        Err(self.invalid())
    }

    fn structured_mesh(
        &mut self,
        version: MdlVersion,
    ) -> Result<(usize, Vec<MdlVertex>, Vec<u16>, Range<u64>), ParseError> {
        let early_mask = self.u32()?; // Earlier mask. The mask on the vertex record determines its layout.
        let materials = self.u32()?;
        let meshes = self.u32()?;
        if materials != 1 || meshes != 1 {
            return Err(self.invalid());
        }
        let material_reference = self.string()?;
        let flags = self.u32()?;
        let (offset, stride, skin) = if version == MdlVersion::V14 {
            if flags != 0 || early_mask != 0x0180_0009 {
                return Err(self.invalid());
            }
            (self.pos, 52, Some(12))
        } else {
            if flags & 2 != 0 {
                self.u32()?;
            }
            self.floats::<6>()?;
            let offset = self.pos;
            // Widths and field offsets for the observed masks come from build 26168761.
            let (stride, skin) = match self.u32()? {
                0x0000_000f => (48, None),
                0x0180_000f => (80, Some(40)),
                _ => return Err(self.invalid()),
            };
            (offset, stride, skin)
        };
        let len = self.u32()? as usize;
        if len == 0 || len % stride != 0 {
            return Err(self.invalid());
        }
        let start = self.pos;
        self.take(len)?;
        let index_bytes = self.u32()? as usize;
        let indices = self.indices(index_bytes, len / stride)?;
        let end = self.pos;
        let vertices = self.vertices(start, len / stride, stride, skin)?;
        self.pos = end;
        Ok((offset, vertices, indices, material_reference))
    }

    fn vertices(
        &mut self,
        start: usize,
        count: usize,
        stride: usize,
        skin: Option<usize>,
    ) -> Result<Vec<MdlVertex>, ParseError> {
        if count > self.limits.max_vertices as usize {
            return Err(self.error(ErrorKind::LimitExceeded));
        }
        let mut vertices = self.allocate(count)?;
        for i in 0..count {
            let vertex = start + i * stride;
            self.pos = vertex;
            let position = self.floats()?;
            let (bones, weights) = if let Some(skin) = skin {
                self.pos = vertex + skin;
                let bones = [self.u32()?, self.u32()?, self.u32()?, self.u32()?];
                let weights = self.floats::<4>()?;
                if weights.iter().any(|w| *w < 0.) {
                    return Err(self.invalid());
                }
                (bones, weights)
            } else {
                self.pos = vertex + stride - 8;
                ([0; 4], [0.; 4])
            };
            let uv = self.floats()?;
            vertices.push(MdlVertex {
                position,
                uv,
                bones,
                weights,
            });
        }
        Ok(vertices)
    }

    fn indices(&mut self, len: usize, vertices: usize) -> Result<Vec<u16>, ParseError> {
        if len == 0 || len % 6 != 0 {
            return Err(self.invalid());
        }
        if len > self.bytes.len() - self.pos {
            return Err(self.error(ErrorKind::OutOfBounds));
        }
        if len / 2 > self.limits.max_indices as usize {
            return Err(self.error(ErrorKind::LimitExceeded));
        }
        let mut indices = self.allocate(len / 2)?;
        for _ in 0..len / 2 {
            let index = self.u16()?;
            if usize::from(index) >= vertices {
                return Err(self.invalid());
            }
            indices.push(index);
        }
        Ok(indices)
    }

    fn rig(&mut self, vertices: &[MdlVertex], structured: bool) -> Result<Option<Rig>, ParseError> {
        let marker = self.take(9)?;
        let skeleton_version = match (structured, &marker[..8]) {
            (false, b"MDLS0001") => 1,
            (true, b"MDLS0002") if marker[8] == 0 => 2,
            (false, b"MDLS0003") => 3,
            (false, b"MDLS0004") if marker[8] == 0 => 4,
            _ => return Err(self.invalid()),
        };
        let skeleton_end = self.u32()? as usize;
        let file = self.bytes;
        let bounded_skeleton = structured || skeleton_version == 4;
        if bounded_skeleton {
            self.bound_section(skeleton_end)?;
        }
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
            let metadata = if skeleton_version >= 2 {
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
                reference_local: None,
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
        let mut auxiliary_elements = Vec::new();
        let mut bone_lengths = Vec::new();
        let mut bone_directions = Vec::new();
        let mut ik_groups = Vec::new();
        let animation = if bounded_skeleton {
            if skeleton_version == 2 {
                self.skeleton_v2_tail(&mut bones)?;
            } else {
                let auxiliary_count = self.u16()? as usize;
                if auxiliary_count > (self.bytes.len() - self.pos) / 73 {
                    return Err(self.error(ErrorKind::OutOfBounds));
                }
                auxiliary_elements = self.allocate(auxiliary_count)?;
                for _ in 0..auxiliary_count {
                    self.check()?;
                    auxiliary_elements.push(MdlAuxiliaryElement {
                        name: self.string()?,
                        reference_key: self.u32()?,
                        kind: self.u32()?,
                        bind_local: self.floats()?,
                    });
                }
                self.skip_skeleton_links(count, auxiliary_count)?;
                bone_lengths = self.skeleton_bone_lengths()?;
                bone_directions = self.skeleton_bone_directions(bone_lengths.len())?;
                ik_groups = self.skeleton_ik_groups(count, auxiliary_count)?;
                // Later metadata ends at the section offset before MDLA.
                self.take(skeleton_end - self.pos)?;
            }
            if self.pos != skeleton_end {
                return Err(self.invalid());
            }
            self.bytes = file;
            match file.get(self.pos..) {
                Some([] | [0]) => None,
                _ => Some(self.pos),
            }
        } else {
            self.find(self.pos, b"MDLA")?
        };
        let Some(anim) = animation else {
            if skeleton_version != 4 {
                return Ok(None);
            }
            return Ok(Some(Rig {
                bones,
                bone_lengths,
                bone_directions,
                auxiliary_elements,
                ik_groups,
                clips: Vec::new(),
            }));
        };
        self.pos = anim;
        let marker = self.take(9)?;
        let animation_version = match (structured, &marker[..8]) {
            (false, b"MDLA0001") if !bounded_skeleton => 1,
            (true, b"MDLA0002") if marker[8] == 0 => 2,
            (true, b"MDLA0005") if marker[8] == 0 => 5,
            (false, b"MDLA0006") => 6,
            _ => return Err(self.invalid()),
        };
        let animation_end = self.u32()? as usize;
        let bounded_animation = structured || (animation_version == 6 && animation_end != 0);
        if bounded_skeleton && animation_end == 0 {
            return Err(self.invalid());
        }
        if bounded_animation {
            self.bound_section(animation_end)?;
        }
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
            let last_frame = self.u32()?;
            let flags = self.u32()?;
            if bounded_animation && flags != 0 {
                return Err(self.invalid());
            }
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
                if bounded_animation && n as u64 != u64::from(last_frame) + 1 {
                    return Err(self.invalid());
                }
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
            let mut auxiliary_tracks = self.allocate(auxiliary_elements.len())?;
            for _ in 0..auxiliary_elements.len() {
                let flags = self.u32()?;
                let len = self.u32()? as usize;
                let start = self.base + self.pos as u64;
                if len % 36 != 0 || len as u64 / 36 != u64::from(last_frame) + 1 {
                    return Err(self.invalid());
                }
                if len > self.bytes.len() - self.pos {
                    return Err(self.error(ErrorKind::OutOfBounds));
                }
                self.frames += (len / 36) as u64;
                if self.frames > u64::from(self.limits.max_frames) {
                    return Err(self.error(ErrorKind::LimitExceeded));
                }
                let mut frames = self.allocate(len / 36)?;
                for _ in 0..len / 36 {
                    frames.push(MdlFrame {
                        position: self.floats()?,
                        rotation: self.floats()?,
                        scale: self.floats()?,
                    });
                }
                auxiliary_tracks.push(MdlAuxiliaryTrack {
                    flags,
                    frame_bytes: start..self.base + self.pos as u64,
                    frames,
                });
            }
            let remaining = self.bytes.len() - self.pos;
            let trailer_present = match animation_version {
                1 => i + 1 < clips_count || remaining >= 4,
                _ => bounded_animation || i + 1 < clips_count || remaining >= 35,
            };
            let markers = if trailer_present {
                self.animation_tail(animation_version)?
            } else {
                Vec::new()
            };
            let n = tracks[0].len();
            if n > 0 && tracks.iter().all(|t| t.len() == n) {
                clips.push(MdlClip {
                    id,
                    fps,
                    looped,
                    tracks,
                    markers,
                    auxiliary_tracks,
                });
            }
        }
        if (bounded_animation && self.pos != animation_end)
            || (structured && file.get(self.pos..) != Some(&[0]))
        {
            return Err(self.invalid());
        }
        Ok(Some(Rig {
            bones,
            bone_lengths,
            bone_directions,
            auxiliary_elements,
            ik_groups,
            clips,
        }))
    }

    fn bound_section(&mut self, end: usize) -> Result<(), ParseError> {
        self.bytes = self
            .bytes
            .get(..end)
            .filter(|_| end >= self.pos)
            .ok_or_else(|| self.error(ErrorKind::OutOfBounds))?;
        Ok(())
    }

    fn skip_skeleton_links(&mut self, bones: usize, auxiliary: usize) -> Result<(), ParseError> {
        if self.take(1)?[0] != 0 {
            self.take((bones + auxiliary) * 64)?;
        }
        let links = self.u32()?;
        for _ in 0..links {
            self.check()?;
            self.take(12)?;
            if self.u32()? & 2 != 0 {
                self.take(8)?;
            }
        }
        Ok(())
    }

    fn skeleton_bone_lengths(&mut self) -> Result<Vec<f32>, ParseError> {
        let rows = self.u16()? as usize;
        if rows > (self.bytes.len() - self.pos) / 6 {
            return Err(self.error(ErrorKind::OutOfBounds));
        }
        let mut lengths = self.allocate(rows)?;
        for _ in 0..rows {
            self.check()?;
            lengths.push(self.float()?);
        }
        Ok(lengths)
    }

    fn skeleton_bone_directions(
        &mut self,
        rows: usize,
    ) -> Result<Vec<Vec<MdlBoneDirection>>, ParseError> {
        let mut directions = self.allocate(rows)?;
        for _ in 0..rows {
            self.check()?;
            let items = self.u16()? as usize;
            if items > (self.bytes.len() - self.pos) / 16 {
                return Err(self.error(ErrorKind::OutOfBounds));
            }
            let mut row = self.allocate(items)?;
            for _ in 0..items {
                self.check()?;
                row.push(MdlBoneDirection {
                    target_bone: self.u32()?,
                    direction: self.floats()?,
                });
            }
            directions.push(row);
        }
        Ok(directions)
    }

    fn skeleton_ik_groups(
        &mut self,
        bones: usize,
        auxiliary: usize,
    ) -> Result<Vec<MdlIkGroup>, ParseError> {
        let groups = self.u16()? as usize;
        if groups > (self.bytes.len() - self.pos) / 10 {
            return Err(self.error(ErrorKind::OutOfBounds));
        }
        let mut result = self.allocate(groups)?;
        for _ in 0..groups {
            self.check()?;
            let root_bone = self.index(bones)?;
            let auxiliary_count = self.u32()? as usize;
            let auxiliary_indices = self.index_list(auxiliary_count, auxiliary)?;
            let subgroup_count = self.u16()? as usize;
            if subgroup_count > (self.bytes.len() - self.pos) / 6 {
                return Err(self.error(ErrorKind::OutOfBounds));
            }
            let mut subgroups = self.allocate(subgroup_count)?;
            for _ in 0..subgroup_count {
                self.check()?;
                let bone = self.index(bones)?;
                let rule_count = self.u16()? as usize;
                if rule_count > (self.bytes.len() - self.pos) / 18 {
                    return Err(self.error(ErrorKind::OutOfBounds));
                }
                let mut rules = self.allocate(rule_count)?;
                for _ in 0..rule_count {
                    self.check()?;
                    let reference_key = self.u32()?;
                    let flags = self.u32()?;
                    let [reach, minimum_distance] = self.floats()?;
                    let chain_count = self.u16()? as usize;
                    let chain = self.index_list(chain_count, bones)?;
                    rules.push(MdlIkRule {
                        reference_key,
                        flags,
                        reach,
                        minimum_distance,
                        chain,
                    });
                }
                subgroups.push(MdlIkSubgroup { bone, rules });
            }
            result.push(MdlIkGroup {
                root_bone,
                auxiliary_indices,
                subgroups,
            });
        }
        Ok(result)
    }

    fn index(&mut self, count: usize) -> Result<u32, ParseError> {
        let index = self.u32()?;
        if index as usize >= count {
            return Err(self.invalid());
        }
        Ok(index)
    }

    fn index_list(&mut self, length: usize, count: usize) -> Result<Vec<u32>, ParseError> {
        if length > (self.bytes.len() - self.pos) / 4 {
            return Err(self.error(ErrorKind::OutOfBounds));
        }
        let mut indices = self.allocate(length)?;
        for _ in 0..length {
            self.check()?;
            indices.push(self.index(count)?);
        }
        Ok(indices)
    }

    fn skeleton_v2_tail(&mut self, bones: &mut [MdlBone]) -> Result<(), ParseError> {
        if self.u16()? != 0 {
            return Err(self.invalid());
        }
        if self.take(1)?[0] != 0 {
            for bone in bones.iter_mut() {
                self.check()?;
                let reference = self.floats::<16>()?;
                if reference.iter().any(|value| !value.is_finite()) {
                    return Err(self.invalid());
                }
                bone.reference_local = Some(reference);
            }
        }
        if self.u32()? != 0 || self.u16()? != 0 || self.u16()? != 0 {
            return Err(self.invalid());
        }
        if self.take(1)?[0] != 0 {
            self.take(bones.len() * 76)?;
        }
        if self.take(1)?[0] != 0 {
            self.take(bones.len() * 4)?;
        }
        Ok(())
    }

    fn animation_tail(&mut self, version: u8) -> Result<Vec<MdlClipMarker>, ParseError> {
        if version >= 5 {
            if self.u32()? != 0 || self.take(1)?[0] != 0 || self.take(1)?[0] != 0 {
                return Err(self.invalid());
            }
            self.floats::<6>()?;
        }
        if version >= 6 && self.take(1)?[0] != 0 {
            return Err(self.invalid());
        }
        let count = self.u32()? as usize;
        if count > (self.bytes.len() - self.pos) / 5 {
            return Err(self.error(ErrorKind::OutOfBounds));
        }
        let mut markers = self.allocate(count)?;
        for _ in 0..count {
            markers.push(MdlClipMarker {
                position: self.float()?,
                name: self.string()?,
            });
        }
        Ok(markers)
    }
}
