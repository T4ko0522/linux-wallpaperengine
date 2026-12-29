use std::time::{Duration, Instant};
use wallpaperengine_protocol::LowVramPolicy;

const INTERVAL: Duration = Duration::from_secs(1);
// Other applications can allocate memory during a restart, so the measured
// shortfall is only an estimate and may even exceed the GPU's capacity.
const HEADROOM_LIFETIME: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sample {
    at: Instant,
    free_mib: Option<u32>,
}

impl Sample {
    pub(super) fn next(self) -> Instant {
        self.at + INTERVAL
    }
}

/// All desktop outputs share one GL context. Give each policy the same
/// reading, even if an earlier output released its resources during this tick.
#[derive(Default)]
pub(super) struct Sampler(Option<Sample>);

impl Sampler {
    pub(super) fn sample(&mut self, now: Instant, read: impl FnOnce() -> Option<u32>) -> Sample {
        if let Some(previous) = self.0
            && now < previous.next()
        {
            return previous;
        }
        let sample = Sample {
            at: now,
            free_mib: read(),
        };
        if sample.free_mib.is_none() && self.0.is_none_or(|last| last.free_mib.is_some()) {
            eprintln!(
                "Free VRAM unavailable on the rendering GPU. Keeping the current playback state."
            );
        }
        self.0 = Some(sample);
        sample
    }
}

#[derive(Default)]
pub(super) struct Pressure {
    since: Option<Instant>,
    deadline: Option<Instant>,
    mode: Mode,
}

#[derive(Default)]
enum Mode {
    #[default]
    Playing,
    Restarted {
        free_before_mib: u32,
    },
    Suspended {
        resume_at_mib: u32,
        estimate_expires: Instant,
    },
}

impl Pressure {
    pub(super) fn paused(&self) -> bool {
        matches!(self.mode, Mode::Suspended { .. })
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn observe(&mut self, policy: LowVramPolicy, sample: Sample, can_suspend: bool) {
        if self.deadline.is_some_and(|due| sample.at > due + INTERVAL) {
            self.since = None;
        }
        let fresh = self.deadline.is_none_or(|due| sample.at >= due);
        self.deadline = Some(sample.next());
        let Some(free) = sample.free_mib else {
            self.since = None;
            return;
        };
        let (delay, next) = match self.mode {
            Mode::Suspended {
                resume_at_mib,
                estimate_expires,
            } if free >= resume_at_mib
                || (sample.at >= estimate_expires && free >= policy.resume_at_mib) =>
            {
                (
                    policy.resume_after_secs,
                    Mode::Restarted {
                        free_before_mib: free,
                    },
                )
            }
            Mode::Suspended { .. } => {
                self.since = None;
                return;
            }
            _ if free < policy.suspend_below_mib => {
                // If the restart itself immediately took us below the low
                // threshold, wait for enough additional space to cover the
                // shortfall. A healthy restart forgets this estimate.
                let resume_at_mib = match self.mode {
                    Mode::Restarted { free_before_mib } => {
                        free_before_mib.saturating_add(policy.suspend_below_mib - free)
                    }
                    _ => policy.resume_at_mib,
                };
                (
                    policy.suspend_after_secs,
                    Mode::Suspended {
                        resume_at_mib,
                        estimate_expires: sample.at + HEADROOM_LIFETIME,
                    },
                )
            }
            _ => {
                if fresh {
                    self.mode = Mode::Playing;
                }
                self.since = None;
                return;
            }
        };
        let since = self.since.get_or_insert(sample.at);
        if (can_suspend || matches!(self.mode, Mode::Suspended { .. }))
            && sample.at.duration_since(*since) >= Duration::from_secs(delay.into())
        {
            self.mode = next;
            self.since = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_continuous_pressure_and_independent_sustained_recovery() {
        let policy = LowVramPolicy {
            enabled: true,
            suspend_below_mib: 200,
            suspend_after_secs: 2,
            resume_at_mib: 500,
            resume_after_secs: 3,
        };
        let now = Instant::now();
        let mut state = Pressure::default();
        let mut paused = |seconds, free_mib| {
            state.observe(
                policy,
                Sample {
                    at: now + Duration::from_secs(seconds),
                    free_mib,
                },
                true,
            );
            state.paused()
        };
        assert!(!paused(0, Some(199)));
        assert!(!paused(1, Some(200)));
        assert!(!paused(2, Some(0)));
        assert!(!paused(3, None));
        assert!(!paused(4, Some(199)));
        assert!(!paused(5, Some(199)));
        assert!(paused(6, Some(199)));
        assert!(paused(7, Some(650)));
        assert!(paused(8, Some(499)));
        assert!(paused(9, Some(500)));
        assert!(paused(10, None));
        assert!(paused(11, Some(500)));
        assert!(paused(12, Some(620)));
        assert!(paused(13, Some(500)));
        assert!(!paused(14, Some(500)));
        assert_eq!(state.deadline(), Some(now + Duration::from_secs(15)));
    }

    fn observe_each_second(policy: LowVramPolicy) -> impl FnMut(u32) -> bool {
        let mut state = Pressure::default();
        let mut at = Instant::now();
        move |free| {
            at += INTERVAL;
            state.observe(
                policy,
                Sample {
                    at,
                    free_mib: Some(free),
                },
                true,
            );
            state.paused()
        }
    }

    #[test]
    fn a_failed_restart_requires_headroom_for_the_wallpapers_before_retrying() {
        let mut paused = observe_each_second(LowVramPolicy {
            enabled: true,
            suspend_below_mib: 2048,
            suspend_after_secs: 1,
            resume_at_mib: 2304,
            resume_after_secs: 1,
        });
        assert!(!paused(1900));
        assert!(paused(1900));
        assert!(paused(2500));
        assert!(!paused(2500));
        // Recreating the wallpapers immediately consumed another 600 MiB.
        assert!(!paused(1900));
        assert!(paused(1900));
        for _ in 0..10 {
            assert!(paused(2500));
        }
        assert!(paused(2648));
        assert!(!paused(2648));
        assert!(!paused(2048));
    }

    #[test]
    fn a_gap_in_sampling_does_not_count_as_continuous_pressure() {
        let policy = LowVramPolicy {
            enabled: true,
            ..Default::default()
        };
        let mut state = Pressure::default();
        let now = Instant::now();
        for seconds in [0, 1, 20] {
            state.observe(
                policy,
                Sample {
                    at: now + Duration::from_secs(seconds),
                    free_mib: Some(1000),
                },
                true,
            );
            assert!(!state.paused());
        }
    }

    #[test]
    fn an_external_allocation_during_restart_cannot_block_recovery_forever() {
        let mut paused = observe_each_second(LowVramPolicy {
            enabled: true,
            suspend_after_secs: 1,
            resume_after_secs: 1,
            ..Default::default()
        });
        assert!(!paused(1000));
        assert!(paused(1000));
        assert!(paused(11000));
        assert!(!paused(11000));
        // Another application took most of the GPU during the restart.
        assert!(!paused(500));
        assert!(paused(500));
        assert!(paused(11000));
        assert!(paused(11000));
        assert!((0..300).any(|_| !paused(11000)));
    }

    #[test]
    fn outputs_share_a_reading_and_a_failed_read_expires_the_last_value() {
        let now = Instant::now();
        let mut sampler = Sampler::default();
        let first = sampler.sample(now, || Some(512));
        assert_eq!(first.free_mib, Some(512));
        let second = sampler.sample(now + Duration::from_millis(100), || Some(200));
        assert_eq!(second, first);
        let missing = sampler.sample(now + Duration::from_secs(1), || None);
        assert_eq!(missing.free_mib, None);
        assert_eq!(missing.next(), now + Duration::from_secs(2));
    }

    #[test]
    fn a_missing_still_defers_suspension_without_requiring_a_new_pressure_interval() {
        let policy = LowVramPolicy {
            enabled: true,
            ..Default::default()
        };
        let mut state = Pressure::default();
        let mut sample = Sample {
            at: Instant::now(),
            free_mib: Some(1024),
        };
        for _ in 0..6 {
            state.observe(policy, sample, false);
            assert!(!state.paused());
            sample.at += INTERVAL;
        }
        state.observe(policy, sample, true);
        assert!(state.paused());
    }
}
