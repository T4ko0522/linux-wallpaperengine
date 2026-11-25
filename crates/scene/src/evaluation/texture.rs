/// Select the TEX frame using the renderable's cycle and the bound texture's
/// frame durations. Exact frame boundaries retain the preceding frame.
pub fn select_texture_animation_frame(
    time: f64,
    cycle_durations: &[f32],
    frame_durations: &[f32],
) -> Option<u32> {
    if !time.is_finite()
        || cycle_durations
            .iter()
            .chain(frame_durations)
            .any(|duration| !duration.is_finite())
    {
        return None;
    }
    let duration = cycle_durations
        .iter()
        .map(|duration| f64::from(*duration))
        .sum::<f64>();
    if !duration.is_finite() {
        return None;
    }
    let mut remaining = time % duration;
    frame_durations
        .iter()
        .position(|duration| {
            remaining -= f64::from(*duration);
            remaining.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
        })
        .and_then(|index| u32::try_from(index).ok())
}
