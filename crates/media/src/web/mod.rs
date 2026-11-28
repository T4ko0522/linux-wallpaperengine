//! Linux CEF session boundary with bounded image and PCM transport.
#[cfg(not(all(
    target_os = "linux",
    target_endian = "little",
    target_has_atomic = "32"
)))]
compile_error!("web image IPC requires little-endian Linux with lock-free 32-bit atomics");
mod dma;
pub use dma::{DmaPaint, DmaReceiver};
mod image;
mod pcm;
pub use pcm::{PcmGain, PcmPacket, PcmStatus};
mod namespace;
mod reaper;
mod session;
mod wake;
pub use image::{
    DamageRect, Extent, Frame, FrameId, FramePatch, FrameUpdate, ImagePool, MappedFrame,
    SharedBudget,
};
pub use session::{
    PropertyAsset, Session, SessionConfig, SessionStartProgress, SessionStartReceipt, Shutdown,
    StopReason,
};

mod artwork;
mod audio_output;
pub use audio_output::{
    AudioCallbackStats, AudioGain, AudioGainSample, AudioInput, AudioOutput, AudioProgress,
    AudioReceipt, AudioStream,
};

mod playback;
pub use playback::{
    Playback, PlaybackAudio, PlaybackAudioState, PlaybackFailure, PlaybackFrame, PlaybackPcmStats,
    PlaybackReceipt, PlaybackSinkStats, PlaybackStatus, RequestIdentity, StopProgress,
};
