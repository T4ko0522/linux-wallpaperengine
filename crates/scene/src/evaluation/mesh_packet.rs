//! Static puppet geometry transferred from Rust to the native Scene plan.
use super::SceneFrameEvaluator;
use crate::input::{AssetDocument, Mdl, ObjectAssetLinks, SceneAssetGraph};
use std::sync::atomic::{AtomicBool, Ordering};

const VERSION: u16 = 1;
const HEADER: usize = 32;
const ROW: usize = 48;
const MAX_BYTES: usize = 32 << 20;
const MAX_ROWS: u32 = 16 << 10;
const MAX_NAME_BYTES: usize = 1 << 20;
const MAX_VERTICES: usize = 65_536;
const MAX_INDICES: usize = 3_000_000;

// Native mesh payload estimates for LWMP v1. The native index vector moves
// into its destination, while UV import can coexist with two vertex buffers.
const NATIVE_VERTEX_BYTES: usize = 128;
const NATIVE_ROW_BYTES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeshPacketError {
    Cancelled,
    Allocation,
    LimitExceeded,
    ObjectCount,
    WrongLayout { slot: usize },
    InvalidMesh { slot: usize },
}

impl std::fmt::Display for MeshPacketError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "puppet mesh packet: {self:?}")
    }
}

impl std::error::Error for MeshPacketError {}

/// A preflighted packet. Borrowing the graph and evaluator keeps the geometry
/// and its source digest tied together until encoding.
pub struct MeshPacketPlan<'a> {
    graph: &'a SceneAssetGraph,
    layout: &'a super::AssetLayout,
    encoded_bytes: usize,
    native_mesh_bytes: usize,
    rows: u32,
}

impl MeshPacketPlan<'_> {
    pub fn encoded_bytes(&self) -> usize {
        self.encoded_bytes
    }

    /// Upper estimate of native geometry payloads attributable to this packet.
    /// The estimate excludes the packet buffer and general allocator overhead.
    pub fn native_mesh_bytes(&self) -> usize {
        self.native_mesh_bytes
    }

    /// Encode the complete packet after the caller reserves its storage.
    pub fn encode(self, cancel: &AtomicBool) -> Result<Vec<u8>, MeshPacketError> {
        checkpoint(cancel)?;
        let mut packet = Vec::new();
        packet
            .try_reserve_exact(self.encoded_bytes)
            .map_err(|_| MeshPacketError::Allocation)?;
        packet.extend_from_slice(b"LWMP");
        packet.extend_from_slice(&VERSION.to_le_bytes());
        packet.extend_from_slice(&0u16.to_le_bytes());
        packet.extend_from_slice(&(self.encoded_bytes as u64).to_le_bytes());
        packet.extend_from_slice(&self.layout.identity().generation.to_le_bytes());
        packet.extend_from_slice(&self.rows.to_le_bytes());
        packet.extend_from_slice(&0u32.to_le_bytes());
        for (links, object) in self.graph.objects().iter().zip(self.layout.objects()) {
            checkpoint(cancel)?;
            let (Some(asset), Some(puppet)) = (puppet_asset(links), object.puppet) else {
                continue;
            };
            let mdl = &asset.input;
            let name = asset.origin.name.as_bytes();
            packet.extend_from_slice(&object.id.to_le_bytes());
            packet.extend_from_slice(&(name.len() as u32).to_le_bytes());
            packet.extend_from_slice(&puppet.vertex_count.to_le_bytes());
            packet.extend_from_slice(&(mdl.indices.len() as u32).to_le_bytes());
            packet.extend_from_slice(&puppet.mdl_sha256);
            for chunk in name.chunks(64 << 10) {
                checkpoint(cancel)?;
                packet.extend_from_slice(chunk);
            }
            for vertex in &mdl.vertices {
                checkpoint(cancel)?;
                for component in vertex.uv {
                    packet.extend_from_slice(&component.to_le_bytes());
                }
            }
            for &index in &mdl.indices {
                checkpoint(cancel)?;
                packet.extend_from_slice(&index.to_le_bytes());
            }
        }
        checkpoint(cancel)?;
        debug_assert_eq!(packet.len(), self.encoded_bytes);
        Ok(packet)
    }
}

/// Validate and measure the packet without allocating. Only geometry shared
/// with the evaluator is accepted. The evaluator already hashed those source
/// bytes, so encoding can use its digest without hashing the MDL again.
pub fn prepare_mesh_packet<'a>(
    graph: &'a SceneAssetGraph,
    evaluator: &'a SceneFrameEvaluator<'_>,
    cancel: &AtomicBool,
) -> Result<MeshPacketPlan<'a>, MeshPacketError> {
    checkpoint(cancel)?;
    let layout = evaluator.assets();
    let authored = &graph.input().objects;
    if layout.objects().len() != authored.len() || graph.objects().len() != authored.len() {
        return Err(MeshPacketError::ObjectCount);
    }
    let mut plan = MeshPacketPlan {
        graph,
        layout,
        encoded_bytes: HEADER,
        native_mesh_bytes: 0,
        rows: 0,
    };
    for (slot, ((object, links), descriptor)) in authored
        .iter()
        .zip(graph.objects())
        .zip(layout.objects())
        .enumerate()
    {
        checkpoint(cancel)?;
        let mismatch = MeshPacketError::WrongLayout { slot };
        if object.common.id != descriptor.id
            || object.kind() != descriptor.kind
            || object.common.parent != descriptor.parent
        {
            return Err(mismatch);
        }
        let Some(asset) = puppet_asset(links) else {
            if descriptor.puppet.is_some() {
                return Err(mismatch);
            }
            continue;
        };
        let Some(puppet) = descriptor.puppet else {
            return Err(mismatch);
        };
        let mdl = &asset.input;
        if !evaluator
            .puppet_source(slot)
            .is_some_and(|source| std::ptr::eq(source, mdl))
            || puppet.vertex_count as usize != mdl.vertices.len()
        {
            return Err(mismatch);
        }
        let name = asset.origin.name.as_bytes();
        let vertices = mdl.vertices.len();
        let indices = mdl.indices.len();
        if plan.rows == MAX_ROWS
            || name.len() > MAX_NAME_BYTES
            || vertices > MAX_VERTICES
            || indices > MAX_INDICES
        {
            return Err(MeshPacketError::LimitExceeded);
        }
        // The resolver's logical name is byte-exact with the UTF-8 model reference.
        if name.is_empty() || vertices == 0 || indices == 0 || indices % 3 != 0 {
            return Err(MeshPacketError::InvalidMesh { slot });
        }
        plan.encoded_bytes = checked_size(
            plan.encoded_bytes,
            [ROW, name.len(), product(vertices, 8)?, product(indices, 2)?],
        )?;
        if plan.encoded_bytes > MAX_BYTES {
            return Err(MeshPacketError::LimitExceeded);
        }
        plan.native_mesh_bytes = checked_size(
            plan.native_mesh_bytes,
            [
                NATIVE_ROW_BYTES,
                product(name.len(), 2)?,
                product(vertices, NATIVE_VERTEX_BYTES)?,
                product(indices, 2)?,
            ],
        )?;
        for vertex in &mdl.vertices {
            checkpoint(cancel)?;
            if vertex.uv.iter().any(|value| !value.is_finite()) {
                return Err(MeshPacketError::InvalidMesh { slot });
            }
        }
        for &index in &mdl.indices {
            checkpoint(cancel)?;
            if usize::from(index) >= vertices {
                return Err(MeshPacketError::InvalidMesh { slot });
            }
        }
        plan.rows += 1;
    }
    checkpoint(cancel)?;
    Ok(plan)
}

fn puppet_asset(links: &ObjectAssetLinks) -> Option<&AssetDocument<Mdl>> {
    let ObjectAssetLinks::Image { model, .. } = links else {
        return None;
    };
    model.puppet().map(std::sync::Arc::as_ref)
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), MeshPacketError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(MeshPacketError::Cancelled);
    }
    Ok(())
}

fn product(count: usize, size: usize) -> Result<usize, MeshPacketError> {
    count
        .checked_mul(size)
        .ok_or(MeshPacketError::LimitExceeded)
}

fn checked_size(size: usize, fields: [usize; 4]) -> Result<usize, MeshPacketError> {
    fields.into_iter().try_fold(size, |sum, field| {
        sum.checked_add(field).ok_or(MeshPacketError::LimitExceeded)
    })
}
