use super::particle_noise::curl_noise;
use glam::{Mat3, Vec3};
use legacy_scene::raw::ParticleInitializerInput;
use std::f32::consts::PI;

const MIN_DIRECTION_LENGTH: f32 = 0.0001;
const PARTICLE_3D: u32 = 1 << 2;

pub(super) fn initial_turbulent_velocity(
    input: ParticleInitializerInput,
    speed: f32,
    phase: f32,
) -> [f32; 3] {
    let forward = scene_direction(input.forward, Vec3::Y);
    let right = scene_direction(input.right, Vec3::X);
    let sample = Vec3::from_array(input.position) * 0.1
        + Vec3::splat(input.time_offset)
        + Vec3::new(phase, phase * 0.7, phase * 1.3);
    let curl = Vec3::from_array(curl_noise(sample.to_array()));
    let length = curl.length();
    let mut direction = if length < MIN_DIRECTION_LENGTH {
        forward
    } else {
        curl / length
    };

    if input.scale < 2.0 {
        let angle = direction.dot(forward).clamp(-1.0, 1.0).acos() / PI;
        let limit = input.scale / 2.0;
        if angle > limit && limit > MIN_DIRECTION_LENGTH {
            let axis = direction.cross(forward);
            let axis_length = axis.length();
            if axis_length > MIN_DIRECTION_LENGTH {
                direction = rotate(direction, axis / axis_length, (angle - limit) * PI);
            }
        }
    }

    if input.angle.abs() > MIN_DIRECTION_LENGTH {
        direction = rotate(direction, right, -input.angle);
    }

    if input.flags & PARTICLE_3D == 0 {
        direction.z = 0.0;
        let length = direction.length();
        if length > MIN_DIRECTION_LENGTH {
            direction /= length;
        }
    }

    (direction * speed * input.multiplier[0]).to_array()
}

fn scene_direction([x, y, z]: [f32; 3], fallback: Vec3) -> Vec3 {
    let centered = Vec3::new(x, -y, z);
    if centered.length() > MIN_DIRECTION_LENGTH {
        centered.normalize()
    } else {
        fallback
    }
}

fn rotate(direction: Vec3, axis: Vec3, radians: f32) -> Vec3 {
    // GLM normalizes the axis again as part of matrix construction.
    Mat3::from_axis_angle(axis.normalize(), radians) * direction
}

#[cfg(test)]
mod tests {
    use crate::evaluation::evaluate_particle_initializer;
    use legacy_scene::raw::{PARTICLE_INIT_TURBULENT, ParticleInitializerInput};

    #[test]
    fn turbulent_spawn_velocity_matches_native_rotation_projection_and_fallbacks() {
        let tilted = ParticleInitializerInput {
            kind: PARTICLE_INIT_TURBULENT,
            position: [-20.0, 15.0, 30.0],
            forward: [0.5, -3.0, 1.0],
            right: [2.0, 1.0, -0.5],
            time_offset: -0.25,
            scale: 0.25,
            angle: 0.5,
            sample: [0.25, 0.75, 0.0],
            min: [7.0, 0.25, 0.0],
            max: [11.0, 0.75, 0.0],
            multiplier: [1.5, 0.0, 0.0],
            flags: 4,
            ..Default::default()
        };
        // Bits from CParticle's initializer formula with fixed random draws,
        // compiled against NoiseUtils.h and GLM 1.0.2 (g++ -O2 -ffp-contract=off).
        let cases = [
            (tilted, [0x3ed454fe, 0x41252650, 0xc0c3671a]),
            (
                ParticleInitializerInput { flags: 0, ..tilted },
                [0x3ef6a782, 0x413fd860, 0x00000000],
            ),
            (
                ParticleInitializerInput {
                    kind: PARTICLE_INIT_TURBULENT,
                    // Adjacent curl samples round to the same point at this magnitude.
                    position: [1e7; 3],
                    scale: 2.0,
                    angle: 0.5,
                    min: [4.0, 0.0, 0.0],
                    max: [4.0, 0.0, 0.0],
                    multiplier: [0.25, 0.0, 0.0],
                    flags: 4,
                    ..Default::default()
                },
                [0x00000000, 0x3f60a940, 0xbef57744],
            ),
            (
                ParticleInitializerInput {
                    kind: PARTICLE_INIT_TURBULENT,
                    position: [5.0, 0.25, -12.5],
                    time_offset: 0.0625,
                    // The native angle limit is disabled at zero scale.
                    scale: 0.0,
                    sample: [0.5, 0.5, 0.0],
                    min: [4.0, 0.0, 0.0],
                    max: [2.0, -0.25, 0.0],
                    multiplier: [2.0, 0.0, 0.0],
                    flags: 4,
                    ..Default::default()
                },
                [0xbf0b5140, 0x40b1466f, 0x400f4eb5],
            ),
        ];
        for (input, expected) in cases {
            let actual = evaluate_particle_initializer(input).unwrap();
            let expected = expected.map(f32::from_bits);
            for (actual, expected) in actual.into_iter().zip(expected) {
                assert!((actual - expected).abs() < 3e-6, "{actual} != {expected}");
            }
        }
    }
}
