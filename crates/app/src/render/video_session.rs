use super::{
    OwnedVideo,
    compositor::{Target, TextureView},
};
use std::time::Instant;
use wallpaperengine_media::State;
use wallpaperengine_platform::{
    Result,
    wayland::{BufferSize, RenderContext},
};
use wallpaperengine_protocol::{PresentationOptions, Scaling};
use wallpaperengine_resources::Budget;

pub(super) struct Playback {
    pub paused: bool,
    pub visible: bool,
    pub gain: f32,
    pub volume: u8,
    pub muted: bool,
}

impl Playback {
    fn audio(&self) -> (u8, f32, bool) {
        (self.volume, self.gain, self.muted)
    }
}

#[derive(Default)]
pub(super) struct VideoUpdate {
    pub frame_revision: Option<u64>,
    pub needs_present: bool,
    pub wait: Option<VideoWait>,
}

#[derive(Clone, Copy)]
pub(super) enum VideoWait {
    Notification,
    Frame(Instant),
    Presentation,
}

pub(super) struct VideoSlot {
    video: OwnedVideo,
    resized_frame: Option<Target>,
    frame_size: Option<BufferSize>,
    frame_revision: u64,
    audio: Option<(u8, f32, bool)>,
    playing: bool,
    displayed: bool,
    awaiting_swap: bool,
    texture_aspect: Option<f32>,
    presentation: PresentationOptions,
}

impl VideoSlot {
    pub fn new(video: OwnedVideo, presentation: PresentationOptions) -> Self {
        Self {
            video,
            resized_frame: None,
            frame_size: None,
            frame_revision: 0,
            audio: None,
            playing: false,
            displayed: false,
            awaiting_swap: false,
            texture_aspect: None,
            presentation,
        }
    }

    pub(super) fn decode_extent(&self) -> Option<(i32, i32)> {
        self.video.video_pixel_extent()
    }

    pub(super) fn can_replace_asset(&self) -> bool {
        self.displayed && !self.awaiting_swap && !self.video.asset_replacement_pending()
    }

    pub(super) fn replace_asset(
        &mut self,
        proof: &RenderContext<'_>,
        source: super::video::proxy_job::PreparedSource,
    ) -> Result<()> {
        self.video.replace_asset(proof, source)
    }

    fn should_play(&self, playback: &Playback) -> bool {
        (self.displayed || playback.visible) && !playback.paused
    }

    pub(super) fn idle_update(
        &self,
        generation: u64,
        size: BufferSize,
        playback: &Playback,
    ) -> Option<VideoUpdate> {
        (self.current_size(size)
            && self.video.can_skip_update(generation)
            && self.playing == self.should_play(playback)
            && (self.audio == Some(playback.audio()) || !self.video.controls_idle()))
        .then(|| VideoUpdate {
            frame_revision: Some(self.frame_revision),
            needs_present: self.awaiting_swap,
            wait: self.wait_hint(generation, size, None),
        })
    }

    fn wait_hint(
        &self,
        generation: u64,
        size: BufferSize,
        frame_deadline: Option<Instant>,
    ) -> Option<VideoWait> {
        if !self.current_size(size) {
            return None;
        }
        if let Some(recovery) = self.video.recovery_deadline() {
            return Some(VideoWait::Frame(
                frame_deadline.map_or(recovery, |frame| frame.min(recovery)),
            ));
        }
        if !self.video.controls_idle() {
            return None;
        }
        if self.awaiting_swap {
            return Some(VideoWait::Presentation);
        }
        if let Some(deadline) = frame_deadline {
            return Some(VideoWait::Frame(deadline));
        }
        self.video
            .can_skip_update(generation)
            .then_some(VideoWait::Notification)
    }

    pub fn update(
        &mut self,
        proof: &RenderContext<'_>,
        size: BufferSize,
        playback: Playback,
        budget: &Budget,
    ) -> Result<VideoUpdate> {
        let requested = self.update_controls(proof, playback)?;
        let aspect = self.video.video_aspect();
        if self.presentation.scaling != Scaling::Stretch && aspect.is_none() {
            return Ok(VideoUpdate::default());
        }
        let fill = self.presentation.scaling == Scaling::Fill;
        let (width, height) = if fill {
            let Some(extent) = self.video.video_pixel_extent() else {
                return Ok(VideoUpdate::default());
            };
            extent
        } else {
            size.pixels
        };
        let resize = !self.current_size(size);
        let reuse_frame = fill && self.frame_size.is_some();
        let rebuild = resize && !reuse_frame;
        let mut frame_deadline = None;
        let result = if self.awaiting_swap {
            if rebuild {
                // Reuse the retained Complete image across a resize while
                // this submission still owns the native presentation credit.
                self.resize_frame(proof, size, budget).map(|()| {
                    self.frame_revision += 1;
                })
            } else {
                Ok(())
            }
        } else {
            (|| {
                if requested || rebuild {
                    let now = Instant::now();
                    if let Some(delay) = self
                        .video
                        .next_frame_delay(proof)?
                        .filter(|delay| !delay.is_zero())
                    {
                        frame_deadline = now.checked_add(delay);
                    } else if self.video.prepare_frame(proof, width, height, true)? {
                        self.awaiting_swap = true;
                        self.texture_aspect = aspect;
                        self.frame_size = Some(size);
                        self.frame_revision += 1;
                        self.replace_resized_frame(proof, None);
                    }
                }
                Ok(())
            })()
        };
        if let Err(error) = result
            && !(self.displayed && resize && error.is::<wallpaperengine_resources::BudgetError>())
        {
            return Err(error);
        }
        if reuse_frame && !self.current_size(size) {
            // The compositor can crop the same source texture for the new canvas.
            self.frame_size = Some(size);
            self.frame_revision += 1;
        }
        Ok(VideoUpdate {
            frame_revision: self.frame_size.map(|_| self.frame_revision),
            needs_present: self.awaiting_swap || resize,
            wait: self.wait_hint(self.video.generation(), size, frame_deadline),
        })
    }

    /// Poll control replies and apply the latest gain without taking a new
    /// native image/presentation credit or changing the retained texture.
    pub fn update_controls(
        &mut self,
        proof: &RenderContext<'_>,
        playback: Playback,
    ) -> Result<bool> {
        let requested = self.video.update(proof)?;
        // A recreated slot can already be visible. Keep the initial paused,
        // zero-gain mix until prepare_frame completes its first image.
        if self.video.state() == State::Loading {
            return Ok(requested);
        }
        let audio = playback.audio();
        if self.audio != Some(audio) && self.video.controls_idle() {
            self.video.set_audio(
                proof,
                f64::from(playback.volume) / 128.,
                f64::from(playback.gain),
                playback.muted,
            )?;
            self.audio = Some(audio);
        }
        let playing = self.should_play(&playback);
        if playing != self.playing {
            if playing {
                self.video.play(proof)?;
            } else {
                self.video.pause(proof)?;
            }
            self.playing = playing;
        }
        Ok(requested)
    }

    pub fn gain_accepted(&self, volume: u8, gain: f32, muted: bool) -> bool {
        self.audio == Some((volume, gain, muted)) && self.video.controls_idle()
    }

    fn resize_frame(
        &mut self,
        proof: &RenderContext<'_>,
        size: BufferSize,
        budget: &Budget,
    ) -> Result<()> {
        // A logical-size change with the same pixel extent can reuse the texture.
        if self
            .texture()
            .is_some_and(|image| image.pixels == size.pixels)
        {
            self.frame_size = Some(size);
            return Ok(());
        }
        if self
            .video
            .texture()
            .is_some_and(|image| image.pixels == size.pixels)
        {
            self.replace_resized_frame(proof, None);
            self.frame_size = Some(size);
            return Ok(());
        }
        let target = Target::with_clamp(proof, size, budget, self.presentation.clamp)?;
        let copied = unsafe {
            self.video.copy_fbo(
                proof,
                target.framebuffer() as i32,
                size.pixels.0,
                size.pixels.1,
                // FBO textures use OpenGL's bottom-left origin, like Scene.
                true,
            )
        };
        if !matches!(copied, Ok(true)) {
            target.release(proof);
            copied?;
            return Err("Complete video image was unavailable".into());
        }
        self.replace_resized_frame(proof, Some(target));
        self.frame_size = Some(size);
        Ok(())
    }

    fn replace_resized_frame(&mut self, proof: &RenderContext<'_>, target: Option<Target>) {
        if let Some(old) = std::mem::replace(&mut self.resized_frame, target) {
            old.release(proof);
        }
    }

    pub fn presented(&mut self, proof: &RenderContext<'_>, current_size: bool) -> Result<()> {
        if self.awaiting_swap && current_size {
            self.video.report_presented(proof)?;
            self.awaiting_swap = false;
        }
        self.displayed = true;
        Ok(())
    }

    pub fn current_size(&self, size: BufferSize) -> bool {
        self.frame_size == Some(size)
    }

    pub fn texture(&self) -> Option<TextureView<'_>> {
        if let Some(target) = &self.resized_frame {
            Some(target.texture().view())
        } else {
            self.video.texture()
        }
    }

    pub fn target_size(&self) -> Option<BufferSize> {
        self.frame_size
    }

    pub fn uv_scale(&self, canvas: BufferSize) -> [f32; 2] {
        self.texture_aspect.map_or([1., 1.], |aspect| {
            presentation_scale(self.presentation.scaling, canvas.pixels, aspect)
        })
    }

    pub fn release(mut self, proof: &RenderContext<'_>) {
        self.video
            .stop(proof)
            .expect("release Video renderer on its current context");
        self.replace_resized_frame(proof, None);
    }
}

fn presentation_scale(scaling: Scaling, (width, height): (i32, i32), aspect: f32) -> [f32; 2] {
    let viewport = width as f32 / height as f32;
    let ratio = viewport / aspect;
    let horizontal = match scaling {
        Scaling::Fit => viewport >= aspect,
        Scaling::Fill => viewport < aspect,
        Scaling::Default if viewport != 1. => (viewport > 1.) != (aspect >= 1.),
        Scaling::Default | Scaling::Stretch => return [1., 1.],
    };
    if horizontal {
        [ratio, 1.]
    } else {
        [1., ratio.recip()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_presentation_preserves_aspect_with_centered_fit_and_fill() {
        assert_eq!(
            presentation_scale(Scaling::Fit, (160, 90), 8. / 9.),
            [2., 1.]
        );
        assert_eq!(
            presentation_scale(Scaling::Fill, (160, 90), 8. / 9.),
            [1., 0.5]
        );
        assert_eq!(
            presentation_scale(Scaling::Fit, (90, 160), 9. / 8.),
            [1., 2.]
        );
        assert_eq!(
            presentation_scale(Scaling::Fill, (90, 160), 9. / 8.),
            [0.5, 1.]
        );
    }
}
