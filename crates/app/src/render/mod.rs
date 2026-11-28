//! Render-thread adapters. Runtime owns CPU preparation and release completion.
mod video;
pub use video::{OwnedVideo, VideoCleanup};
#[cfg(test)]
mod live;

mod compositor;
pub mod scene;
pub mod scene_backend;
pub mod scene_clock;

mod image_passes;
mod particle_layer;
mod puppet_draw;
mod rust_scene;
mod scene_audio;
mod scene_evaluation;
mod scene_geometry;
mod scene_tex_cache;
mod text_raster;

mod presentation_trace;
mod project;
mod video_session;
mod web_session;
