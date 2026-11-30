//! Versioned CPU evaluation layout and frame packets. All fields use little endian.
use super::puppet::PuppetPositions;
use super::{
    AnimationLayerSnapshot, EvaluatedFrame, FrameEvaluationError, FrameKey, FrameObjectInput,
    FrameObjectOutput, FrameSnapshot, LocalObjectSnapshot, ObjectTrackInput,
    ResolvedObjectSnapshot, SceneFrameEvaluator, SceneIdentity,
};
use crate::input::ObjectKind;
use glam::{Mat4, Quat, Vec3};
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const MAGIC: [u8; 4] = *b"LWET";
const LAYOUT: u16 = 1;
const FRAME: u16 = 2;
const INPUT: u16 = 3;
const HEADER_SIZE: usize = 16;
const LAYOUT_PREFIX: usize = HEADER_SIZE + 20;
const FRAME_OVERHEAD: usize = HEADER_SIZE + 104;
const INPUT_PREFIX: usize = HEADER_SIZE + 72;
const LAYOUT_ROW: usize = 52;
const LAYOUT_VERSION: u16 = 3;
const FRAME_VERSION: u16 = 8;
const FRAME_ROW: usize = 112;
const INPUT_VERSION: u16 = 7;
const INPUT_ROW: usize = 84;
const INPUT_LAYER: usize = 20;
const POSITION: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportLimits {
    pub max_bytes: usize,
    pub max_objects: usize,
    pub max_layers: usize,
    pub max_pose_vertices: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PuppetLayout {
    pub vertex_count: u32,
    pub mdl_sha256: [u8; 32],
}

#[derive(Debug, PartialEq)]
pub struct ObjectLayout {
    pub id: i32,
    pub kind: ObjectKind,
    pub direct_mesh: bool,
    pub parent: Option<i32>,
    pub puppet: Option<PuppetLayout>,
    pub(super) layer_additive: Vec<bool>,
    pub(super) clipless_positions: Option<Arc<Vec<Vec3>>>,
}

impl ObjectLayout {
    pub fn layer_additive(&self) -> &[bool] {
        &self.layer_additive
    }
}

/// Authored object order, fixed Puppet poses and CPU frame output shape.
#[derive(Debug, PartialEq)]
pub struct AssetLayout {
    identity: SceneIdentity,
    objects: Vec<ObjectLayout>,
    digest: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    Cancelled,
    Allocation,
    LimitExceeded,
    InvalidHeader,
    UnsupportedVersion(u16),
    WrongPacketType {
        expected: u16,
        actual: u16,
    },
    Length,
    WrongFrame {
        expected: FrameKey,
        actual: FrameKey,
    },
    WrongScene,
    WrongLayout,
    InvalidLayout {
        slot: usize,
    },
    InvalidObject {
        slot: usize,
    },
    InvalidPose {
        slot: usize,
        vertex: usize,
    },
    InvalidTime,
    InvalidCameraZoom,
    InvalidCameraOrigin,
    InvalidCameraOrientation,
    InvalidLayer {
        slot: usize,
        layer: usize,
    },
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "evaluation transport: {self:?}")
    }
}

impl std::error::Error for TransportError {}

impl AssetLayout {
    pub(super) fn new(
        identity: SceneIdentity,
        objects: Vec<ObjectLayout>,
        cancel: &AtomicBool,
    ) -> Result<Self, TransportError> {
        let mut layout = Self {
            identity,
            objects,
            digest: [0; 32],
        };
        let mut hash = Sha256::new();
        let size = layout.layout_size()?;
        layout.write(size, |bytes| hash.update(bytes), cancel)?;
        layout.digest = hash.finalize().into();
        Ok(layout)
    }

    pub fn identity(&self) -> SceneIdentity {
        self.identity
    }

    pub fn objects(&self) -> &[ObjectLayout] {
        &self.objects
    }

    /// SHA-256 of the canonical versioned layout packet.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    pub fn encode(
        &self,
        limits: TransportLimits,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, TransportError> {
        let size = self.layout_size()?;
        self.validate_limits(size, limits, cancel)?;
        let mut packet = reserve(size)?;
        self.write(size, |bytes| packet.extend_from_slice(bytes), cancel)?;
        Ok(packet)
    }

    pub fn decode(
        packet: &[u8],
        limits: TransportLimits,
        cancel: &AtomicBool,
    ) -> Result<Self, TransportError> {
        let mut reader = Reader::open(packet, LAYOUT, limits, cancel)?;
        let identity = reader.identity()?;
        let count = reader.u32()? as usize;
        require_bound(count, limits.max_objects)?;
        if sized(LAYOUT_PREFIX, count, LAYOUT_ROW)? > packet.len() {
            return Err(TransportError::Length);
        }

        // Validate totals and every record before allocating owned slots.
        let mut checked = reader;
        let mut totals = Totals::default();
        for slot in 0..count {
            checkpoint(cancel)?;
            let row = checked.layout_row(slot)?;
            totals.add(row.layers.len(), puppet_vertices(row.puppet), limits)?;
            for &value in row.layers {
                checkpoint(cancel)?;
                if value > 1 {
                    return Err(TransportError::InvalidLayout { slot });
                }
            }
            if row.clipless {
                for vertex in 0..puppet_vertices(row.puppet) {
                    checkpoint(cancel)?;
                    validate_position(checked.vec3()?, slot, vertex, row.direct_mesh)?;
                }
            }
        }
        if !checked.rest.is_empty() {
            return Err(TransportError::Length);
        }
        let mut objects = reserve(count)?;
        for slot in 0..count {
            checkpoint(cancel)?;
            let row = reader.layout_row(slot)?;
            let mut layer_additive = reserve(row.layers.len())?;
            for &value in row.layers {
                checkpoint(cancel)?;
                layer_additive.push(value == 1);
            }
            let clipless_positions = if row.clipless {
                let count = puppet_vertices(row.puppet);
                let mut positions = reserve(count)?;
                for _ in 0..count {
                    checkpoint(cancel)?;
                    positions.push(reader.vec3()?);
                }
                Some(Arc::new(positions))
            } else {
                None
            };
            objects.push(ObjectLayout {
                id: row.id,
                kind: row.kind,
                direct_mesh: row.direct_mesh,
                parent: row.parent,
                puppet: row.puppet,
                layer_additive,
                clipless_positions,
            });
        }
        Self::new(identity, objects, cancel)
    }

    fn layout_size(&self) -> Result<usize, TransportError> {
        to_u32(self.objects.len())?;
        self.objects.iter().try_fold(
            sized(LAYOUT_PREFIX, self.objects.len(), LAYOUT_ROW)?,
            |size, object| {
                to_u32(object.layer_additive.len())?;
                let size = sized(size, object.layer_additive.len(), 1)?;
                let fixed = object
                    .clipless_positions
                    .as_ref()
                    .map_or(0, |pose| pose.len());
                sized(size, fixed, POSITION)
            },
        )
    }

    fn validate_limits(
        &self,
        size: usize,
        limits: TransportLimits,
        cancel: &AtomicBool,
    ) -> Result<(), TransportError> {
        checkpoint(cancel)?;
        require_bound(size, limits.max_bytes)?;
        require_bound(self.objects.len(), limits.max_objects)?;
        let mut totals = Totals::default();
        for object in &self.objects {
            checkpoint(cancel)?;
            totals.add(object.layer_additive.len(), vertex_count(object), limits)?;
        }
        Ok(())
    }

    fn frame_size(
        &self,
        limits: TransportLimits,
        cancel: &AtomicBool,
    ) -> Result<usize, TransportError> {
        checkpoint(cancel)?;
        require_bound(self.objects.len(), limits.max_objects)?;
        let mut totals = Totals::default();
        let mut frame_vertices = 0;
        for object in &self.objects {
            checkpoint(cancel)?;
            totals.add(object.layer_additive.len(), vertex_count(object), limits)?;
            frame_vertices += frame_vertex_count(object);
        }
        let size = sized(FRAME_OVERHEAD, self.objects.len(), FRAME_ROW)?;
        let size = sized(size, frame_vertices, POSITION)?;
        require_bound(size, limits.max_bytes)?;
        Ok(size)
    }

    fn input_size(
        &self,
        limits: TransportLimits,
        cancel: &AtomicBool,
    ) -> Result<usize, TransportError> {
        checkpoint(cancel)?;
        require_bound(self.objects.len(), limits.max_objects)?;
        let mut totals = Totals::default();
        for object in &self.objects {
            checkpoint(cancel)?;
            totals.add(object.layer_additive.len(), vertex_count(object), limits)?;
        }
        let size = sized(INPUT_PREFIX, self.objects.len(), INPUT_ROW)?;
        let size = sized(size, totals.layers, INPUT_LAYER)?;
        require_bound(size, limits.max_bytes)?;
        Ok(size)
    }

    fn write(
        &self,
        size: usize,
        mut write: impl FnMut(&[u8]),
        cancel: &AtomicBool,
    ) -> Result<(), TransportError> {
        checkpoint(cancel)?;
        write_header(&mut write, LAYOUT, size)?;
        write_identity(&mut write, self.identity);
        write(&to_u32(self.objects.len())?.to_le_bytes());
        for (slot, object) in self.objects.iter().enumerate() {
            checkpoint(cancel)?;
            if (object.kind != ObjectKind::Image
                && (!object.layer_additive.is_empty() || object.puppet.is_some()))
                || object.puppet.is_some_and(|puppet| puppet.vertex_count == 0)
                || object.clipless_positions.as_ref().is_some_and(|pose| {
                    object.puppet.is_none() || pose.len() != vertex_count(object)
                })
            {
                return Err(TransportError::InvalidLayout { slot });
            }
            write(&object.id.to_le_bytes());
            write(&[
                kind_byte(object.kind),
                if object.clipless_positions.is_some() {
                    2
                } else {
                    u8::from(object.puppet.is_some())
                },
                u8::from(object.parent.is_some()),
                u8::from(object.direct_mesh),
            ]);
            write(&to_u32(object.layer_additive.len())?.to_le_bytes());
            match object.puppet {
                Some(puppet) => {
                    write(&puppet.vertex_count.to_le_bytes());
                    write(&puppet.mdl_sha256);
                }
                None => write(&[0; 36]),
            }
            write(&object.parent.unwrap_or_default().to_le_bytes());
            for &additive in &object.layer_additive {
                checkpoint(cancel)?;
                write(&[u8::from(additive)]);
            }
            if let Some(positions) = &object.clipless_positions {
                for (vertex, &position) in positions.iter().enumerate() {
                    checkpoint(cancel)?;
                    validate_position(position, slot, vertex, object.direct_mesh)?;
                    write_vec(&mut write, position);
                }
            }
        }
        checkpoint(cancel)
    }
}

/// Encode the complete frame with its expected identity and layout.
pub fn encode_frame(
    frame: &EvaluatedFrame,
    layout: &AssetLayout,
    expected: FrameKey,
    limits: TransportLimits,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, TransportError> {
    let size = validated_frame_size(frame, layout, expected, limits, cancel)?;
    let mut packet = reserve(size)?;
    write_frame(
        frame,
        layout,
        size,
        |bytes| packet.extend_from_slice(bytes),
        cancel,
    )?;
    Ok(packet)
}

/// Write a complete frame to caller-owned storage and return its encoded size.
/// A short buffer is left untouched. On other errors the caller must discard
/// the output, which may contain a partially written packet.
pub fn encode_frame_into(
    frame: &EvaluatedFrame,
    layout: &AssetLayout,
    expected: FrameKey,
    limits: TransportLimits,
    cancel: &AtomicBool,
    output: &mut [u8],
) -> Result<usize, TransportError> {
    let size = validated_frame_size(frame, layout, expected, limits, cancel)?;
    let Some(mut remaining) = output.get_mut(..size) else {
        // Preserve validation errors that used to precede the capacity check.
        write_frame(frame, layout, size, |_| {}, cancel)?;
        return Err(TransportError::Length);
    };
    write_frame(
        frame,
        layout,
        size,
        |bytes| {
            let (destination, rest) = std::mem::take(&mut remaining).split_at_mut(bytes.len());
            destination.copy_from_slice(bytes);
            remaining = rest;
        },
        cancel,
    )?;
    if !remaining.is_empty() {
        return Err(TransportError::Length);
    }
    Ok(size)
}

fn validated_frame_size(
    frame: &EvaluatedFrame,
    layout: &AssetLayout,
    expected: FrameKey,
    limits: TransportLimits,
    cancel: &AtomicBool,
) -> Result<usize, TransportError> {
    let size = layout.frame_size(limits, cancel)?;
    frame_identity(layout, expected, frame.key(), frame.layout_digest())?;
    if frame.objects().len() != layout.objects.len() {
        return Err(TransportError::WrongLayout);
    }
    Ok(size)
}

fn write_frame(
    frame: &EvaluatedFrame,
    layout: &AssetLayout,
    size: usize,
    mut write: impl FnMut(&[u8]),
    cancel: &AtomicBool,
) -> Result<(), TransportError> {
    write_header(&mut write, FRAME, size)?;
    write_frame_key(&mut write, frame.key());
    write(&frame.layout_digest());
    write(&to_u32(frame.objects().len())?.to_le_bytes());
    for (slot, (object, descriptor)) in frame.objects().iter().zip(&layout.objects).enumerate() {
        checkpoint(cancel)?;
        let positions = object.puppet_positions();
        let count = positions.map_or(0, <[Vec3]>::len);
        if object.slot() != slot
            || object.id() != descriptor.id
            || positions.is_some() != descriptor.puppet.is_some()
            || count != vertex_count(descriptor)
            || !finite_transform(object.transform())
            || !object.alpha().is_finite()
            || !object.model_transform().is_finite()
        {
            return Err(TransportError::InvalidObject { slot });
        }
        let positions = positions.filter(|_| descriptor.clipless_positions.is_none());
        write(&to_u32(slot)?.to_le_bytes());
        write(&object.id().to_le_bytes());
        write_vec(&mut write, object.transform().origin);
        write_vec(&mut write, object.transform().scale);
        write(&object.transform().angle.to_le_bytes());
        write(&[
            u8::from(object.transform().visible),
            u8::from(positions.is_some()),
            0,
            0,
        ]);
        write(&to_u32(positions.map_or(0, <[Vec3]>::len))?.to_le_bytes());
        write(&object.alpha().to_le_bytes());
        for component in object.model_transform().to_cols_array() {
            write(&component.to_le_bytes());
        }
        for (vertex, &value) in positions.unwrap_or_default().iter().enumerate() {
            checkpoint(cancel)?;
            validate_position(value, slot, vertex, descriptor.direct_mesh)?;
            write_vec(&mut write, value);
        }
    }
    write(&frame.camera_zoom().to_le_bytes());
    if !frame.camera_origin().is_finite() {
        return Err(TransportError::InvalidCameraOrigin);
    }
    write_vec(&mut write, frame.camera_origin());
    let orientation = frame.camera_orientation();
    if !valid_camera_orientation(orientation) {
        return Err(TransportError::InvalidCameraOrientation);
    }
    for component in orientation.to_array() {
        write(&component.to_le_bytes());
    }
    write(&u32::from(frame.camera_selected()).to_le_bytes());
    checkpoint(cancel)
}

/// Validate and copy a packet against the caller's layout and exact frame key.
/// The caller owns ordering and publication.
pub fn decode_frame(
    packet: &[u8],
    layout: &AssetLayout,
    expected: FrameKey,
    limits: TransportLimits,
    cancel: &AtomicBool,
) -> Result<EvaluatedFrame, TransportError> {
    let mut reader = Reader::open(packet, FRAME, limits, cancel)?;
    let key = reader.frame_key()?;
    let digest = reader.take::<32>()?;
    frame_identity(layout, expected, key, digest)?;
    let count = reader.u32()? as usize;
    require_bound(count, limits.max_objects)?;
    if count != layout.objects.len() {
        return Err(TransportError::WrongLayout);
    }
    if packet.len() != layout.frame_size(limits, cancel)? {
        return Err(TransportError::Length);
    }

    // A packet cannot cause an allocation based on its own pose counts.
    let mut checked = reader;
    for (slot, descriptor) in layout.objects.iter().enumerate() {
        checkpoint(cancel)?;
        checked.frame_row(slot, descriptor)?;
        for vertex in 0..frame_vertex_count(descriptor) {
            checkpoint(cancel)?;
            validate_position(checked.vec3()?, slot, vertex, descriptor.direct_mesh)?;
        }
    }
    let camera_zoom = checked.f32()?;
    if !camera_zoom.is_finite() || camera_zoom <= 0.0 {
        return Err(TransportError::InvalidCameraZoom);
    }
    let camera_origin = checked.vec3()?;
    if !camera_origin.is_finite() {
        return Err(TransportError::InvalidCameraOrigin);
    }
    let orientation = Quat::from_xyzw(
        checked.f32()?,
        checked.f32()?,
        checked.f32()?,
        checked.f32()?,
    );
    let camera_selected = checked.u32()?;
    if !valid_camera_orientation(orientation) || camera_selected > 1 {
        return Err(TransportError::InvalidCameraOrientation);
    }
    let mut objects = reserve(count)?;
    for (slot, descriptor) in layout.objects.iter().enumerate() {
        checkpoint(cancel)?;
        let (transform, alpha, model_transform) = reader.frame_row(slot, descriptor)?;
        let positions = if let Some(positions) = &descriptor.clipless_positions {
            Some(PuppetPositions::Shared(Arc::clone(positions)))
        } else if descriptor.puppet.is_some() {
            let count = vertex_count(descriptor);
            let mut positions = reserve(count)?;
            for _ in 0..count {
                checkpoint(cancel)?;
                positions.push(reader.vec3()?);
            }
            Some(PuppetPositions::Owned(positions))
        } else {
            None
        };
        let mut output =
            FrameObjectOutput::from_parts(slot, descriptor.id, transform, positions, alpha);
        output.set_model_transform(model_transform);
        objects.push(output);
    }
    checkpoint(cancel)?;
    Ok(EvaluatedFrame::from_parts(
        key,
        digest,
        objects,
        camera_zoom,
        camera_origin,
        orientation,
        camera_selected == 1,
    ))
}

fn valid_camera_orientation(orientation: Quat) -> bool {
    (orientation.length_squared() - 1.0).abs() <= 1e-4
}

/// An owned snapshot of already-resolved local values. The layout identity
/// accompanies it so reusing the values with another evaluator is checked.
#[derive(Debug)]
pub struct OwnedFrameInput {
    key: FrameKey,
    time: f32,
    digest: [u8; 32],
    objects: Vec<OwnedInputObject>,
}

#[derive(Debug)]
struct OwnedInputObject {
    local: LocalObjectSnapshot,
    layers: Vec<AnimationLayerSnapshot>,
    origin_timeline_time: Option<f32>,
    script_wrote_origin: bool,
    object_tracks: ObjectTrackInput,
}

impl OwnedFrameInput {
    pub fn key(&self) -> FrameKey {
        self.key
    }

    pub fn time(&self) -> f32 {
        self.time
    }

    pub fn evaluate(
        &self,
        evaluator: &SceneFrameEvaluator<'_>,
        cancel: &AtomicBool,
    ) -> Result<EvaluatedFrame, FrameEvaluationError> {
        let transport = FrameEvaluationError::Transport;
        checkpoint(cancel).map_err(transport)?;
        frame_identity(evaluator.assets(), self.key, self.key, self.digest).map_err(transport)?;
        let mut views = reserve(self.objects.len()).map_err(transport)?;
        for object in &self.objects {
            checkpoint(cancel).map_err(transport)?;
            views.push(FrameObjectInput {
                local: object.local,
                layers: &object.layers,
                origin_timeline_time: object.origin_timeline_time,
                script_wrote_origin: object.script_wrote_origin,
                object_tracks: object.object_tracks,
            });
        }
        evaluator.evaluate(
            FrameSnapshot {
                key: self.key,
                time: self.time,
                objects: &views,
            },
            cancel,
        )
    }
}

/// Encode a complete set of already-resolved values. Authored additive flags
/// come from the separately accepted layout and are not part of this packet.
pub fn encode_frame_input(
    snapshot: FrameSnapshot<'_>,
    layout: &AssetLayout,
    expected: FrameKey,
    limits: TransportLimits,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, TransportError> {
    let size = layout.input_size(limits, cancel)?;
    frame_identity(layout, expected, snapshot.key, layout.digest)?;
    validate_time(snapshot.time)?;
    if snapshot.objects.len() != layout.objects.len() {
        return Err(TransportError::WrongLayout);
    }
    let mut packet = reserve(size)?;
    let mut write = |bytes: &[u8]| packet.extend_from_slice(bytes);
    write_header(&mut write, INPUT, size)?;
    write_frame_key(&mut write, snapshot.key);
    write(&layout.digest);
    write(&snapshot.time.to_le_bytes());
    write(&to_u32(snapshot.objects.len())?.to_le_bytes());
    for (slot, (object, descriptor)) in snapshot.objects.iter().zip(&layout.objects).enumerate() {
        checkpoint(cancel)?;
        if object.layers.len() != descriptor.layer_additive.len() || !finite_local(&object.local) {
            return Err(TransportError::InvalidObject { slot });
        }
        write(&to_u32(slot)?.to_le_bytes());
        write(&descriptor.id.to_le_bytes());
        write_vec(&mut write, object.local.origin);
        write_vec(&mut write, object.local.scale);
        write_vec(&mut write, object.local.angles);
        if let Some(time) = object.origin_timeline_time {
            validate_time(time)?;
        }
        write(&[
            u8::from(object.local.visible),
            u8::from(object.origin_timeline_time.is_some()),
            u8::from(object.script_wrote_origin),
            u8::from(object.object_tracks.script_wrote_scale)
                | (u8::from(object.object_tracks.script_wrote_angles) << 1)
                | (u8::from(object.object_tracks.script_wrote_visible) << 2)
                | (u8::from(object.object_tracks.script_wrote_alpha) << 3)
                | (u8::from(object.object_tracks.script_wrote_zoom) << 4),
        ]);
        write(&object.origin_timeline_time.unwrap_or(0.0).to_le_bytes());
        let tracks = object.object_tracks;
        for clock in [
            tracks.scale_time,
            tracks.angles_time,
            tracks.visibility_time,
        ] {
            if let Some(time) = clock {
                validate_time(time)?;
            }
            write(&clock.unwrap_or(-1.0).to_le_bytes());
        }
        write(&to_u32(object.layers.len())?.to_le_bytes());
        if !tracks.alpha.is_finite() || !tracks.zoom.is_finite() {
            return Err(TransportError::InvalidObject { slot });
        }
        if let Some(time) = tracks.alpha_time {
            validate_time(time)?;
        }
        write(&tracks.alpha.to_le_bytes());
        write(&tracks.alpha_time.unwrap_or(-1.0).to_le_bytes());
        if let Some(time) = tracks.zoom_time {
            validate_time(time)?;
        }
        write(&tracks.zoom.to_le_bytes());
        write(&tracks.zoom_time.unwrap_or(-1.0).to_le_bytes());
        for (layer, value) in object.layers.iter().enumerate() {
            checkpoint(cancel)?;
            if !value.rate.is_finite()
                || !value.blend.is_finite()
                || value.clip_time.is_some_and(|time| !time.is_finite())
            {
                return Err(TransportError::InvalidLayer { slot, layer });
            }
            write(&value.animation_id.to_le_bytes());
            write(&value.rate.to_le_bytes());
            write(&value.blend.to_le_bytes());
            write(&[
                u8::from(value.visible),
                u8::from(value.clip_time.is_some()),
                0,
                0,
            ]);
            write(&value.clip_time.unwrap_or(0.0).to_le_bytes());
        }
    }
    checkpoint(cancel)?;
    Ok(packet)
}

/// Validate a resolved input packet before allocating its owned snapshot.
pub fn decode_frame_input(
    packet: &[u8],
    layout: &AssetLayout,
    expected: FrameKey,
    limits: TransportLimits,
    cancel: &AtomicBool,
) -> Result<OwnedFrameInput, TransportError> {
    decode_input(packet, layout, Some(expected), limits, cancel)
}

/// Accept a native callback snapshot for this exact layout and return its tag.
/// The native producer validates the result against its current frame/revision.
pub fn decode_frame_input_for_layout(
    packet: &[u8],
    layout: &AssetLayout,
    limits: TransportLimits,
    cancel: &AtomicBool,
) -> Result<OwnedFrameInput, TransportError> {
    decode_input(packet, layout, None, limits, cancel)
}

fn decode_input(
    packet: &[u8],
    layout: &AssetLayout,
    expected: Option<FrameKey>,
    limits: TransportLimits,
    cancel: &AtomicBool,
) -> Result<OwnedFrameInput, TransportError> {
    let mut reader = Reader::open(packet, INPUT, limits, cancel)?;
    let key = reader.frame_key()?;
    let digest = reader.take::<32>()?;
    frame_identity(layout, expected.unwrap_or(key), key, digest)?;
    let time = reader.f32()?;
    validate_time(time)?;
    let count = reader.u32()? as usize;
    require_bound(count, limits.max_objects)?;
    if count != layout.objects.len() {
        return Err(TransportError::WrongLayout);
    }
    if packet.len() != layout.input_size(limits, cancel)? {
        return Err(TransportError::Length);
    }
    let mut checked = reader;
    for (slot, descriptor) in layout.objects.iter().enumerate() {
        checkpoint(cancel)?;
        checked.input_row(slot, descriptor)?;
        for layer in 0..descriptor.layer_additive.len() {
            checkpoint(cancel)?;
            checked.input_layer(slot, layer)?;
        }
    }
    let mut objects = reserve(count)?;
    for (slot, descriptor) in layout.objects.iter().enumerate() {
        checkpoint(cancel)?;
        let (local, origin_timeline_time, script_wrote_origin, object_tracks) =
            reader.input_row(slot, descriptor)?;
        let mut layers = reserve(descriptor.layer_additive.len())?;
        for layer in 0..descriptor.layer_additive.len() {
            checkpoint(cancel)?;
            layers.push(reader.input_layer(slot, layer)?);
        }
        objects.push(OwnedInputObject {
            local,
            layers,
            origin_timeline_time,
            script_wrote_origin,
            object_tracks,
        });
    }
    checkpoint(cancel)?;
    Ok(OwnedFrameInput {
        key,
        time,
        digest,
        objects,
    })
}

fn validate_time(time: f32) -> Result<(), TransportError> {
    if time.is_finite() && time >= 0.0 {
        Ok(())
    } else {
        Err(TransportError::InvalidTime)
    }
}

fn finite_local(value: &LocalObjectSnapshot) -> bool {
    value.origin.is_finite() && value.scale.is_finite() && value.angles.is_finite()
}

fn frame_identity(
    layout: &AssetLayout,
    expected: FrameKey,
    actual: FrameKey,
    digest: [u8; 32],
) -> Result<(), TransportError> {
    if actual != expected {
        return Err(TransportError::WrongFrame { expected, actual });
    }
    if actual.scene != layout.identity {
        return Err(TransportError::WrongScene);
    }
    if digest != layout.digest {
        return Err(TransportError::WrongLayout);
    }
    Ok(())
}

#[derive(Default)]
struct Totals {
    layers: usize,
    vertices: usize,
}

impl Totals {
    fn add(
        &mut self,
        layers: usize,
        vertices: usize,
        limits: TransportLimits,
    ) -> Result<(), TransportError> {
        self.layers = self
            .layers
            .checked_add(layers)
            .ok_or(TransportError::LimitExceeded)?;
        self.vertices = self
            .vertices
            .checked_add(vertices)
            .ok_or(TransportError::LimitExceeded)?;
        require_bound(self.layers, limits.max_layers)?;
        require_bound(self.vertices, limits.max_pose_vertices)
    }
}

fn vertex_count(object: &ObjectLayout) -> usize {
    puppet_vertices(object.puppet)
}

fn frame_vertex_count(object: &ObjectLayout) -> usize {
    if object.clipless_positions.is_some() {
        0
    } else {
        vertex_count(object)
    }
}

fn puppet_vertices(puppet: Option<PuppetLayout>) -> usize {
    puppet.map_or(0, |puppet| puppet.vertex_count as usize)
}

fn finite_transform(value: &ResolvedObjectSnapshot) -> bool {
    value.origin.is_finite() && value.scale.is_finite() && value.angle.is_finite()
}

fn validate_position(
    value: Vec3,
    slot: usize,
    vertex: usize,
    direct_mesh: bool,
) -> Result<(), TransportError> {
    if value.is_finite() && (direct_mesh || value.z == 0.0) {
        Ok(())
    } else {
        Err(TransportError::InvalidPose { slot, vertex })
    }
}

#[derive(Clone, Copy)]
struct Reader<'a> {
    rest: &'a [u8],
}

struct LayoutRow<'a> {
    direct_mesh: bool,
    id: i32,
    kind: ObjectKind,
    parent: Option<i32>,
    puppet: Option<PuppetLayout>,
    clipless: bool,
    layers: &'a [u8],
}

impl<'a> Reader<'a> {
    fn open(
        packet: &'a [u8],
        kind: u16,
        limits: TransportLimits,
        cancel: &AtomicBool,
    ) -> Result<Self, TransportError> {
        checkpoint(cancel)?;
        require_bound(packet.len(), limits.max_bytes)?;
        let mut reader = Self { rest: packet };
        if reader.take::<4>()? != MAGIC {
            return Err(TransportError::InvalidHeader);
        }
        let version = reader.u16()?;
        if version != packet_version(kind) {
            return Err(TransportError::UnsupportedVersion(version));
        }
        let actual = reader.u16()?;
        if actual != kind {
            return Err(TransportError::WrongPacketType {
                expected: kind,
                actual,
            });
        }
        if usize::try_from(reader.u64()?).ok() != Some(packet.len()) {
            return Err(TransportError::Length);
        }
        Ok(reader)
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], TransportError> {
        let (head, tail) = self
            .rest
            .split_at_checked(N)
            .ok_or(TransportError::Length)?;
        self.rest = tail;
        Ok(head.try_into().unwrap())
    }

    fn u16(&mut self) -> Result<u16, TransportError> {
        Ok(u16::from_le_bytes(self.take()?))
    }

    fn u32(&mut self) -> Result<u32, TransportError> {
        Ok(u32::from_le_bytes(self.take()?))
    }

    fn u64(&mut self) -> Result<u64, TransportError> {
        Ok(u64::from_le_bytes(self.take()?))
    }

    fn f32(&mut self) -> Result<f32, TransportError> {
        Ok(f32::from_le_bytes(self.take()?))
    }

    fn vec3(&mut self) -> Result<Vec3, TransportError> {
        Ok(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }

    fn identity(&mut self) -> Result<SceneIdentity, TransportError> {
        Ok(SceneIdentity {
            scene_id: self.u64()?,
            generation: self.u64()?,
        })
    }

    fn frame_key(&mut self) -> Result<FrameKey, TransportError> {
        Ok(FrameKey {
            scene: self.identity()?,
            frame_id: self.u64()?,
            revision: self.u64()?,
        })
    }

    fn layout_row(&mut self, slot: usize) -> Result<LayoutRow<'a>, TransportError> {
        let id = i32::from_le_bytes(self.take()?);
        let [kind, has_mdl, has_parent, reserved] = self.take()?;
        let layer_count = self.u32()? as usize;
        let vertex_count = self.u32()?;
        let mdl_sha256 = self.take()?;
        let parent_id = i32::from_le_bytes(self.take()?);
        let kind = decode_kind(kind).ok_or(TransportError::InvalidLayout { slot })?;
        let puppet = match (has_mdl, vertex_count) {
            (0, 0) if mdl_sha256 == [0; 32] => None,
            (1 | 2, count) if count > 0 && kind == ObjectKind::Image => Some(PuppetLayout {
                vertex_count,
                mdl_sha256,
            }),
            _ => return Err(TransportError::InvalidLayout { slot }),
        };
        let parent = match (has_parent, parent_id) {
            (0, 0) => None,
            (1, id) => Some(id),
            _ => return Err(TransportError::InvalidLayout { slot }),
        };
        if reserved > 1
            || (reserved == 1 && puppet.is_none())
            || (kind != ObjectKind::Image && layer_count != 0)
        {
            return Err(TransportError::InvalidLayout { slot });
        }
        let (layers, rest) = self
            .rest
            .split_at_checked(layer_count)
            .ok_or(TransportError::Length)?;
        self.rest = rest;
        Ok(LayoutRow {
            direct_mesh: reserved == 1,
            id,
            kind,
            parent,
            puppet,
            clipless: has_mdl == 2,
            layers,
        })
    }

    fn frame_row(
        &mut self,
        slot: usize,
        descriptor: &ObjectLayout,
    ) -> Result<(ResolvedObjectSnapshot, f32, Mat4), TransportError> {
        let actual_slot = self.u32()? as usize;
        let id = i32::from_le_bytes(self.take()?);
        let origin = self.vec3()?;
        let scale = self.vec3()?;
        let angle = self.f32()?;
        let [visible, has_pose, r1, r2] = self.take()?;
        let count = self.u32()? as usize;
        let alpha = self.f32()?;
        let mut elements = [0.0; 16];
        for component in &mut elements {
            *component = self.f32()?;
        }
        let model_transform = Mat4::from_cols_array(&elements);
        let transform = ResolvedObjectSnapshot {
            origin,
            scale,
            angle,
            visible: visible == 1,
        };
        if actual_slot != slot
            || id != descriptor.id
            || visible > 1
            || has_pose != u8::from(frame_vertex_count(descriptor) != 0)
            || r1 != 0
            || r2 != 0
            || count != frame_vertex_count(descriptor)
            || !finite_transform(&transform)
            || !alpha.is_finite()
            || !model_transform.is_finite()
        {
            return Err(TransportError::InvalidObject { slot });
        }
        Ok((transform, alpha, model_transform))
    }
    fn input_row(
        &mut self,
        slot: usize,
        descriptor: &ObjectLayout,
    ) -> Result<(LocalObjectSnapshot, Option<f32>, bool, ObjectTrackInput), TransportError> {
        let actual_slot = self.u32()? as usize;
        let id = i32::from_le_bytes(self.take()?);
        let origin = self.vec3()?;
        let scale = self.vec3()?;
        let angles = self.vec3()?;
        let [visible, has_time, script_wrote_origin, writes] = self.take()?;
        let timeline_time = self.f32()?;
        let scale_time = self.f32()?;
        let angles_time = self.f32()?;
        let visibility_time = self.f32()?;
        let count = self.u32()? as usize;
        let alpha = self.f32()?;
        let alpha_time = self.f32()?;
        let zoom = self.f32()?;
        let zoom_time = self.f32()?;
        let local = LocalObjectSnapshot {
            origin,
            scale,
            angles,
            visible: visible == 1,
        };
        if actual_slot != slot
            || id != descriptor.id
            || visible > 1
            || has_time > 1
            || script_wrote_origin > 1
            || writes > 31
            || !alpha.is_finite()
            || !zoom.is_finite()
            || [
                scale_time,
                angles_time,
                visibility_time,
                alpha_time,
                zoom_time,
            ]
            .iter()
            .any(|&time| time != -1.0 && validate_time(time).is_err())
            || (has_time == 0 && timeline_time.to_bits() != 0)
            || validate_time(timeline_time).is_err()
            || count != descriptor.layer_additive.len()
            || !finite_local(&local)
        {
            return Err(TransportError::InvalidObject { slot });
        }
        Ok((
            local,
            (has_time == 1).then_some(timeline_time),
            script_wrote_origin == 1,
            ObjectTrackInput {
                scale_time: (scale_time >= 0.0).then_some(scale_time),
                angles_time: (angles_time >= 0.0).then_some(angles_time),
                script_wrote_scale: writes & 1 != 0,
                script_wrote_angles: writes & 2 != 0,
                visibility_time: (visibility_time >= 0.0).then_some(visibility_time),
                script_wrote_visible: writes & 4 != 0,
                alpha,
                alpha_time: (alpha_time >= 0.0).then_some(alpha_time),
                script_wrote_alpha: writes & 8 != 0,
                zoom,
                zoom_time: (zoom_time >= 0.0).then_some(zoom_time),
                script_wrote_zoom: writes & 16 != 0,
            },
        ))
    }

    fn input_layer(
        &mut self,
        slot: usize,
        layer: usize,
    ) -> Result<AnimationLayerSnapshot, TransportError> {
        let animation_id = self.u32()?;
        let rate = self.f32()?;
        let blend = self.f32()?;
        let [visible, has_clip_time, b, c] = self.take()?;
        let clip_time = self.f32()?;
        if !rate.is_finite()
            || !blend.is_finite()
            || visible > 1
            || has_clip_time > 1
            || [b, c] != [0; 2]
            || !clip_time.is_finite()
            || (has_clip_time == 0 && clip_time != 0.0)
        {
            return Err(TransportError::InvalidLayer { slot, layer });
        }
        Ok(AnimationLayerSnapshot {
            animation_id,
            rate,
            blend,
            visible: visible == 1,
            clip_time: (has_clip_time == 1).then_some(clip_time),
        })
    }
}

fn write_header(
    mut write: impl FnMut(&[u8]),
    kind: u16,
    size: usize,
) -> Result<(), TransportError> {
    write(&MAGIC);
    write(&packet_version(kind).to_le_bytes());
    write(&kind.to_le_bytes());
    write(
        &u64::try_from(size)
            .map_err(|_| TransportError::LimitExceeded)?
            .to_le_bytes(),
    );
    Ok(())
}

fn packet_version(kind: u16) -> u16 {
    match kind {
        FRAME => FRAME_VERSION,
        INPUT => INPUT_VERSION,
        _ => LAYOUT_VERSION,
    }
}

fn write_identity(mut write: impl FnMut(&[u8]), identity: SceneIdentity) {
    write(&identity.scene_id.to_le_bytes());
    write(&identity.generation.to_le_bytes());
}

fn write_frame_key(mut write: impl FnMut(&[u8]), key: FrameKey) {
    write_identity(&mut write, key.scene);
    write(&key.frame_id.to_le_bytes());
    write(&key.revision.to_le_bytes());
}

fn write_vec(mut write: impl FnMut(&[u8]), value: Vec3) {
    for component in value.to_array() {
        write(&component.to_le_bytes());
    }
}

fn kind_byte(kind: ObjectKind) -> u8 {
    match kind {
        ObjectKind::Base => 0,
        ObjectKind::Image => 1,
        ObjectKind::Sound => 2,
        ObjectKind::Particle => 3,
        ObjectKind::Text => 4,
        ObjectKind::Light => 5,
        ObjectKind::Shape => 6,
    }
}

fn decode_kind(kind: u8) -> Option<ObjectKind> {
    Some(match kind {
        0 => ObjectKind::Base,
        1 => ObjectKind::Image,
        2 => ObjectKind::Sound,
        3 => ObjectKind::Particle,
        4 => ObjectKind::Text,
        5 => ObjectKind::Light,
        6 => ObjectKind::Shape,
        _ => return None,
    })
}

fn sized(prefix: usize, count: usize, stride: usize) -> Result<usize, TransportError> {
    count
        .checked_mul(stride)
        .and_then(|bytes| prefix.checked_add(bytes))
        .ok_or(TransportError::LimitExceeded)
}

fn to_u32(count: usize) -> Result<u32, TransportError> {
    u32::try_from(count).map_err(|_| TransportError::LimitExceeded)
}

fn require_bound(value: usize, max: usize) -> Result<(), TransportError> {
    if value <= max {
        Ok(())
    } else {
        Err(TransportError::LimitExceeded)
    }
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), TransportError> {
    if cancel.load(Ordering::Relaxed) {
        Err(TransportError::Cancelled)
    } else {
        Ok(())
    }
}

fn reserve<T>(count: usize) -> Result<Vec<T>, TransportError> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(count)
        .map_err(|_| TransportError::Allocation)?;
    Ok(result)
}
