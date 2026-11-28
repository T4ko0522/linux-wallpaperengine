//! CPU evaluation from caller-resolved frame snapshots.
mod hierarchy;
pub use hierarchy::{
    HierarchyError, HierarchyLimits, LocalObjectSnapshot, ResolvedObjectSnapshot, SceneHierarchy,
};
mod mesh_packet;
pub use mesh_packet::{
    MeshPacketError, MeshPacketPlan, prepare_mesh_packet, prepare_project_asset_packet,
    prepare_scene_asset_packet,
};
pub(crate) use mesh_packet::{encode_texture_metadata, measure_textures};

mod particle;
mod particle_force;
mod particle_noise;
mod particle_spawn;
mod particle_spawn_noise;
pub use particle::{
    advance_particles, evaluate_child_events, evaluate_child_follow, evaluate_particle,
    evaluate_particle_animation, evaluate_particle_curve, evaluate_particle_oscillation,
};
pub use particle_spawn::evaluate_particle_initializer;
mod puppet;
pub use puppet::{
    PreparedPuppet, PuppetAuxiliaryPose, PuppetError, PuppetLayer, PuppetLimit, PuppetLimits,
    puppet_event_payloads,
};
mod camera_path;
mod scene_frame;
pub use scene_frame::{
    AnimationLayerSnapshot, EvaluatedFrame, FrameEvaluationError, FrameEvaluationLimits, FrameKey,
    FrameObjectInput, FrameObjectOutput, FrameSnapshot, ObjectTrackInput, ObjectUpdatePlan,
    ObjectUpdateSources, SceneFrameEvaluator, SceneIdentity,
};

mod texture;
mod transport;
pub use texture::select_texture_animation_frame;
pub use transport::{
    AssetLayout, ObjectLayout, OwnedFrameInput, PuppetLayout, TransportError, TransportLimits,
    decode_frame, decode_frame_input, decode_frame_input_for_layout, encode_frame,
    encode_frame_input, encode_frame_into,
};

pub(crate) mod timeline;
pub use timeline::{PreparedTimeline, TimelineError};
mod timeline_events;
pub use timeline_events::select_timeline_events;
