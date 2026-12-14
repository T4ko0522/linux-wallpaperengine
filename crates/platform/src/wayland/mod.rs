//! Wayland layer-shell output on one EGL render context. Assignment persistence,
//! scene updates and audio belong to runtime; this module only schedules outputs.
use crate::Result;
use std::time::Duration;

/// Negotiate a required global without ever exceeding the advertised version.
pub fn bind_version(
    name: &str,
    advertised: Option<u32>,
    minimum: u32,
    supported: u32,
) -> Result<u32> {
    let version = advertised.ok_or_else(|| format!("required Wayland global {name} is absent"))?;
    if version < minimum || minimum > supported {
        return Err(
            format!("{name} advertises {version}; requires {minimum}..={supported}").into(),
        );
    }
    Ok(version.min(supported))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferSize {
    pub logical: (u32, u32),
    pub pixels: (i32, i32),
    pub scale: i32,
}
impl BufferSize {
    pub fn new(logical: (u32, u32), scale: i32) -> Result<Self> {
        if scale < 1 || logical.0 == 0 || logical.1 == 0 {
            return Err("invalid Wayland size/scale".into());
        }
        let pixel = |n: u32| {
            n.checked_mul(scale as u32)
                .and_then(|v| i32::try_from(v).ok())
                .ok_or("Wayland buffer size overflow")
        };
        Ok(Self {
            logical,
            pixels: (pixel(logical.0)?, pixel(logical.1)?),
            scale,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameToken {
    generation: u64,
    sequence: u64,
}
/// Compositor readiness AND a monotonic deadline are required. Callback time is
/// deliberately not used as a clock: its origin is unspecified and it wraps.
#[derive(Debug)]
pub struct FrameGate {
    generation: u64,
    sequence: u64,
    pending: Option<FrameToken>,
    due: Duration,
    interval: Duration,
}
impl FrameGate {
    pub fn new(generation: u64, fps: u32) -> Result<Self> {
        if fps == 0 || fps > 1000 {
            return Err("FPS must be 1..=1000".into());
        }
        Ok(Self {
            generation,
            sequence: 0,
            pending: None,
            due: Duration::ZERO,
            interval: Duration::from_secs_f64(1. / fps as f64),
        })
    }
    pub fn deadline(&self) -> Option<Duration> {
        self.pending.is_none().then_some(self.due)
    }
    pub fn ready(&self, now: Duration) -> bool {
        self.pending.is_none() && now >= self.due
    }
    pub fn present(&mut self, now: Duration) -> Option<FrameToken> {
        if !self.ready(now) {
            return None;
        }
        self.sequence += 1;
        let token = FrameToken {
            generation: self.generation,
            sequence: self.sequence,
        };
        self.pending = Some(token);
        self.due = now.saturating_add(self.interval);
        Some(token)
    }
    pub fn complete(&mut self, token: FrameToken) -> bool {
        if self.pending != Some(token) {
            return false;
        }
        self.pending = None;
        true
    }
}

mod pointer;
pub use pointer::PointerInput;
mod client;
mod fullscreen;
mod idle;
pub use client::{Event, Output, OutputKey};
pub use smithay_client_toolkit::shell::wlr_layer::Layer;
mod dma_copy;
pub use dma_copy::DmaImage;
mod egl;
mod host;
pub use host::{GpuResources, RenderContext, WaylandHost};
mod presentation;
pub use presentation::{
    FeedbackRequest, FrameSubmission, PresentationBatch, PresentationFeedback, PresentationOutcome,
    PresentedFrame,
};

/// Surface preferred scale wins over output scale, regardless of event order.
#[derive(Debug, Default)]
pub struct SurfaceConfiguration {
    preferred: Option<i32>,
}
impl SurfaceConfiguration {
    pub fn preferred_scale(&mut self, scale: i32) -> Result<()> {
        if scale < 1 {
            return Err("invalid preferred buffer scale".into());
        }
        self.preferred = Some(scale);
        Ok(())
    }
    pub fn configure(&self, logical: (u32, u32), output_scale: i32) -> Result<BufferSize> {
        BufferSize::new(logical, self.preferred.unwrap_or(output_scale))
    }
}

mod binding;
pub use binding::{ContextLost, NativeLifetime, RenderBinding};
