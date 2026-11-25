use super::particle_spawn_noise::initial_turbulent_velocity;
use legacy_scene::raw::{
    PARTICLE_INIT_ANGULAR, PARTICLE_INIT_BOX_POSITION, PARTICLE_INIT_DISK_POSITION,
    PARTICLE_INIT_PRODUCT, PARTICLE_INIT_RADIAL_VELOCITY, PARTICLE_INIT_SEQUENCE,
    PARTICLE_INIT_SIZE, PARTICLE_INIT_SPHERE_POSITION, PARTICLE_INIT_TURBULENT,
    PARTICLE_INIT_VELOCITY, ParticleInitializerInput,
};

/// Transform samples from the renderer's existing particle random stream.
pub fn evaluate_particle_initializer(input: ParticleInitializerInput) -> Option<[f32; 3]> {
    let multiply =
        |value: [f32; 3]| std::array::from_fn(|axis| value[axis] * input.multiplier[axis]);
    let biased = |axis: usize| {
        input.min[axis]
            + input.sample[axis].powf(input.exponent) * (input.max[axis] - input.min[axis])
    };
    let uniform = |axis: usize| sample_range(input.sample[axis], input.min[axis], input.max[axis]);
    Some(match input.kind {
        PARTICLE_INIT_BOX_POSITION => std::array::from_fn(|axis| {
            let distance = sample_range(input.sample[axis], input.min[axis], input.max[axis]);
            let signed = if input.forward[axis] < 0.5 {
                -distance
            } else {
                distance
            };
            signed * input.multiplier[axis]
        }),
        PARTICLE_INIT_DISK_POSITION | PARTICLE_INIT_SPHERE_POSITION => {
            let [x, y, z] = input.sample;
            let (sin, cos) = (x * std::f32::consts::TAU).sin_cos();
            let position = if input.kind == PARTICLE_INIT_DISK_POSITION {
                let low = input.min[0] * input.min[0];
                let high = input.max[0] * input.max[0];
                let radius = sample_range(y, low, high).sqrt();
                let depth = sample_range(z, -input.max[0], input.max[0]);
                [radius * cos, radius * sin, depth]
            } else {
                let cosine = -1.0 + 2.0 * y;
                let sine = (1.0 - cosine * cosine).sqrt();
                let low = input.min[0] * input.min[0] * input.min[0];
                let high = input.max[0] * input.max[0] * input.max[0];
                let radius = sample_range(z, low, high).cbrt();
                [sine * cos * radius, sine * sin * radius, cosine * radius]
            };
            let position = multiply(position);
            std::array::from_fn(|axis| match input.right[axis] {
                1.0 => position[axis].abs(),
                -1.0 => -position[axis].abs(),
                _ => position[axis],
            })
        }
        PARTICLE_INIT_RADIAL_VELOCITY => {
            let position = glam::Vec3::from_array(input.position);
            let direction = if position.length() > 0.0 {
                position.normalize()
            } else {
                glam::Vec3::Y
            };
            (direction * uniform(0)).to_array()
        }
        PARTICLE_INIT_PRODUCT => multiply(std::array::from_fn(uniform)),
        PARTICLE_INIT_VELOCITY => multiply([uniform(0), -uniform(1), uniform(2)]),
        PARTICLE_INIT_SIZE => [biased(0) * input.multiplier[0] / 2.0, 0.0, 0.0],
        PARTICLE_INIT_ANGULAR => multiply(std::array::from_fn(biased)),
        PARTICLE_INIT_SEQUENCE if input.sequence_count != 0 => {
            let [x, y, z] = std::array::from_fn(uniform);
            let angle =
                input.sequence_index as f32 / input.sequence_count as f32 * std::f32::consts::TAU;
            let (sin, cos) = angle.sin_cos();
            multiply([cos * x - sin * y, -sin * x - cos * y, z])
        }
        PARTICLE_INIT_TURBULENT => initial_turbulent_velocity(input, uniform(0), uniform(1)),
        _ => return None,
    })
}

fn sample_range(sample: f32, min: f32, max: f32) -> f32 {
    let low = min.min(max);
    low + sample * (min.max(max) - low)
}
