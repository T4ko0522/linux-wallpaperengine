use super::{OwnedVideo, compositor::Target};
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

pub(super) struct VideoSlot {
    video: OwnedVideo,
    target: Option<Target>,
    audio: Option<(u8, f32, bool)>,
    playing: bool,
    displayed: bool,
    awaiting_swap: bool,
    prepared_aspect: Option<f32>,
    texture_aspect: Option<f32>,
    presentation: PresentationOptions,
}

impl VideoSlot {
    pub fn new(video: OwnedVideo, presentation: PresentationOptions) -> Self {
        Self {
            video,
            target: None,
            audio: None,
            playing: false,
            displayed: false,
            awaiting_swap: false,
            prepared_aspect: None,
            texture_aspect: None,
            presentation,
        }
    }

    pub fn update(
        &mut self,
        proof: &RenderContext<'_>,
        size: BufferSize,
        playback: Playback,
        budget: &Budget,
    ) -> Result<bool> {
        let requested = self.update_controls(proof, playback)?;
        let aspect = self.video.video_aspect();
        if self.presentation.scaling != Scaling::Stretch && aspect.is_none() {
            return Ok(false);
        }
        let resize = !self.current_size(size);
        let result = if self.awaiting_swap {
            if resize {
                // Reuse the retained Complete image across a resize while
                // this submission still owns the native presentation credit.
                self.copy_frame(proof, size, budget)
            } else {
                Ok(())
            }
        } else {
            (|| {
                if (requested || resize)
                    && self
                        .video
                        .next_frame_delay(proof)?
                        .is_none_or(|delay| delay.is_zero())
                    && self
                        .video
                        .prepare_frame(proof, size.pixels.0, size.pixels.1, true)?
                {
                    self.awaiting_swap = true;
                    self.prepared_aspect = aspect;
                    self.copy_frame(proof, size, budget)?;
                }
                Ok(())
            })()
        };
        if let Err(error) = result
            && !(self.displayed && resize && error.is::<wallpaperengine_resources::BudgetError>())
        {
            return Err(error);
        }
        Ok(self.target.is_some())
    }

    /// Poll control replies and apply the latest gain without taking a new
    /// native image/presentation credit or changing the retained texture.
    pub fn update_controls(
        &mut self,
        proof: &RenderContext<'_>,
        playback: Playback,
    ) -> Result<bool> {
        let requested = self.video.update(proof)?;
        let audio = (playback.volume, playback.gain, playback.muted);
        if self.audio != Some(audio) && self.video.controls_idle() {
            self.video.set_audio(
                proof,
                f64::from(playback.volume) / 128.,
                f64::from(playback.gain),
                playback.muted,
            )?;
            self.audio = Some(audio);
        }
        let playing = (self.displayed || playback.visible) && !playback.paused;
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

    fn copy_frame(
        &mut self,
        proof: &RenderContext<'_>,
        size: BufferSize,
        budget: &Budget,
    ) -> Result<()> {
        let next = if self.current_size(size) {
            None
        } else {
            Some(Target::with_clamp(
                proof,
                size,
                budget,
                self.presentation.clamp,
            )?)
        };
        let target = next.as_ref().or(self.target.as_ref()).unwrap();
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
        if matches!(copied, Ok(true)) {
            self.texture_aspect = self.prepared_aspect;
        }
        match (next, copied) {
            (Some(next), Ok(true)) => {
                if let Some(old) = self.target.replace(next) {
                    old.release(proof);
                }
                Ok(())
            }
            (next, result) => {
                if let Some(next) = next {
                    next.release(proof);
                }
                if result? {
                    Ok(())
                } else {
                    Err("Complete video image was unavailable".into())
                }
            }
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
        self.target
            .as_ref()
            .is_some_and(|target| target.size() == size)
    }

    pub fn texture(&self) -> Option<&super::compositor::Texture> {
        self.target.as_ref().map(Target::texture)
    }

    pub fn target_size(&self) -> Option<BufferSize> {
        self.target.as_ref().map(Target::size)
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
        if let Some(target) = self.target.take() {
            target.release(proof);
        }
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
