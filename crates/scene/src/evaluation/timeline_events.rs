//! Select contiguous ranges from a prepared timeline event table.

use legacy_scene::raw::{FAILED, INVALID_ARGUMENT, OK, TimelineEventCursor, TimelineEventRange};
use std::slice;

/// Select due timeline events for the current elapsed time.
/// On failure, the cursor and written count stay unchanged. The range buffer
/// is only usable on success.
///
/// # Safety
/// `due_frames` points to `event_count` initialized, sorted frame numbers and
/// `ranges` is writable for `capacity` entries. Either array pointer may be
/// null for an empty array. `cursor` points to an initialized cursor and
/// `written` is writable. The arrays and remaining arguments must be
/// disjoint and valid for the call.
pub unsafe extern "C" fn select_timeline_events(
    mode: u32,
    fps: u32,
    length: u32,
    time: f32,
    due_frames: *const u64,
    event_count: usize,
    cursor: *mut TimelineEventCursor,
    ranges: *mut TimelineEventRange,
    capacity: usize,
    written: *mut usize,
) -> i32 {
    let repeats = mode != 0;
    if mode > 2
        || fps == 0
        || (repeats && length == 0)
        || !time.is_finite()
        || cursor.is_null()
        || written.is_null()
        || (event_count > 0 && due_frames.is_null())
        || (capacity > 0 && ranges.is_null())
        || event_count > isize::MAX as usize / size_of::<u64>()
        || capacity > isize::MAX as usize / size_of::<TimelineEventRange>()
    {
        return INVALID_ARGUMENT;
    }
    // The caller provides initialized cursor and frame data for this call.
    let (mut cycle, mut next) = unsafe { ((*cursor).cycle, (*cursor).next) };
    if !cycle.is_finite() || cycle < 0.0 || cycle.fract() != 0.0 || next > event_count {
        return INVALID_ARGUMENT;
    }
    let due_frames = if event_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(due_frames, event_count) }
    };
    let mirror = mode == 2;
    let fps = f64::from(fps);
    let cycle_frames = f64::from(length) * if mirror { 2.0 } else { 1.0 };
    let duration = cycle_frames / fps;
    let elapsed = f64::from(time);
    // Avoid rounding an entire future cycle onto the current tick when
    // the clock can no longer distinguish adjacent cycles.
    let round_to_clock = !repeats
        || time <= 0.0
        // For a positive finite value, the next bit pattern is the next tick.
        || f64::from(f32::from_bits(time.to_bits() + 1)) - elapsed < duration;
    if repeats && !due_frames.is_empty() && elapsed > (cycle + 8.0) * duration {
        // After a long suspension, deliver from the immediately prior cycle.
        cycle = (elapsed / duration).floor() - 1.0;
        next = 0;
    }

    let mut count = 0;
    while next < due_frames.len() {
        if mirror && cycle > 0.0 {
            // The preceding return leg has already delivered the first frame.
            next += due_frames[next..].partition_point(|&frame| frame == 0);
        }
        let first = next;
        let cycle_start = cycle * cycle_frames;
        next += due_frames[first..].partition_point(|&frame| {
            let due = (cycle_start + frame as f64) / fps;
            if round_to_clock {
                due as f32 <= time
            } else {
                due <= elapsed
            }
        });
        if next == first {
            break;
        }
        if count == capacity {
            return FAILED;
        }
        unsafe {
            ranges.add(count).write(TimelineEventRange {
                cycle,
                first,
                count: next - first,
            });
        }
        count += 1;
        if !repeats || next < due_frames.len() || cycle + 1.0 == cycle {
            break;
        }
        cycle += 1.0;
        next = 0;
    }
    unsafe {
        cursor.write(TimelineEventCursor { cycle, next });
        written.write(count);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(
        mode: u32,
        time: f32,
        due_frames: &[u64],
        cursor: &mut TimelineEventCursor,
    ) -> Vec<(f64, usize, usize)> {
        let mut ranges = [const {
            TimelineEventRange {
                cycle: 0.0,
                first: 0,
                count: 0,
            }
        }; 10];
        let mut written = 0;
        let length = if mode == 2 { 5 } else { 10 };
        let status = unsafe {
            select_timeline_events(
                mode,
                10,
                length,
                time,
                due_frames.as_ptr(),
                due_frames.len(),
                cursor,
                ranges.as_mut_ptr(),
                ranges.len(),
                &mut written,
            )
        };
        assert_eq!(status, OK);
        ranges[..written]
            .iter()
            .map(|range| (range.cycle, range.first, range.count))
            .collect()
    }

    #[test]
    fn selects_coincident_events_at_the_rounded_clock_instant() {
        let frames = [1_u64, 17, 17, 25];
        let mut cursor = TimelineEventCursor {
            cycle: 0.0,
            next: 1,
        };
        let mut range = TimelineEventRange {
            cycle: 0.0,
            first: 0,
            count: 0,
        };
        let mut written = 0;
        let status = unsafe {
            select_timeline_events(
                0,
                30,
                90,
                (17.0_f64 / 30.0) as f32,
                frames.as_ptr(),
                frames.len(),
                &mut cursor,
                &mut range,
                1,
                &mut written,
            )
        };
        assert_eq!(status, legacy_scene::raw::OK);
        assert_eq!(written, 1);
        assert_eq!((range.cycle, range.first, range.count), (0.0, 1, 2));
        assert_eq!((cursor.cycle, cursor.next), (0.0, 3));
    }

    #[test]
    fn loop_selects_terminal_event_before_the_next_cycles_first_event() {
        let frames = [0, 5, 10];
        let mut cursor = TimelineEventCursor {
            cycle: 0.0,
            next: 2,
        };
        assert_eq!(
            select(1, 1.0, &frames, &mut cursor),
            [(0.0, 2, 1), (1.0, 0, 1)]
        );
        assert_eq!((cursor.cycle, cursor.next), (1.0, 1));
        assert!(select(1, 0.5, &frames, &mut cursor).is_empty());
        assert!(select(1, 1.0, &frames, &mut cursor).is_empty());
        assert_eq!(select(1, 1.5, &frames, &mut cursor), [(1.0, 1, 1)]);
    }

    #[test]
    fn mirror_does_not_repeat_the_first_frame_delivered_on_the_return_leg() {
        // Forward 0, 2, 2, 5, then reverse 2, 2, 0.
        let frames = [0, 2, 2, 5, 8, 8, 10];
        let mut cursor = TimelineEventCursor {
            cycle: 0.0,
            next: 0,
        };
        assert_eq!(select(2, 0.5, &frames, &mut cursor), [(0.0, 0, 4)]);
        assert_eq!(select(2, 1.0, &frames, &mut cursor), [(0.0, 4, 3)]);
        assert_eq!((cursor.cycle, cursor.next), (1.0, 1));
        assert_eq!(select(2, 1.2, &frames, &mut cursor), [(1.0, 1, 2)]);
    }

    #[test]
    fn long_jump_selects_the_prior_cycle_and_due_events_in_the_current_cycle() {
        let frames = [0, 5, 10];
        let mut cursor = TimelineEventCursor {
            cycle: 0.0,
            next: 1,
        };
        assert_eq!(
            select(1, 100.25, &frames, &mut cursor),
            [(99.0, 0, 3), (100.0, 0, 1)]
        );
        assert_eq!((cursor.cycle, cursor.next), (100.0, 1));
    }

    #[test]
    fn exact_catch_up_threshold_fits_nine_ranges() {
        let frames = [0, 10];
        let mut cursor = TimelineEventCursor {
            cycle: 0.0,
            next: 0,
        };
        let ranges = select(1, 8.0, &frames, &mut cursor);
        assert_eq!(ranges.len(), 9);
        assert_eq!(ranges[0], (0.0, 0, 2));
        assert_eq!(ranges[8], (8.0, 0, 1));
    }

    #[test]
    fn coarse_clock_does_not_queue_future_cycles_when_rounding_collapses_them() {
        let frames = [0_u64, 1];
        let mut cursor = TimelineEventCursor {
            cycle: 0.0,
            next: 0,
        };
        let mut ranges = [const {
            TimelineEventRange {
                cycle: 0.0,
                first: 0,
                count: 0,
            }
        }; 10];
        let mut written = 0;
        let status = unsafe {
            select_timeline_events(
                1,
                10_000,
                1,
                1_000_000.0,
                frames.as_ptr(),
                frames.len(),
                &mut cursor,
                ranges.as_mut_ptr(),
                ranges.len(),
                &mut written,
            )
        };
        assert_eq!(status, OK);
        assert_eq!(written, 2);
        assert_eq!(
            (ranges[0].cycle, ranges[0].first, ranges[0].count),
            (9_999_999_999.0, 0, 2)
        );
        assert_eq!(
            (ranges[1].cycle, ranges[1].first, ranges[1].count),
            (10_000_000_000.0, 0, 1)
        );
        assert_eq!((cursor.cycle, cursor.next), (10_000_000_000.0, 1));
    }

    #[test]
    fn insufficient_range_storage_preserves_cursor_and_written_count() {
        let frames = [0, 10];
        let mut cursor = TimelineEventCursor {
            cycle: 0.0,
            next: 1,
        };
        let mut range = TimelineEventRange {
            cycle: 0.0,
            first: 0,
            count: 0,
        };
        let mut written = 99;
        let status = unsafe {
            select_timeline_events(
                1,
                10,
                10,
                1.0,
                frames.as_ptr(),
                frames.len(),
                &mut cursor,
                &mut range,
                1,
                &mut written,
            )
        };
        assert_eq!(status, FAILED);
        assert_eq!((cursor.cycle, cursor.next), (0.0, 1));
        assert_eq!(written, 99);
    }
}
