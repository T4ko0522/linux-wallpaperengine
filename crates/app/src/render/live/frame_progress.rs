use std::time::Duration;

pub(super) const FRAME_PERIOD: Duration = Duration::from_millis(50);
const CLOCK_TOLERANCE: Duration = Duration::from_millis(150);
pub(super) const STRIPES: usize = 8;

pub(super) fn decode(pixels: [[u8; 4]; STRIPES]) -> Result<u8, String> {
    let mut bits = [false; STRIPES];
    for (bit, pixel) in bits.iter_mut().zip(pixels) {
        let rgb = &pixel[..3];
        *bit = if rgb.iter().all(|&v| v >= 200) {
            true
        } else if rgb.iter().all(|&v| v <= 55) {
            false
        } else {
            return Err(format!("invalid frame stripe: {pixel:?}"));
        };
    }
    let mut id = 0u8;
    for (index, bit) in bits[1..7].iter().enumerate() {
        id |= u8::from(*bit) << index;
    }
    if !bits[0] || bits[7] != (id.count_ones() & 1 != 0) || id >= 60 {
        return Err(format!("invalid frame marker: {bits:?}"));
    }
    Ok(id)
}

#[derive(Default)]
pub(super) struct Progress {
    pub(super) last: Option<u8>,
}

impl Progress {
    pub(super) fn observe(&mut self, id: u8, elapsed: Duration) -> Result<bool, String> {
        if let Some(last) = self.last {
            if id == last {
                return Ok(false);
            }
            if id < last {
                return Err(format!("video frame moved backwards: {last} -> {id}"));
            }
        }
        let pts = FRAME_PERIOD * u32::from(id);
        if pts.abs_diff(elapsed) > CLOCK_TOLERANCE {
            return Err(format!(
                "frame {id} has PTS {pts:?} at playback time {elapsed:?}"
            ));
        }
        self.last = Some(id);
        Ok(true)
    }

    pub(super) fn reached(&self, elapsed: Duration) -> bool {
        self.last
            .is_some_and(|last| FRAME_PERIOD * u32::from(last) + CLOCK_TOLERANCE >= elapsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_rejects_missing_sync_or_wrong_parity() {
        let white = [255; 4];
        let black = [0, 0, 0, 255];
        assert_eq!(
            decode([white, white, black, black, black, black, black, white]),
            Ok(1)
        );
        assert!(decode([black; STRIPES]).is_err());
        assert!(decode([white, white, black, black, black, black, black, black]).is_err());
    }

    #[test]
    fn repeated_pixels_never_count_as_progress() {
        let mut progress = Progress::default();
        assert!(progress.observe(0, Duration::ZERO).unwrap());
        for tick in 1..=20 {
            assert!(!progress.observe(0, FRAME_PERIOD * tick).unwrap());
        }
        assert!(!progress.reached(Duration::from_secs(1)));
    }

    #[test]
    fn forward_frames_allow_drops_but_reject_wrong_clock_or_order() {
        let mut progress = Progress::default();
        assert!(progress.observe(1, FRAME_PERIOD).unwrap());
        assert!(progress.observe(4, FRAME_PERIOD * 4).unwrap());
        assert!(progress.observe(3, FRAME_PERIOD * 5).is_err());
        assert!(progress.observe(30, FRAME_PERIOD * 6).is_err());
        assert!(progress.observe(5, FRAME_PERIOD * 20).is_err());
    }
}
