//! Resolved object order and static puppet geometry transferred to the native scene plan.
use super::SceneFrameEvaluator;
use crate::input::{
    AssetDocument, BlendingMode, ComboValue, CullingMode, DepthTestMode, DepthWriteMode,
    EffectCommand, EffectPassRoute, MaterialMetadata, Mdl, MdlClip, ObjectAssetLinks,
    ObjectOrderError, ParticleSheet, ProjectKind, ProjectMetadata, PropertyKind, ResolvedModel,
    ResolvedParticle, SceneAssetGraph, SceneObjectOrder, SceneSettings, SettingValue, Tex,
    TexEmbeddedFormat, TextureFormat, UserSetting,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{collections::BTreeMap, io::Write, sync::Arc};

const VERSION: u16 = 2;
const TYPED_SETTINGS_VERSION: u16 = 3;
const TYPED_MATERIAL_VERSION: u16 = 4;
const TYPED_SCENE_OBJECTS_VERSION: u16 = 14;
const MULTI_IMAGE_TEXTURE_VERSION: u16 = 15;
const PARTICLE_SHEET_FORMAT_VERSION: u16 = 16;
const PUPPET_CLOCK_VERSION: u16 = 17;
const IMAGE_FORMAT_VERSION: u16 = 18;
const DEFERRED_IMAGE_VERSION: u16 = 19;
const GENERATED_BLOOM_IMAGE_VERSION: u16 = 23;
const CAMERA_ZOOM_VERSION: u16 = 21;
const GENERAL_ZOOM_VERSION: u16 = 22;
const GROUP_PARALLAX_VERSION: u16 = 24;
const DIRECT_MESH_VERSION: u16 = 25;
const PARTICLE_SHEETS: u16 = 1;
const PUPPET_EVENTS: u16 = 2;
const CHILD_PARTICLE_SHEETS: u16 = 4;
const IMAGE_MODELS: u16 = 8;
const MATERIALS: u16 = 16;
const EFFECTS: u16 = 32;
const PROJECT: u16 = 64;
const SCENE_SETTINGS: u16 = 128;
const IMAGE_TEXTURES: u16 = 256;
const SCENE_OBJECTS: u16 = 512;
const PARTICLE_DEFINITIONS: u16 = 1024;
const NATIVE_UPLOAD_FORMATS: u16 = 2048;
const SEPARATE_RENDER_ORDER: u16 = 4096;
const EFFECT_VISIBILITY_CLOCKS: u16 = 1 << 13;
const EFFECT_FBO_FIT: u16 = 1 << 14;
const EFFECT_FBO_EXTENT: u16 = 1 << 15;
const MODEL_ROW_BYTES: usize = 36;
const MAX_PARTICLE_CHILDREN: usize = 256;
const MAX_PARTICLE_PATH: usize = 15;
const MAX_EVENTS: usize = 65_536;
const SHEET_ROW_BYTES: usize = 20;
const CHILD_SHEET_ROW_BYTES: usize = 24;
const NATIVE_SHEET_ROW_BYTES: usize = 64;
const HEADER: usize = 32;
const ROW: usize = 48;
const MAX_BYTES: usize = 32 << 20;
const MAX_BYTES_WITH_TEXTURES: usize = 128 << 20;
const MAX_ROWS: u32 = 16 << 10;
const MAX_DEPENDENCIES: usize = 64 << 10;
const MAX_NAME_BYTES: usize = 1 << 20;
const MAX_VERTICES: usize = 65_536;
const MAX_INDICES: usize = 3_000_000;

// Native payload estimates for LWMP. The native index vector moves
// into its destination, while UV import can coexist with two vertex buffers.
const NATIVE_VERTEX_BYTES: usize = 128;
const NATIVE_ROW_BYTES: usize = 512;
const NATIVE_ORDER_ROW_BYTES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeshPacketError {
    Cancelled,
    Allocation,
    LimitExceeded,
    ObjectCount,
    ObjectOrder(ObjectOrderError),
    InvalidParticleSheet { slot: usize },
    InvalidProject,
    InvalidImageTexture,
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
    order: SceneObjectOrder,
    sheets: &'a [ParticleSheet],
    sheet_rows: u32,
    child_sheet_rows: u32,
    model_rows: u32,
    materials: Vec<u8>,
    effects: Vec<u8>,
    effect_fbo_flags: u16,
    generated_bloom: Vec<u8>,
    project: Vec<u8>,
    scene_settings: Vec<u8>,
    scene_objects: Vec<u8>,
    camera_zoom: bool,
    general_zoom: bool,
    group_parallax: bool,
    direct_mesh: bool,
    effect_visibility_clocks: bool,
    particle_definitions: Vec<u8>,
    image_textures: Option<&'a BTreeMap<String, Tex>>,
    native_upload_formats: Option<&'a BTreeMap<String, TextureFormat>>,
    event_rows: u32,
    encoded_bytes: usize,
    native_mesh_bytes: usize,
    rows: u32,
}

impl MeshPacketPlan<'_> {
    pub fn encoded_bytes(&self) -> usize {
        self.encoded_bytes
    }

    pub fn image_texture_capacity(&self, cancel: &AtomicBool) -> Result<usize, MeshPacketError> {
        let pending_sheets = if self.sheets.is_empty() {
            let (roots, children, depth) = self
                .graph
                .particle_sheet_counts(|| !cancel.load(Ordering::Relaxed))
                .ok_or(MeshPacketError::Cancelled)?;
            checked_size(
                4 * (usize::from(roots > 0) + usize::from(children > 0)),
                [
                    product(roots, SHEET_ROW_BYTES + 4)?,
                    product(children, CHILD_SHEET_ROW_BYTES + 4)?,
                    product(depth, 4)?,
                ],
            )?
        } else {
            0
        };
        // A formatted sheet selects v16, whose TEX rows all carry an image count.
        let count_bytes = if pending_sheets != 0
            || self.event_rows != 0
            || self.camera_zoom
            || self.graph.generated_bloom().is_some()
            || self.sheets.iter().any(|row| row.format.is_some())
        {
            4 * MAX_ROWS as usize
        } else {
            0
        };
        Ok(MAX_BYTES_WITH_TEXTURES
            .saturating_sub(self.encoded_bytes + 4)
            .saturating_sub(pending_sheets + count_bytes))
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
        let deferred_images = self.image_textures.is_some_and(has_deferred_images);
        let sheet_formats = self.has_sheet_formats() || deferred_images;
        let version = if self.direct_mesh {
            DIRECT_MESH_VERSION
        } else if self.group_parallax {
            GROUP_PARALLAX_VERSION
        } else if !self.generated_bloom.is_empty() {
            GENERATED_BLOOM_IMAGE_VERSION
        } else if self.general_zoom {
            GENERAL_ZOOM_VERSION
        } else if self.camera_zoom {
            CAMERA_ZOOM_VERSION
        } else if deferred_images {
            DEFERRED_IMAGE_VERSION
        } else if self.native_upload_formats.is_some() {
            IMAGE_FORMAT_VERSION
        } else if self.event_rows != 0 {
            PUPPET_CLOCK_VERSION
        } else if sheet_formats {
            PARTICLE_SHEET_FORMAT_VERSION
        } else if self.image_textures.is_some_and(needs_image_counts) {
            MULTI_IMAGE_TEXTURE_VERSION
        } else if !self.scene_objects.is_empty() {
            TYPED_SCENE_OBJECTS_VERSION
        } else if !self.materials.is_empty() {
            TYPED_MATERIAL_VERSION
        } else if !self.scene_settings.is_empty() {
            TYPED_SETTINGS_VERSION
        } else {
            VERSION
        };
        packet.extend_from_slice(&version.to_le_bytes());
        let mut flags = 0;
        if self.sheet_rows != 0 {
            flags |= PARTICLE_SHEETS;
        }
        if self.event_rows != 0 {
            flags |= PUPPET_EVENTS;
        }
        if self.child_sheet_rows != 0 {
            flags |= CHILD_PARTICLE_SHEETS;
        }
        if self.model_rows != 0 {
            flags |= IMAGE_MODELS;
        }
        if !self.materials.is_empty() {
            flags |= MATERIALS;
        }
        if !self.effects.is_empty() {
            flags |= EFFECTS;
        }
        flags |= self.effect_fbo_flags;
        if !self.project.is_empty() {
            flags |= PROJECT;
        }
        if !self.scene_settings.is_empty() {
            flags |= SCENE_SETTINGS;
        }
        if !self.scene_objects.is_empty() {
            flags |= SCENE_OBJECTS;
        }
        if !self.particle_definitions.is_empty() {
            flags |= PARTICLE_DEFINITIONS;
        }
        if self.image_textures.is_some() {
            flags |= IMAGE_TEXTURES;
        }
        if self.native_upload_formats.is_some() {
            flags |= NATIVE_UPLOAD_FORMATS;
        }
        if self.effect_visibility_clocks {
            flags |= EFFECT_VISIBILITY_CLOCKS;
        }
        if self.order.separate_render_order().is_some() {
            flags |= SEPARATE_RENDER_ORDER;
        }
        packet.extend_from_slice(&flags.to_le_bytes());
        packet.extend_from_slice(&(self.encoded_bytes as u64).to_le_bytes());
        packet.extend_from_slice(&self.layout.identity().generation.to_le_bytes());
        packet.extend_from_slice(&self.rows.to_le_bytes());
        packet.extend_from_slice(&(self.layout.objects().len() as u32).to_le_bytes());
        for object in self.layout.objects() {
            checkpoint(cancel)?;
            packet.extend_from_slice(&object.id.to_le_bytes());
        }
        for slot in self.order.creation() {
            checkpoint(cancel)?;
            packet.extend_from_slice(&slot.to_le_bytes());
        }
        if let Some(render) = self.order.separate_render_order() {
            for slot in render {
                checkpoint(cancel)?;
                packet.extend_from_slice(&slot.to_le_bytes());
            }
        }
        for dependencies in self.order.dependencies() {
            checkpoint(cancel)?;
            packet.extend_from_slice(&(dependencies.len() as u32).to_le_bytes());
            for slot in dependencies {
                checkpoint(cancel)?;
                packet.extend_from_slice(&slot.to_le_bytes());
            }
        }
        if self.sheet_rows != 0 {
            packet.extend_from_slice(&self.sheet_rows.to_le_bytes());
            for row in self.sheets.iter().filter(|row| row.children.is_empty()) {
                checkpoint(cancel)?;
                packet.extend_from_slice(&(row.slot as u32).to_le_bytes());
                encode_grid(&mut packet, row, sheet_formats);
            }
        }
        if self.child_sheet_rows != 0 {
            packet.extend_from_slice(&self.child_sheet_rows.to_le_bytes());
            for row in self.sheets.iter().filter(|row| !row.children.is_empty()) {
                checkpoint(cancel)?;
                packet.extend_from_slice(&(row.slot as u32).to_le_bytes());
                packet.extend_from_slice(&(row.children.len() as u32).to_le_bytes());
                for index in &row.children {
                    packet.extend_from_slice(&index.to_le_bytes());
                }
                encode_grid(&mut packet, row, sheet_formats);
            }
        }
        if self.model_rows != 0 {
            packet.extend_from_slice(&self.model_rows.to_le_bytes());
            for (slot, links) in self.graph.objects().iter().enumerate() {
                checkpoint(cancel)?;
                let ObjectAssetLinks::Image { model, .. } = links else {
                    continue;
                };
                encode_model(&mut packet, slot, model, cancel)?;
            }
            if let Some((model, _)) = self.graph.generated_bloom() {
                encode_model(&mut packet, self.graph.objects().len(), model, cancel)?;
            }
        }
        for table in [
            &self.materials,
            &self.effects,
            &self.project,
            &self.scene_settings,
            &self.scene_objects,
            &self.particle_definitions,
        ] {
            for chunk in table.chunks(64 << 10) {
                checkpoint(cancel)?;
                packet.extend_from_slice(chunk);
            }
        }
        if let Some(textures) = self.image_textures {
            encode_textures(
                &mut packet,
                textures,
                version >= MULTI_IMAGE_TEXTURE_VERSION,
                true,
                cancel,
            )?;
        }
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
        if self.event_rows != 0 {
            packet.extend_from_slice(&self.event_rows.to_le_bytes());
            for (links, object) in self.graph.objects().iter().zip(self.layout.objects()) {
                checkpoint(cancel)?;
                let Some(asset) = puppet_asset(links) else {
                    continue;
                };
                let mdl = &asset.input;
                let clips = clock_clips(mdl);
                let count = clips.clone().count();
                if count == 0 {
                    continue;
                }
                packet.extend_from_slice(&object.id.to_le_bytes());
                packet.extend_from_slice(&(count as u32).to_le_bytes());
                for clip in clips {
                    let duration = (clip.tracks[0].len() - 1) as f32 / clip.fps;
                    packet.extend_from_slice(&clip.id.to_le_bytes());
                    packet.extend_from_slice(&duration.to_le_bytes());
                    packet.extend_from_slice(&u32::from(clip.looped).to_le_bytes());
                    packet.extend_from_slice(&(clip.markers.len() as u32).to_le_bytes());
                    for marker in &clip.markers {
                        checkpoint(cancel)?;
                        let payload = mdl.marker_payload(marker).expect("preflighted event");
                        packet.extend_from_slice(&marker.position.to_le_bytes());
                        packet.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                        packet.extend_from_slice(payload);
                    }
                }
            }
        }
        checkpoint(cancel)?;
        if let Some(formats) = self.native_upload_formats {
            packet.extend_from_slice(&(formats.len() as u32).to_le_bytes());
            for (name, format) in formats {
                checkpoint(cancel)?;
                packet.extend_from_slice(&(name.len() as u32).to_le_bytes());
                packet.extend_from_slice(name.as_bytes());
                packet.extend_from_slice(&(*format as u32).to_le_bytes());
            }
        }
        packet.extend_from_slice(&self.generated_bloom);
        debug_assert_eq!(packet.len(), self.encoded_bytes);
        Ok(packet)
    }
}

fn encode_model(
    packet: &mut Vec<u8>,
    slot: usize,
    model: &ResolvedModel,
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    let doc = model.document();
    let data = &doc.input;
    let names = [
        doc.origin.name.as_bytes(),
        data.material.as_bytes(),
        data.puppet.as_deref().unwrap_or_default().as_bytes(),
    ];
    let flags = u32::from(data.solidlayer)
        | (u32::from(data.fullscreen) << 1)
        | (u32::from(data.passthrough) << 2)
        | (u32::from(data.autosize) << 3)
        | (u32::from(data.nopadding) << 4)
        | (u32::from(data.width.is_some()) << 5)
        | (u32::from(data.height.is_some()) << 6)
        | (u32::from(data.direct_mesh) << 7);
    packet.extend_from_slice(&(slot as u32).to_le_bytes());
    packet.extend_from_slice(&flags.to_le_bytes());
    packet.extend_from_slice(&data.width.unwrap_or_default().to_le_bytes());
    packet.extend_from_slice(&data.height.unwrap_or_default().to_le_bytes());
    packet.extend_from_slice(&data.cropoffset.x.to_le_bytes());
    packet.extend_from_slice(&data.cropoffset.y.to_le_bytes());
    for name in names {
        packet.extend_from_slice(&(name.len() as u32).to_le_bytes());
    }
    for name in names {
        for chunk in name.chunks(64 << 10) {
            checkpoint(cancel)?;
            packet.extend_from_slice(chunk);
        }
    }
    Ok(())
}

fn collect_material<'a>(
    materials: &mut BTreeMap<&'a [u8], &'a MaterialMetadata>,
    material: &'a AssetDocument<MaterialMetadata>,
) {
    materials.insert(material.origin.name.as_bytes(), &material.input);
}

fn collect_particle_materials<'a>(
    materials: &mut BTreeMap<&'a [u8], &'a MaterialMetadata>,
    children: &'a [Option<Arc<ResolvedParticle>>],
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    for child in children.iter().flatten() {
        checkpoint(cancel)?;
        if let Some(material) = child.material() {
            collect_material(materials, material);
        }
        collect_particle_materials(materials, child.children(), cancel)?;
    }
    Ok(())
}

fn encode_materials(
    graph: &SceneAssetGraph,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, MeshPacketError> {
    let mut materials = BTreeMap::new();
    for material in graph.generated_materials() {
        checkpoint(cancel)?;
        collect_material(&mut materials, material);
    }
    for links in graph.objects() {
        checkpoint(cancel)?;
        match links {
            ObjectAssetLinks::Image { model, effects } => {
                collect_material(&mut materials, model.material());
                for effect in effects {
                    for material in effect.pass_materials().iter().flatten() {
                        checkpoint(cancel)?;
                        collect_material(&mut materials, material);
                    }
                }
            }
            ObjectAssetLinks::ParticleInline { material, .. } => {
                if let Some(material) = material {
                    collect_material(&mut materials, material);
                }
            }
            ObjectAssetLinks::ParticleExternal { definition } => {
                if let Some(material) = definition.material() {
                    collect_material(&mut materials, material);
                }
            }
            ObjectAssetLinks::CameraPath(_) | ObjectAssetLinks::None => {}
        }
        collect_particle_materials(&mut materials, links.particle_children(), cancel)?;
    }
    let mut packet = Vec::new();
    if materials.is_empty() {
        return Ok(packet);
    }
    write_word(&mut packet, materials.len())?;
    for (name, material) in materials {
        checkpoint(cancel)?;
        write_name(&mut packet, name)?;
        write_word(&mut packet, material.passes.len())?;
        for pass in &material.passes {
            checkpoint(cancel)?;
            let blending = match pass.blending {
                BlendingMode::Normal => 0,
                BlendingMode::Translucent => 1,
                BlendingMode::Additive => 2,
                BlendingMode::AlphaToCoverage => 3,
            };
            let modes = blending
                | ((pass.cull_mode == CullingMode::Normal) as usize) << 2
                | ((pass.depth_test == DepthTestMode::Enabled) as usize) << 3
                | ((pass.depth_write == DepthWriteMode::Enabled) as usize) << 4;
            write_word(&mut packet, modes)?;
            write_name(&mut packet, pass.shader.as_bytes())?;
            for textures in [&pass.textures, &pass.user_textures] {
                write_word(&mut packet, textures.len())?;
                for (&slot, name) in textures {
                    checkpoint(cancel)?;
                    if slot > i32::MAX as usize {
                        return Err(MeshPacketError::LimitExceeded);
                    }
                    write_word(&mut packet, slot)?;
                    write_name(&mut packet, name.as_bytes())?;
                }
            }
            write_word(&mut packet, pass.combos.len())?;
            for (name, &value) in &pass.combos {
                checkpoint(cancel)?;
                write_name(&mut packet, name.as_bytes())?;
                append_document_bytes(&mut packet, &value.to_le_bytes())?;
            }
            let start = packet.len();
            write_word(&mut packet, 0)?;
            if !pass.constants.is_empty() {
                encode_setting_map(&mut packet, &pass.constants, cancel)?;
                let length = packet.len() - start - 4;
                packet[start..start + 4].copy_from_slice(&(length as u32).to_le_bytes());
            }
        }
    }
    Ok(packet)
}

fn encode_project(
    project: &ProjectMetadata,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, MeshPacketError> {
    fn combo(packet: &mut Vec<u8>, value: &ComboValue, key: &str) -> Result<(), MeshPacketError> {
        write_name(packet, key.as_bytes())?;
        match value {
            ComboValue::String(value) => {
                write_word(packet, 0)?;
                write_name(packet, value.as_bytes())
            }
            ComboValue::Signed(value) => {
                write_word(packet, 1)?;
                append_document_bytes(packet, &value.to_le_bytes())
            }
            ComboValue::Unsigned(value) => {
                write_word(packet, 2)?;
                append_document_bytes(packet, &value.to_le_bytes())
            }
            ComboValue::Float(value) if value.is_finite() => {
                write_word(packet, 3)?;
                append_document_bytes(packet, &value.to_le_bytes())
            }
            ComboValue::Float(_) => Err(MeshPacketError::InvalidProject),
        }
    }
    fn floats(packet: &mut Vec<u8>, values: &[f32]) -> Result<(), MeshPacketError> {
        for value in values {
            if !value.is_finite() {
                return Err(MeshPacketError::InvalidProject);
            }
            append_document_bytes(packet, &value.to_le_bytes())?;
        }
        Ok(())
    }
    let mut packet = Vec::new();
    let flags = usize::from(project.supports_audio_processing)
        | (usize::from(project.workshop_id.is_some()) << 1);
    write_word(&mut packet, flags)?;
    write_name(&mut packet, project.title.as_bytes())?;
    write_name(&mut packet, project.file.as_bytes())?;
    if let Some(id) = &project.workshop_id {
        write_name(&mut packet, id.as_bytes())?;
    }
    if project.properties.len() > 4096 {
        return Err(MeshPacketError::LimitExceeded);
    }
    write_word(&mut packet, project.properties.len())?;
    for property in &project.properties {
        checkpoint(cancel)?;
        write_name(&mut packet, property.name.as_bytes())?;
        write_name(&mut packet, property.text.as_bytes())?;
        match &property.kind {
            PropertyKind::Boolean(value) => {
                write_word(&mut packet, 0)?;
                write_word(&mut packet, usize::from(*value))?;
            }
            PropertyKind::Slider {
                value,
                min,
                max,
                step,
            } => {
                write_word(&mut packet, 1)?;
                floats(&mut packet, &[*value, *min, *max, *step])?;
            }
            PropertyKind::Color(color) => {
                write_word(&mut packet, 2)?;
                floats(&mut packet, color)?;
            }
            PropertyKind::Combo {
                options, initial, ..
            } => {
                write_word(&mut packet, 3)?;
                combo(&mut packet, initial, &initial.key())?;
                write_word(&mut packet, options.len())?;
                for option in options {
                    checkpoint(cancel)?;
                    combo(&mut packet, &option.value, &option.key)?;
                    write_name(&mut packet, option.label.as_bytes())?;
                }
            }
            PropertyKind::Text => write_word(&mut packet, 4)?,
            PropertyKind::TextInput(value)
            | PropertyKind::UserShortcut(value)
            | PropertyKind::File(value)
            | PropertyKind::Directory(value)
            | PropertyKind::SceneTexture(value) => {
                let tag = match &property.kind {
                    PropertyKind::File(_) | PropertyKind::Directory(_) => 6,
                    PropertyKind::SceneTexture(_) => 7,
                    _ => 5,
                };
                write_word(&mut packet, tag)?;
                write_name(&mut packet, value.as_bytes())?;
            }
        }
    }
    Ok(packet)
}

fn encode_scene_settings(
    scene: &SceneSettings,
    write_default_zoom: bool,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, MeshPacketError> {
    let mut packet = Vec::new();
    let camera = &scene.camera;
    let general = &scene.general;
    for value in [camera.center, camera.eye, camera.up] {
        for axis in value.to_array() {
            append_document_bytes(&mut packet, &axis.to_le_bytes())?;
        }
    }
    let flags = usize::from(general.camerapreview) | (usize::from(scene.projection.is_auto) << 1);
    write_word(&mut packet, flags)?;
    append_document_bytes(&mut packet, &scene.projection.width.to_le_bytes())?;
    append_document_bytes(&mut packet, &scene.projection.height.to_le_bytes())?;
    for setting in [
        &general.ambientcolor,
        &general.skylightcolor,
        &general.clearcolor,
        &general.camerafade,
        &general.bloom,
        &general.bloomstrength,
        &general.bloomthreshold,
        &general.cameraparallax,
        &general.cameraparallaxamount,
        &general.cameraparallaxdelay,
        &general.cameraparallaxmouseinfluence,
        &general.camerashake,
        &general.camerashakeamplitude,
        &general.camerashakeroughness,
        &general.camerashakespeed,
        &camera.nearz,
        &camera.farz,
        &camera.fov,
    ] {
        encode_scene_setting(&mut packet, setting, cancel)?;
    }
    if let Some(zoom) = &general.zoom {
        encode_scene_setting(&mut packet, zoom, cancel)?;
    } else if write_default_zoom {
        write_word(&mut packet, 3)?;
        append_document_bytes(&mut packet, &1.0f32.to_le_bytes())?;
    }
    Ok(packet)
}

fn encode_texture_map(
    packet: &mut Vec<u8>,
    textures: &BTreeMap<usize, String>,
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    write_word(packet, textures.len())?;
    for (&slot, name) in textures {
        checkpoint(cancel)?;
        if slot > i32::MAX as usize {
            return Err(MeshPacketError::LimitExceeded);
        }
        write_word(packet, slot)?;
        write_name(packet, name.as_bytes())?;
    }
    Ok(())
}

fn encode_image_effects(
    packet: &mut Vec<u8>,
    effects: &[crate::input::ImageEffectReference],
    evaluator: Option<(&SceneFrameEvaluator<'_>, i32)>,
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    write_word(packet, effects.len())?;
    for (index, effect) in effects.iter().enumerate() {
        checkpoint(cancel)?;
        append_document_bytes(packet, &effect.id.to_le_bytes())?;
        write_name(packet, effect.name.as_bytes())?;
        write_name(packet, effect.file_reference.as_bytes())?;
        let index = u32::try_from(index).map_err(|_| MeshPacketError::LimitExceeded)?;
        let has_keys = evaluator
            .is_some_and(|(evaluator, id)| evaluator.has_effect_visibility_timeline(id, index));
        encode_scene_setting_with_keys(packet, &effect.visible, has_keys, cancel)?;
        write_word(packet, effect.passes.len())?;
        for pass in &effect.passes {
            checkpoint(cancel)?;
            append_document_bytes(packet, &pass.id.to_le_bytes())?;
            write_word(packet, pass.combos.len())?;
            for (name, value) in &pass.combos {
                checkpoint(cancel)?;
                write_name(packet, name.as_bytes())?;
                append_document_bytes(packet, &value.to_le_bytes())?;
            }
            encode_setting_map(packet, &pass.constants, cancel)?;
            for textures in [&pass.textures, &pass.user_textures] {
                encode_texture_map(packet, textures, cancel)?;
            }
        }
    }
    Ok(())
}

fn encode_image(
    packet: &mut Vec<u8>,
    image: &crate::input::ImagePayload,
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    write_name(packet, image.model_reference.as_bytes())?;
    for setting in [
        &image.scale,
        &image.angles,
        &image.visible,
        &image.alpha,
        &image.color,
    ] {
        encode_scene_setting(packet, setting, cancel)?;
    }
    write_name(packet, image.alignment.as_bytes())?;
    for setting in [
        &image.size,
        &image.parallax_depth,
        &image.color_blend_mode,
        &image.brightness,
    ] {
        encode_scene_setting(packet, setting, cancel)?;
    }
    write_word(packet, image.animation_layers.len())?;
    for layer in &image.animation_layers {
        checkpoint(cancel)?;
        append_document_bytes(packet, &layer.id.to_le_bytes())?;
        write_word(packet, usize::from(layer.additive))?;
        for setting in [&layer.rate, &layer.visible, &layer.blend, &layer.animation] {
            encode_scene_setting(packet, setting, cancel)?;
        }
    }
    if let Some(patch) = &image.instance_texture_patch {
        for textures in [&patch.textures, &patch.user_textures] {
            encode_texture_map(packet, textures, cancel)?;
        }
    } else {
        write_word(packet, 0)?;
        write_word(packet, 0)?;
    }
    Ok(())
}

fn encode_generated_bloom(
    graph: &SceneAssetGraph,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, MeshPacketError> {
    let (common, image) = graph.generated_bloom_image();
    let mut packet = Vec::new();
    append_document_bytes(&mut packet, &common.id.to_le_bytes())?;
    write_name(&mut packet, common.name.as_bytes())?;
    for setting in [
        &common.origin,
        &common.scale,
        &common.angles,
        &common.visible,
    ] {
        encode_scene_setting(&mut packet, setting, cancel)?;
    }
    encode_image_effects(&mut packet, &image.effects, None, cancel)?;
    encode_image(&mut packet, &image, cancel)?;
    Ok(packet)
}

fn encode_scene_objects(
    graph: &SceneAssetGraph,
    evaluator: &SceneFrameEvaluator<'_>,
    camera_zoom: bool,
    group_parallax: bool,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, MeshPacketError> {
    let input = graph.input();
    let mut packet = Vec::new();
    // An empty Scene still carries the count so native skips disk I/O.
    write_word(&mut packet, input.objects.len())?;
    for object in &input.objects {
        checkpoint(cancel)?;
        let common = &object.common;
        append_document_bytes(&mut packet, &common.id.to_le_bytes())?;
        write_name(&mut packet, common.name.as_bytes())?;
        write_word(&mut packet, usize::from(common.parent.is_some()))?;
        if let Some(parent) = common.parent {
            append_document_bytes(&mut packet, &parent.to_le_bytes())?;
        }
        write_word(&mut packet, common.dependencies.len())?;
        for dependency in &common.dependencies {
            checkpoint(cancel)?;
            append_document_bytes(&mut packet, &dependency.to_le_bytes())?;
        }
        for setting in [
            &common.origin,
            &common.scale,
            &common.angles,
            &common.visible,
        ] {
            encode_scene_setting(&mut packet, setting, cancel)?;
        }
        if camera_zoom {
            let zoom = object.camera_zoom();
            write_word(&mut packet, usize::from(zoom.is_some()))?;
            if let Some(zoom) = zoom {
                encode_scene_setting(&mut packet, zoom, cancel)?;
            }
        }
        if group_parallax {
            let depth = common.group_parallax_depth.as_ref();
            write_word(&mut packet, usize::from(depth.is_some()))?;
            if let Some(depth) = depth {
                encode_scene_setting(&mut packet, depth, cancel)?;
            }
        }
        let effects = object
            .image()
            .map_or(&[][..], |image| image.effects.as_slice());
        encode_image_effects(&mut packet, effects, Some((evaluator, common.id)), cancel)?;
        let text = object.text();
        write_word(&mut packet, usize::from(text.is_some()))?;
        if let Some(text) = text {
            encode_scene_setting(&mut packet, &text.text, cancel)?;
            write_name(&mut packet, text.font.as_bytes())?;
            encode_scene_setting(&mut packet, &text.pointsize, cancel)?;
            for component in text.size.to_array() {
                append_document_bytes(&mut packet, &component.to_le_bytes())?;
            }
            for setting in [&text.scale, &text.color, &text.alpha, &text.visible] {
                encode_scene_setting(&mut packet, setting, cancel)?;
            }
            write_name(&mut packet, text.alignment.as_bytes())?;
            write_name(&mut packet, text.verticalalign.as_bytes())?;
            for component in text.padding.to_array() {
                append_document_bytes(&mut packet, &component.to_le_bytes())?;
            }
        }
        let image = object.image();
        write_word(&mut packet, usize::from(image.is_some()))?;
        if let Some(image) = image {
            encode_image(&mut packet, image, cancel)?;
        }
        let sound = object.sound();
        write_word(&mut packet, usize::from(sound.is_some()))?;
        if let Some(sound) = sound {
            let flags =
                usize::from(sound.start_silent) | (usize::from(sound.playbackmode.is_some()) << 1);
            write_word(&mut packet, flags)?;
            if let Some(mode) = &sound.playbackmode {
                write_name(&mut packet, mode.as_bytes())?;
            }
            write_word(&mut packet, sound.sounds.len())?;
            for name in &sound.sounds {
                checkpoint(cancel)?;
                write_name(&mut packet, name.as_bytes())?;
            }
        }
        let particle = object.particle();
        write_word(&mut packet, usize::from(particle.is_some()))?;
        if let Some(particle) = particle {
            let instance = &particle.instance_override;
            for setting in [
                &particle.scale,
                &particle.angles,
                &particle.visible,
                &particle.parallax_depth,
                &instance.enabled,
                &instance.alpha,
                &instance.size,
                &instance.lifetime,
                &instance.rate,
                &instance.speed,
                &instance.count,
                &instance.color,
                &instance.colorn,
            ] {
                encode_scene_setting(&mut packet, setting, cancel)?;
            }
            match &particle.source {
                crate::input::ParticleSource::Inline(definition) => {
                    write_word(&mut packet, 1)?;
                    encode_particle_definition(&mut packet, definition, cancel)?;
                }
                crate::input::ParticleSource::Reference(path) => {
                    write_word(&mut packet, 0)?;
                    write_name(&mut packet, path.as_bytes())?;
                }
            }
        }
    }
    Ok(packet)
}

fn encode_emitters(
    packet: &mut Vec<u8>,
    emitters: &[crate::input::ParticleEmitter],
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    write_word(packet, emitters.len())?;
    for emitter in emitters {
        checkpoint(cancel)?;
        append_document_bytes(packet, &emitter.id.to_le_bytes())?;
        write_name(packet, emitter.name.as_bytes())?;
        for vector in [
            emitter.directions,
            emitter.distance_min,
            emitter.distance_max,
            emitter.origin,
        ] {
            for value in vector.to_array() {
                append_document_bytes(packet, &value.to_le_bytes())?;
            }
        }
        for value in emitter.sign.to_array() {
            append_document_bytes(packet, &value.to_le_bytes())?;
        }
        append_document_bytes(packet, &emitter.instantaneous.to_le_bytes())?;
        for value in [emitter.speed_min, emitter.speed_max, emitter.rate] {
            append_document_bytes(packet, &value.to_le_bytes())?;
        }
        append_document_bytes(packet, &emitter.control_point.to_le_bytes())?;
        append_document_bytes(packet, &emitter.flags.to_le_bytes())?;
        for value in [
            emitter.cone,
            emitter.delay,
            emitter.duration,
            emitter.audio_processing_bounds.x,
            emitter.audio_processing_bounds.y,
            emitter.audio_processing_exponent,
        ] {
            append_document_bytes(packet, &value.to_le_bytes())?;
        }
        for value in [
            emitter.audio_processing_frequency_start,
            emitter.audio_processing_frequency_end,
            emitter.audio_processing_mode,
        ] {
            append_document_bytes(packet, &value.to_le_bytes())?;
        }
        for value in [
            emitter.min_periodic_delay,
            emitter.max_periodic_delay,
            emitter.min_periodic_duration,
            emitter.max_periodic_duration,
        ] {
            append_document_bytes(packet, &value.to_le_bytes())?;
        }
    }
    Ok(())
}

fn encode_particle_rendering(
    packet: &mut Vec<u8>,
    definition: &crate::input::ParticleDefinition,
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    write_word(packet, definition.renderers.len())?;
    for renderer in &definition.renderers {
        checkpoint(cancel)?;
        write_name(packet, renderer.name.as_bytes())?;
        for value in [
            renderer.length,
            renderer.max_length,
            renderer.min_length,
            renderer.subdivision,
            renderer.segments,
            renderer.uv_scale,
        ] {
            append_document_bytes(packet, &value.to_le_bytes())?;
        }
        let flags = usize::from(renderer.uv_scrolling)
            | (usize::from(renderer.uv_smoothing) << 1)
            | (usize::from(renderer.fade_alpha) << 2)
            | (usize::from(renderer.fade_size) << 3);
        write_word(packet, flags)?;
    }
    write_word(packet, definition.control_points.len())?;
    for point in &definition.control_points {
        checkpoint(cancel)?;
        append_document_bytes(packet, &point.id.to_le_bytes())?;
        append_document_bytes(packet, &point.flags.to_le_bytes())?;
        for component in point.offset.to_array() {
            append_document_bytes(packet, &component.to_le_bytes())?;
        }
        write_word(packet, usize::from(point.lock_to_pointer))?;
        append_document_bytes(packet, &point.parent_control_point.to_le_bytes())?;
    }
    Ok(())
}

fn encode_particle_behaviors(
    packet: &mut Vec<u8>,
    definition: &crate::input::ParticleDefinition,
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    use crate::input::{ParticleInitializer, ParticleOperator};

    let start = packet.len();
    write_word(packet, 0)?;
    write_word(packet, definition.initializers.len())?;
    for behavior in &definition.initializers {
        checkpoint(cancel)?;
        match behavior {
            ParticleInitializer::ColorRandom { min, max } => {
                write_word(packet, 0)?;
                encode_scene_setting(packet, min, cancel)?;
                encode_scene_setting(packet, max, cancel)?;
            }
            ParticleInitializer::SizeRandom { min, max, exponent } => {
                write_word(packet, 1)?;
                encode_scene_setting(packet, min, cancel)?;
                encode_scene_setting(packet, max, cancel)?;
                encode_scene_setting(packet, exponent, cancel)?;
            }
            ParticleInitializer::AlphaRandom { min, max } => {
                write_word(packet, 2)?;
                encode_scene_setting(packet, min, cancel)?;
                encode_scene_setting(packet, max, cancel)?;
            }
            ParticleInitializer::LifetimeRandom { min, max } => {
                write_word(packet, 3)?;
                encode_scene_setting(packet, min, cancel)?;
                encode_scene_setting(packet, max, cancel)?;
            }
            ParticleInitializer::VelocityRandom { min, max } => {
                write_word(packet, 4)?;
                encode_scene_setting(packet, min, cancel)?;
                encode_scene_setting(packet, max, cancel)?;
            }
            ParticleInitializer::RotationRandom { min, max } => {
                write_word(packet, 5)?;
                encode_scene_setting(packet, min, cancel)?;
                encode_scene_setting(packet, max, cancel)?;
            }
            ParticleInitializer::AngularVelocityRandom { min, max, exponent } => {
                write_word(packet, 6)?;
                encode_scene_setting(packet, min, cancel)?;
                encode_scene_setting(packet, max, cancel)?;
                encode_scene_setting(packet, exponent, cancel)?;
            }
            ParticleInitializer::TurbulentVelocityRandom(data) => {
                write_word(packet, 7)?;
                encode_scene_setting(packet, &data.speed_min, cancel)?;
                encode_scene_setting(packet, &data.speed_max, cancel)?;
                encode_scene_setting(packet, &data.scale, cancel)?;
                encode_scene_setting(packet, &data.offset, cancel)?;
                encode_scene_setting(packet, &data.forward, cancel)?;
                encode_scene_setting(packet, &data.time_scale, cancel)?;
                encode_scene_setting(packet, &data.phase_min, cancel)?;
                encode_scene_setting(packet, &data.phase_max, cancel)?;
                encode_scene_setting(packet, &data.right, cancel)?;
            }
            ParticleInitializer::MapSequenceAroundControlPoint {
                control_point,
                count,
                speed_min,
                speed_max,
            } => {
                write_word(packet, 8)?;
                encode_scene_setting(packet, control_point, cancel)?;
                encode_scene_setting(packet, count, cancel)?;
                encode_scene_setting(packet, speed_min, cancel)?;
                encode_scene_setting(packet, speed_max, cancel)?;
            }
        }
    }
    write_word(packet, definition.operators.len())?;
    for behavior in &definition.operators {
        checkpoint(cancel)?;
        match behavior {
            ParticleOperator::Movement { drag, gravity } => {
                write_word(packet, 0)?;
                encode_scene_setting(packet, drag, cancel)?;
                encode_scene_setting(packet, gravity, cancel)?;
            }
            ParticleOperator::AngularMovement { drag, force } => {
                write_word(packet, 1)?;
                encode_scene_setting(packet, drag, cancel)?;
                encode_scene_setting(packet, force, cancel)?;
            }
            ParticleOperator::AlphaFade {
                fade_in_time,
                fade_out_time,
            } => {
                write_word(packet, 2)?;
                encode_scene_setting(packet, fade_in_time, cancel)?;
                encode_scene_setting(packet, fade_out_time, cancel)?;
            }
            ParticleOperator::SizeChange {
                start_time,
                end_time,
                start_value,
                end_value,
            } => {
                write_word(packet, 3)?;
                encode_scene_setting(packet, start_time, cancel)?;
                encode_scene_setting(packet, end_time, cancel)?;
                encode_scene_setting(packet, start_value, cancel)?;
                encode_scene_setting(packet, end_value, cancel)?;
            }
            ParticleOperator::AlphaChange {
                start_time,
                end_time,
                start_value,
                end_value,
            } => {
                write_word(packet, 4)?;
                encode_scene_setting(packet, start_time, cancel)?;
                encode_scene_setting(packet, end_time, cancel)?;
                encode_scene_setting(packet, start_value, cancel)?;
                encode_scene_setting(packet, end_value, cancel)?;
            }
            ParticleOperator::ColorChange {
                start_time,
                end_time,
                start_value,
                end_value,
            } => {
                write_word(packet, 5)?;
                encode_scene_setting(packet, start_time, cancel)?;
                encode_scene_setting(packet, end_time, cancel)?;
                encode_scene_setting(packet, start_value, cancel)?;
                encode_scene_setting(packet, end_value, cancel)?;
            }
            ParticleOperator::Turbulence(data) => {
                write_word(packet, 6)?;
                encode_scene_setting(packet, &data.scale, cancel)?;
                encode_scene_setting(packet, &data.speed_min, cancel)?;
                encode_scene_setting(packet, &data.speed_max, cancel)?;
                encode_scene_setting(packet, &data.time_scale, cancel)?;
                encode_scene_setting(packet, &data.mask, cancel)?;
                encode_scene_setting(packet, &data.phase_min, cancel)?;
                encode_scene_setting(packet, &data.phase_max, cancel)?;
                encode_scene_setting(packet, &data.audio_processing_mode, cancel)?;
                encode_scene_setting(packet, &data.audio_processing_bounds, cancel)?;
                encode_scene_setting(packet, &data.audio_processing_exponent, cancel)?;
                encode_scene_setting(packet, &data.audio_processing_frequency_start, cancel)?;
                encode_scene_setting(packet, &data.audio_processing_frequency_end, cancel)?;
            }
            ParticleOperator::Vortex(data) => {
                write_word(packet, 7)?;
                append_document_bytes(packet, &data.control_point.to_le_bytes())?;
                append_document_bytes(packet, &data.flags.to_le_bytes())?;
                encode_scene_setting(packet, &data.axis, cancel)?;
                encode_scene_setting(packet, &data.offset, cancel)?;
                encode_scene_setting(packet, &data.distance_inner, cancel)?;
                encode_scene_setting(packet, &data.distance_outer, cancel)?;
                encode_scene_setting(packet, &data.speed_inner, cancel)?;
                encode_scene_setting(packet, &data.speed_outer, cancel)?;
                encode_scene_setting(packet, &data.center_force, cancel)?;
                encode_scene_setting(packet, &data.ring_radius, cancel)?;
                encode_scene_setting(packet, &data.ring_width, cancel)?;
                encode_scene_setting(packet, &data.ring_pull_distance, cancel)?;
                encode_scene_setting(packet, &data.ring_pull_force, cancel)?;
                encode_scene_setting(packet, &data.audio_processing_mode, cancel)?;
                encode_scene_setting(packet, &data.audio_processing_bounds, cancel)?;
                encode_scene_setting(packet, &data.audio_processing_exponent, cancel)?;
                encode_scene_setting(packet, &data.audio_processing_frequency_start, cancel)?;
                encode_scene_setting(packet, &data.audio_processing_frequency_end, cancel)?;
            }
            ParticleOperator::ControlPointAttract {
                control_point,
                origin,
                scale,
                threshold,
            } => {
                write_word(packet, 8)?;
                append_document_bytes(packet, &control_point.to_le_bytes())?;
                encode_scene_setting(packet, origin, cancel)?;
                encode_scene_setting(packet, scale, cancel)?;
                encode_scene_setting(packet, threshold, cancel)?;
            }
            ParticleOperator::OscillateAlpha {
                frequency_min,
                frequency_max,
                scale_min,
                scale_max,
                phase_min,
                phase_max,
            } => {
                write_word(packet, 9)?;
                encode_scene_setting(packet, frequency_min, cancel)?;
                encode_scene_setting(packet, frequency_max, cancel)?;
                encode_scene_setting(packet, scale_min, cancel)?;
                encode_scene_setting(packet, scale_max, cancel)?;
                encode_scene_setting(packet, phase_min, cancel)?;
                encode_scene_setting(packet, phase_max, cancel)?;
            }
            ParticleOperator::OscillateSize {
                frequency_min,
                frequency_max,
                scale_min,
                scale_max,
                phase_min,
                phase_max,
            } => {
                write_word(packet, 10)?;
                encode_scene_setting(packet, frequency_min, cancel)?;
                encode_scene_setting(packet, frequency_max, cancel)?;
                encode_scene_setting(packet, scale_min, cancel)?;
                encode_scene_setting(packet, scale_max, cancel)?;
                encode_scene_setting(packet, phase_min, cancel)?;
                encode_scene_setting(packet, phase_max, cancel)?;
            }
            ParticleOperator::OscillatePosition {
                frequency_min,
                frequency_max,
                scale_min,
                scale_max,
                phase_min,
                phase_max,
                mask,
            } => {
                write_word(packet, 11)?;
                encode_scene_setting(packet, frequency_min, cancel)?;
                encode_scene_setting(packet, frequency_max, cancel)?;
                encode_scene_setting(packet, scale_min, cancel)?;
                encode_scene_setting(packet, scale_max, cancel)?;
                encode_scene_setting(packet, phase_min, cancel)?;
                encode_scene_setting(packet, phase_max, cancel)?;
                encode_scene_setting(packet, mask, cancel)?;
            }
        }
    }
    let length = packet.len() - start - 4;
    packet[start..start + 4].copy_from_slice(&(length as u32).to_le_bytes());
    Ok(())
}

fn encode_particle_definitions(
    graph: &SceneAssetGraph,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, MeshPacketError> {
    fn visit<'a>(
        definitions: &mut BTreeMap<&'a [u8], &'a ResolvedParticle>,
        definition: &'a ResolvedParticle,
        cancel: &AtomicBool,
    ) -> Result<(), MeshPacketError> {
        checkpoint(cancel)?;
        if definitions
            .insert(definition.document().origin.name.as_bytes(), definition)
            .is_none()
        {
            for child in definition.children().iter().flatten() {
                visit(definitions, child, cancel)?;
            }
        }
        Ok(())
    }
    let mut definitions = BTreeMap::new();
    for links in graph.objects() {
        checkpoint(cancel)?;
        match links {
            ObjectAssetLinks::ParticleExternal { definition } => {
                visit(&mut definitions, definition, cancel)?
            }
            ObjectAssetLinks::ParticleInline { children, .. } => {
                for child in children.iter().flatten() {
                    visit(&mut definitions, child, cancel)?;
                }
            }
            _ => {}
        }
    }
    let mut packet = Vec::new();
    write_word(&mut packet, definitions.len())?;
    for (path, definition) in definitions {
        checkpoint(cancel)?;
        write_name(&mut packet, path)?;
        encode_particle_definition(&mut packet, &definition.document().input, cancel)?;
    }
    Ok(packet)
}

fn encode_particle_definition(
    packet: &mut Vec<u8>,
    data: &crate::input::ParticleDefinition,
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    write_word(packet, usize::from(data.material_reference.is_some()))?;
    if let Some(material) = &data.material_reference {
        write_name(packet, material.as_bytes())?;
    }
    write_name(packet, data.animation_mode.as_bytes())?;
    append_document_bytes(packet, &data.sequence_multiplier.to_le_bytes())?;
    for value in [data.max_count, data.start_time, data.flags] {
        append_document_bytes(packet, &value.to_le_bytes())?;
    }
    encode_emitters(packet, &data.emitters, cancel)?;
    encode_particle_rendering(packet, data, cancel)?;
    encode_particle_behaviors(packet, data, cancel)?;
    write_word(packet, data.children.len())?;
    for child in &data.children {
        checkpoint(cancel)?;
        for value in [&child.kind, &child.name] {
            write_name(packet, value.as_bytes())?;
        }
        for value in [child.max_count, child.control_point_start_index] {
            append_document_bytes(packet, &value.to_le_bytes())?;
        }
        write_word(packet, usize::from(child.set_control_points))?;
        append_document_bytes(packet, &child.probability.to_le_bytes())?;
        for vector in [child.angles, child.origin, child.scale] {
            for value in vector.to_array() {
                append_document_bytes(packet, &value.to_le_bytes())?;
            }
        }
        write_name(
            packet,
            child
                .particle_reference
                .as_deref()
                .unwrap_or_default()
                .as_bytes(),
        )?;
    }
    Ok(())
}

/// Native uses the options for the SceneScript clock and event delivery.
/// Key channels are evaluated independently in Rust.
struct SceneTimeline<'a> {
    fps: u32,
    length: u32,
    flags: usize,
    name: &'a str,
    parent: &'a str,
    children: Vec<&'a str>,
    events: Vec<(u32, usize, &'a serde_json::Value)>,
}

impl<'a> SceneTimeline<'a> {
    fn from_setting(
        setting: &'a UserSetting,
        has_keys: bool,
        cancel: &AtomicBool,
    ) -> Result<Option<Self>, MeshPacketError> {
        use serde_json::Value;

        let Some(raw) = setting.timeline_raw() else {
            return Ok(None);
        };
        let Some(options) = raw.get("options") else {
            return Ok(None);
        };
        let read = || {
            let fps = timeline_frame(options.get("fps")?)?;
            let length = timeline_frame(options.get("length")?)?;
            let mode = match options.get("mode")?.as_str()? {
                "single" => 0,
                "loop" => 1,
                "mirror" => 2,
                _ => return None,
            };
            let events = match options.get("events") {
                None | Some(Value::Null) => &[],
                Some(Value::Array(events)) => events.as_slice(),
                Some(_) if has_keys => &[],
                Some(_) => return None,
            };
            (fps != 0).then_some((fps, length, mode, events))
        };
        let Some((fps, length, mode, events)) = read() else {
            return Ok(None);
        };
        let name = options["name"].as_str().unwrap_or_default();
        let parent = options["parent"]["key"].as_str().unwrap_or_default();
        let mut children = Vec::new();
        for child in options["children"].as_array().into_iter().flatten() {
            checkpoint(cancel)?;
            if let Some(key) = child["key"].as_str() {
                children
                    .try_reserve(1)
                    .map_err(|_| MeshPacketError::Allocation)?;
                children.push(key);
            }
        }
        let paused = options["startpaused"].as_bool() == Some(true);
        let wrap = options["wraploop"].as_bool() == Some(true);
        if events.is_empty()
            && !paused
            && name.is_empty()
            && parent.is_empty()
            && children.is_empty()
            && !has_keys
        {
            return Ok(None);
        }
        let mut ordered_events = Vec::new();
        ordered_events
            .try_reserve_exact(events.len())
            .map_err(|_| MeshPacketError::Allocation)?;
        for (index, event) in events.iter().enumerate() {
            checkpoint(cancel)?;
            let Some(frame) = timeline_frame(&event["frame"])
                .filter(|frame| *frame <= length && event["name"].is_string())
            else {
                if !has_keys {
                    return Ok(None);
                }
                ordered_events.clear();
                break;
            };
            ordered_events.push((frame, index, event));
        }
        ordered_events.sort_unstable_by_key(|&(frame, index, _)| (frame, index));
        let mode = if length == 0 { 0 } else { mode };
        Ok(Some(Self {
            fps,
            length,
            flags: mode
                | (usize::from(paused) << 2)
                | (usize::from(wrap) << 3)
                | (usize::from(!ordered_events.is_empty()) << 4)
                | (usize::from(has_keys) << 5),
            name,
            parent,
            children,
            events: ordered_events,
        }))
    }

    fn encode(&self, packet: &mut Vec<u8>, cancel: &AtomicBool) -> Result<(), MeshPacketError> {
        write_word(packet, self.fps as usize)?;
        write_word(packet, self.length as usize)?;
        write_word(packet, self.flags)?;
        write_name(packet, self.name.as_bytes())?;
        write_name(packet, self.parent.as_bytes())?;
        write_word(packet, self.children.len())?;
        for child in &self.children {
            checkpoint(cancel)?;
            write_name(packet, child.as_bytes())?;
        }
        write_word(packet, self.events.len())?;
        for &(frame, _, event) in &self.events {
            checkpoint(cancel)?;
            write_word(packet, frame as usize)?;
            let start = packet.len();
            write_word(packet, 0)?;
            serde_json::to_writer(MaterialWriter(packet), event)
                .map_err(|_| MeshPacketError::LimitExceeded)?;
            let length = packet.len() - start - 4;
            if length > MAX_NAME_BYTES {
                return Err(MeshPacketError::LimitExceeded);
            }
            packet[start..start + 4].copy_from_slice(&(length as u32).to_le_bytes());
        }
        if self.flags & 3 == 2 {
            // Reverse frame groups, preserving authored order inside a group.
            // The turnaround frame is already delivered on the forward leg.
            let mut end = self.events.len();
            for group in self.events.chunk_by(|a, b| a.0 == b.0).rev() {
                let start = end - group.len();
                if group[0].0 != self.length {
                    for index in start..end {
                        checkpoint(cancel)?;
                        write_word(packet, index)?;
                    }
                }
                end = start;
            }
        }
        Ok(())
    }
}

fn timeline_frame(value: &serde_json::Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok()
}

fn encode_setting_map(
    packet: &mut Vec<u8>,
    settings: &BTreeMap<String, UserSetting>,
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    write_word(packet, settings.len())?;
    for (name, setting) in settings {
        write_name(packet, name.as_bytes())?;
        encode_scene_setting(packet, setting, cancel)?;
    }
    Ok(())
}

fn encode_scene_setting(
    packet: &mut Vec<u8>,
    setting: &UserSetting,
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    encode_scene_setting_with_keys(packet, setting, false, cancel)
}

fn encode_scene_setting_with_keys(
    packet: &mut Vec<u8>,
    setting: &UserSetting,
    has_keys: bool,
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    checkpoint(cancel)?;
    let value = &setting.value;
    let kind = match value {
        SettingValue::Null => 0,
        SettingValue::Bool(_) => 1,
        SettingValue::Int(_) => 2,
        SettingValue::Float(_) => 3,
        SettingValue::Vec2(_) => 4,
        SettingValue::Vec3(_) => 5,
        SettingValue::Vec4(_) => 6,
        SettingValue::String(_) => 7,
    };
    let timeline = SceneTimeline::from_setting(setting, has_keys, cancel)?;
    let flags = usize::from(setting.reference.is_some())
        | (usize::from(
            setting
                .reference
                .as_ref()
                .is_some_and(|r| r.condition.is_some()),
        ) << 1)
        | (usize::from(setting.script.is_some()) << 2)
        | (usize::from(timeline.is_some()) << 3);
    write_word(packet, kind | (flags << 4))?;
    let floats = |packet: &mut Vec<u8>, components: &[f32]| {
        for component in components {
            append_document_bytes(packet, &component.to_le_bytes())?;
        }
        Ok(())
    };
    match value {
        SettingValue::Null => {}
        SettingValue::Bool(value) => write_word(packet, usize::from(*value))?,
        SettingValue::Int(value) => append_document_bytes(packet, &value.to_le_bytes())?,
        SettingValue::Float(value) => floats(packet, &[*value])?,
        SettingValue::Vec2(value) => floats(packet, &value.to_array())?,
        SettingValue::Vec3(value) => floats(packet, &value.to_array())?,
        SettingValue::Vec4(value) => floats(packet, &value.to_array())?,
        SettingValue::String(value) => write_name(packet, value.as_bytes())?,
    }
    if let Some(reference) = &setting.reference {
        write_name(packet, reference.name.as_bytes())?;
        if let Some(condition) = &reference.condition {
            write_name(packet, condition.as_bytes())?;
        }
    }
    if let Some(script) = &setting.script {
        write_name(packet, script.as_bytes())?;
        write_word(packet, setting.script_properties.len())?;
        for (name, property) in &setting.script_properties {
            write_name(packet, name.as_bytes())?;
            encode_scene_setting(packet, property, cancel)?;
        }
    }
    if let Some(timeline) = timeline {
        timeline.encode(packet, cancel)?;
    }
    Ok(())
}

fn encode_effects(
    graph: &SceneAssetGraph,
    cancel: &AtomicBool,
) -> Result<(Vec<u8>, u16), MeshPacketError> {
    let mut effects = BTreeMap::new();
    if let Some((_, effect)) = graph.generated_bloom() {
        let doc = effect.document();
        effects.insert(doc.origin.name.as_bytes(), &doc.input);
    }
    for links in graph.objects() {
        checkpoint(cancel)?;
        if let ObjectAssetLinks::Image {
            effects: authored, ..
        } = links
        {
            for effect in authored {
                checkpoint(cancel)?;
                let doc = effect.document();
                effects.insert(doc.origin.name.as_bytes(), &doc.input);
            }
        }
    }
    let mut packet = Vec::new();
    if effects.is_empty() {
        return Ok((packet, 0));
    }
    let mut flags = 0;
    for fbo in effects.values().flat_map(|effect| &effect.fbos) {
        checkpoint(cancel)?;
        if fbo.fit.is_some() {
            flags |= EFFECT_FBO_FIT;
        }
        if fbo.extent.is_some() {
            flags |= EFFECT_FBO_EXTENT;
        }
    }
    write_word(&mut packet, effects.len())?;
    for (path, effect) in effects {
        checkpoint(cancel)?;
        for text in [
            path,
            effect.name.as_bytes(),
            effect.description.as_bytes(),
            effect.group.as_bytes(),
            effect.preview.as_bytes(),
        ] {
            write_name(&mut packet, text)?;
        }
        write_word(&mut packet, effect.dependencies.len())?;
        for dependency in &effect.dependencies {
            checkpoint(cancel)?;
            write_name(&mut packet, dependency.as_bytes())?;
        }
        write_word(&mut packet, effect.fbos.len())?;
        for fbo in &effect.fbos {
            checkpoint(cancel)?;
            write_name(&mut packet, fbo.name.as_bytes())?;
            write_name(&mut packet, fbo.format.as_bytes())?;
            append_document_bytes(&mut packet, &fbo.scale.to_le_bytes())?;
            write_word(&mut packet, usize::from(fbo.unique))?;
            if flags & EFFECT_FBO_FIT != 0 {
                write_word(&mut packet, fbo.fit.unwrap_or(0) as usize)?;
            }
            if flags & EFFECT_FBO_EXTENT != 0 {
                for dimension in fbo.extent.unwrap_or([0; 2]) {
                    write_word(&mut packet, dimension as usize)?;
                }
            }
        }
        write_word(&mut packet, effect.passes.len())?;
        for pass in &effect.passes {
            checkpoint(cancel)?;
            let (command, source, target) = match &pass.route {
                EffectPassRoute::Render { source, target } => {
                    (0, source.as_deref(), target.as_deref())
                }
                EffectPassRoute::Command {
                    command,
                    source,
                    target,
                } => (
                    match command {
                        EffectCommand::Copy => 1,
                        EffectCommand::Swap => 2,
                    },
                    Some(source.as_str()),
                    Some(target.as_str()),
                ),
            };
            let paths = [pass.material_reference.as_deref(), source, target];
            let presence = paths
                .iter()
                .enumerate()
                .fold(command, |flags, (index, path)| {
                    flags | (usize::from(path.is_some()) << (index + 2))
                });
            write_word(&mut packet, presence)?;
            for path in paths.into_iter().flatten() {
                write_name(&mut packet, path.as_bytes())?;
            }
            write_word(&mut packet, pass.binds.len())?;
            for (slot, name) in &pass.binds {
                checkpoint(cancel)?;
                append_document_bytes(&mut packet, &slot.to_le_bytes())?;
                write_name(&mut packet, name.as_bytes())?;
            }
        }
    }
    Ok((packet, flags))
}

fn append_document_bytes(packet: &mut Vec<u8>, bytes: &[u8]) -> Result<(), MeshPacketError> {
    if bytes.len() > MAX_BYTES.saturating_sub(packet.len()) {
        return Err(MeshPacketError::LimitExceeded);
    }
    if packet.capacity() - packet.len() < bytes.len() {
        let capacity = (packet.capacity() * 2)
            .max(packet.len() + bytes.len())
            .min(MAX_BYTES);
        packet
            .try_reserve_exact(capacity - packet.len())
            .map_err(|_| MeshPacketError::Allocation)?;
    }
    packet.extend_from_slice(bytes);
    Ok(())
}

fn write_word(packet: &mut Vec<u8>, value: usize) -> Result<(), MeshPacketError> {
    let value = u32::try_from(value).map_err(|_| MeshPacketError::LimitExceeded)?;
    append_document_bytes(packet, &value.to_le_bytes())
}

fn write_name(packet: &mut Vec<u8>, name: &[u8]) -> Result<(), MeshPacketError> {
    if name.len() > MAX_NAME_BYTES {
        return Err(MeshPacketError::LimitExceeded);
    }
    write_word(packet, name.len())?;
    append_document_bytes(packet, name)
}

struct MaterialWriter<'a>(&'a mut Vec<u8>);

impl Write for MaterialWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        append_document_bytes(self.0, bytes).map_err(std::io::Error::other)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn encode_grid(packet: &mut Vec<u8>, row: &ParticleSheet, sheet_formats: bool) {
    packet.extend_from_slice(&row.grid.cols.to_le_bytes());
    packet.extend_from_slice(&row.grid.rows.to_le_bytes());
    packet.extend_from_slice(&row.grid.frames.to_le_bytes());
    packet.extend_from_slice(&row.grid.duration.to_le_bytes());
    if sheet_formats {
        let format = row.format.map_or(u32::MAX - 1, |format| format as u32);
        packet.extend_from_slice(&format.to_le_bytes());
    }
}

/// Validate and measure the packet before encoding. Only geometry shared
/// with the evaluator is accepted. The evaluator already hashed those source
/// bytes, so encoding can use its digest without hashing the MDL again.
pub fn prepare_mesh_packet<'a>(
    graph: &'a SceneAssetGraph,
    evaluator: &'a SceneFrameEvaluator<'_>,
    cancel: &AtomicBool,
) -> Result<MeshPacketPlan<'a>, MeshPacketError> {
    prepare_scene_asset_packet(graph, evaluator, &[], cancel)
}

/// Include validated particle sidecar metadata in the native asset packet.
pub fn prepare_scene_asset_packet<'a>(
    graph: &'a SceneAssetGraph,
    evaluator: &'a SceneFrameEvaluator<'_>,
    sheets: &'a [ParticleSheet],
    cancel: &AtomicBool,
) -> Result<MeshPacketPlan<'a>, MeshPacketError> {
    prepare_asset_packet(graph, evaluator, cancel)?.with_particle_sheets(sheets, cancel)
}

fn prepare_asset_packet<'a>(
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
    if authored.len() > MAX_ROWS as usize {
        return Err(MeshPacketError::LimitExceeded);
    }
    let dependency_count = authored.iter().try_fold(0usize, |total, object| {
        checkpoint(cancel)?;
        checked_size(total, [object.common.dependencies.len()])
    })?;
    if dependency_count > MAX_DEPENDENCIES {
        return Err(MeshPacketError::LimitExceeded);
    }
    let order = graph.object_order(cancel).map_err(|error| match error {
        ObjectOrderError::Cancelled => MeshPacketError::Cancelled,
        ObjectOrderError::Allocation => MeshPacketError::Allocation,
        other => MeshPacketError::ObjectOrder(other),
    })?;
    let resolved_edges = order.dependencies().iter().map(Vec::len).sum();
    let render_bytes = 4 * usize::from(order.separate_render_order().is_some());
    let mut plan = MeshPacketPlan {
        graph,
        layout,
        order,
        sheets: &[],
        sheet_rows: 0,
        child_sheet_rows: 0,
        model_rows: 0,
        materials: Vec::new(),
        effects: Vec::new(),
        effect_fbo_flags: 0,
        generated_bloom: Vec::new(),
        project: Vec::new(),
        scene_settings: Vec::new(),
        scene_objects: Vec::new(),
        camera_zoom: false,
        general_zoom: false,
        group_parallax: false,
        direct_mesh: false,
        effect_visibility_clocks: false,
        particle_definitions: Vec::new(),
        image_textures: None,
        native_upload_formats: None,
        event_rows: 0,
        encoded_bytes: checked_size(
            HEADER,
            [
                product(authored.len(), 12 + render_bytes)?,
                product(resolved_edges, 4)?,
            ],
        )?,
        native_mesh_bytes: checked_size(
            0,
            [
                product(authored.len(), NATIVE_ORDER_ROW_BYTES + render_bytes)?,
                product(resolved_edges, 4)?,
            ],
        )?,
        rows: 0,
    };
    let mut event_count = 0;
    let mut clock_count = 0;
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
        if let ObjectAssetLinks::Image { model, .. } = links {
            plan.measure_model(model)?;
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
        let mut event_bytes = 0;
        for clip in clock_clips(mdl) {
            clock_count = checked_size(clock_count, [1])?;
            event_count = checked_size(event_count, [clip.markers.len()])?;
            if clock_count > MAX_EVENTS
                || event_count > MAX_EVENTS
                || !((clip.tracks[0].len() - 1) as f32 / clip.fps).is_finite()
            {
                return Err(MeshPacketError::LimitExceeded);
            }
            event_bytes = checked_size(event_bytes, [16])?;
            for marker in &clip.markers {
                checkpoint(cancel)?;
                let payload = mdl
                    .marker_payload(marker)
                    .ok_or(MeshPacketError::InvalidMesh { slot })?;
                if payload.len() > MAX_NAME_BYTES || !marker.position.is_finite() {
                    return Err(MeshPacketError::InvalidMesh { slot });
                }
                event_bytes = checked_size(event_bytes, [8, payload.len()])?;
            }
        }
        if event_bytes != 0 {
            plan.event_rows += 1;
            plan.encoded_bytes = checked_size(plan.encoded_bytes, [8, event_bytes])?;
            plan.native_mesh_bytes =
                checked_size(plan.native_mesh_bytes, [product(event_bytes, 8)?])?;
        }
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
    if plan.event_rows != 0 {
        plan.encoded_bytes = checked_size(plan.encoded_bytes, [4])?;
    }
    if let Some((model, _)) = graph.generated_bloom() {
        plan.measure_model(model)?;
        plan.generated_bloom = encode_generated_bloom(graph, cancel)?;
        plan.encoded_bytes = checked_size(plan.encoded_bytes, [plan.generated_bloom.len()])?;
        plan.native_mesh_bytes = checked_size(
            plan.native_mesh_bytes,
            [product(plan.generated_bloom.len(), 8)?],
        )?;
    }
    if plan.model_rows != 0 {
        plan.encoded_bytes = checked_size(plan.encoded_bytes, [4])?;
    }
    plan.materials = encode_materials(graph, cancel)?;
    (plan.effects, plan.effect_fbo_flags) = encode_effects(graph, cancel)?;
    let document_bytes = checked_size(plan.materials.len(), [plan.effects.len()])?;
    plan.encoded_bytes = checked_size(plan.encoded_bytes, [document_bytes])?;
    plan.native_mesh_bytes = checked_size(plan.native_mesh_bytes, [product(document_bytes, 8)?])?;
    if plan.encoded_bytes > MAX_BYTES {
        return Err(MeshPacketError::LimitExceeded);
    }
    checkpoint(cancel)?;
    Ok(plan)
}

/// Include validated Scene project settings from the same classification as the asset graph.
pub fn prepare_project_asset_packet<'a>(
    graph: &'a SceneAssetGraph,
    evaluator: &'a SceneFrameEvaluator<'_>,
    sheets: &'a [ParticleSheet],
    project: &ProjectMetadata,
    cancel: &AtomicBool,
) -> Result<MeshPacketPlan<'a>, MeshPacketError> {
    checkpoint(cancel)?;
    if project.kind != ProjectKind::Scene
        || project.file.as_bytes() != graph.origin().name.as_bytes()
    {
        return Err(MeshPacketError::InvalidProject);
    }
    let mut plan = prepare_asset_packet(graph, evaluator, cancel)?;
    plan.general_zoom = graph.input().settings.general.zoom.is_some();
    plan.group_parallax = plan.direct_mesh
        || graph
            .input()
            .objects
            .iter()
            .any(|object| object.common.group_parallax_depth.is_some());
    plan.camera_zoom = !plan.generated_bloom.is_empty()
        || plan.general_zoom
        || plan.group_parallax
        || graph
            .input()
            .objects
            .iter()
            .any(|object| object.camera_zoom().is_some());
    let mut plan = plan.with_particle_sheets(sheets, cancel)?;
    plan.project = encode_project(project, cancel)?;
    plan.scene_settings = encode_scene_settings(
        &graph.input().settings,
        !plan.generated_bloom.is_empty() || plan.group_parallax,
        cancel,
    )?;
    plan.effect_visibility_clocks = evaluator.has_effect_visibility_timelines();
    plan.scene_objects = encode_scene_objects(
        graph,
        evaluator,
        plan.camera_zoom,
        plan.group_parallax,
        cancel,
    )?;
    plan.particle_definitions = encode_particle_definitions(graph, cancel)?;
    let added = checked_size(
        plan.project.len(),
        [
            plan.scene_settings.len(),
            plan.scene_objects.len(),
            plan.particle_definitions.len(),
        ],
    )?;
    plan.encoded_bytes = checked_size(plan.encoded_bytes, [added])?;
    plan.native_mesh_bytes = checked_size(plan.native_mesh_bytes, [product(added, 8)?])?;
    if plan.encoded_bytes > MAX_BYTES {
        return Err(MeshPacketError::LimitExceeded);
    }
    Ok(plan)
}

impl<'a> MeshPacketPlan<'a> {
    fn measure_model(&mut self, model: &ResolvedModel) -> Result<(), MeshPacketError> {
        let document = model.document();
        let data = &document.input;
        self.direct_mesh |= data.direct_mesh;
        let names = [
            document.origin.name.as_bytes().len(),
            data.material.len(),
            data.puppet.as_ref().map_or(0, String::len),
        ];
        if names.iter().any(|&len| len > MAX_NAME_BYTES) {
            return Err(MeshPacketError::LimitExceeded);
        }
        let name_bytes = checked_size(0, names)?;
        self.encoded_bytes = checked_size(self.encoded_bytes, [MODEL_ROW_BYTES, name_bytes])?;
        if self.encoded_bytes > MAX_BYTES {
            return Err(MeshPacketError::LimitExceeded);
        }
        self.native_mesh_bytes =
            checked_size(self.native_mesh_bytes, [256, product(2, name_bytes)?])?;
        self.model_rows += 1;
        Ok(())
    }

    fn has_sheet_formats(&self) -> bool {
        self.direct_mesh
            || self.native_upload_formats.is_some()
            || self.event_rows != 0
            || self.camera_zoom
            || self.graph.generated_bloom().is_some()
            || self.sheets.iter().any(|row| row.format.is_some())
    }

    pub fn with_native_upload_formats(
        mut self,
        formats: &'a BTreeMap<String, TextureFormat>,
        cancel: &AtomicBool,
    ) -> Result<Self, MeshPacketError> {
        if formats.is_empty() {
            return Ok(self);
        }
        if self.native_upload_formats.is_some()
            || !self.sheets.is_empty()
            || self.image_textures.is_some()
            || formats.len() > self.graph.objects().len()
        {
            return Err(MeshPacketError::InvalidImageTexture);
        }
        let mut size = 4;
        for name in formats.keys() {
            checkpoint(cancel)?;
            if name.is_empty() || name.len() > MAX_NAME_BYTES || name.contains(char::from(0)) {
                return Err(MeshPacketError::InvalidImageTexture);
            }
            size = checked_size(size, [8, name.len()])?;
        }
        if size > MAX_NAME_BYTES {
            return Err(MeshPacketError::LimitExceeded);
        }
        self.encoded_bytes = checked_size(self.encoded_bytes, [size])?;
        self.native_mesh_bytes =
            checked_size(self.native_mesh_bytes, [size, product(formats.len(), 128)?])?;
        self.native_upload_formats = Some(formats);
        Ok(self)
    }

    pub fn with_particle_sheets(
        mut self,
        sheets: &'a [ParticleSheet],
        cancel: &AtomicBool,
    ) -> Result<Self, MeshPacketError> {
        if sheets.is_empty() {
            return Ok(self);
        }
        if !self.sheets.is_empty() || self.image_textures.is_some() {
            return Err(MeshPacketError::LimitExceeded);
        }
        let format_bytes = 4 * usize::from(
            self.has_sheet_formats() || sheets.iter().any(|row| row.format.is_some()),
        );
        let mut sheet_rows = 0;
        let mut child_sheet_rows = 0;
        let mut child_sheet_bytes = 0;
        let mut native_child_sheet_bytes = 0;
        let mut previous = None;
        let mut children_in_slot = 0;
        for row in sheets {
            checkpoint(cancel)?;
            let slot = row.slot;
            let path = row.children.as_slice();
            let key = (slot, path);
            let grid = row.grid;
            if previous.is_some_and(|key_before| key_before >= key)
                || self
                    .graph
                    .input()
                    .objects
                    .get(slot)
                    .and_then(|object| object.particle())
                    .is_none()
                || path.len() > MAX_PARTICLE_PATH
                || grid.cols > i32::MAX as u32
                || grid.rows > i32::MAX as u32
                || grid.frames > i32::MAX as u32
                || !grid.duration.is_finite()
            {
                return Err(MeshPacketError::InvalidParticleSheet { slot });
            }
            if previous.is_none_or(|(previous_slot, _)| previous_slot != slot) {
                children_in_slot = 0;
            }
            previous = Some(key);
            if path.is_empty() {
                sheet_rows += 1;
                continue;
            }
            let mut children = self.graph.objects()[slot].particle_children();
            for &index in path {
                let child = children
                    .get(index as usize)
                    .and_then(Option::as_ref)
                    .ok_or(MeshPacketError::InvalidParticleSheet { slot })?;
                children = child.children();
            }
            children_in_slot += 1;
            if children_in_slot > MAX_PARTICLE_CHILDREN {
                return Err(MeshPacketError::LimitExceeded);
            }
            child_sheet_rows += 1;
            child_sheet_bytes = checked_size(
                child_sheet_bytes,
                [
                    CHILD_SHEET_ROW_BYTES + format_bytes,
                    product(path.len(), 4)?,
                ],
            )?;
            // Bound both the decoded path and the native plan's string key.
            native_child_sheet_bytes =
                checked_size(native_child_sheet_bytes, [128, product(path.len(), 24)?])?;
        }
        let sheet_bytes = if sheet_rows == 0 {
            0
        } else {
            checked_size(4, [product(sheet_rows, SHEET_ROW_BYTES + format_bytes)?])?
        };
        let child_bytes = if child_sheet_rows == 0 {
            0
        } else {
            checked_size(4, [child_sheet_bytes])?
        };
        self.encoded_bytes = checked_size(self.encoded_bytes, [sheet_bytes, child_bytes])?;
        let max_bytes = if self.native_upload_formats.is_some() {
            MAX_BYTES_WITH_TEXTURES
        } else {
            MAX_BYTES
        };
        if self.encoded_bytes > max_bytes {
            return Err(MeshPacketError::LimitExceeded);
        }
        self.native_mesh_bytes = checked_size(
            self.native_mesh_bytes,
            [
                product(sheet_rows, NATIVE_SHEET_ROW_BYTES)?,
                native_child_sheet_bytes,
            ],
        )?;
        self.sheets = sheets;
        self.sheet_rows = sheet_rows as u32;
        self.child_sheet_rows = child_sheet_rows as u32;
        Ok(self)
    }

    pub fn with_image_textures(
        mut self,
        textures: &'a BTreeMap<String, Tex>,
        cancel: &AtomicBool,
    ) -> Result<Self, MeshPacketError> {
        if textures.is_empty() {
            return Ok(self);
        }
        if self
            .native_upload_formats
            .is_some_and(|formats| formats.keys().any(|name| textures.contains_key(name)))
        {
            return Err(MeshPacketError::InvalidImageTexture);
        }
        let (wire, native) = measure_texture_table(
            textures,
            self.has_sheet_formats() || needs_image_counts(textures),
            cancel,
        )?;
        let sheet_formats = if has_deferred_images(textures) && !self.has_sheet_formats() {
            product(self.sheets.len(), 4)?
        } else {
            0
        };
        self.encoded_bytes = checked_size(self.encoded_bytes, [wire, sheet_formats])?;
        self.native_mesh_bytes = checked_size(self.native_mesh_bytes, [native])?;
        if self.encoded_bytes > MAX_BYTES_WITH_TEXTURES {
            return Err(MeshPacketError::LimitExceeded);
        }
        self.image_textures = Some(textures);
        Ok(self)
    }
}

pub(crate) fn measure_textures(
    textures: &BTreeMap<String, Tex>,
    cancel: &AtomicBool,
) -> Result<(usize, usize), MeshPacketError> {
    measure_texture_table(textures, needs_image_counts(textures), cancel)
}

fn measure_texture_table(
    textures: &BTreeMap<String, Tex>,
    explicit_counts: bool,
    cancel: &AtomicBool,
) -> Result<(usize, usize), MeshPacketError> {
    if textures.len() > MAX_ROWS as usize {
        return Err(MeshPacketError::LimitExceeded);
    }
    let mut wire = 4;
    let mut native = 0;
    let mut decode_workspace = 0;
    let mut mip_count = 0;
    for (name, tex) in textures {
        checkpoint(cancel)?;
        if name.len() > MAX_NAME_BYTES {
            return Err(MeshPacketError::LimitExceeded);
        }
        if tex.images.is_empty()
            || tex.images.len() > 4096
            || (tex.flags & 4 != 0) != tex.animation.is_some()
        {
            return Err(MeshPacketError::InvalidImageTexture);
        }
        let video = tex.is_video();
        if tex.deferred_image_decode
            && (video || !matches!(tex.embedded_format, TexEmbeddedFormat::FreeImage(_)))
        {
            return Err(MeshPacketError::InvalidImageTexture);
        }
        if video
            && ((tex.animation.is_none() && tex.images.len() != 1)
                || tex.images.iter().enumerate().any(|(index, mips)| {
                    mips.len() != 1 || mips[0].data.is_empty() != (index != 0)
                }))
        {
            return Err(MeshPacketError::InvalidImageTexture);
        }
        wire = checked_size(wire, [32, name.len()])?;
        native = checked_size(native, [512, name.len()])?;
        if let Some(animation) = &tex.animation {
            if animation.frames.len() > MAX_EVENTS {
                return Err(MeshPacketError::LimitExceeded);
            }
            wire = checked_size(wire, [16, product(animation.frames.len(), 32)?])?;
            native = checked_size(native, [product(animation.frames.len(), 64)?])?;
        } else if explicit_counts {
            wire = checked_size(wire, [4])?;
        }
        for mips in &tex.images {
            mip_count = checked_size(mip_count, [mips.len()])?;
            if mips.is_empty() || mip_count > 16_384 {
                return Err(MeshPacketError::InvalidImageTexture);
            }
            wire = checked_size(wire, [4])?;
            native = checked_size(native, [128])?;
            for mip in mips {
                if (!video && matches!(tex.embedded_format, TexEmbeddedFormat::Mp4))
                    || mip.decoded_size.is_some()
                        != (!video
                            && matches!(tex.embedded_format, TexEmbeddedFormat::FreeImage(_)))
                {
                    return Err(MeshPacketError::InvalidImageTexture);
                }
                wire = checked_size(
                    wire,
                    [
                        12,
                        8 * usize::from(mip.decoded_size.is_some()),
                        mip.data.len(),
                    ],
                )?;
                native = checked_size(native, [128, mip.data.len()])?;
                if tex.deferred_image_decode {
                    let [width, height] = mip
                        .decoded_size
                        .ok_or(MeshPacketError::InvalidImageTexture)?;
                    // The native decoder processes one mipmap at a time. Allow
                    // space for its pixel buffer and intermediate image data.
                    let rgba_bytes = product(product(width as usize, height as usize)?, 4)?;
                    decode_workspace = decode_workspace.max(product(rgba_bytes, 4)?);
                }
            }
        }
    }
    Ok((wire, checked_size(native, [decode_workspace])?))
}

pub(crate) fn encode_texture_metadata(
    textures: &BTreeMap<String, Tex>,
    generation: u64,
    table_bytes: usize,
    payload_bytes: usize,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, MeshPacketError> {
    let metadata = table_bytes
        .checked_sub(payload_bytes)
        .ok_or(MeshPacketError::InvalidImageTexture)?;
    let size = checked_size(HEADER, [metadata])?;
    if size > MAX_BYTES_WITH_TEXTURES
        || payload_bytes > crate::input::TexLimits::MAX_UPLOAD_BYTES
        || textures.len() != 1
    {
        return Err(MeshPacketError::LimitExceeded);
    }
    let mut packet = Vec::new();
    packet
        .try_reserve_exact(size)
        .map_err(|_| MeshPacketError::Allocation)?;
    packet.extend_from_slice(b"LWMP");
    let version = if has_deferred_images(textures) {
        DEFERRED_IMAGE_VERSION
    } else if needs_image_counts(textures) {
        MULTI_IMAGE_TEXTURE_VERSION
    } else {
        VERSION
    };
    packet.extend_from_slice(&version.to_le_bytes());
    packet.extend_from_slice(&IMAGE_TEXTURES.to_le_bytes());
    packet.extend_from_slice(&(size as u64).to_le_bytes());
    packet.extend_from_slice(&generation.to_le_bytes());
    packet.extend_from_slice(&[0; 8]);
    encode_textures(
        &mut packet,
        textures,
        version >= MULTI_IMAGE_TEXTURE_VERSION,
        false,
        cancel,
    )?;
    debug_assert_eq!(packet.len(), size);
    Ok(packet)
}

fn encode_textures(
    packet: &mut Vec<u8>,
    textures: &BTreeMap<String, Tex>,
    explicit_counts: bool,
    inline_mips: bool,
    cancel: &AtomicBool,
) -> Result<(), MeshPacketError> {
    packet.extend_from_slice(&(textures.len() as u32).to_le_bytes());
    for (name, tex) in textures {
        checkpoint(cancel)?;
        packet.extend_from_slice(&(name.len() as u32).to_le_bytes());
        packet.extend_from_slice(name.as_bytes());
        for value in [
            tex.format as u32,
            tex.flags,
            tex.texture_width,
            tex.texture_height,
            tex.width,
            tex.height,
            texture_payload_tag(tex),
        ] {
            packet.extend_from_slice(&value.to_le_bytes());
        }
        if explicit_counts || tex.animation.is_some() {
            packet.extend_from_slice(&(tex.images.len() as u32).to_le_bytes());
        }
        for mips in &tex.images {
            packet.extend_from_slice(&(mips.len() as u32).to_le_bytes());
            for mip in mips {
                checkpoint(cancel)?;
                packet.extend_from_slice(&mip.width.to_le_bytes());
                packet.extend_from_slice(&mip.height.to_le_bytes());
                if let Some([width, height]) = mip.decoded_size {
                    packet.extend_from_slice(&width.to_le_bytes());
                    packet.extend_from_slice(&height.to_le_bytes());
                }
                packet.extend_from_slice(&(mip.data.len() as u32).to_le_bytes());
                if inline_mips {
                    for chunk in mip.data.chunks(64 << 10) {
                        checkpoint(cancel)?;
                        packet.extend_from_slice(chunk);
                    }
                }
            }
        }
        if let Some(animation) = &tex.animation {
            for value in [
                animation.gif_width,
                animation.gif_height,
                animation.frames.len() as u32,
            ] {
                packet.extend_from_slice(&value.to_le_bytes());
            }
            for frame in &animation.frames {
                checkpoint(cancel)?;
                packet.extend_from_slice(&frame.frame_number.to_le_bytes());
                for value in [
                    frame.frametime,
                    frame.x,
                    frame.y,
                    frame.width1,
                    frame.width2,
                    frame.height2,
                    frame.height1,
                ] {
                    packet.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
    }
    Ok(())
}

fn needs_image_counts(textures: &BTreeMap<String, Tex>) -> bool {
    textures
        .values()
        .any(|tex| tex.deferred_image_decode || (tex.animation.is_none() && tex.images.len() > 1))
}

fn has_deferred_images(textures: &BTreeMap<String, Tex>) -> bool {
    textures.values().any(|tex| tex.deferred_image_decode)
}

fn texture_payload_tag(tex: &Tex) -> u32 {
    let format = match tex.embedded_format {
        TexEmbeddedFormat::Mp4 => 35,
        TexEmbeddedFormat::FreeImage(tag) => u32::from(tag),
        TexEmbeddedFormat::Unknown => u32::MAX,
    };
    if tex.deferred_image_decode {
        (1 << 30) | format
    } else if tex.video_flag {
        // The embedded-format word also carries the B4 video indicator.
        (1 << 31) | (format & 0xff)
    } else {
        format
    }
}

fn clock_clips(mdl: &Mdl) -> impl Iterator<Item = &MdlClip> + Clone {
    mdl.clips.iter().enumerate().filter_map(|(index, clip)| {
        (!mdl.clips[..index]
            .iter()
            .any(|earlier| earlier.id == clip.id))
        .then_some(clip)
    })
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

fn checked_size<const N: usize>(size: usize, fields: [usize; N]) -> Result<usize, MeshPacketError> {
    fields.into_iter().try_fold(size, |sum, field| {
        sum.checked_add(field).ok_or(MeshPacketError::LimitExceeded)
    })
}
