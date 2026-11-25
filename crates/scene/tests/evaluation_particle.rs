use legacy_scene::raw::ParticleEvaluationInput;
use wallpaperengine_scene::evaluation::evaluate_particle;

#[test]
fn initializers_apply_authored_scaling_and_coordinate_conversion() {
    use legacy_scene::raw::{
        PARTICLE_INIT_ANGULAR, PARTICLE_INIT_PRODUCT, PARTICLE_INIT_SEQUENCE, PARTICLE_INIT_SIZE,
        PARTICLE_INIT_VELOCITY, ParticleInitializerInput,
    };
    use wallpaperengine_scene::evaluation::evaluate_particle_initializer;

    let mut input = ParticleInitializerInput {
        kind: PARTICLE_INIT_PRODUCT,
        sample: [0.5, 0.25, 1.0],
        min: [0.0, 5.0, -1.0],
        max: [1.0, 1.0, 2.0],
        multiplier: [2.0, 3.0, 0.5],
        ..Default::default()
    };
    assert_eq!(evaluate_particle_initializer(input), Some([1.0, 6.0, 1.0]));
    input.kind = PARTICLE_INIT_VELOCITY;
    assert_eq!(evaluate_particle_initializer(input), Some([1.0, -6.0, 1.0]));

    input.kind = PARTICLE_INIT_SIZE;
    input.sample = [0.5, 0.25, 1.0];
    input.min = [4.0, 8.0, 12.0];
    input.max = [12.0, 0.0, 16.0];
    input.exponent = 2.0;
    assert_eq!(evaluate_particle_initializer(input).unwrap()[0], 6.0);
    input.kind = PARTICLE_INIT_ANGULAR;
    assert_eq!(
        evaluate_particle_initializer(input),
        Some([12.0, 22.5, 8.0])
    );

    input.kind = PARTICLE_INIT_SEQUENCE;
    input.sequence_index = 1;
    input.sequence_count = 4;
    input.sample = [0.5, 0.5, 0.75];
    input.min = [1.0, -4.0, -2.0];
    input.max = [3.0, 4.0, 2.0];
    let actual = evaluate_particle_initializer(input).unwrap();
    assert!(actual[0].abs() < 1e-6);
    assert_eq!([actual[1], actual[2]], [-6.0, 0.5]);
}

#[test]
fn lifetime_curves_sample_from_the_spawn_value() {
    use legacy_scene::raw::{
        PARTICLE_CURVE_FADE, PARTICLE_CURVE_LINEAR, ParticleCurve, ParticleCurveRow,
    };
    use wallpaperengine_scene::evaluation::evaluate_particle_curve;

    let mut rows = [0.5, 1.0, 2.0, 3.5, 4.0].map(|age| ParticleCurveRow {
        age,
        lifetime: 4.0,
        initial: [0.5, 0.25, 1.0],
        value: [99.0; 3],
    });
    let mut curve = ParticleCurve {
        kind: PARTICLE_CURVE_FADE,
        start_time: 0.25,
        end_time: 0.75,
        ..Default::default()
    };
    assert!(evaluate_particle_curve(curve, &mut rows));
    assert_eq!(rows.map(|row| row.value[0]), [0.25, 0.5, 0.5, 0.25, 0.0]);

    curve.kind = PARTICLE_CURVE_LINEAR;
    curve.start = [0.0, 1.0, 0.5];
    curve.end = [1.0, 0.0, 2.5];
    rows[4].lifetime = 0.0;
    assert!(evaluate_particle_curve(curve, &mut rows));
    assert_eq!(rows[0].value, [0.0, 0.25, 0.5]);
    assert_eq!(rows[2].value, [0.25, 0.125, 1.5]);
    assert_eq!(rows[4].value, [0.5, 0.0, 2.5]);
}

#[test]
fn oscillation_samples_the_curve_base_and_integrates_masked_position() {
    use legacy_scene::raw::{
        PARTICLE_OSCILLATE_POSITION, PARTICLE_OSCILLATE_SCALAR, ParticleOscillation,
        ParticleOscillationRow,
    };
    use std::f32::consts::{FRAC_PI_2, PI};
    use wallpaperengine_scene::evaluation::evaluate_particle_oscillation;

    let mut rows = [ParticleOscillationRow {
        age: 0.5,
        frequency: [PI, PI, PI],
        phase: [0.0, -PI, FRAC_PI_2],
        amplitude: [0.75, 2.0, 4.0],
        ..Default::default()
    }];
    let mut input = ParticleOscillation {
        kind: PARTICLE_OSCILLATE_SCALAR,
        scale_min: 0.25,
        scale_max: 0.75,
        ..Default::default()
    };
    assert!(evaluate_particle_oscillation(input, &mut rows));
    assert!((rows[0].value[0] - 0.375).abs() < 1e-6);

    input.kind = PARTICLE_OSCILLATE_POSITION;
    input.delta_time = 0.25;
    input.mask = [1.0, -0.5, 0.0];
    input.speed = 2.0;
    assert!(evaluate_particle_oscillation(input, &mut rows));
    let expected = [-3.0 * PI / 8.0, -PI / 2.0, 0.0];
    for (value, expected) in rows[0].value.into_iter().zip(expected) {
        assert!((value - expected).abs() < 1e-6);
    }
}

#[test]
fn audio_response_smooths_the_peak_before_applying_the_authored_exponent() {
    let mut input = ParticleEvaluationInput {
        audio_mode: 3,
        first_band: 5,
        last_band: 7,
        lower_bound: 0.0,
        upper_bound: 1.0,
        exponent: 2.0,
        ..Default::default()
    };
    input.bands[4] = 1.0;
    input.bands[5] = 0.125;
    input.bands[7] = 0.25;
    assert_eq!(evaluate_particle(input).response, 25.0 / 1024.0);
}

#[test]
fn coincident_audio_thresholds_saturate_at_the_threshold() {
    let mut input = ParticleEvaluationInput {
        audio_mode: 3,
        lower_bound: 0.5,
        upper_bound: 0.5,
        exponent: 2.0,
        ..Default::default()
    };
    input.bands[0] = 0.5;
    assert_eq!(evaluate_particle(input).response, 1.0);

    input.bands[0] = 0.25;
    assert_eq!(evaluate_particle(input).response, 0.0);

    input.exponent = -2.0;
    assert_eq!(evaluate_particle(input).response, 1.0);
}

#[test]
fn audio_thresholds_gate_emission_and_preserve_fractional_carry() {
    let mut input = ParticleEvaluationInput {
        carry: 0.75,
        rate: 8.0,
        delta_time: 0.125,
        available: 1,
        audio_mode: 3,
        first_band: 12,
        last_band: 9,
        lower_bound: 0.25,
        upper_bound: 0.75,
        exponent: 2.0,
        bands: [0.0; 16],
    };
    input.bands[2] = 1.0;
    input.bands[10] = 0.125;
    let silent = evaluate_particle(input);
    assert_eq!(
        (silent.response, silent.emit_count, silent.carry),
        (0.0, 0, 0.75)
    );

    input.bands[10] = 0.625;
    let active = evaluate_particle(input);
    assert_eq!(
        (active.response, active.emit_count, active.carry),
        (0.71191406, 1, 0.4619140625)
    );

    input.carry = active.carry;
    input.rate = 48.0;
    input.bands[10] = 0.875;
    let saturated = evaluate_particle(input);
    assert_eq!(
        (saturated.response, saturated.emit_count, saturated.carry),
        (1.0, 1, 0.4619140625)
    );
}

#[test]
fn movement_runs_on_the_expiry_frame_using_previous_velocity() {
    use legacy_scene::raw::{PARTICLE_AGE, PARTICLE_MOVE, ParticleStepInput, ParticleStepRow};
    use wallpaperengine_scene::evaluation::advance_particles;
    let mut row = [ParticleStepRow {
        position: [20.0, 0.0, 0.0],
        velocity: [8.0, 4.0, 0.0],
        age: 0.125,
        lifetime: 0.25,
        alive: 1,
        ..Default::default()
    }];
    let mut input = ParticleStepInput {
        operation: PARTICLE_AGE,
        delta_time: 0.125,
        ..Default::default()
    };
    assert!(advance_particles(input, &mut row));
    assert_eq!(row[0].age, 0.25);
    assert_eq!(row[0].expired, 1);
    input.operation = PARTICLE_MOVE;
    input.gravity = [8.0, -16.0, 0.0];
    input.drag = 2.0;
    input.speed = 2.0;
    assert!(advance_particles(input, &mut row));
    assert_eq!(row[0].position, [21.0, 0.5, 0.0]);
    assert_eq!(row[0].velocity, [7.5, 0.0, 0.0]);
    assert_eq!(row[0].expired, 1);
}

#[test]
fn angular_movement_uses_previous_velocity_before_applying_force_and_drag() {
    use legacy_scene::raw::{PARTICLE_ROTATE, ParticleStepInput, ParticleStepRow};
    use wallpaperengine_scene::evaluation::advance_particles;

    let mut rows = [
        ParticleStepRow {
            position: [3.0, -3.0, 0.0],
            velocity: [4.0, -4.0, 2.0],
            alive: 1,
            expired: 1,
            ..Default::default()
        },
        ParticleStepRow {
            position: [1.0, 2.0, 3.0],
            velocity: [4.0, 5.0, 6.0],
            ..Default::default()
        },
    ];
    let input = ParticleStepInput {
        operation: PARTICLE_ROTATE,
        delta_time: 0.25,
        gravity: [2.0, 4.0, -2.0],
        drag: 2.0,
        speed: 0.5,
        ..Default::default()
    };

    assert!(advance_particles(input, &mut rows));
    let tau = std::f32::consts::TAU;
    assert_eq!(rows[0].position, [3.5 - tau, -3.5 + tau, 0.25]);
    assert_eq!(rows[0].velocity, [2.125, -1.75, 0.875]);
    assert_eq!(rows[0].expired, 1);
    assert_eq!(rows[1].position, [1.0, 2.0, 3.0]);
    assert_eq!(rows[1].velocity, [4.0, 5.0, 6.0]);
}

#[test]
fn vortex_audio_scales_spin_and_later_forces_use_the_result() {
    use legacy_scene::raw::{
        PARTICLE_ATTRACT, PARTICLE_MOVE, PARTICLE_VORTEX, ParticleForceField, ParticleStepInput,
        ParticleStepRow,
    };
    use wallpaperengine_scene::evaluation::advance_particles;

    let mut rows = [ParticleStepRow {
        position: [16.0, 0.0, 8.0],
        velocity: [2.0, 0.0, 0.0],
        alive: 1,
        expired: 1,
        ..Default::default()
    }];
    let mut input = ParticleStepInput {
        operation: PARTICLE_VORTEX,
        delta_time: 0.5,
        speed: 2.0,
        force: ParticleForceField {
            flags: 1 | 2 | 4,
            response: 0.5,
            ring_radius: 10.0,
            ring_width: 4.0,
            ring_pull_distance: 8.0,
            ring_pull_force: 8.0,
            speed_outer: 12.0,
            center_force: 2.0,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(advance_particles(input, &mut rows));
    assert_eq!(rows[0].velocity, [-4.0, 3.0, 0.0]);
    assert_eq!(rows[0].position, [16.0, 0.0, 8.0]);

    input.operation = PARTICLE_ATTRACT;
    input.force.center = [16.0, 0.0, 12.0];
    input.force.strength = 6.0;
    input.force.threshold = 4.0;
    assert!(advance_particles(input, &mut rows));
    assert_eq!(rows[0].velocity, [-4.0, 3.0, 0.0]);
    input.force.threshold = 5.0;
    assert!(advance_particles(input, &mut rows));
    assert_eq!(rows[0].velocity, [-4.0, 3.0, 6.0]);

    input.operation = PARTICLE_MOVE;
    assert!(advance_particles(input, &mut rows));
    assert_eq!(rows[0].position, [14.0, 1.5, 11.0]);
}

#[test]
fn turbulence_audio_scales_acceleration_without_changing_its_direction() {
    use legacy_scene::raw::{
        PARTICLE_TURBULENCE, ParticleForceField, ParticleStepInput, ParticleStepRow,
    };
    use wallpaperengine_scene::evaluation::advance_particles;

    let particle = ParticleStepRow {
        position: [1.25, 2.5, 3.75],
        alive: 1,
        ..Default::default()
    };
    let velocity = |response| {
        let mut rows = [particle];
        assert!(advance_particles(
            ParticleStepInput {
                operation: PARTICLE_TURBULENCE,
                delta_time: 0.25,
                speed: 1.0,
                force: ParticleForceField {
                    mask: [1.0; 3],
                    response,
                    strength: 8.0,
                    noise_scale: 1.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            &mut rows,
        ));
        assert_eq!(rows[0].position, particle.position);
        rows[0].velocity
    };
    assert_eq!(velocity(0.0), [0.0; 3]);
    let full = velocity(1.0);
    assert!(full.iter().any(|component| component.abs() > 0.1));
    assert_eq!(velocity(0.5), full.map(|component| component * 0.5));
}

#[test]
fn turbulence_uses_the_same_birth_sample_for_strength_and_all_three_noise_coordinates() {
    use legacy_scene::raw::{
        PARTICLE_TURBULENCE, ParticleForceField, ParticleStepInput, ParticleStepRow,
    };
    use wallpaperengine_scene::evaluation::advance_particles;

    let mut rows = [ParticleStepRow {
        position: [-2.0; 3],
        alive: 1,
        turbulence_sample: 0.25,
        ..Default::default()
    }];
    assert!(advance_particles(
        ParticleStepInput {
            operation: PARTICLE_TURBULENCE,
            delta_time: 0.25,
            speed: 1.0,
            force: ParticleForceField {
                mask: [0.5, 1.0, 0.0],
                response: 0.5,
                strength: 8.0,
                noise_scale: 0.5,
                noise_offset: 1.0,
                noise_phase_delta: 4.0,
                noise_speed_delta: 32.0,
                ..Default::default()
            },
            ..Default::default()
        },
        &mut rows,
    ));
    // The sample cancels the position on all three axes. The two nonzero
    // multipliers on the native Linux curl at the origin are 1 and 2.
    let expected = [
        f32::from_bits(0xbf0a6a92),
        2.0 * f32::from_bits(0x3feb4eb5),
        0.0,
    ];
    for (actual, expected) in rows[0].velocity.into_iter().zip(expected) {
        assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
    }
}

#[test]
fn child_events_consume_random_values_only_for_eligible_descriptors_in_order() {
    use legacy_scene::raw::ParticleEventRow;
    use wallpaperengine_scene::evaluation::evaluate_child_events;
    let mut rows = [
        ParticleEventRow {
            capacity: 1,
            probability: 0.75,
            death: 1,
            ..Default::default()
        },
        ParticleEventRow {
            active: 1,
            capacity: 1,
            probability: 0.75,
            ..Default::default()
        },
        ParticleEventRow {
            capacity: 1,
            probability: 0.5,
            follow: 1,
            ..Default::default()
        },
        ParticleEventRow {
            capacity: 1,
            probability: 0.5,
            ..Default::default()
        },
        ParticleEventRow {
            capacity: 1,
            probability: 1.0,
            ..Default::default()
        },
    ];
    let mut random = [0.25, 0.75].into_iter();
    evaluate_child_events(false, &mut rows, &mut || random.next().expect("extra draw"));
    assert_eq!(rows.map(|row| row.action), [0, 0, 2, 0, 1]);
    assert_eq!(random.next(), None);

    let mut random = [0.5].into_iter();
    evaluate_child_events(true, &mut rows, &mut || random.next().expect("extra draw"));
    assert_eq!(rows.map(|row| row.action), [1, 0, 0, 0, 0]);
    assert_eq!(random.next(), None);
}

#[test]
fn death_children_use_the_combined_capacity_and_stop_at_a_filled_row() {
    use legacy_scene::raw::{PARTICLE_CHILD_SKIP, PARTICLE_CHILD_SPAWN, ParticleEventRow};
    use wallpaperengine_scene::evaluation::evaluate_child_events;
    let mut rows = [0, 1, 1].map(|capacity| ParticleEventRow {
        capacity,
        probability: 1.0,
        death: 1,
        ..Default::default()
    });

    evaluate_child_events(true, &mut rows, &mut || 0.25);
    assert_eq!(
        rows.map(|row| row.action),
        [
            PARTICLE_CHILD_SPAWN,
            PARTICLE_CHILD_SPAWN,
            PARTICLE_CHILD_SKIP
        ]
    );
    for row in &mut rows {
        row.active += u64::from(row.action == PARTICLE_CHILD_SPAWN);
    }
    evaluate_child_events(true, &mut rows, &mut || panic!("no remaining capacity"));
    assert_eq!(rows.map(|row| row.action), [PARTICLE_CHILD_SKIP; 3]);
}

#[test]
fn death_children_draw_for_certain_and_zero_probabilities_and_accept_equal_values() {
    use legacy_scene::raw::{PARTICLE_CHILD_SPAWN, ParticleEventRow};
    use wallpaperengine_scene::evaluation::evaluate_child_events;
    let mut rows = [0.0, 1.0, 0.5].map(|probability| ParticleEventRow {
        capacity: 2,
        probability,
        death: 1,
        ..Default::default()
    });
    let mut draws = [0.0, 1.0, 0.5].into_iter();
    evaluate_child_events(true, &mut rows, &mut || draws.next().unwrap());
    assert_eq!(rows.map(|row| row.action), [PARTICLE_CHILD_SPAWN; 3]);
    assert!(draws.next().is_none());
}

#[test]
fn following_uses_final_position_before_stopping_and_keeps_missing_position() {
    use legacy_scene::raw::{ParticleFollowRow, ParticleFollowSource};
    use wallpaperengine_scene::evaluation::evaluate_child_follow;
    let sources = [
        ParticleFollowSource {
            id: 2,
            position: [2.0, 0.0, 0.0],
            alive: 0,
        },
        ParticleFollowSource {
            id: 4,
            position: [4.0, 0.0, 0.0],
            alive: 1,
        },
    ];
    let mut rows = [
        ParticleFollowRow {
            id: 4,
            ..Default::default()
        },
        ParticleFollowRow {
            id: 2,
            ..Default::default()
        },
        ParticleFollowRow {
            id: 1,
            position: [9.0, 0.0, 0.0],
            ..Default::default()
        },
    ];
    evaluate_child_follow(&sources, &mut rows);
    assert_eq!(rows.map(|row| row.position[0]), [4.0, 2.0, 9.0]);
    assert_eq!(rows.map(|row| row.attached), [1, 0, 0]);
}
#[test]
fn sprite_sequence_uses_each_particles_lifetime_and_authored_speed() {
    use legacy_scene::raw::{PARTICLE_ANIMATION_SEQUENCE, ParticleAnimation, ParticleAnimationRow};
    use wallpaperengine_scene::evaluation::evaluate_particle_animation;

    let mut rows = [
        ParticleAnimationRow {
            age: 0.25,
            lifetime: 1.0,
            frame: -1.0,
        },
        ParticleAnimationRow {
            age: 0.25,
            lifetime: 2.0,
            frame: -1.0,
        },
        ParticleAnimationRow {
            age: 1.0,
            lifetime: 1.0,
            frame: -1.0,
        },
    ];
    let mut input = ParticleAnimation {
        frames: 8,
        mode: PARTICLE_ANIMATION_SEQUENCE,
        speed: 1.0,
    };
    assert!(evaluate_particle_animation(input, &mut rows));
    assert_eq!(rows.map(|row| row.frame), [2.0, 1.0, 0.0]);
    input.speed = 1.5;
    assert!(evaluate_particle_animation(input, &mut rows));
    assert_eq!(rows.map(|row| row.frame), [3.0, 1.5, 4.0]);
    input.speed = 0.0;
    assert!(evaluate_particle_animation(input, &mut rows));
    assert_eq!(rows.map(|row| row.frame), [0.0, 0.0, 0.0]);
    input.speed = -1.0;
    assert!(evaluate_particle_animation(input, &mut rows));
    assert_eq!(rows.map(|row| row.frame), [6.0, 7.0, 0.0]);
}
