use super::particle_noise::curl_noise;
use glam::Vec3;
use legacy_scene::raw::{
    PARTICLE_ATTRACT, PARTICLE_TURBULENCE, PARTICLE_VORTEX, ParticleForceField, ParticleStepInput,
    ParticleStepRow,
};

const INFINITE_AXIS: u32 = 1;
const MAINTAIN_DISTANCE: u32 = 2;
const RING_SHAPE: u32 = 4;

pub(super) fn evaluate_force(input: ParticleStepInput, rows: &mut [ParticleStepRow]) {
    let active = rows.iter_mut().filter(|row| row.alive != 0);
    let field = input.force;
    let dt = input.delta_time;
    let speed = input.speed;
    match input.operation {
        PARTICLE_ATTRACT => {
            let center = Vec3::from_array(field.center);
            for row in active {
                let direction = center - Vec3::from_array(row.position);
                let distance = direction.length();
                if distance > 0.001 && distance < field.threshold {
                    let force = (direction / distance) * field.strength * dt;
                    row.velocity = (Vec3::from_array(row.velocity) + force * speed).to_array();
                }
            }
        }
        PARTICLE_VORTEX if field.response != 0.0 => {
            let center = Vec3::from_array(field.center);
            let axis = Vec3::from_array(field.axis);
            let axis = if axis.length() > 0.0 {
                axis.normalize()
            } else {
                Vec3::Z
            };
            for row in active {
                let radial = Vec3::from_array(row.position) - center;
                let radial = if field.flags & INFINITE_AXIS != 0 {
                    radial - axis * radial.dot(axis)
                } else {
                    radial
                };
                let tangent = axis.cross(radial);
                let tangent = if tangent.length() > 0.001 {
                    tangent.normalize()
                } else {
                    continue;
                };
                let distance = radial.length();
                let (spin, radial_force) = vortex_forces(field, radial, distance);
                let mut velocity = Vec3::from_array(row.velocity);
                velocity += tangent * spin * field.response * dt * speed;
                velocity += radial_force * dt * speed;
                if field.flags & MAINTAIN_DISTANCE != 0 && distance > 0.001 {
                    velocity += -radial.normalize() * field.center_force * dt * speed;
                }
                row.velocity = velocity.to_array();
            }
        }
        PARTICLE_TURBULENCE if field.response != 0.0 => {
            let mask = Vec3::from_array(field.mask) * dt;
            let first_speed = field.strength * field.response;
            let speed_range = field.noise_speed_delta * field.response;
            for row in active {
                let offset = field.noise_offset + row.turbulence_sample * field.noise_phase_delta;
                let sample =
                    (Vec3::from_array(row.position) + Vec3::splat(offset)) * field.noise_scale;
                let strength = first_speed + row.turbulence_sample * speed_range;
                let acceleration =
                    Vec3::from_array(curl_noise(sample.to_array())) * mask * strength;
                row.velocity = (Vec3::from_array(row.velocity) + acceleration * speed).to_array();
            }
        }
        _ => {}
    }
}

fn vortex_forces(field: ParticleForceField, radial: Vec3, distance: f32) -> (f32, Vec3) {
    let mix = |t: f32| field.speed_inner * (1.0 - t) + field.speed_outer * t;
    if field.flags & RING_SHAPE != 0 {
        let inner = field.ring_radius - field.ring_width * 0.5;
        let outer = field.ring_radius + field.ring_width * 0.5;
        if distance < inner {
            (0.0, Vec3::ZERO)
        } else if distance <= outer {
            (mix((distance - inner) / field.ring_width), Vec3::ZERO)
        } else if distance <= outer + field.ring_pull_distance {
            let pull = (distance - outer) / field.ring_pull_distance;
            let force = if distance > 0.001 {
                -radial.normalize() * field.ring_pull_force * pull
            } else {
                Vec3::ZERO
            };
            (field.speed_outer * (1.0 - pull), force)
        } else {
            (0.0, Vec3::ZERO)
        }
    } else {
        let width = field.distance_outer - field.distance_inner + 0.1;
        let spin = if width < 0.0 || distance < field.distance_inner {
            field.speed_inner
        } else if distance > field.distance_outer {
            field.speed_outer
        } else {
            mix((distance - field.distance_inner) / width)
        };
        (spin, Vec3::ZERO)
    }
}
