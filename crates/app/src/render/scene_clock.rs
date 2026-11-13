//! Wall time is distinct from the monotonic Scene playback timeline.
use std::time::{SystemTime, UNIX_EPOCH};
use wallpaperengine_platform::Result;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WallClockSnapshot {
    pub(crate) unix_time_ms: i64,
    pub(crate) daytime: f32,
}
impl WallClockSnapshot {
    pub fn new(unix_time_ms: i64, daytime: f32) -> Result<Self> {
        if !(-8_640_000_000_000_000..=8_640_000_000_000_000).contains(&unix_time_ms)
            || !daytime.is_finite()
            || !(0.0..=1.0).contains(&daytime)
        {
            return Err("invalid Scene wall clock snapshot".into());
        }
        Ok(Self {
            unix_time_ms,
            daytime,
        })
    }
    pub fn system() -> Result<Self> {
        Self::from_system_time(SystemTime::now())
    }
    pub fn from_system_time(time: SystemTime) -> Result<Self> {
        let millis = match time.duration_since(UNIX_EPOCH) {
            Ok(duration) => i64::try_from(duration.as_millis())?,
            Err(error) => -i64::try_from(error.duration().as_millis())?,
        };
        // Match chrono::duration_cast<seconds> used by the legacy system_clock.
        let seconds = libc::time_t::try_from(millis / 1000)?;
        let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
        if unsafe { libc::localtime_r(&seconds, local.as_mut_ptr()) }.is_null() {
            return Err("local wall clock conversion failed".into());
        }
        let local = unsafe { local.assume_init() };
        // Match WallpaperApplication::updateWallClock: local hour/minute fraction.
        let daytime = (local.tm_hour * 60 + local.tm_min) as f32 / (24.0 * 60.0);
        Self::new(millis, daytime)
    }
    pub fn unix_time_ms(self) -> i64 {
        self.unix_time_ms
    }
    pub fn daytime(self) -> f32 {
        self.daytime
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pre_epoch_and_clock_corrections_are_not_elapsed_playback() {
        let before =
            WallClockSnapshot::from_system_time(UNIX_EPOCH - std::time::Duration::from_millis(123))
                .unwrap();
        assert_eq!(before.unix_time_ms(), -123);
        assert_eq!(
            before.daytime(),
            WallClockSnapshot::from_system_time(UNIX_EPOCH)
                .unwrap()
                .daytime()
        );
        assert!((0.0..1.0).contains(&before.daytime()));
        let forward = WallClockSnapshot::new(2_000_000_000_000, 0.75).unwrap();
        let backward = WallClockSnapshot::new(-123, 0.25).unwrap();
        assert!(backward.unix_time_ms() < forward.unix_time_ms());
        assert!(WallClockSnapshot::new(8_640_000_000_000_001, 0.5).is_err());
        assert!(WallClockSnapshot::new(0, f32::NAN).is_err());
        assert!(WallClockSnapshot::new(0, -0.1).is_err());
    }
}
