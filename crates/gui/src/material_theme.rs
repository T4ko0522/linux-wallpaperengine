use gpui_kit::{
    App, Global, Hsla,
    component::{Theme, ThemeMode},
    px, rgb,
};
use material_colors::{
    color::Argb,
    dynamic_color::{DynamicScheme, Variant},
};

use crate::theme_preferences::{Appearance, ThemePreferences};

#[derive(Clone, Copy)]
pub(crate) struct MaterialTheme {
    pub(crate) preferences: ThemePreferences,
    pub(crate) surface: Hsla,
    pub(crate) surface_container: Hsla,
    pub(crate) surface_container_lowest: Hsla,
    pub(crate) surface_container_high: Hsla,
    pub(crate) on_surface: Hsla,
    pub(crate) on_surface_variant: Hsla,
    pub(crate) primary: Hsla,
    pub(crate) primary_container: Hsla,
    pub(crate) on_primary_container: Hsla,
    pub(crate) outline_variant: Hsla,
    pub(crate) error: Hsla,
}

impl Global for MaterialTheme {}

fn color(argb: Argb) -> Hsla {
    rgb((u32::from(argb.red) << 16) | (u32::from(argb.green) << 8) | u32::from(argb.blue)).into()
}

fn scheme(preferences: ThemePreferences) -> DynamicScheme {
    DynamicScheme::by_variant(
        Argb::from_u32(0xff000000 | preferences.seed),
        &Variant::TonalSpot,
        preferences.appearance == Appearance::Dark,
        Some(0.0),
    )
}

impl MaterialTheme {
    fn from_scheme(preferences: ThemePreferences, scheme: &DynamicScheme) -> Self {
        Self {
            preferences,
            surface: color(scheme.surface()),
            surface_container: color(scheme.surface_container()),
            surface_container_lowest: color(scheme.surface_container_lowest()),
            surface_container_high: color(scheme.surface_container_high()),
            on_surface: color(scheme.on_surface()),
            on_surface_variant: color(scheme.on_surface_variant()),
            primary: color(scheme.primary()),
            primary_container: color(scheme.primary_container()),
            on_primary_container: color(scheme.on_primary_container()),
            outline_variant: color(scheme.outline_variant()),
            error: color(scheme.error()),
        }
    }

    pub(crate) fn apply(preferences: ThemePreferences, cx: &mut App) {
        let dark = preferences.appearance == Appearance::Dark;
        let scheme = scheme(preferences);
        let palette = Self::from_scheme(preferences, &scheme);
        let on_primary = color(scheme.on_primary());
        let secondary_container = color(scheme.secondary_container());
        let on_secondary_container = color(scheme.on_secondary_container());
        let outline = color(scheme.outline());
        let highest = color(scheme.surface_container_highest());
        let on_error = color(scheme.on_error());
        Theme::change(
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            None,
            cx,
        );
        Theme::update(cx, |theme| {
            theme.radius = px(12.);
            theme.radius_lg = px(24.);
            theme.background = palette.surface;
            theme.foreground = palette.on_surface;
            theme.border = palette.outline_variant;
            theme.window_border = palette.outline_variant;
            theme.primary = palette.primary;
            theme.primary_foreground = on_primary;
            theme.primary_hover = palette.primary.blend(on_primary.opacity(0.08));
            theme.primary_active = palette.primary.blend(on_primary.opacity(0.12));
            theme.secondary = secondary_container;
            theme.secondary_foreground = on_secondary_container;
            theme.secondary_hover = secondary_container.blend(on_secondary_container.opacity(0.08));
            theme.secondary_active =
                secondary_container.blend(on_secondary_container.opacity(0.12));
            theme.accent = secondary_container;
            theme.accent_foreground = on_secondary_container;
            theme.button = palette.surface_container_high;
            theme.button_foreground = palette.on_surface;
            theme.button_hover = palette
                .surface_container_high
                .blend(palette.on_surface.opacity(0.08));
            theme.button_active = palette
                .surface_container_high
                .blend(palette.on_surface.opacity(0.12));
            theme.button_primary = theme.primary;
            theme.button_primary_foreground = on_primary;
            theme.button_primary_hover = theme.primary_hover;
            theme.button_primary_active = theme.primary_active;
            theme.button_secondary = secondary_container;
            theme.button_secondary_foreground = on_secondary_container;
            theme.button_secondary_hover = theme.secondary_hover;
            theme.button_secondary_active = theme.secondary_active;
            theme.muted = highest;
            theme.muted_foreground = palette.on_surface_variant;
            theme.input = outline;
            theme.caret = palette.primary;
            theme.ring = palette.primary;
            theme.selection = palette.primary_container;
            theme.popover = palette.surface_container_high;
            theme.popover_foreground = palette.on_surface;
            theme.switch = outline;
            theme.switch_thumb = on_primary;
            theme.slider_bar = palette.primary;
            theme.slider_thumb = palette.primary;
            theme.scrollbar = palette.surface.opacity(0.0);
            theme.scrollbar_thumb = outline.opacity(0.6);
            theme.scrollbar_thumb_hover = outline;
            theme.tab = palette.surface_container;
            theme.tab_foreground = palette.on_surface_variant;
            theme.tab_active = secondary_container;
            theme.tab_active_foreground = on_secondary_container;
            theme.tab_bar = palette.surface_container;
            theme.tab_bar_segmented = highest;
            theme.danger = palette.error;
            theme.danger_foreground = on_error;
            theme.danger_hover = palette.error.blend(on_error.opacity(0.08));
            theme.danger_active = palette.error.blend(on_error.opacity(0.12));
            theme.button_danger = theme.danger;
            theme.button_danger_foreground = on_error;
            theme.button_danger_hover = theme.danger_hover;
            theme.button_danger_active = theme.danger_active;
        });
        cx.set_global(palette);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Rgba;

    fn palette(seed: u32, appearance: Appearance) -> MaterialTheme {
        let preferences = ThemePreferences { seed, appearance };
        let scheme = scheme(preferences);
        MaterialTheme::from_scheme(preferences, &scheme)
    }

    fn luminance(color: Hsla) -> f64 {
        let color = Rgba::from(color);
        let linear = |channel: f32| {
            let channel = f64::from(channel);
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    fn contrast(first: Hsla, second: Hsla) -> f64 {
        let first = luminance(first);
        let second = luminance(second);
        (first.max(second) + 0.05) / (first.min(second) + 0.05)
    }

    #[test]
    fn changing_seed_updates_accent_and_container_colors() {
        let teal = palette(0x008577, Appearance::Dark);
        let purple = palette(0x6750a4, Appearance::Dark);
        assert_ne!(teal.primary, purple.primary);
        assert_ne!(teal.primary_container, purple.primary_container);
        assert_ne!(teal.surface_container, purple.surface_container);
    }

    #[test]
    fn light_and_dark_appearances_have_readable_surface_and_action_colors() {
        for seed in [
            0x000000, 0xffffff, 0xff0000, 0x00ff00, 0x0000ff, 0x008577, 0x6750a4,
        ] {
            let light = palette(seed, Appearance::Light);
            let dark = palette(seed, Appearance::Dark);
            assert!(luminance(light.surface) > luminance(dark.surface));
            for palette in [light, dark] {
                assert!(contrast(palette.on_surface, palette.surface) >= 4.5);
                assert!(contrast(palette.on_surface, palette.surface_container_high) >= 4.5);
                assert!(contrast(palette.on_surface_variant, palette.surface) >= 4.5);
                assert!(contrast(palette.on_primary_container, palette.primary_container) >= 4.5);
                assert!(contrast(palette.primary, palette.surface) >= 4.5);
                let on_primary = color(scheme(palette.preferences).on_primary());
                assert!(contrast(on_primary, palette.primary) >= 4.5);
            }
        }
    }
}
