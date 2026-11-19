//! Own the final skinned Puppet mesh independently of Image's intermediate quads.
use super::compositor;
use glam::Vec3;
use glow::{HasContext, NativeBuffer};
use wallpaperengine_platform::{
    Result,
    wayland::{ContextLost, RenderBinding, RenderContext},
};
use wallpaperengine_scene::{Budget, Reservation, input::Mdl};

pub(super) struct PreparedPuppet {
    positions: Vec<u8>,
    uvs: Vec<u8>,
    indices: Vec<u8>,
    index_count: i32,
    cpu: Budget,
    storage: Reservation,
}

impl PreparedPuppet {
    pub(super) fn new(positions: &[Vec3], model: &Mdl, cpu: &Budget) -> Result<Self> {
        if positions.len() != model.vertices.len() || positions.is_empty() {
            return Err("Puppet vertex count does not match the model".into());
        }
        if model.indices.is_empty()
            || model.indices.len() % 3 != 0
            || model
                .indices
                .iter()
                .any(|&index| usize::from(index) >= positions.len())
            || positions.iter().any(|position| !position.is_finite())
            || model
                .vertices
                .iter()
                .any(|vertex| vertex.uv.iter().any(|uv| !uv.is_finite()))
        {
            return Err("invalid Puppet mesh".into());
        }
        let index_count = i32::try_from(model.indices.len())?;
        let position_bytes = positions
            .len()
            .checked_mul(12)
            .ok_or("Puppet position size overflow")?;
        let uv_bytes = positions
            .len()
            .checked_mul(8)
            .ok_or("Puppet UV size overflow")?;
        let index_bytes = model
            .indices
            .len()
            .checked_mul(2)
            .ok_or("Puppet index size overflow")?;
        let bytes = position_bytes
            .checked_add(uv_bytes)
            .and_then(|n| n.checked_add(index_bytes))
            .ok_or("Puppet mesh size overflow")?;
        let storage = cpu.reserve(bytes)?;
        let mut packed_positions = allocated(position_bytes)?;
        write_positions(&mut packed_positions, positions);
        let mut uvs = allocated(uv_bytes)?;
        for (chunk, uv) in uvs
            .chunks_exact_mut(4)
            .zip(model.vertices.iter().flat_map(|vertex| vertex.uv))
        {
            chunk.copy_from_slice(&uv.to_ne_bytes());
        }
        let mut indices = allocated(index_bytes)?;
        for (chunk, index) in indices.chunks_exact_mut(2).zip(&model.indices) {
            chunk.copy_from_slice(&index.to_ne_bytes());
        }
        Ok(Self {
            positions: packed_positions,
            uvs,
            indices,
            index_count,
            cpu: cpu.clone(),
            storage,
        })
    }
}

fn allocated(bytes: usize) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    output.try_reserve_exact(bytes)?;
    output.resize(bytes, 0);
    Ok(output)
}

fn write_positions(bytes: &mut [u8], positions: &[Vec3]) {
    for (chunk, value) in bytes
        .chunks_exact_mut(4)
        .zip(positions.iter().flat_map(|v| v.to_array()))
    {
        chunk.copy_from_slice(&value.to_ne_bytes());
    }
}

pub(super) struct DrawPuppet {
    binding: RenderBinding,
    positions_buffer: NativeBuffer,
    uv_buffer: NativeBuffer,
    index_buffer: NativeBuffer,
    index_count: i32,
    positions: Vec<u8>,
    cpu: Budget,
    _storage: Reservation,
    _gpu: Reservation,
}

impl DrawPuppet {
    pub(super) fn new(
        proof: &RenderContext<'_>,
        mut prepared: PreparedPuppet,
        gpu: &Budget,
    ) -> Result<Self> {
        let binding = proof.binding();
        binding.validate(proof)?;
        let gpu_bytes = prepared
            .positions
            .len()
            .checked_add(prepared.uvs.len())
            .and_then(|n| n.checked_add(prepared.indices.len()))
            .ok_or("Puppet GPU size overflow")?;
        let gpu_storage = gpu.reserve(gpu_bytes)?;
        let gl = proof.gl();
        compositor::check_gl(gl, "before Puppet mesh allocation")?;
        let mut buffers = Vec::with_capacity(3);
        let result = (|| -> Result<()> {
            for (data, usage) in [
                (prepared.positions.as_slice(), glow::DYNAMIC_DRAW),
                (prepared.uvs.as_slice(), glow::STATIC_DRAW),
                (prepared.indices.as_slice(), glow::STATIC_DRAW),
            ] {
                let buffer = unsafe { gl.create_buffer()? };
                buffers.push(buffer);
                // Upload index data through ARRAY_BUFFER so construction does not
                // change the caller's VAO element buffer binding.
                unsafe {
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
                    gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, data, usage);
                }
                compositor::check_gl(gl, "allocate Puppet mesh buffer")?;
            }
            unsafe { gl.bind_buffer(glow::ARRAY_BUFFER, None) };
            Ok(())
        })();
        if let Err(error) = result {
            if !error.is::<ContextLost>() && binding.validate(proof).is_ok() {
                unsafe {
                    gl.bind_buffer(glow::ARRAY_BUFFER, None);
                    for buffer in buffers {
                        proof.delete_buffer(buffer);
                    }
                }
            }
            return Err(error);
        }
        prepared.storage.resize(prepared.positions.len())?;
        Ok(Self {
            binding,
            positions_buffer: buffers[0],
            uv_buffer: buffers[1],
            index_buffer: buffers[2],
            index_count: prepared.index_count,
            positions: prepared.positions,
            cpu: prepared.cpu,
            _storage: prepared.storage,
            _gpu: gpu_storage,
        })
    }

    pub(super) fn update(&mut self, proof: &RenderContext<'_>, positions: &[Vec3]) -> Result<bool> {
        self.binding.validate(proof)?;
        if positions.len().checked_mul(12) != Some(self.positions.len())
            || positions.iter().any(|position| !position.is_finite())
        {
            return Err("Puppet pose does not match the prepared mesh".into());
        }
        let unchanged = self
            .positions
            .chunks_exact(4)
            .zip(positions.iter().flat_map(|position| position.to_array()))
            .all(|(bytes, value)| bytes == value.to_ne_bytes());
        if unchanged {
            return Ok(false);
        }
        // Preserve the last successful pose until the upload has completed.
        let _temporary = self.cpu.reserve(self.positions.len())?;
        let mut next = allocated(self.positions.len())?;
        write_positions(&mut next, positions);
        let gl = proof.gl();
        compositor::check_gl(gl, "before Puppet pose update")?;
        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.positions_buffer));
            gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, &next);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
        compositor::check_gl(gl, "update Puppet pose")?;
        self.positions = next;
        Ok(true)
    }

    /// Draw into the caller's framebuffer with its active program and VAO.
    ///
    /// # Safety
    /// The mesh's owning context must be current and validated through a live
    /// RenderContext. Attribute locations must belong to the active program.
    /// The caller restores ARRAY_BUFFER and its quad attributes before drawing
    /// another Image pass. This sets the VAO's ELEMENT_ARRAY_BUFFER binding.
    pub(super) unsafe fn draw(&self, gl: &glow::Context, position: u32, uv: Option<u32>) {
        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.positions_buffer));
            gl.enable_vertex_attrib_array(position);
            gl.vertex_attrib_pointer_f32(position, 3, glow::FLOAT, false, 12, 0);
            if let Some(uv) = uv {
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.uv_buffer));
                gl.enable_vertex_attrib_array(uv);
                gl.vertex_attrib_pointer_f32(uv, 2, glow::FLOAT, false, 8, 0);
            }
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.index_buffer));
            gl.draw_elements(glow::TRIANGLES, self.index_count, glow::UNSIGNED_SHORT, 0);
        }
    }

    pub(super) fn release(self, proof: &RenderContext<'_>) {
        if self.binding.validate(proof).is_err() {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "fatal: Puppet mesh released on a foreign or lost render context"
            );
            std::process::abort();
        }
        unsafe {
            proof.delete_buffer(self.positions_buffer);
            proof.delete_buffer(self.uv_buffer);
            proof.delete_buffer(self.index_buffer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, sync::atomic::AtomicBool};
    use wallpaperengine_scene::input::{CheckedReader, MdlLimits, RawMdl, ReadBudget};

    fn model() -> Mdl {
        let bytes =
            include_bytes!("../../../../tests/rewrite/fixtures/puppet-effects/models/card.mdl");
        let cancel = AtomicBool::new(false);
        let mut read = ReadBudget::new(bytes.len() as u64, &cancel);
        RawMdl::parse(
            &mut CheckedReader::new(Cursor::new(bytes), &mut read).unwrap(),
            MdlLimits::default(),
        )
        .unwrap()
        .validate(&read)
        .unwrap()
    }

    #[test]
    fn mesh_preparation_preserves_authored_uvs_and_indices_and_returns_budget() {
        let model = model();
        let positions: Vec<_> = model
            .vertices
            .iter()
            .map(|vertex| Vec3::from_array(vertex.position))
            .collect();
        let bytes = model.vertices.len() * 20 + model.indices.len() * 2;
        let cpu = Budget::new(bytes).unwrap();
        let prepared = PreparedPuppet::new(&positions, &model, &cpu).unwrap();
        assert_eq!(cpu.used(), bytes);
        for (slot, position) in positions.iter().enumerate() {
            for (axis, value) in position.to_array().iter().enumerate() {
                let offset = slot * 12 + axis * 4;
                assert_eq!(
                    &prepared.positions[offset..offset + 4],
                    &value.to_ne_bytes()
                );
            }
        }
        for (slot, vertex) in model.vertices.iter().enumerate() {
            for (axis, value) in vertex.uv.iter().enumerate() {
                let offset = slot * 8 + axis * 4;
                assert_eq!(&prepared.uvs[offset..offset + 4], &value.to_ne_bytes());
            }
        }
        for (slot, index) in model.indices.iter().enumerate() {
            assert_eq!(
                &prepared.indices[slot * 2..slot * 2 + 2],
                &index.to_ne_bytes()
            );
        }
        assert!(PreparedPuppet::new(&positions, &model, &cpu).is_err());
        drop(prepared);
        assert_eq!(cpu.used(), 0);
        assert!(PreparedPuppet::new(&positions, &model, &cpu).is_ok());
        assert_eq!(cpu.used(), 0);
    }

    #[test]
    fn invalid_pose_or_topology_is_rejected_before_budget_is_charged() {
        let mut model = model();
        let mut positions: Vec<_> = model
            .vertices
            .iter()
            .map(|vertex| Vec3::from_array(vertex.position))
            .collect();
        let cpu = Budget::default();
        assert!(PreparedPuppet::new(&positions[..positions.len() - 1], &model, &cpu).is_err());
        positions[0].x = f32::NAN;
        assert!(PreparedPuppet::new(&positions, &model, &cpu).is_err());
        positions[0].x = 0.0;
        model.indices[0] = u16::MAX;
        assert!(PreparedPuppet::new(&positions, &model, &cpu).is_err());
        assert_eq!(cpu.used(), 0);
    }
}
