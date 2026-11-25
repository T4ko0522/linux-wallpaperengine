//! Preparation of a single stationary sprite and its one-shot emitter clock.
use std::{io, sync::Arc};
use wallpaperengine_platform::gpu_cache::ProgramArtifact;
use wallpaperengine_scene::{
    Budget,
    input::{
        AssetName, BlendingMode, CullingMode, DepthTestMode, DepthWriteMode, ErrorKind,
        ObjectAssetLinks, ParticleSource, ReadBudget, SceneAssetGraph, SceneAssetSources,
        SettingValue, UserSetting,
    },
};

pub(super) struct ParticleLayer {
    pub(super) program: Arc<ProgramArtifact>,
    pub(super) blending: BlendingMode,
    pub(super) vertices: [[f32; 7]; 6],
}

pub(super) fn prepare(
    graph: &SceneAssetGraph,
    slot: usize,
    sources: &mut SceneAssetSources,
    read: &mut ReadBudget<'_>,
    cpu: &Budget,
) -> io::Result<Option<ParticleLayer>> {
    let Some(object) = graph.input().objects.get(slot) else {
        return Ok(None);
    };
    let Some(particle) = object.particle() else {
        return Ok(None);
    };
    let (
        ParticleSource::Inline(definition),
        Some(ObjectAssetLinks::ParticleInline {
            material: Some(material),
            children,
        }),
    ) = (&particle.source, graph.objects().get(slot))
    else {
        return Ok(None);
    };
    let [emitter] = definition.emitters.as_slice() else {
        return Ok(None);
    };
    let [renderer] = definition.renderers.as_slice() else {
        return Ok(None);
    };
    let instance = &particle.instance_override;
    if definition.max_count == 0
        || definition.start_time != 0
        || definition.flags != 0
        || !definition.initializers.is_empty()
        || !definition.operators.is_empty()
        || !definition.control_points.is_empty()
        || !definition.children.is_empty()
        || !children.is_empty()
        || renderer.name != "sprite"
        || emitter.name != "boxrandom"
        || emitter.instantaneous != 1
        || emitter.rate != 0.0
        || emitter.distance_min.to_array() != [0.0; 3]
        || emitter.distance_max.to_array() != [0.0; 3]
        || !emitter.origin.is_finite()
        || emitter.flags != 0
        || emitter.speed_min != 0.0
        || emitter.speed_max != 0.0
        || emitter.delay != 0.0
        || emitter.duration != 0.0
        || emitter.audio_processing_mode != 0
        || !plain(&particle.parallax_depth)
        || !matches!(particle.parallax_depth.value, SettingValue::Vec2(depth) if depth.to_array() == [0.0; 2])
        || !plain(&instance.enabled)
        || instance.enabled.value != SettingValue::Bool(false)
        || [&instance.alpha, &instance.size, &instance.lifetime, &instance.rate,
            &instance.speed, &instance.count].into_iter().any(|setting| {
                !plain(setting) || setting.value != SettingValue::Float(1.0)
            })
        || [&instance.color, &instance.colorn].into_iter().any(|setting| {
            !plain(setting) || !matches!(setting.value,
                SettingValue::Float(1.0))
                && !matches!(setting.value, SettingValue::Vec3(color) if color.to_array() == [1.0; 3])
        })
    {
        return Ok(None);
    }
    let [material] = material.input.passes.as_slice() else {
        return Ok(None);
    };
    if material.cull_mode != CullingMode::Disabled
        || material.depth_test != DepthTestMode::Disabled
        || material.depth_write != DepthWriteMode::Disabled
        || !material.constants.is_empty()
        || !material.combos.is_empty()
    {
        return Ok(None);
    }
    let mut stage = |extension: &str| -> io::Result<Option<String>> {
        let Ok(name) = AssetName::new(format!("shaders/{}.{extension}", material.shader)) else {
            return Ok(None);
        };
        let bytes = match sources.read_bounded(&name, 64 * 1024, read) {
            Ok(asset) => asset.bytes,
            Err(error) if matches!(error.kind, ErrorKind::NotFound | ErrorKind::LimitExceeded) => {
                return Ok(None);
            }
            Err(error) => return Err(super::project::project_error(error)),
        };
        let Ok(shader) = String::from_utf8(bytes) else {
            return Ok(None);
        };
        if shader.lines().any(|line| {
            line.trim_start()
                .strip_prefix('#')
                .is_some_and(|directive| {
                    let directive = directive.trim_start();
                    directive.starts_with("include")
                        || directive.starts_with("require")
                        || directive.starts_with("version")
                })
                || line.contains("[COMBO]")
                || line.contains("\"default\"")
        }) {
            return Ok(None);
        }
        Ok(Some(format!("#define THICKFORMAT 1\n{shader}")))
    };
    let (Some(vertex), Some(fragment)) = (stage("vert")?, stage("frag")?) else {
        return Ok(None);
    };
    let Ok(converted) = legacy_scene::convert_standalone_shader(&vertex, &fragment) else {
        return Ok(None);
    };
    read.checkpoint(0).map_err(super::project::project_error)?;
    let value: serde_json::Value = serde_json::from_str(&converted)?;
    let Some(connections) = value["connections"].as_array() else {
        return Ok(None);
    };
    let (mut position, mut texcoord, mut outputs) = (false, false, 0);
    for connection in connections {
        let expected = match (connection["storage"].as_str(), connection["name"].as_str()) {
            (Some("attribute"), Some("a_Position")) => {
                position = true;
                glow::FLOAT_VEC3
            }
            (Some("attribute"), Some("a_TexCoordVec4")) => {
                texcoord = true;
                glow::FLOAT_VEC4
            }
            (Some("uniform"), Some("g_ModelViewProjectionMatrix")) => glow::FLOAT_MAT4,
            (Some("fragment_output"), _) => {
                outputs += 1;
                glow::FLOAT_VEC4
            }
            _ => return Ok(None),
        };
        if connection["gl_type"].as_u64() != Some(u64::from(expected))
            || connection["array_size"].as_u64() != Some(1)
        {
            return Ok(None);
        }
    }
    if !position || !texcoord || outputs != 1 {
        return Ok(None);
    }
    let program = super::scene::make_artifact(&converted, cpu).map_err(io::Error::other)?;
    let [x, y, z] = emitter.origin.to_array();
    let vertex = |u, v| [x, -y, z, u, v, 0.0, 20.0];
    Ok(Some(ParticleLayer {
        program,
        blending: material.blending,
        vertices: [
            vertex(0.0, 1.0),
            vertex(1.0, 1.0),
            vertex(1.0, 0.0),
            vertex(1.0, 0.0),
            vertex(0.0, 0.0),
            vertex(0.0, 1.0),
        ],
    }))
}

fn plain(setting: &UserSetting) -> bool {
    setting.script.is_none() && setting.reference.is_none() && setting.timeline_raw().is_none()
}

#[derive(Default, Clone, Copy)]
pub(super) struct ParticleClock {
    time: Option<f32>,
    age: f32,
    emitted: bool,
}

impl ParticleClock {
    pub(super) fn new(initially_visible: bool) -> Self {
        Self {
            time: initially_visible.then_some(0.0),
            ..Self::default()
        }
    }

    pub(super) fn advance(&mut self, time: f32) -> bool {
        if !time.is_finite() {
            return self.emitted && self.age < 1.0;
        }
        let previous = self.time.replace(time);
        let delta = previous.map_or(0.0, |previous| time - previous);
        if delta > 0.0 {
            self.emitted = true;
            self.age += delta.min(0.1);
        }
        self.emitted && self.age < 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_particle_spawns_on_the_first_positive_scene_time() {
        let mut visible = ParticleClock::new(true);
        assert!(visible.advance(0.016));

        let mut hidden = ParticleClock::new(false);
        assert!(!hidden.advance(0.016));
        assert!(hidden.advance(0.032));
    }

    #[test]
    fn particle_clock_spawns_once_caps_steps_and_preserves_state_on_rewind() {
        let mut clock = ParticleClock::default();
        assert!(!clock.advance(50.0));
        assert!(!clock.advance(50.0));
        assert!(clock.advance(100.0));
        assert!(clock.advance(100.0));
        assert!(clock.advance(0.0));
        for time in 1..9 {
            assert!(clock.advance(time as f32));
        }
        assert!(!clock.advance(9.0));
        assert!(!clock.advance(10.0));
        assert!(!clock.advance(0.0));
        assert!(!clock.advance(1.0));
    }
}
