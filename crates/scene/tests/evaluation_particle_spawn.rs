use legacy_scene::raw::{
    PARTICLE_INIT_BOX_POSITION, PARTICLE_INIT_DISK_POSITION, PARTICLE_INIT_RADIAL_VELOCITY,
    PARTICLE_INIT_SPHERE_POSITION, ParticleInitializerInput,
};
use wallpaperengine_scene::evaluation::evaluate_particle_initializer;

#[test]
fn box_spawn_applies_hollow_distance_sign_and_direction_per_axis() {
    let input = ParticleInitializerInput {
        kind: PARTICLE_INIT_BOX_POSITION,
        sample: [0.0, 0.5, 1.0],
        min: [2.0, 4.0, 6.0],
        max: [4.0, 8.0, 12.0],
        multiplier: [2.0, -3.0, 0.5],
        forward: [0.25, 0.75, 0.5],
        ..Default::default()
    };
    assert_eq!(
        evaluate_particle_initializer(input),
        Some([-4.0, -18.0, 6.0])
    );
}

#[test]
fn box_spawn_accepts_reversed_authored_distance_bounds() {
    let input = ParticleInitializerInput {
        kind: PARTICLE_INIT_BOX_POSITION,
        sample: [0.25; 3],
        min: [6.0; 3],
        max: [2.0; 3],
        multiplier: [1.0; 3],
        forward: [0.5; 3],
        ..Default::default()
    };
    assert_eq!(evaluate_particle_initializer(input), Some([3.0; 3]));
}

#[test]
fn disk_spawn_uses_uniform_area_and_authored_axis_signs() {
    let input = ParticleInitializerInput {
        kind: PARTICLE_INIT_DISK_POSITION,
        sample: [0.0, 0.25, 0.75],
        min: [0.0; 3],
        max: [4.0; 3],
        multiplier: [-2.0, 3.0, 0.5],
        right: [1.0, 0.0, -1.0],
        ..Default::default()
    };
    assert_eq!(evaluate_particle_initializer(input), Some([4.0, 0.0, -1.0]));
}

#[test]
fn spherical_spawn_uses_uniform_volume_between_authored_radii() {
    let input = ParticleInitializerInput {
        kind: PARTICLE_INIT_SPHERE_POSITION,
        sample: [0.0, 0.5, 0.125],
        min: [0.0; 3],
        max: [4.0; 3],
        multiplier: [2.0, 3.0, 0.5],
        ..Default::default()
    };
    assert_eq!(evaluate_particle_initializer(input), Some([4.0, 0.0, 0.0]));
}

#[test]
fn radial_spawn_handles_zero_radius_reversed_bounds_and_poles() {
    for (kind, min, max, sample, expected) in [
        (
            PARTICLE_INIT_DISK_POSITION,
            0.0,
            0.0,
            [0.25, 0.5, 0.5],
            [0.0; 3],
        ),
        (
            PARTICLE_INIT_DISK_POSITION,
            4.0,
            0.0,
            [0.0, 0.25, 0.5],
            [2.0, 0.0, 0.0],
        ),
        (
            PARTICLE_INIT_SPHERE_POSITION,
            4.0,
            0.0,
            [0.0, 0.5, 0.125],
            [2.0, 0.0, 0.0],
        ),
        (
            PARTICLE_INIT_SPHERE_POSITION,
            2.0,
            2.0,
            [0.75, 0.0, 0.5],
            [0.0, 0.0, -2.0],
        ),
        (
            PARTICLE_INIT_SPHERE_POSITION,
            2.0,
            2.0,
            [0.75, 1.0, 0.5],
            [0.0, 0.0, 2.0],
        ),
    ] {
        let input = ParticleInitializerInput {
            kind,
            sample,
            min: [min; 3],
            max: [max; 3],
            multiplier: [1.0; 3],
            ..Default::default()
        };
        let actual = evaluate_particle_initializer(input).unwrap();
        for axis in 0..3 {
            assert!((actual[axis] - expected[axis]).abs() < 1e-6);
        }
    }
}

#[test]
fn radial_spawn_preserves_azimuth_and_hemisphere() {
    for (kind, sample, expected) in [
        (
            PARTICLE_INIT_DISK_POSITION,
            [0.25, 0.25, 0.5],
            [0.0, 2.0, 0.0],
        ),
        (
            PARTICLE_INIT_SPHERE_POSITION,
            [0.25, 0.75, 0.125],
            [0.0, 1.7320508, 1.0],
        ),
    ] {
        let actual = evaluate_particle_initializer(ParticleInitializerInput {
            kind,
            sample,
            max: [4.0; 3],
            multiplier: [1.0; 3],
            ..Default::default()
        })
        .unwrap();
        for axis in 0..3 {
            assert!((actual[axis] - expected[axis]).abs() < 1e-6);
        }
    }
}

#[test]
fn radial_velocity_uses_scaled_spawn_direction_and_handles_the_origin() {
    for (position, expected) in [
        ([3.0, -4.0, 0.0], [6.0, -8.0, 0.0]),
        ([0.0; 3], [0.0, 10.0, 0.0]),
    ] {
        let actual = evaluate_particle_initializer(ParticleInitializerInput {
            kind: PARTICLE_INIT_RADIAL_VELOCITY,
            sample: [0.25, 0.0, 0.0],
            min: [16.0, 0.0, 0.0],
            max: [8.0, 0.0, 0.0],
            position,
            ..Default::default()
        });
        assert_eq!(actual, Some(expected));
    }
}
