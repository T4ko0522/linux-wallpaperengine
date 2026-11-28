use gpui_kit::{
    App, Context, Entity, Focusable, FontWeight, Hsla, Render, Rgba, Subscription, Window,
    component::{
        Disableable, IconName, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        color_picker::{ColorPicker, ColorPickerState},
        label::Label,
        switch::Switch,
    },
    div,
    prelude::*,
    px, rgb,
};
use wallpaperengine_app::daemon::playback::settings_directory;

use crate::{
    Library, controller,
    material_theme::MaterialTheme,
    theme_preferences::{Appearance, ThemePreferences},
};

pub(super) fn open(window: &mut Window, cx: &mut App, library: Entity<Library>) {
    library.update(cx, |library, cx| {
        library.update_login(cx, || {
            controller::autostart()
                .map_err(|error| format!("Could not load Start at login. {error}"))
        });
    });
    let theme = *cx.global::<MaterialTheme>();
    let preferences = theme.preferences;
    let editor = cx.new(|cx| {
        let picker =
            cx.new(|cx| ColorPickerState::new(window, cx).default_value(rgb(preferences.seed)));
        let picker_changes = cx.observe(&picker, |_, _, cx| cx.notify());
        let login_changes = cx.observe(&library, |_, _, cx| cx.notify());
        SettingsDialog {
            library,
            picker,
            _picker_changes: picker_changes,
            _login_changes: login_changes,
            appearance: preferences.appearance,
            error: None,
        }
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title("Settings")
            .width(px(400.))
            .bg(theme.surface_container_high)
            .overlay_closable(false)
            .child(editor.clone())
    });
}

struct SettingsDialog {
    library: Entity<Library>,
    picker: Entity<ColorPickerState>,
    _picker_changes: Subscription,
    _login_changes: Subscription,
    appearance: Appearance,
    error: Option<String>,
}

fn rgb_seed(color: Hsla) -> u32 {
    let Rgba { r, g, b, .. } = color.into();
    let to_byte = |channel: f32| (channel * 255.).round() as u8;
    u32::from_be_bytes([0, to_byte(r), to_byte(g), to_byte(b)])
}

impl SettingsDialog {
    fn save_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(color) = self.picker.read(cx).value() else {
            return;
        };
        let preferences = ThemePreferences {
            seed: rgb_seed(color),
            appearance: self.appearance,
        };
        if let Err(error) = settings_directory().and_then(|path| preferences.save_to(&path)) {
            self.error = Some(format!("Could not save the theme. {error}"));
            cx.notify();
            return;
        }
        MaterialTheme::apply(preferences, cx);
        window.close_dialog(cx);
    }
}

impl Render for SettingsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = *cx.global::<MaterialTheme>();
        let seed = self
            .picker
            .read(cx)
            .value()
            .map_or(colors.preferences.seed, rgb_seed);
        let picker_focused = self.picker.focus_handle(cx).is_focused(window);
        let login = &self.library.read(cx).login;
        let login_switch = Switch::new("autostart")
            .accessibility_label("Start at login")
            .checked(login.value.unwrap_or_default())
            .disabled(login.pending || login.value.is_none());
        let login_error = login.error.clone();
        let login_switch = login_switch.on_change(cx.listener(|this, enabled: &bool, _, cx| {
            let enabled = *enabled;
            this.library.update(cx, |library, cx| {
                library.update_login(cx, move || {
                    controller::set_autostart(enabled)
                        .map_err(|error| format!("Could not save Start at login. {error}"))
                });
            });
        }));
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(Label::new("Start at login"))
                    .child(login_switch),
            )
            .when_some(login_error, |panel, error| {
                panel.child(Label::new(error).text_color(colors.error))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_4()
                    .border_t_1()
                    .border_color(colors.outline_variant)
                    .child(Label::new("Appearance").font_weight(FontWeight::MEDIUM))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .size_4()
                                    .rounded_full()
                                    .border_1()
                                    .border_color(colors.outline_variant)
                                    .bg(rgb(seed)),
                            )
                            .child(
                                ColorPicker::new(&self.picker)
                                    .small()
                                    .icon(IconName::ChevronDown)
                                    .label(format!("#{seed:06X}"))
                                    .accessibility_label(format!("Theme color #{seed:06X}"))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(12.))
                                    .border_1()
                                    .border_color(if picker_focused {
                                        colors.primary
                                    } else {
                                        colors.outline_variant
                                    })
                                    .featured_colors(
                                        [
                                            ThemePreferences::default().seed,
                                            0x3f64ae,
                                            0x7b58ad,
                                            0xb95343,
                                        ]
                                        .into_iter()
                                        .map(|seed| rgb(seed).into())
                                        .collect(),
                                    ),
                            ),
                    ),
            )
            .child(div().flex().gap_2().children(
                [(Appearance::Light, "Light"), (Appearance::Dark, "Dark")].map(|(mode, label)| {
                    let selected = self.appearance == mode;
                    Button::new(label)
                        .small()
                        .rounded(px(16.))
                        .label(label)
                        .toggled(selected)
                        .when(selected, |button| button.secondary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.appearance = mode;
                            cx.notify();
                        }))
                }),
            ))
            .when_some(self.error.clone(), |panel, error| {
                panel.child(Label::new(error).text_color(colors.error))
            })
            .child(
                div().flex().justify_end().pt_2().child(
                    Button::new("save-theme")
                        .primary()
                        .rounded(px(20.))
                        .label("Save theme")
                        .on_click(cx.listener(|this, _, window, cx| this.save_theme(window, cx))),
                ),
            )
    }
}
