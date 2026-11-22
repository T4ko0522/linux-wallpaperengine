//! Authored puppet layer clocks using the native clamp and wrap boundaries.
use wallpaperengine_scene::{
    evaluation::AnimationLayerSnapshot,
    input::{ImageAnimationLayer, Mdl, SettingValue, UserSetting},
};

pub(super) struct PuppetPlayback {
    layers: Vec<AnimationLayerSnapshot>,
    clips: Vec<ClipTiming>,
}

struct ClipTiming {
    duration: f32,
    looped: bool,
}

pub(super) fn prepare(model: &Mdl, layers: &[ImageAnimationLayer]) -> Option<PuppetPlayback> {
    let mut playback = PuppetPlayback {
        layers: Vec::new(),
        clips: Vec::new(),
    };
    playback.layers.try_reserve_exact(layers.len()).ok()?;
    playback.clips.try_reserve_exact(layers.len()).ok()?;
    for layer in layers {
        if [&layer.animation, &layer.rate, &layer.blend, &layer.visible]
            .into_iter()
            .any(|setting| !plain(setting))
        {
            return None;
        }
        let SettingValue::Int(animation) = layer.animation.value else {
            return None;
        };
        let SettingValue::Bool(visible) = layer.visible.value else {
            return None;
        };
        let rate = scalar(&layer.rate)?;
        let blend = scalar(&layer.blend)?;
        // Native getInt is converted to uint32_t before the first matching clip lookup.
        let animation_id = animation as u32;
        let clip = model.clips.iter().find(|clip| clip.id == animation_id)?;
        if !clip.markers.is_empty() || !clip.fps.is_finite() || clip.fps <= 0.0 {
            return None;
        }
        let frames = clip.tracks.first()?.len().checked_sub(1)?;
        let duration = frames as f32 / clip.fps;
        if !duration.is_finite() {
            return None;
        }
        playback.layers.push(AnimationLayerSnapshot {
            animation_id,
            rate,
            blend,
            visible,
            clip_time: Some(0.0),
        });
        playback.clips.push(ClipTiming {
            duration,
            looped: clip.looped,
        });
    }
    Some(playback)
}

fn plain(setting: &UserSetting) -> bool {
    setting.script.is_none() && setting.reference.is_none() && setting.timeline_raw().is_none()
}

fn scalar(setting: &UserSetting) -> Option<f32> {
    let value = match setting.value {
        SettingValue::Float(value) => value,
        SettingValue::Int(value) => value as f32,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

impl PuppetPlayback {
    pub(super) fn advance(&mut self, delta: f32) {
        for (layer, clip) in self.layers.iter_mut().zip(&self.clips) {
            if !layer.visible {
                continue;
            }
            let previous = layer.clip_time.unwrap_or(0.0);
            let current = previous + delta * layer.rate;
            if !current.is_finite() || current == previous {
                continue;
            }
            let position = if clip.looped && clip.duration > 0.0 {
                let wrapped = current % clip.duration;
                if wrapped < 0.0 || wrapped == 0.0 && current > 0.0 {
                    wrapped + clip.duration
                } else {
                    wrapped
                }
            } else {
                current.clamp(0.0, clip.duration)
            };
            layer.clip_time = Some(position);
        }
    }

    pub(super) fn layers(&self) -> &[AnimationLayerSnapshot] {
        &self.layers
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, sync::atomic::AtomicBool};
    use wallpaperengine_scene::input::{
        CheckedReader, InputLimits, MdlLimits, RawMdl, RawObject, ReadBudget,
    };

    fn fixture() -> (Mdl, Vec<ImageAnimationLayer>) {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/rewrite/fixtures/puppet-effects");
        let bytes = std::fs::read(root.join("models/card.mdl")).unwrap();
        let cancel = AtomicBool::new(false);
        let mut budget = ReadBudget::new(1 << 20, &cancel);
        let mut reader = CheckedReader::new(Cursor::new(bytes), &mut budget).unwrap();
        let model = RawMdl::parse(&mut reader, MdlLimits::default())
            .unwrap()
            .validate(&budget)
            .unwrap();
        let object = RawObject::parse(
            br#"{"id":1,"image":"card.json","animationlayers":[
                {"id":1,"animation":7,"visible":true,"blend":0.5},
                {"id":2,"animation":256,"visible":false,"rate":2}
            ]}"#,
            InputLimits {
                max_entries: 100,
                max_string_bytes: 4096,
                max_table_bytes: 1 << 20,
                max_index_bytes: 1 << 20,
                max_asset_bytes: 1 << 20,
            },
            &mut budget,
        )
        .unwrap()
        .validate(&budget)
        .unwrap();
        let layers = object
            .image()
            .unwrap()
            .animation_layers
            .iter()
            .map(|layer| ImageAnimationLayer {
                id: layer.id,
                additive: layer.additive,
                rate: layer.rate.clone(),
                visible: layer.visible.clone(),
                blend: layer.blend.clone(),
                animation: layer.animation.clone(),
            })
            .collect();
        (model, layers)
    }

    #[test]
    fn puppet_playback_retains_positive_endpoints_and_reverses_only_visible_layers() {
        let (model, layers) = fixture();
        let mut playback = prepare(&model, &layers).unwrap();
        assert_eq!(playback.layers()[0].clip_time, Some(0.0));
        playback.advance(0.5);
        assert_eq!(playback.layers()[0].clip_time, Some(0.5));
        assert_eq!(playback.layers()[1].clip_time, Some(0.0));
        playback.advance(0.0);
        assert_eq!(playback.layers()[0].clip_time, Some(0.5));
        playback.advance(-0.75);
        assert_eq!(playback.layers()[0].clip_time, Some(0.25));
        playback.advance(1.0);
        assert_eq!(playback.layers()[0].clip_time, Some(0.25));
        playback.advance(f32::NAN);
        assert_eq!(playback.layers()[0].clip_time, Some(0.25));
    }

    #[test]
    fn puppet_playback_clamps_nonlooped_tracks_and_rejects_unknown_clips() {
        let (mut model, mut layers) = fixture();
        model.clips[0].looped = false;
        layers[0].rate.value = SettingValue::Float(2.0);
        let mut playback = prepare(&model, &layers).unwrap();
        playback.advance(2.0);
        assert_eq!(playback.layers()[0].clip_time, Some(0.5));
        playback.advance(-2.0);
        assert_eq!(playback.layers()[0].clip_time, Some(0.0));
        layers[0].animation.value = SettingValue::Int(12345);
        assert!(prepare(&model, &layers).is_none());
    }
}
