//! CPU preparation and the synchronous packet callback for native Scene rendering.
use super::project::project_error;
use std::{
    collections::BTreeSet,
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
        TransportLimits, decode_frame_input_for_layout, encode_frame, prepare_mesh_packet,
    },
    input::{
        AssetName, InputLimits, Mdl, MdlFrame, MdlLimits, ObjectAssetLinks, ReadBudget,
        ResolveLimits, SceneAssetGraph, SceneAssetSources, load_scene_assets,
    },
};

const MIB: usize = 1024 * 1024;
const MAX_READ_BYTES: usize = 96 * MIB;
const MAX_JSON_PAYLOAD: usize = 24 * MIB;
const MAX_MDL_PAYLOAD: usize = 48 * MIB;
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
};

// Source bytes, decoded JSON and MDL, up to three package indexes, plus
// graph/compilation workspace. This tracks payload estimates, not process RSS.
pub(super) const PREPARATION_RESERVATION: usize = MAX_READ_BYTES
    + MAX_JSON_PAYLOAD
    + MAX_MDL_PAYLOAD
    + 3 * INPUT.max_index_bytes as usize
    + 16 * MIB;

pub(super) struct PreparedEvaluation {
    evaluator: SceneFrameEvaluator<'static>,
    layout: Vec<u8>,
    reservation: Reservation,
    mesh_plan: Option<MeshPlanInput>,
}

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
        root: &Path,
        common: &Path,
        name: AssetName,
        generation: u64,
        budget: &Budget,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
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
        let retained = retained_payload(&graph, &evaluator, &layout, &read)?;
        let mesh_plan = prepare_mesh_packet(&graph, &evaluator, cancel)
            .map_err(|error| preparation_error(error, cancel))?;
        let mesh_plan = MeshPlanInput::encode(mesh_plan, budget, cancel)
            .map_err(|error| preparation_error(error, cancel))?;
        drop(graph);
        drop(sources);
        reservation.resize(retained).map_err(io::Error::other)?;
        read.checkpoint(0).map_err(project_error)?;
        Ok(Self {
            evaluator,
            layout,
            reservation,
            mesh_plan: Some(mesh_plan),
        })
    }

    pub(super) fn take_mesh_plan(&mut self) -> MeshPlanInput {
        self.mesh_plan
            .take()
            .expect("Scene mesh plan submitted once")
    }

    pub(super) fn into_runtime(self) -> (Vec<u8>, RuntimeEvaluation) {
        let Self {
            evaluator,
            layout,
            reservation,
            mesh_plan: _,
        } = self;
        let runtime = RuntimeEvaluation {
            evaluator,
            _reservation: reservation,
        };
        (layout, runtime)
    }
}

pub(super) struct RuntimeEvaluation {
    evaluator: SceneFrameEvaluator<'static>,
    _reservation: Reservation,
}

impl RuntimeEvaluation {
    pub(super) fn evaluate(
        &self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, legacy_scene::Error> {
        // The native callback runs synchronously on the render owner. The
        // preparation ticket is already complete and has its own cancel flag.
        let cancel = AtomicBool::new(false);
        let layout = self.evaluator.assets();
        let input =
            decode_frame_input_for_layout(input, layout, WIRE, &cancel).map_err(callback_error)?;
        let frame = input
            .evaluate(&self.evaluator, &cancel)
            .map_err(callback_error)?;
        let packet =
            encode_frame(&frame, layout, input.key(), WIRE, &cancel).map_err(callback_error)?;
        let destination = output
            .get_mut(..packet.len())
            .ok_or_else(|| callback_error("native Scene output buffer is too small"))?;
        destination.copy_from_slice(&packet);
        Ok(packet.len())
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
    Ok(bytes + bone_scratch)
}

fn mdl_payload(mdl: &Mdl, read: &ReadBudget<'_>) -> io::Result<usize> {
    use wallpaperengine_scene::input::{MdlBone, MdlClip, MdlVertex};
    let mut bytes = mdl.source().bytes().len()
        + size_of::<MdlVertex>() * mdl.vertices.capacity()
        + size_of::<u16>() * mdl.indices.capacity()
        // The evaluator retains decomposed bind poses and a clip lookup.
        + (size_of::<MdlBone>() + 64) * mdl.bones.capacity()
        + (size_of::<MdlClip>() + 16) * mdl.clips.capacity();
    for clip in &mdl.clips {
        read.checkpoint(0).map_err(project_error)?;
        bytes += size_of::<Vec<MdlFrame>>() * clip.tracks.capacity();
        for track in &clip.tracks {
            read.checkpoint(0).map_err(project_error)?;
            bytes += size_of::<MdlFrame>() * track.capacity();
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

fn callback_error(error: impl std::fmt::Display) -> legacy_scene::Error {
    legacy_scene::Error {
        kind: legacy_scene::ErrorKind::Native(legacy_scene::raw::FAILED),
        message: error.to_string().into_bytes(),
    }
}
