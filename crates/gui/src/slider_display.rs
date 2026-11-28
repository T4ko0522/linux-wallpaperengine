use wallpaperengine_scene::input::parse_slider_override;

pub(crate) fn slider_display(value: f64) -> String {
    let rounded = format!("{value:.2}");
    let trimmed = rounded.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" { "0" } else { trimmed }.to_owned()
}

pub(crate) fn slider_edit_value(value: f64) -> String {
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

pub(crate) fn slider_input(input: &str, (min, max): (f64, f64)) -> Option<&str> {
    let input = input.trim();
    // Direct entry requires a complete number. Use the renderer's conversion
    // for the value and for errors such as underflow.
    input.parse::<f64>().ok()?;
    let value = f64::from(parse_slider_override(input).ok()?);
    (min..=max).contains(&value).then_some(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_only_the_readout_to_two_decimal_places() {
        let value = f64::from(0.080000095_f32);
        assert_eq!(slider_display(value), "0.08");
        assert_eq!(slider_edit_value(value), "0.080000095");
        assert_eq!(slider_display(-0.416), "-0.42");
        assert_eq!(slider_display(1.2), "1.2");
        assert_eq!(slider_display(0.0), "0");
        assert_eq!(slider_display(-0.001), "0");
        assert_eq!(slider_display(1150.0), "1150");
    }

    #[test]
    fn validates_full_input_against_the_scene_slider_range() {
        let bounds = (f64::from(-0.1_f32), f64::from(0.1_f32));
        assert_eq!(slider_input(" -0.1 ", bounds), Some("-0.1"));
        assert_eq!(slider_input("0.080000095", bounds), Some("0.080000095"));
        for invalid in [
            "", "0.11", "-0.2", "NaN", "inf", "1e100", "1e-100", "0.08px",
        ] {
            assert_eq!(slider_input(invalid, bounds), None);
        }
    }

    #[test]
    fn uses_compact_notation_for_very_small_slider_values() {
        assert_eq!(slider_edit_value(f64::from(1e-25_f32)), "1e-25");
    }

    #[test]
    fn preserves_values_with_higher_precision() {
        assert_eq!(slider_edit_value(1.00000001), "1.00000001");
    }
}
