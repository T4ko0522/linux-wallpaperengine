//! Web CPU ownership and the render-owned upload handoff. No fade clock here.
use super::scene::{SceneHost, WebUpload};
use std::{
    io,
    rc::Rc,
    time::{Duration, Instant},
};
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
    properties: WebProperties,
    pending_pointer: std::collections::VecDeque<((f32, f32), u32, bool)>,
    last_pointer: Option<((f32, f32), u32, bool)>,
    paused: Option<bool>,
    last_environment: Option<Instant>,
    last_media: Option<Rc<legacy_scene::media::Snapshot>>,
}
impl WebSession {
    pub(super) fn start(
        config: SessionConfig,
        request: RequestIdentity,
        budget: SharedBudget,
        audio: Option<AudioClient>,
        properties: WebProperties,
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
            properties,
            pending_pointer: std::collections::VecDeque::new(),
            last_pointer: None,
            paused: None,
            last_environment: None,
            last_media: None,
        })
    }
    pub(super) fn pointer(&mut self, position: (f32, f32), buttons: u32, inside: bool) {
        let input = (position, buttons, inside);
        if self.last_pointer == Some(input) {
            return;
        }
        self.last_pointer = Some(input);
        if self.pending_pointer.len() >= 2
            && self
                .pending_pointer
                .iter()
                .rev()
                .take(2)
                .all(|last| last.1 == buttons && last.2 == inside)
        {
            self.pending_pointer.pop_back();
        }
        if self.pending_pointer.len() == 256 {
            self.pending_pointer.pop_front();
        }
        self.pending_pointer.push_back(input);
    }
    fn flush_pointer(&mut self) -> io::Result<()> {
        while let Some(&((x, y), buttons, inside)) = self.pending_pointer.front() {
            match self.playback.pointer(
                (x * self.extent.width() as f32) as i32,
                (y * self.extent.height() as f32) as i32,
                buttons as u8,
                inside,
            ) {
                Ok(()) => {
                    self.pending_pointer.pop_front();
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
    pub(super) fn set_paused(&mut self, paused: bool) -> io::Result<()> {
        if self.paused == Some(paused) {
            return Ok(());
        }
        match self.playback.set_paused(paused) {
            Ok(()) => {
                self.paused = Some(paused);
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(error) => Err(error),
        }
    }
    pub(super) fn property_definitions(
        &self,
    ) -> &[wallpaperengine_scene::input::PropertyDefinition] {
        &self.properties.definitions
    }
    pub(super) fn set_properties(
        &mut self,
        properties: &[wallpaperengine_protocol::RawProperty],
    ) -> io::Result<()> {
        let mut delta = serde_json::Map::new();
        for property in properties {
            if let Some(value) = self.properties.override_value(property)? {
                delta.insert(
                    property.name.as_str().to_owned(),
                    serde_json::json!({"value": value}),
                );
            }
        }
        if delta.is_empty() {
            return Ok(());
        }
        self.playback
            .set_properties(serde_json::Value::Object(delta))
    }
    pub(super) fn update_environment(
        &mut self,
        now: Instant,
        bands: Option<legacy_scene::AudioBands>,
        media: Rc<legacy_scene::media::Snapshot>,
    ) -> io::Result<()> {
        if self
            .last_environment
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(33))
        {
            return Ok(());
        }
        let artwork_changed = artwork_identity_changed(self.last_media.as_deref(), &media);
        let artwork_url = artwork_changed.then_some(if media.available {
            media.artwork_url.as_str()
        } else {
            ""
        });
        let mut environment = serde_json::json!({});
        if let Some(bands) = bands {
            let audio: Vec<_> = bands
                .left
                .audio64
                .into_iter()
                .chain(bands.right.audio64)
                .collect();
            environment["audio"] = serde_json::json!(audio);
        }
        let changed = self.last_media.as_ref().is_none_or(|last| **last != *media);
        if changed {
            environment["media"] = media_environment(&media);
        }
        if bands.is_none() && !changed {
            self.last_environment = Some(now);
            return Ok(());
        }
        match self.playback.set_environment(environment, artwork_url) {
            Ok(()) => {
                self.last_environment = Some(now);
                self.last_media = Some(media);
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(error) => Err(error),
        }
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
        self.flush_pointer()?;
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

/// The validated project definitions also define the types of live CLI changes.
#[derive(Debug)]
pub(super) struct WebProperties {
    definitions: Vec<wallpaperengine_scene::input::PropertyDefinition>,
    initial: serde_json::Value,
}
impl WebProperties {
    pub(super) fn new(
        definitions: Vec<wallpaperengine_scene::input::PropertyDefinition>,
        overrides: &[wallpaperengine_protocol::RawProperty],
    ) -> io::Result<Self> {
        let mut properties = Self {
            definitions,
            initial: serde_json::json!({}),
        };
        for definition in &properties.definitions {
            if let Some(value) = web_value(&definition.kind) {
                properties.initial[&definition.name] = serde_json::json!({"value":value});
            }
        }
        for property in overrides {
            if let Some(value) = properties.override_value(property)? {
                properties.initial[property.name.as_str()] = serde_json::json!({"value":value});
            }
        }
        if serde_json::to_vec(&properties.initial)?.len() > 48 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Web properties exceed control message budget",
            ));
        }
        Ok(properties)
    }
    pub(super) fn initial(&self) -> serde_json::Value {
        self.initial.clone()
    }
    fn override_value(
        &self,
        property: &wallpaperengine_protocol::RawProperty,
    ) -> io::Result<Option<serde_json::Value>> {
        let Some(definition) = self
            .definitions
            .iter()
            .find(|definition| definition.name == property.name.as_str())
        else {
            return Ok(None);
        };
        let kind = definition
            .kind
            .with_raw_override(&property.value)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        Ok(kind.as_ref().and_then(web_value))
    }
}
fn web_value(kind: &wallpaperengine_scene::input::PropertyKind) -> Option<serde_json::Value> {
    use serde_json::json;
    use wallpaperengine_scene::input::{ComboValue, PropertyKind as K};
    Some(match kind {
        K::Boolean(value) => json!(value),
        K::Slider { value, .. } => json!(value),
        K::Color(value) => json!(format!("{} {} {}", value[0], value[1], value[2])),
        K::Combo {
            options,
            selected,
            initial,
        } => {
            let value = selected
                .and_then(|index| options.get(index))
                .map_or(initial, |option| &option.value);
            match value {
                ComboValue::String(value) => json!(value),
                ComboValue::Signed(value) => json!(value),
                ComboValue::Unsigned(value) => json!(value),
                ComboValue::Float(value) => json!(value),
            }
        }
        K::Text => return None,
        K::TextInput(value)
        | K::UserShortcut(value)
        | K::File(value)
        | K::Directory(value)
        | K::SceneTexture(value) => json!(value),
    })
}

fn artwork_identity_changed(
    previous: Option<&legacy_scene::media::Snapshot>,
    current: &legacy_scene::media::Snapshot,
) -> bool {
    previous.is_none_or(|previous| {
        previous.available != current.available
            || previous.artwork_url != current.artwork_url
            || previous.track_id != current.track_id
            || previous.title != current.title
            || previous.artist != current.artist
            || previous.album != current.album
    })
}

fn media_environment(media: &legacy_scene::media::Snapshot) -> serde_json::Value {
    serde_json::json!({
        "status": {"enabled": media.available},
        "properties": {"title": media.title, "artist": media.artist, "albumTitle": media.album},
        "playback": {"state": media.playback_state},
        "timeline": {"duration": media.duration_us / 1_000_000.0, "position": media.position_us / 1_000_000.0},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artwork_identity_detects_track_ids_with_identical_display_metadata() {
        let mut previous = legacy_scene::media::Snapshot {
            available: true,
            title: "same title".into(),
            artist: "same artist".into(),
            album: "same album".into(),
            artwork_url: "file:///cover.png".into(),
            track_id: "/first".into(),
            ..Default::default()
        };
        let mut next = legacy_scene::media::Snapshot {
            available: true,
            title: "same title".into(),
            artist: "same artist".into(),
            album: "same album".into(),
            artwork_url: "file:///cover.png".into(),
            track_id: "/second".into(),
            ..Default::default()
        };
        assert!(artwork_identity_changed(Some(&previous), &next));
        previous.track_id = "/second".into();
        next.position_us = 50_000.0;
        assert!(!artwork_identity_changed(Some(&previous), &next));
    }

    #[test]
    fn media_notifications_use_seconds_and_preserve_track_text() {
        let snapshot = legacy_scene::media::Snapshot {
            available: true,
            playback_state: 2,
            title: "track \"quoted\"".into(),
            artist: "artist".into(),
            album: "album".into(),
            duration_us: 180_500_000.0,
            position_us: 4_250_000.0,
            ..Default::default()
        };
        let event = media_environment(&snapshot);
        assert_eq!(
            event["timeline"],
            serde_json::json!({"duration":180.5, "position":4.25})
        );
        assert_eq!(event["properties"]["title"], "track \"quoted\"");
        assert_eq!(event["playback"]["state"], 2);
    }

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
