use std::time::{Duration, Instant};

const WHEEL_DURATION: Duration = Duration::from_millis(150);

#[derive(Clone, Copy)]
struct Animation {
    from: f32,
    target: f32,
    started: Instant,
}

#[derive(Default)]
pub(crate) struct WheelMotion {
    animation: Option<Animation>,
}

impl WheelMotion {
    pub(crate) fn retarget(&mut self, current: f32, delta: f32, max: f32, now: Instant) {
        if delta == 0. || !delta.is_finite() {
            return;
        }
        let max = max.clamp(0., f32::MAX).max(0.); // Treat NaN bounds as zero.
        let current = current.max(0.).min(max);
        let same_direction = self
            .animation
            .filter(|motion| (motion.target > motion.from) == (delta > 0.));
        let base = same_direction.map_or(current, |motion| motion.target.min(max));
        let target = (base + delta).clamp(0., max);
        if current == target {
            self.cancel();
        } else if !same_direction.is_some_and(|motion| motion.target == target) {
            self.animation = Some(Animation {
                from: current,
                target,
                started: now,
            });
        }
    }

    pub(crate) fn advance(&mut self, max: f32, now: Instant) -> Option<f32> {
        let motion = self.animation?;
        let max = max.clamp(0., f32::MAX).max(0.); // Treat NaN bounds as zero.
        let start = motion.from.min(max);
        let target = motion.target.min(max);
        let elapsed = now.saturating_duration_since(motion.started);
        if elapsed >= WHEEL_DURATION || start == target {
            self.cancel();
            return Some(target);
        }
        let fraction = elapsed.as_secs_f32() / WHEEL_DURATION.as_secs_f32();
        let progress = 1. - (1. - fraction).powi(3);
        Some((start + (target - start) * progress).clamp(0., max))
    }

    pub(crate) fn is_active(&self) -> bool {
        self.animation.is_some()
    }

    pub(crate) fn cancel(&mut self) {
        self.animation = None;
    }
}

#[cfg(test)]
mod tests {
    use super::WheelMotion;
    use std::time::{Duration, Instant};

    #[test]
    fn eases_out_and_lands_on_the_exact_target() {
        let start = Instant::now();
        let mut scroll = WheelMotion::default();
        scroll.retarget(0., 120., 240., start);
        assert!(scroll.is_active());
        let midway = scroll
            .advance(240., start + Duration::from_millis(75))
            .unwrap();
        assert!(midway > 60. && midway < 120.);
        assert_eq!(
            scroll.advance(240., start + Duration::from_millis(150)),
            Some(120.)
        );
        assert!(!scroll.is_active());
        assert_eq!(
            scroll.advance(240., start + Duration::from_millis(151)),
            None
        );
    }

    #[test]
    fn successive_wheel_events_add_to_the_intended_destination() {
        let start = Instant::now();
        let next = start + Duration::from_millis(35);
        let mut scroll = WheelMotion::default();
        scroll.retarget(0., 80., 240., start);
        let current = scroll.advance(240., next).unwrap();
        scroll.retarget(current, 60., 240., next);
        assert_eq!(scroll.advance(240., next), Some(current));
        assert_eq!(
            scroll.advance(240., next + Duration::from_millis(150)),
            Some(140.)
        );
    }

    #[test]
    fn reversing_direction_starts_at_the_visible_offset() {
        let start = Instant::now();
        let next = start + Duration::from_millis(35);
        let mut scroll = WheelMotion::default();
        scroll.retarget(80., 80., 240., start);
        let current = scroll.advance(240., next).unwrap();
        scroll.retarget(current, -30., 240., next);
        assert!(
            scroll
                .advance(240., next + Duration::from_millis(20))
                .unwrap()
                < current
        );
        assert_eq!(
            scroll.advance(240., next + Duration::from_millis(150)),
            Some(current - 30.)
        );
    }

    #[test]
    fn bounds_are_applied_when_the_content_changes() {
        let start = Instant::now();
        let mut scroll = WheelMotion::default();
        scroll.retarget(80., 100., 100., start);
        assert_eq!(
            scroll.advance(90., start + Duration::from_millis(150)),
            Some(90.)
        );
        scroll.retarget(10., -100., 90., start);
        assert_eq!(
            scroll.advance(90., start + Duration::from_millis(150)),
            Some(0.)
        );
        scroll.retarget(0., -100., 90., start);
        assert!(!scroll.is_active());
    }

    #[test]
    fn cancellation_clears_the_pending_motion() {
        let start = Instant::now();
        let mut scroll = WheelMotion::default();
        scroll.retarget(0., 50., 100., start);
        assert!(scroll.is_active());
        scroll.cancel();
        assert_eq!(scroll.advance(100., start), None);
        assert!(!scroll.is_active());
    }

    #[test]
    fn interpolation_remains_finite_at_extreme_bounds() {
        let start = Instant::now();
        let mut scroll = WheelMotion::default();
        let current = f32::MAX / 2.;
        scroll.retarget(current, f32::INFINITY, f32::INFINITY, start);
        assert!(!scroll.is_active());
        scroll.retarget(current, f32::MAX, f32::INFINITY, start);
        assert_eq!(scroll.advance(f32::INFINITY, start), Some(current));
        assert_eq!(
            scroll.advance(f32::INFINITY, start + Duration::from_millis(150)),
            Some(f32::MAX)
        );
    }

    #[test]
    fn nan_bounds_are_treated_as_zero() {
        let start = Instant::now();
        let mut scroll = WheelMotion::default();
        scroll.retarget(50., 10., f32::NAN, start);
        assert!(!scroll.is_active());
        scroll.retarget(0., 50., 100., start);
        assert_eq!(scroll.advance(f32::NAN, start), Some(0.));
        assert!(!scroll.is_active());
    }
}
