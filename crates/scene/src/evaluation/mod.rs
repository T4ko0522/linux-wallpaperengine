//! CPU evaluation from caller-resolved frame snapshots.
mod hierarchy;
pub use hierarchy::{
    HierarchyError, HierarchyLimits, LocalObjectSnapshot, ResolvedObjectSnapshot, SceneHierarchy,
};
mod mesh_packet;
pub use mesh_packet::{MeshPacketError, MeshPacketPlan, prepare_mesh_packet};

mod puppet;
pub use puppet::{
    PreparedPuppet, PuppetAuxiliaryPose, PuppetError, PuppetLayer, PuppetLimit, PuppetLimits,
    puppet_event_payloads,
};
mod scene_frame;
pub use scene_frame::{
    AnimationLayerSnapshot, EvaluatedFrame, FrameEvaluationError, FrameEvaluationLimits, FrameKey,
    FrameObjectInput, FrameObjectOutput, FrameSnapshot, SceneFrameEvaluator, SceneIdentity,
};

mod transport;
pub use transport::{
    AssetLayout, ObjectLayout, OwnedFrameInput, PuppetLayout, TransportError, TransportLimits,
    decode_frame, decode_frame_input, decode_frame_input_for_layout, encode_frame,
    encode_frame_input,
};
