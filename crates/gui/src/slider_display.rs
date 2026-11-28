pub(crate) fn slider_display(value: f64) -> String {
    // The daemon widens scene slider values from f32 before sending them.
    let slider_value = value as f32;
    if f64::from(slider_value) != value {
        return value.to_string();
    }
    let magnitude = slider_value.abs();
    if magnitude != 0. && !(0.000001..1_000_000_000.).contains(&magnitude) {
        format!("{slider_value:e}")
    } else {
        slider_value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::slider_display;

    #[test]
    fn displays_the_original_slider_precision() {
        assert_eq!(slider_display(f64::from(1.2_f32)), "1.2");
        assert_eq!(slider_display(f64::from(0.1_f32)), "0.1");
        assert_eq!(slider_display(f64::from(-0.4_f32)), "-0.4");
        assert_eq!(slider_display(1150.0), "1150");
        assert_eq!(slider_display(f64::from(0.000001_f32)), "0.000001");
    }

    #[test]
    fn uses_compact_notation_for_very_small_slider_values() {
        assert_eq!(slider_display(f64::from(1e-25_f32)), "1e-25");
    }

    #[test]
    fn preserves_values_with_higher_precision() {
        assert_eq!(slider_display(1.00000001), "1.00000001");
    }
}
