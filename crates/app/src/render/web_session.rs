//! Web CPU ownership and the render-owned upload handoff. No fade clock here.
use super::scene::{SceneHost, WebUpload};
use std::io;
use wallpaperengine_media::{
    audio_runtime::AudioClient,
    web::{
        self, Extent, PlaybackFrame, PlaybackReceipt, RequestIdentity, SessionConfig, SharedBudget,
        StopProgress,
    },
};
use wallpaperengine_platform::{Result, wayland::OutputKey};
use wallpaperengine_runtime::session::SessionId;
use wallpaperengine_scene::Budget;

pub(super) struct WebSession {
    playback: web::Playback,
    request: RequestIdentity,
    extent: Extent,
    epoch: u64,
    pending: Option<PlaybackFrame>,
    readiness: Readiness,
    gain_accepted: GainAcceptance,
    refused_resize: Option<Extent>,
}
impl WebSession {
    pub(super) fn start(
        config: SessionConfig,
        request: RequestIdentity,
        budget: SharedBudget,
        audio: Option<AudioClient>,
    ) -> Result<Self> {
        let extent = config.extent;
        let mode = audio.map_or(web::PlaybackAudio::Silent, web::PlaybackAudio::Enabled);
        Ok(Self {
            playback: web::Playback::start(request, config, budget, mode)?,
            request,
            extent,
            epoch: 0,
            pending: None,
            readiness: Readiness::default(),
            gain_accepted: GainAcceptance::default(),
            refused_resize: None,
        })
    }
    pub(super) fn ready(&self) -> bool {
        self.readiness.ready
    }
    pub(super) fn gain_accepted(&self) -> bool {
        self.gain_accepted.accepted
    }
    pub(super) fn gain_accepted_for(&self, volume: u8, gain: f32) -> bool {
        self.gain_accepted.matches(volume, gain)
    }
    pub(super) fn current_frame(&self) -> bool {
        self.readiness.uploaded
    }
    pub(super) fn update_gain(&mut self, volume: u8, gain: f32) -> Result<()> {
        self.gain_accepted.begin();
        match self
            .playback
            .set_gain(web::AudioGain::new(f32::from(volume) / 128.0, gain, false)?)
        {
            Ok(()) => {
                self.gain_accepted.accept(volume, gain);
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    pub(super) fn update(
        &mut self,
        host: &mut SceneHost,
        key: OutputKey,
        id: SessionId,
        extent: Extent,
        gpu: &Budget,
        preserve_resize: bool,
    ) -> Result<()> {
        let receipt = self.playback.stop_receipt();
        if let Some(failure) = receipt.failure() {
            return Err(format!("Web session failed: {failure:?}").into());
        }
        if receipt.poll() != StopProgress::Pending {
            return Err("Web session ended unexpectedly".into());
        }
        if extent != self.extent && self.refused_resize != Some(extent) {
            match self.playback.resize(extent) {
                Ok(epoch) => {
                    self.readiness.resize();
                    self.epoch = epoch;
                    self.extent = extent;
                    self.pending.take();
                    self.refused_resize = None;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                // Like a displayed Scene's retained target, an existing Web
                // image remains visible if its reserved IPC extent is exceeded.
                Err(e) if preserve_resize && e.kind() == io::ErrorKind::InvalidInput => {
                    self.refused_resize = Some(extent);
                }
                Err(e) => return Err(e.into()),
            }
        }
        match self.playback.latest_frame() {
            Ok(Some(frame))
                if frame.request == self.request && frame.resize_epoch == self.epoch =>
            {
                self.pending = Some(frame);
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
        if let Some(frame) = &self.pending {
            match host.upload_web(key, id, &frame.frame, gpu)? {
                WebUpload::Uploaded => {
                    self.pending.take();
                    self.readiness.uploaded = true;
                }
                WebUpload::Retained if preserve_resize => {}
                WebUpload::Retained => {
                    return Err("Web target budget exhausted before presentation".into());
                }
            }
        }
        if self.readiness.uploaded && !self.readiness.ready {
            match self.playback.poll() {
                Ok(status) => {
                    self.readiness.audio(status.audio);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
    pub(super) fn stop(mut self) -> PlaybackReceipt {
        self.pending.take();
        self.playback.stop()
    }
}

#[derive(Default)]
struct GainAcceptance {
    accepted: bool,
    value: Option<(u8, u32)>,
}
impl GainAcceptance {
    fn begin(&mut self) {
        self.accepted = false;
    }
    fn accept(&mut self, volume: u8, gain: f32) {
        self.value = Some((volume, gain.to_bits()));
        self.accepted = true;
    }
    fn matches(&self, volume: u8, gain: f32) -> bool {
        self.accepted && self.value == Some((volume, gain.to_bits()))
    }
}

#[derive(Default)]
struct Readiness {
    uploaded: bool,
    ready: bool,
}
impl Readiness {
    fn resize(&mut self) {
        self.uploaded = false;
    }
    fn audio(&mut self, audio: web::PlaybackAudioState) {
        self.ready |= self.uploaded
            && matches!(
                audio,
                web::PlaybackAudioState::Silent
                    | web::PlaybackAudioState::NoStream
                    | web::PlaybackAudioState::Ready
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_acceptance_belongs_to_the_exact_submitted_mix() {
        let mut state = GainAcceptance::default();
        assert!(!state.matches(128, 0.));
        state.begin();
        state.accept(128, 0.);
        assert!(state.matches(128, 0.));
        assert!(
            !state.matches(128, 1.),
            "a new fade gain has not been submitted"
        );
        assert!(
            !state.matches(64, 0.),
            "a new volume has not been submitted"
        );
        state.begin();
        assert!(
            !state.matches(128, 0.),
            "a refused update invalidates current acceptance"
        );
        state.accept(128, 1.);
        assert!(state.matches(128, 1.));
        assert!(!state.matches(128, 0.));
    }

    #[test]
    fn resize_before_audio_ready_requires_a_frame_for_the_new_extent() {
        let mut state = Readiness {
            uploaded: true,
            ..Readiness::default()
        };
        state.audio(web::PlaybackAudioState::Pending);
        assert!(!state.ready);
        state.resize();
        state.audio(web::PlaybackAudioState::Ready);
        assert!(!state.ready);
        state.uploaded = true;
        state.audio(web::PlaybackAudioState::Ready);
        assert!(state.ready);
        state.resize();
        assert!(
            !state.uploaded,
            "old extent cannot confirm the current presentation"
        );
        state.audio(web::PlaybackAudioState::Pending);
        assert!(
            state.ready,
            "displayed playback retains readiness during resize"
        );
    }
}
