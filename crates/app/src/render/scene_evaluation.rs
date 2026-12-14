//! CPU preparation and the synchronous packet callback for native Scene rendering.
use super::project::project_error;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    mem::size_of,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use wallpaperengine_scene::{
    Budget, MeshPlanInput, Reservation,
    evaluation::{
        FrameEvaluationLimits, HierarchyLimits, PuppetLimits, SceneFrameEvaluator, SceneIdentity,
        TransportError, TransportLimits, decode_frame_input_for_layout, encode_frame_into,
        prepare_project_asset_packet,
    },
    image_plan::{ShaderTimeline, plan_image_passes, prepare_image_shader_timelines},
    input::{
        AssetName, InputLimits, Mdl, MdlFrame, MdlLimits, ObjectAssetLinks, ReadBudget,
        ResolveLimits, SceneAssetGraph, SceneAssetSources, TexLimits, load_scene_assets,
    },
};

const MIB: usize = 1024 * 1024;
const MAX_READ_BYTES: usize = 96 * MIB;
const MAX_JSON_PAYLOAD: usize = 24 * MIB;
const MAX_MDL_PAYLOAD: usize = 48 * MIB;
const MAX_TEXTURE_PAYLOAD: usize = 96 * MIB;
const MAX_EMBEDDED_TEXTURE_PAYLOAD: usize = 24 * MIB;
const MAX_MDL_BYTES: usize = 64 * MIB;
const MAX_VERTICES: usize = 65_536;
const MAX_INDICES: usize = 3_000_000;
const MAX_FRAMES: usize = 1_000_000;
const MAX_BONES: usize = 256;
const MAX_CLIPS: usize = 64;
const MAX_IMAGE_LAYERS: usize = 4096;
const WIRE: TransportLimits = TransportLimits {
    max_bytes: 64 * MIB,
    max_objects: 16 * 1024,
    max_layers: 64 * 1024,
    max_pose_vertices: 4 * 1024 * 1024,
};
const INPUT: InputLimits = InputLimits {
    max_entries: 128 * 1024,
    max_string_bytes: 1024 * 1024,
    max_table_bytes: 8 * MIB as u64,
    max_index_bytes: 16 * MIB as u64,
    max_asset_bytes: MAX_MDL_BYTES as u64,
};
const RESOLVE: ResolveLimits = ResolveLimits {
    input: INPUT,
    mdl: MdlLimits {
        max_input_bytes: MAX_MDL_BYTES as u64,
        max_output_bytes: MAX_MDL_PAYLOAD as u64,
        max_vertices: MAX_VERTICES as u32,
        max_indices: MAX_INDICES as u32,
        max_frames: MAX_FRAMES as u32,
        max_string_bytes: MIB as u32,
        max_scan_work: 128 * MIB as u64,
    },
    max_json_bytes: MAX_JSON_PAYLOAD as u64,
    max_mdl_output_bytes: MAX_MDL_PAYLOAD as u64,
    max_documents: 4096,
    max_references: 64 * 1024,
};
const EVALUATION: FrameEvaluationLimits = FrameEvaluationLimits {
    hierarchy: HierarchyLimits {
        max_nodes: WIRE.max_objects,
        max_depth: 32,
    },
    puppet: PuppetLimits {
        max_vertices: MAX_VERTICES,
        max_indices: MAX_INDICES,
        max_bones: MAX_BONES,
        max_clips: MAX_CLIPS,
        max_frames: MAX_FRAMES,
        max_layers: MAX_IMAGE_LAYERS,
        max_frame_work: 4 * MIB,
        max_output_bytes: MAX_VERTICES * size_of::<[f32; 3]>(),
    },
    max_pose_vertices: WIRE.max_pose_vertices,
    max_layers: WIRE.max_layers,
    max_mdl_hash_bytes: MAX_MDL_BYTES,
    max_timeline_keys: 128 * 1024,
};

// Source bytes, decoded JSON and MDL, up to three package indexes, plus
// graph/compilation workspace. Texture payloads are charged as they are read.
pub(super) const PREPARATION_RESERVATION: usize = MAX_READ_BYTES
    + MAX_JSON_PAYLOAD
    + MAX_MDL_PAYLOAD
    + 3 * INPUT.max_index_bytes as usize
    + 16 * MIB;

pub(super) struct SceneLoadInput<'a> {
    pub root: &'a Path,
    pub common: &'a Path,
    pub name: AssetName,
    pub project: &'a wallpaperengine_scene::input::ProjectMetadata,
    pub properties: &'a [wallpaperengine_protocol::RawProperty],
    pub allow_direct_rendering: bool,
    pub defer_video: bool,
}

pub(super) enum PreparedSceneInput {
    Rust(Box<super::rust_scene::PreparedRustScene>),
    Evaluation(Box<PreparedEvaluation>),
}

pub(super) struct PreparedEvaluation {
    evaluator: SceneFrameEvaluator<'static>,
    layout: Vec<u8>,
    reservation: Reservation,
    mesh_plan: Option<MeshPlanInput>,
    uniforms: UniformTimelines,
}

pub(super) type UniformTimelines =
    BTreeMap<i32, BTreeMap<String, BTreeMap<String, ShaderTimeline<'static>>>>;

impl std::fmt::Debug for PreparedEvaluation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PreparedEvaluation")
            .field("identity", &self.evaluator.assets().identity())
            .field("objects", &self.evaluator.assets().objects().len())
            .finish()
    }
}

impl PreparedEvaluation {
    pub(super) fn load(
        input: SceneLoadInput<'_>,
        generation: u64,
        budget: &Budget,
        cancel: &AtomicBool,
    ) -> io::Result<PreparedSceneInput> {
        let SceneLoadInput {
            root,
            common,
            name,
            project,
            properties,
            allow_direct_rendering,
            defer_video,
        } = input;
        static NEXT_SCENE: AtomicU64 = AtomicU64::new(1);
        let mut read = ReadBudget::new(MAX_READ_BYTES as u64, cancel);
        read.checkpoint(0).map_err(project_error)?;
        let mut reservation = budget
            .reserve(PREPARATION_RESERVATION)
            .map_err(io::Error::other)?;
        let caller = std::env::current_dir()?;
        let mount_limits = InputLimits {
            // An unread texture does not count against the MDL/document caps.
            max_asset_bytes: u64::MAX,
            ..INPUT
        };
        let mut sources =
            SceneAssetSources::open(root, common, Some(&caller), mount_limits, &mut read)
                .map_err(project_error)?;
        let graph = load_scene_assets(&mut sources, name, RESOLVE, &mut read)
            .map_err(|error| io::Error::new(project_error(error.cause.clone()).kind(), error))?;
        let scene_id = NEXT_SCENE
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| io::Error::other("Scene identity space exhausted"))?;
        let identity = SceneIdentity {
            scene_id,
            generation,
        };
        let evaluator = SceneFrameEvaluator::compile_owned(&graph, identity, EVALUATION, cancel)
            .map_err(|error| preparation_error(error, cancel))?;
        let layout = evaluator
            .assets()
            .encode(WIRE, cancel)
            .map_err(|error| preparation_error(error, cancel))?;
        let mut retained = retained_payload(&graph, &evaluator, &layout, &read)?;
        let mut uniforms = UniformTimelines::new();
        let mut remaining_keys = EVALUATION.max_timeline_keys;
        for (slot, links) in graph.objects().iter().enumerate() {
            let ObjectAssetLinks::Image { model, effects } = links else {
                continue;
            };
            let animated = |pass: &wallpaperengine_scene::input::MaterialPass| {
                pass.constants
                    .values()
                    .any(|setting| setting.timeline_raw().is_some())
            };
            let has_override = graph.input().objects[slot].image().is_some_and(|image| {
                image
                    .effects
                    .iter()
                    .flat_map(|effect| &effect.passes)
                    .any(|pass| {
                        pass.constants
                            .values()
                            .any(|setting| setting.timeline_raw().is_some())
                    })
            });
            if !has_override
                && !model.material().input.passes.iter().any(animated)
                && !effects
                    .iter()
                    .flat_map(|effect| effect.pass_materials())
                    .flatten()
                    .any(|material| material.input.passes.iter().any(animated))
            {
                continue;
            }
            let passes = plan_image_passes(
                &graph,
                slot,
                &vec![true; effects.len()],
                WIRE.max_objects,
                cancel,
            )
            .map_err(|error| preparation_error(error, cancel))?;
            for timeline in prepare_image_shader_timelines(&passes, remaining_keys, &read)
                .map_err(|error| preparation_error(error, cancel))?
            {
                remaining_keys -= timeline.key_count();
                let pass = timeline.pass.to_string();
                retained += 256 + pass.len() + timeline.name.len() + timeline.retained_bytes();
                uniforms
                    .entry(passes.object_id)
                    .or_default()
                    .entry(pass)
                    .or_default()
                    .insert(timeline.name.to_string(), timeline.into_owned());
            }
        }
        let mesh_plan = prepare_project_asset_packet(&graph, &evaluator, &[], project, cancel)
            .map_err(|error| preparation_error(error, cancel))?;
        let texture_capacity = mesh_plan
            .image_texture_capacity(cancel)
            .map_err(|error| preparation_error(error, cancel))?;
        let tex_limits = TexLimits {
            max_input_bytes: TexLimits::MAX_UPLOAD_INPUT_BYTES,
            max_expanded_bytes: MAX_TEXTURE_PAYLOAD as u64,
            ..TexLimits::default()
        };
        let mut textures = graph
            .load_image_textures(
                &mut sources,
                tex_limits,
                MAX_EMBEDDED_TEXTURE_PAYLOAD as u64,
                texture_capacity,
                &mut read,
                &mut reservation,
            )
            .map_err(|error| io::Error::new(project_error(error.cause.clone()).kind(), error))?;
        if allow_direct_rendering
            && !project.supports_audio_processing
            && let Some(mut image) = super::rust_scene::PreparedRustScene::prepare(
                &graph,
                &evaluator,
                &project.properties,
                properties,
                super::rust_scene::ImagePreparationAssets {
                    textures: &mut textures,
                    sources: &mut sources,
                    read: &mut read,
                },
                budget,
                cancel,
            )?
        {
            if image.needs_evaluator() {
                reservation.resize(retained).map_err(io::Error::other)?;
                image.retain_evaluator(evaluator, reservation);
            }
            return Ok(PreparedSceneInput::Rust(Box::new(image)));
        }
        let sheets = graph
            .resolve_particle_sheets(
                &mut sources,
                InputLimits {
                    max_asset_bytes: tex_limits.max_input_bytes,
                    ..INPUT
                },
                &textures.textures,
                &mut read,
            )
            .map_err(|error| io::Error::new(project_error(error.cause.clone()).kind(), error))?;
        // Wait for the configured canvas before converting video. Use the
        // same worker as oversized TEX and shader-default textures.
        if defer_video {
            textures.textures.retain(|name, tex| {
                if !tex.is_video() {
                    return true;
                }
                textures
                    .native_upload_formats
                    .insert(name.clone(), tex.format);
                textures.deferred_textures.insert(name.clone(), true);
                false
            });
        }
        let mesh_plan = mesh_plan
            .with_native_upload_formats(&textures.native_upload_formats, cancel)
            .and_then(|plan| plan.with_particle_sheets(&sheets, cancel))
            .and_then(|plan| plan.with_image_textures(&textures.textures, cancel))
            .map_err(|error| preparation_error(error, cancel))?;
        let mesh_plan = MeshPlanInput::encode(mesh_plan, budget, cancel)
            .map_err(|error| preparation_error(error, cancel))?;
        let deferred_textures = textures.deferred_textures;
        drop(textures.textures);
        drop(textures.native_upload_formats);
        drop(graph);
        let mesh_plan = mesh_plan
            .with_asset_sources(sources, deferred_textures, &mut reservation)
            .map_err(|error| preparation_error(error, cancel))?;
        reservation.resize(retained).map_err(io::Error::other)?;
        read.checkpoint(0).map_err(project_error)?;
        Ok(PreparedSceneInput::Evaluation(Box::new(Self {
            evaluator,
            layout,
            reservation,
            mesh_plan: Some(mesh_plan),
            uniforms,
        })))
    }

    pub(super) fn take_mesh_plan(&mut self) -> MeshPlanInput {
        self.mesh_plan
            .take()
            .expect("Scene mesh plan submitted once")
    }

    pub(super) fn into_runtime(self) -> (Vec<u8>, RuntimeEvaluation, UniformTimelines) {
        let Self {
            evaluator,
            layout,
            reservation,
            mesh_plan: _,
            uniforms,
        } = self;
        let runtime = RuntimeEvaluation {
            evaluator,
            _reservation: reservation,
        };
        (layout, runtime, uniforms)
    }
}

pub(super) struct RuntimeEvaluation {
    evaluator: SceneFrameEvaluator<'static>,
    _reservation: Reservation,
}

impl RuntimeEvaluation {
    pub(super) fn has_effect_visibility_timelines(&self) -> bool {
        self.evaluator.has_effect_visibility_timelines()
    }

    pub(super) fn sample_effect_visibility(
        &self,
        image_id: i32,
        effect_index: u32,
        elapsed: f32,
        current: bool,
    ) -> Result<Option<bool>, scene_ffi::Error> {
        self.evaluator
            .sample_effect_visibility(image_id, effect_index, elapsed, current)
            .map_err(callback_error)
    }

    pub(super) fn evaluate(
        &self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, scene_ffi::Error> {
        // The native callback runs synchronously on the render owner. The
        // preparation ticket is already complete and has its own cancel flag.
        let cancel = AtomicBool::new(false);
        let layout = self.evaluator.assets();
        let input =
            decode_frame_input_for_layout(input, layout, WIRE, &cancel).map_err(callback_error)?;
        let frame = input
            .evaluate(&self.evaluator, &cancel)
            .map_err(callback_error)?;
        encode_frame_into(&frame, layout, input.key(), WIRE, &cancel, output).map_err(|error| {
            match error {
                TransportError::Length => callback_error("native Scene output buffer is too small"),
                error => callback_error(error),
            }
        })
    }
}

fn retained_payload(
    graph: &SceneAssetGraph,
    evaluator: &SceneFrameEvaluator<'_>,
    layout: &[u8],
    read: &ReadBudget<'_>,
) -> io::Result<usize> {
    let mut bytes = 4096 + 2 * layout.len();
    let mut seen = BTreeSet::new();
    let mut bone_scratch = 0;
    for (links, object) in graph.objects().iter().zip(evaluator.assets().objects()) {
        read.checkpoint(0).map_err(project_error)?;
        // Covers topology, slots, descriptors and object/layer input/output work
        // buffers on both sides. Pose payload is reserved per instance.
        bytes += 1024 + 160 * object.layer_additive().len();
        let ObjectAssetLinks::Image { model, .. } = links else {
            continue;
        };
        let Some(puppet) = model.puppet() else {
            continue;
        };
        let mdl = &puppet.input;
        bytes += 5 * size_of::<[f32; 3]>() * mdl.vertices.len();
        if seen.insert(Arc::as_ptr(puppet)) {
            bytes += mdl_payload(mdl, read)?;
            bone_scratch = bone_scratch.max(192 * mdl.bones.len());
        }
    }
    Ok(bytes
        + bone_scratch
        + evaluator.timeline_payload_bytes()
        + evaluator.puppet_pose_payload_bytes())
}

fn mdl_payload(mdl: &Mdl, read: &ReadBudget<'_>) -> io::Result<usize> {
    use wallpaperengine_scene::input::{
        MdlAuxiliaryElement, MdlAuxiliaryTrack, MdlBone, MdlBoneDirection, MdlClip, MdlClipMarker,
        MdlIkGroup, MdlIkRule, MdlIkSubgroup, MdlVertex,
    };
    let mut bytes = mdl.source().bytes().len()
        + size_of::<MdlVertex>() * mdl.vertices.capacity()
        + size_of::<u16>() * mdl.indices.capacity()
        // The evaluator retains decomposed bind poses and a clip lookup.
        + (size_of::<MdlBone>() + 64) * mdl.bones.capacity()
        + size_of::<f32>() * mdl.bone_lengths.capacity()
        + size_of::<Vec<MdlBoneDirection>>() * mdl.bone_directions.capacity()
        + size_of::<MdlAuxiliaryElement>() * mdl.auxiliary_elements.capacity()
        + size_of::<MdlIkGroup>() * mdl.ik_groups.capacity()
        + (size_of::<MdlClip>() + 16) * mdl.clips.capacity();
    for directions in &mdl.bone_directions {
        read.checkpoint(0).map_err(project_error)?;
        bytes += size_of::<MdlBoneDirection>() * directions.capacity();
    }
    for group in &mdl.ik_groups {
        read.checkpoint(0).map_err(project_error)?;
        bytes += size_of::<u32>() * group.auxiliary_indices.capacity();
        bytes += size_of::<MdlIkSubgroup>() * group.subgroups.capacity();
        for subgroup in &group.subgroups {
            read.checkpoint(0).map_err(project_error)?;
            bytes += size_of::<MdlIkRule>() * subgroup.rules.capacity();
            for rule in &subgroup.rules {
                read.checkpoint(0).map_err(project_error)?;
                bytes += size_of::<u32>() * rule.chain.capacity();
            }
        }
    }
    for clip in &mdl.clips {
        read.checkpoint(0).map_err(project_error)?;
        bytes += size_of::<Vec<MdlFrame>>() * clip.tracks.capacity();
        bytes += size_of::<MdlAuxiliaryTrack>() * clip.auxiliary_tracks.capacity();
        bytes += size_of::<MdlClipMarker>() * clip.markers.capacity();
        for track in &clip.tracks {
            read.checkpoint(0).map_err(project_error)?;
            bytes += size_of::<MdlFrame>() * track.capacity();
        }
        for track in &clip.auxiliary_tracks {
            read.checkpoint(0).map_err(project_error)?;
            bytes += size_of::<MdlFrame>() * track.frames.capacity();
        }
    }
    Ok(bytes)
}

fn preparation_error(
    error: impl std::error::Error + Send + Sync + 'static,
    cancel: &AtomicBool,
) -> io::Error {
    let kind = if cancel.load(Ordering::Relaxed) {
        io::ErrorKind::Interrupted
    } else {
        io::ErrorKind::InvalidData
    };
    io::Error::new(kind, error)
}

pub(super) fn callback_error(error: impl std::fmt::Display) -> scene_ffi::Error {
    scene_ffi::Error {
        kind: scene_ffi::ErrorKind::Native(scene_ffi::raw::FAILED),
        message: error.to_string().into_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wallpaperengine_scene::input::{
        CheckedReader, MdlBoneDirection, MdlIkGroup, MdlIkRule, MdlIkSubgroup, RawMdl,
    };

    #[test]
    fn retained_mdl_payload_includes_ik_allocations() {
        let cancel = AtomicBool::new(false);
        let mut read = ReadBudget::new(1 << 20, &cancel);
        let bytes = include_bytes!("../../../scene/tests/fixtures/evaluation_puppet/mesh-only.mdl");
        let mut mdl = RawMdl::parse(
            &mut CheckedReader::new(io::Cursor::new(bytes), &mut read).unwrap(),
            MdlLimits::default(),
        )
        .unwrap()
        .validate(&read)
        .unwrap();
        let before = mdl_payload(&mdl, &read).unwrap();
        mdl.bone_lengths = vec![2.0];
        mdl.bone_directions = vec![vec![MdlBoneDirection {
            target_bone: 0,
            direction: [1.0, 0.0, 0.0],
        }]];
        mdl.ik_groups = vec![MdlIkGroup {
            root_bone: 0,
            auxiliary_indices: vec![0],
            subgroups: vec![MdlIkSubgroup {
                bone: 0,
                rules: vec![MdlIkRule {
                    reference_key: 0,
                    flags: 1,
                    reach: 2.0,
                    minimum_distance: 0.0,
                    chain: vec![0],
                }],
            }],
        }];
        assert_eq!(
            mdl_payload(&mdl, &read).unwrap() - before,
            size_of::<f32>()
                + size_of::<Vec<MdlBoneDirection>>()
                + size_of::<MdlBoneDirection>()
                + size_of::<MdlIkGroup>()
                + size_of::<MdlIkSubgroup>()
                + size_of::<MdlIkRule>()
                + 2 * size_of::<u32>()
        );
    }
}
