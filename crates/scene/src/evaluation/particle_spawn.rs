use super::particle_spawn_noise::initial_turbulent_velocity;
use legacy_scene::raw::{
    PARTICLE_INIT_ANGULAR, PARTICLE_INIT_PRODUCT, PARTICLE_INIT_SEQUENCE, PARTICLE_INIT_SIZE,
    PARTICLE_INIT_TURBULENT, PARTICLE_INIT_VELOCITY, ParticleInitializerInput,
};

/// Transform samples from the renderer's existing particle random stream.
pub fn evaluate_particle_initializer(input: ParticleInitializerInput) -> Option<[f32; 3]> {
    let multiply =
        |value: [f32; 3]| std::array::from_fn(|axis| value[axis] * input.multiplier[axis]);
    let biased = |axis: usize| {
        input.min[axis]
            + input.sample[axis].powf(input.exponent) * (input.max[axis] - input.min[axis])
    };
    let [x, y, z] = input.sample;
    Some(match input.kind {
        PARTICLE_INIT_PRODUCT => multiply(input.sample),
        PARTICLE_INIT_VELOCITY => multiply([x, -y, z]),
        PARTICLE_INIT_SIZE => [biased(0) * input.multiplier[0] / 2.0, 0.0, 0.0],
        PARTICLE_INIT_ANGULAR => multiply(std::array::from_fn(biased)),
        PARTICLE_INIT_SEQUENCE if input.sequence_count != 0 => {
            let angle =
                input.sequence_index as f32 / input.sequence_count as f32 * std::f32::consts::TAU;
            let (sin, cos) = angle.sin_cos();
            multiply([cos * x - sin * y, -sin * x - cos * y, z])
        }
        PARTICLE_INIT_TURBULENT => initial_turbulent_velocity(input),
        _ => return None,
    })
}
