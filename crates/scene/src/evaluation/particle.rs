use super::particle_force::evaluate_force;
use legacy_scene::raw::{
    PARTICLE_AGE, PARTICLE_ANIMATION_SEQUENCE, PARTICLE_ATTRACT, PARTICLE_CHILD_FOLLOW,
    PARTICLE_CHILD_SKIP, PARTICLE_CHILD_SPAWN, PARTICLE_CURVE_FADE, PARTICLE_CURVE_LINEAR,
    PARTICLE_MOVE, PARTICLE_OSCILLATE_POSITION, PARTICLE_OSCILLATE_SCALAR, PARTICLE_ROTATE,
    PARTICLE_TURBULENCE, PARTICLE_VORTEX, ParticleAnimation, ParticleAnimationRow, ParticleCurve,
    ParticleCurveRow, ParticleEvaluationInput, ParticleEvaluationOutput, ParticleEventRow,
    ParticleFollowRow, ParticleFollowSource, ParticleOscillation, ParticleOscillationRow,
    ParticleStepInput, ParticleStepRow,
};

/// Sample the sheet from each particle's normalized lifetime and playback speed.
pub fn evaluate_particle_animation(
    input: ParticleAnimation,
    particles: &mut [ParticleAnimationRow],
) -> bool {
    if input.frames == 0
        || !input.speed.is_finite()
        || input.mode != PARTICLE_ANIMATION_SEQUENCE
        || particles
            .iter()
            .any(|row| !row.age.is_finite() || row.age < 0.0 || !row.lifetime.is_finite())
    {
        return false;
    }
    let count = f64::from(input.frames);
    // Preserve the last representable value below the wrap point after rounding.
    let ceiling = f32::from_bits((input.frames as f32).to_bits() - 1);
    let speed = f64::from(input.speed);
    for particle in particles {
        let life = if particle.lifetime > 0.0 {
            f64::from(particle.age) / f64::from(particle.lifetime)
        } else {
            1.0
        };
        let cycles = life * speed;
        let frame = (cycles - cycles.floor()) * count;
        particle.frame = (frame as f32).min(ceiling);
    }
    true
}

/// Sample a visual curve for active slots, including slots on their expiry frame.
pub fn evaluate_particle_curve(curve: ParticleCurve, particles: &mut [ParticleCurveRow]) -> bool {
    if !matches!(curve.kind, PARTICLE_CURVE_LINEAR | PARTICLE_CURVE_FADE) {
        return false;
    }
    for particle in particles {
        let life = if particle.lifetime > 0.0 {
            particle.age / particle.lifetime
        } else {
            1.0
        };
        if curve.kind == PARTICLE_CURVE_FADE {
            let fade = if life <= curve.start_time {
                curve_progress(life, 0.0, curve.start_time)
            } else if life > curve.end_time {
                1.0 - curve_progress(life, curve.end_time, 1.0)
            } else {
                1.0
            };
            particle.value = particle.initial.map(|initial| initial * fade);
        } else {
            particle.value = if life <= curve.start_time {
                curve.start
            } else if life >= curve.end_time {
                curve.end
            } else {
                let t = curve_progress(life, curve.start_time, curve.end_time);
                std::array::from_fn(|axis| {
                    curve.start[axis] + t * (curve.end[axis] - curve.start[axis])
                })
            };
            particle.value =
                std::array::from_fn(|axis| particle.initial[axis] * particle.value[axis]);
        }
    }
    true
}

fn curve_progress(life: f32, start: f32, end: f32) -> f32 {
    if life <= start {
        0.0
    } else if life >= end {
        1.0
    } else {
        (life - start) / (end - start)
    }
}

/// Evaluate oscillator values after the renderer resolves the seed and current base.
pub fn evaluate_particle_oscillation(
    input: ParticleOscillation,
    rows: &mut [ParticleOscillationRow],
) -> bool {
    use std::f32::consts::TAU;

    match input.kind {
        PARTICLE_OSCILLATE_SCALAR => {
            for row in rows {
                let phase = row.frequency[0] * row.age + row.phase[0];
                let weight = (phase.cos() + 1.0) * 0.5;
                let multiplier = input.scale_min * (1.0 - weight) + input.scale_max * weight;
                row.value[0] = row.amplitude[0] * multiplier;
            }
        }
        PARTICLE_OSCILLATE_POSITION => {
            for row in rows {
                row.value = std::array::from_fn(|axis| {
                    // Match the native positional oscillator's f32 operation order.
                    let frequency = TAU * row.frequency[axis] / TAU;
                    let phase = frequency * row.age + row.phase[axis];
                    let delta = -row.amplitude[axis] * frequency * phase.sin() * input.delta_time;
                    delta * input.mask[axis] * input.speed
                });
            }
        }
        _ => return false,
    }
    true
}

/// Select child descriptors in authored order. The renderer owns the random
/// stream, including draws for any stochastic operators later in the frame.
pub fn evaluate_child_events(
    death: bool,
    rows: &mut [ParticleEventRow],
    draw: &mut dyn FnMut() -> f32,
) {
    for row in &mut *rows {
        row.action = PARTICLE_CHILD_SKIP;
    }
    if death {
        // Death descriptors share a wrapping 32-bit budget. Reconstruct it
        // after each source from the active counts updated by the renderer.
        let available = rows
            .iter()
            .filter(|row| row.death != 0)
            .fold(0u32, |sum, row| {
                sum.wrapping_add((row.capacity as u32).wrapping_sub(row.active as u32))
            });
        if available == 0 {
            return;
        }
    }
    for row in rows {
        if death != (row.death != 0) || (!death && row.active >= row.capacity) {
            continue;
        }
        let rejected = if death {
            draw() > row.probability
        } else {
            row.probability < 1.0 && draw() >= row.probability
        };
        if rejected {
            continue;
        }
        row.action = if row.follow != 0 {
            PARTICLE_CHILD_FOLLOW
        } else {
            PARTICLE_CHILD_SPAWN
        };
        if death && (row.active as u32).wrapping_add(1) == row.capacity as u32 {
            break;
        }
    }
}

/// Follow sources until expiry, copying their final position before detaching.
pub fn evaluate_child_follow(sources: &[ParticleFollowSource], rows: &mut [ParticleFollowRow]) {
    for row in rows {
        row.attached = 0;
        if let Ok(index) = sources.binary_search_by_key(&row.id, |source| source.id) {
            let source = sources[index];
            row.position = source.position;
            row.attached = source.alive;
        }
    }
}

/// Advance one phase for an active batch. Expiry stays separate from the
/// operator's active flag until the renderer has processed child events.
pub fn advance_particles(input: ParticleStepInput, particles: &mut [ParticleStepRow]) -> bool {
    let dt = input.delta_time;
    match input.operation {
        PARTICLE_AGE => {
            for particle in particles {
                particle.age += dt;
                let alive = particle.alive != 0 && particle.age < particle.lifetime;
                particle.expired = u32::from(!alive);
            }
        }
        PARTICLE_MOVE | PARTICLE_ROTATE => {
            let rotates = input.operation == PARTICLE_ROTATE;
            let velocity_scale = if rotates { input.speed } else { 1.0 };
            let drag = 1.0 - input.drag * dt;
            let drag = if drag < 0.0 { 0.0 } else { drag };
            for particle in particles.iter_mut().filter(|particle| particle.alive != 0) {
                for axis in 0..3 {
                    particle.position[axis] += particle.velocity[axis] * dt * velocity_scale;
                    particle.velocity[axis] += input.gravity[axis] * dt * input.speed;
                    particle.velocity[axis] *= drag;
                    if rotates {
                        particle.position[axis] = wrap_rotation(particle.position[axis]);
                    }
                }
            }
        }
        PARTICLE_ATTRACT | PARTICLE_VORTEX | PARTICLE_TURBULENCE => {
            evaluate_force(input, particles)
        }
        _ => return false,
    }
    true
}

fn wrap_rotation(angle: f32) -> f32 {
    use std::f32::consts::{PI, TAU};

    if (-PI..=PI).contains(&angle) {
        return angle;
    }
    let wrapped = angle % TAU;
    if wrapped > PI {
        wrapped - TAU
    } else if wrapped < -PI {
        wrapped + TAU
    } else {
        wrapped
    }
}

/// Evaluate the authored audio response and the whole-particle emission budget
/// for one update. Capacity drops surplus whole particles while retaining the
/// fractional carry for the next update.
pub fn evaluate_particle(input: ParticleEvaluationInput) -> ParticleEvaluationOutput {
    let response = audio_response(&input);
    let mut carry = input.carry;
    let mut emit_count = 0;
    if input.rate.is_finite() && input.rate > 0.0 && response > 0.0 {
        let accumulated = carry + f64::from(input.delta_time) * input.rate * f64::from(response);
        carry = accumulated.fract();
        emit_count = (accumulated.trunc() as u32).min(input.available);
    }
    ParticleEvaluationOutput {
        carry,
        response,
        emit_count,
    }
}

fn audio_response(input: &ParticleEvaluationInput) -> f32 {
    if input.audio_mode == 0 {
        return 1.0;
    }
    let first = input.first_band.clamp(0, 15) as usize;
    let last = input.last_band.clamp(0, 15) as usize;
    let amplitude = if (1..=3).contains(&input.audio_mode) {
        input.bands[first.min(last)..=first.max(last)]
            .iter()
            .copied()
            .fold(0.0, f32::max)
    } else {
        0.0
    };
    let lower = input.lower_bound;
    let upper = input.upper_bound;
    if !lower.is_finite() || !upper.is_finite() || !input.exponent.is_finite() {
        return 0.0;
    }
    let normalized = (amplitude - lower) / (upper - lower);
    let normalized = if normalized.is_nan() {
        1.0
    } else {
        normalized.clamp(0.0, 1.0)
    };
    let smoothed = normalized * normalized * (3.0 - 2.0 * normalized);
    smoothed.powf(input.exponent).clamp(0.0, 1.0)
}
