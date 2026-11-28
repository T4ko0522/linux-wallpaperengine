use std::{num::NonZeroU32, path::PathBuf, str::FromStr};

use gpui_kit::{
    App, Context, Div, Entity, FontWeight, Hsla, PathPromptOptions, Render, Rgba, Subscription,
    Window,
    component::{
        Disableable, IconName, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        color_picker::{ColorPicker, ColorPickerState},
        input::{Input, InputState},
        switch::Switch,
    },
    div,
    prelude::*,
    px, rgb,
};
use wallpaperengine_app::daemon::playback::settings_directory;
use wallpaperengine_protocol::{
    Dimensions, PlaylistName, Position, PropertyName, RawProperty, WindowGeometry,
};

use crate::{
    Library, button, controller,
    material_theme::MaterialTheme,
    playback_preferences::{DisplayMode, PlaybackPreferences},
    settings_playback::{PlaybackControls, PlaybackSection},
    theme_preferences::{Appearance, ThemePreferences},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    General,
    Appearance,
    Displays,
    Presentation,
    Rendering,
    Fullscreen,
    Audio,
    Input,
    Properties,
}

impl Section {
    const ALL: [Self; 9] = [
        Self::General,
        Self::Appearance,
        Self::Displays,
        Self::Presentation,
        Self::Rendering,
        Self::Fullscreen,
        Self::Audio,
        Self::Input,
        Self::Properties,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Displays => "Wallpaper & displays",
            Self::Presentation => "Screen layout",
            Self::Rendering => "Rendering",
            Self::Fullscreen => "Fullscreen behavior",
            Self::Audio => "Audio",
            Self::Input => "Input & effects",
            Self::Properties => "Wallpaper properties",
        }
    }
}

pub(super) fn open(window: &mut Window, cx: &mut App, library: Entity<Library>) {
    library.update(cx, |library, cx| {
        library.update_login(cx, || {
            controller::autostart()
                .map_err(|error| format!("Could not load Start at login. {error}"))
        });
    });
    let theme = *cx.global::<MaterialTheme>();
    let editor = cx.new(|cx| SettingsDialog::new(library, theme.preferences, window, cx));
    editor.update(cx, |dialog, cx| dialog.load_playlists(cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title("Settings")
            .width(px(920.))
            .margin_top(px(24.))
            .rounded(px(24.))
            .bg(theme.surface_container_high)
            .overlay_closable(false)
            .child(editor.clone())
    });
}

pub(crate) struct SettingsDialog {
    library: Entity<Library>,
    section: Section,
    pub(crate) draft: PlaybackPreferences,
    pub(crate) error: Option<String>,
    controls: PlaybackControls,
    saved_fade_ms: Option<u64>,
    picker: Entity<ColorPickerState>,
    appearance: Appearance,
    source: Entity<InputState>,
    raw_property: Entity<InputState>,
    geometry: GeometryFields,
    playlists: Vec<PlaylistName>,
    playlist_error: Option<String>,
    source_pending: bool,
    property_pending: bool,
    property_status: Option<&'static str>,
    _picker_updates: Subscription,
    _library_updates: Subscription,
}

struct GeometryFields {
    width: Entity<InputState>,
    height: Entity<InputState>,
    x: Entity<InputState>,
    y: Entity<InputState>,
    positioned: bool,
}

impl GeometryFields {
    fn new(geometry: WindowGeometry, window: &mut Window, cx: &mut App) -> Self {
        let position = geometry.position.unwrap_or(Position { x: 0, y: 0 });
        Self {
            width: field(window, cx, "1280", geometry.size.width.to_string()),
            height: field(window, cx, "720", geometry.size.height.to_string()),
            x: field(window, cx, "0", position.x.to_string()),
            y: field(window, cx, "0", position.y.to_string()),
            positioned: geometry.position.is_some(),
        }
    }

    fn read(&self, cx: &App) -> Result<WindowGeometry, String> {
        fn number<T: FromStr>(
            input: &Entity<InputState>,
            label: &str,
            cx: &App,
        ) -> Result<T, String> {
            input
                .read(cx)
                .value()
                .trim()
                .parse()
                .map_err(|_| format!("Enter a valid {label}."))
        }
        Ok(WindowGeometry {
            size: Dimensions {
                width: number::<NonZeroU32>(&self.width, "width greater than zero", cx)?,
                height: number::<NonZeroU32>(&self.height, "height greater than zero", cx)?,
            },
            position: if self.positioned {
                Some(Position {
                    x: number(&self.x, "X position", cx)?,
                    y: number(&self.y, "Y position", cx)?,
                })
            } else {
                None
            },
        })
    }
}

fn field(
    window: &mut Window,
    cx: &mut App,
    placeholder: &'static str,
    value: String,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(value)
    })
}

fn rgb_seed(color: Hsla) -> u32 {
    let Rgba { r, g, b, .. } = color.into();
    let to_byte = |channel: f32| (channel * 255.).round() as u8;
    u32::from_be_bytes([0, to_byte(r), to_byte(g), to_byte(b)])
}

fn raw_property(text: &str) -> Result<RawProperty, String> {
    let (name, value) = text
        .split_once('=')
        .ok_or("Enter a property as NAME=VALUE.")?;
    Ok(RawProperty {
        name: PropertyName::new(name.trim()).map_err(|error| error.to_string())?,
        value: value.to_owned(),
    })
}

impl SettingsDialog {
    fn new(
        library: Entity<Library>,
        theme: ThemePreferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = library.read(cx).playback_preferences.clone();
        let fade_ms = controller::crossfade_ms();
        let saved_fade_ms = fade_ms.as_ref().ok().copied();
        let error = fade_ms
            .err()
            .map(|error| format!("Could not load crossfade duration. {error}"));
        let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(rgb(theme.seed)));
        Self {
            _picker_updates: cx.observe(&picker, |_, _, cx| cx.notify()),
            _library_updates: cx.observe(&library, |_, _, cx| cx.notify()),
            geometry: GeometryFields::new(draft.window, window, cx),
            controls: PlaybackControls::new(&draft, saved_fade_ms, window, cx),
            saved_fade_ms,
            source: field(window, cx, "Workshop ID or folder path", String::new()),
            raw_property: field(window, cx, "NAME=VALUE", String::new()),
            library,
            section: Section::General,
            draft,
            picker,
            appearance: theme.appearance,
            error,
            playlists: Vec::new(),
            playlist_error: None,
            source_pending: false,
            property_pending: false,
            property_status: None,
        }
    }

    fn load_playlists(&mut self, cx: &mut Context<Self>) {
        let work = cx.background_spawn(async { controller::list_playlists() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(playlists) => this.playlists = playlists,
                    Err(error) => this.playlist_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_source(&mut self, input: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.source_pending {
            return;
        }
        let work = cx.background_spawn(async move {
            controller::Project::open_source(&input).map_err(|error| error.to_string())
        });
        self.source_pending = true;
        self.error = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.source_pending = false;
                match result {
                    Ok(project) => {
                        this.draft.playlist = None;
                        this.library.update(cx, |library, cx| {
                            library.add_and_select(project, window, cx)
                        });
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose wallpaper folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = match path.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next().map(PathBuf::into_os_string),
                Ok(Err(error)) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.error = Some(error.to_string());
                        cx.notify();
                    });
                    return;
                }
                _ => None,
            };
            if let Some(path) = result {
                let _ = this.update_in(cx, |this, window, cx| match path.into_string() {
                    Ok(path) => this.select_source(path, window, cx),
                    Err(_) => {
                        this.error = Some("Wallpaper paths must be valid UTF-8.".into());
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn save(&mut self, apply: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = self.save_preferences(apply, window, cx) {
            self.error = Some(error);
            cx.notify();
        } else {
            window.close_dialog(cx);
        }
    }

    fn save_preferences(
        &mut self,
        apply: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut preferences = self.draft.clone();
        self.controls.validate(&mut preferences, cx)?;
        let fade_ms = self
            .saved_fade_ms
            .map(|_| self.controls.crossfade_ms(cx))
            .transpose()?;
        if preferences.mode == DisplayMode::Window {
            preferences.window = self.geometry.read(cx)?;
        }
        let directory = settings_directory().map_err(|error| error.to_string())?;
        let current_theme = cx.global::<MaterialTheme>().preferences;
        let theme = ThemePreferences {
            seed: self
                .picker
                .read(cx)
                .value()
                .map_or(current_theme.seed, rgb_seed),
            appearance: self.appearance,
        };
        preferences
            .save_to(&directory)
            .map_err(|error| format!("Could not save playback settings. {error}"))?;
        if let Some(fade_ms) = fade_ms.filter(|value| Some(*value) != self.saved_fade_ms) {
            controller::set_crossfade_ms(fade_ms)
                .map_err(|error| format!("Could not save crossfade duration. {error}"))?;
            self.saved_fade_ms = Some(fade_ms);
        }
        if preferences != self.library.read(cx).playback_preferences {
            self.library.update(cx, |library, cx| {
                library.playback_preferences = preferences;
                library.preview(window, cx);
                cx.notify();
            });
        }
        if theme != current_theme {
            theme
                .save_to(&directory)
                .map_err(|error| format!("Could not save the theme. {error}"))?;
            MaterialTheme::apply(theme, cx);
        }
        if apply {
            self.library
                .update(cx, |library, cx| library.apply_playback(None, cx));
        }
        Ok(())
    }

    fn edit_property(&mut self, live: bool, window: &mut Window, cx: &mut Context<Self>) {
        let result = (|| {
            let property = raw_property(self.raw_property.read(cx).value().as_ref())?;
            if live {
                let output = self.library.read(cx).output.as_ref();
                let targets = self.draft.desktop_targets(output)?;
                self.property_pending = true;
                let work =
                    cx.background_spawn(async move { controller::set_property(targets, property) });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |this, cx| {
                        this.property_pending = false;
                        match result {
                            Ok(()) => {
                                this.property_status = Some("Applied to the running wallpaper.")
                            }
                            Err(error) => this.error = Some(error),
                        }
                        cx.notify();
                    });
                })
                .detach();
            } else {
                self.library.update(cx, |library, cx| {
                    library.edit(property.name, property.value, window, cx)
                });
                self.property_status = None;
            }
            Ok::<(), String>(())
        })();
        self.error = result.err();
        cx.notify();
    }

    fn general(&self, cx: &mut Context<Self>) -> Div {
        let colors = *cx.global::<MaterialTheme>();
        let login = &self.library.read(cx).login;
        let toggle = Switch::new("autostart")
            .accessibility_label("Start at login")
            .checked(login.value.unwrap_or_default())
            .disabled(login.pending || login.value.is_none());
        let error = login.error.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row("Start at login").child(toggle.on_change(cx.listener(
                |this, enabled: &bool, _, cx| {
                    let enabled = *enabled;
                    this.library.update(cx, |library, cx| {
                        library.update_login(cx, move || {
                            controller::set_autostart(enabled)
                                .map_err(|error| format!("Could not save Start at login. {error}"))
                        });
                    });
                },
            ))))
            .when_some(error, |panel, error| {
                panel.child(div().text_sm().text_color(colors.error).child(error))
            })
    }

    fn appearance(&self, cx: &mut Context<Self>) -> Div {
        let colors = *cx.global::<MaterialTheme>();
        let seed = self
            .picker
            .read(cx)
            .value()
            .map_or(colors.preferences.seed, rgb_seed);
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                row("Theme color").child(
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
                                .accessibility_label("Theme color")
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
            .child(row("Color mode").child(div().flex().gap_2().children(
                [(Appearance::Light, "Light"), (Appearance::Dark, "Dark")].map(|(mode, label)| {
                    choice(label, label, self.appearance == mode).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.appearance = mode;
                            cx.notify();
                        },
                    ))
                }),
            )))
    }

    fn displays(&self, cx: &mut Context<Self>) -> Div {
        let colors = *cx.global::<MaterialTheme>();
        let library = self.library.read(cx);
        let title = library
            .selected
            .as_ref()
            .map_or("No wallpaper selected", |project| project.title.as_str())
            .to_owned();
        let outputs = library.outputs.clone();
        let mut playlists = self.playlists.clone();
        if let Some(selected) = &self.draft.playlist
            && !playlists.contains(selected)
        {
            playlists.push(selected.clone());
        }
        let mut options = div().flex().flex_wrap().gap_2().child(
            choice(
                "use-wallpaper",
                "Selected wallpaper",
                self.draft.playlist.is_none(),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.draft.playlist = None;
                cx.notify();
            })),
        );
        for (index, playlist) in playlists.into_iter().enumerate() {
            options = options.child(
                choice(
                    ("playlist", index),
                    playlist.as_str().to_owned(),
                    self.draft.playlist.as_ref() == Some(&playlist),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.draft.playlist = Some(playlist.clone());
                    cx.notify();
                })),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        row("Selected wallpaper").child(
                            div()
                                .text_sm()
                                .text_color(colors.on_surface_variant)
                                .child(title),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Input::new(&self.source)
                                    .small()
                                    .aria_label("Workshop ID or folder path")
                                    .flex_1()
                                    .min_w(px(140.)),
                            )
                            .child(
                                button("select-source", "Select")
                                    .disabled(self.source_pending)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.select_source(
                                            this.source.read(cx).value().to_string(),
                                            window,
                                            cx,
                                        )
                                    })),
                            )
                            .child(
                                button("browse-source", "Browse")
                                    .disabled(self.source_pending)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.choose_folder(window, cx)
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child("Playlist")
                    .child(options)
                    .when_some(self.playlist_error.clone(), |panel, error| {
                        panel.child(div().text_sm().text_color(colors.error).child(error))
                    })
                    .when(
                        self.playlists.is_empty() && self.playlist_error.is_none(),
                        |panel| {
                            panel.child(
                                div()
                                    .text_sm()
                                    .text_color(colors.on_surface_variant)
                                    .child("No Steam playlists found."),
                            )
                        },
                    ),
            )
            .child(
                div().flex().flex_col().gap_2().child("Display mode").child(
                    div().flex().flex_wrap().gap_2().children(
                        [
                            (DisplayMode::Single, "Single display"),
                            (DisplayMode::Span, "Span displays"),
                            (DisplayMode::Window, "Window"),
                        ]
                        .map(|(mode, label)| {
                            choice(label, label, self.draft.mode == mode).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.draft.mode = mode;
                                    cx.notify();
                                },
                            ))
                        }),
                    ),
                ),
            )
            .child(match self.draft.mode {
                DisplayMode::Window => self.window_geometry(cx),
                mode => {
                    let mut switches = div().flex().flex_wrap().gap_2();
                    if mode == DisplayMode::Single {
                        switches = switches.child(
                            choice("automatic-output", "Automatic", self.draft.output.is_none())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.draft.output = None;
                                    cx.notify();
                                })),
                        );
                    }
                    for (index, output) in outputs.into_iter().enumerate() {
                        let selected = match mode {
                            DisplayMode::Single => self.draft.output.as_ref() == Some(&output),
                            _ => self.draft.span_outputs.contains(&output),
                        };
                        switches = switches.child(
                            choice(
                                ("select-display", index),
                                output.as_str().to_owned(),
                                selected,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if mode == DisplayMode::Single {
                                        this.draft.output = Some(output.clone());
                                    } else if let Some(index) = this
                                        .draft
                                        .span_outputs
                                        .iter()
                                        .position(|entry| entry == &output)
                                    {
                                        this.draft.span_outputs.remove(index);
                                    } else {
                                        this.draft.span_outputs.push(output.clone());
                                    }
                                    cx.notify();
                                },
                            )),
                        );
                    }
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            row(if mode == DisplayMode::Span {
                                "Span outputs"
                            } else {
                                "Display"
                            })
                            .child(
                                button("settings-refresh-displays", "Refresh").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.library.update(cx, |library, cx| library.refresh(cx))
                                    }),
                                ),
                            ),
                        )
                        .child(switches)
                        .when(mode == DisplayMode::Span, |panel| {
                            panel.child(
                                div()
                                    .text_sm()
                                    .text_color(colors.on_surface_variant)
                                    .child("Select at least two displays."),
                            )
                        })
                }
            })
    }

    fn window_geometry(&self, cx: &mut Context<Self>) -> Div {
        let numeric_field = |label: &'static str, value: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(72.))
                .gap_1()
                .text_sm()
                .child(label)
                .child(Input::new(value).small().aria_label(label))
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(numeric_field("Width", &self.geometry.width))
                    .child(numeric_field("Height", &self.geometry.height)),
            )
            .child(
                row("Set window position").child(
                    Switch::new("position-window")
                        .checked(self.geometry.positioned)
                        .accessibility_label("Set window position")
                        .on_change(cx.listener(|this, enabled: &bool, _, cx| {
                            this.geometry.positioned = *enabled;
                            cx.notify();
                        })),
                ),
            )
            .when(self.geometry.positioned, |panel| {
                panel.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(numeric_field("X position", &self.geometry.x))
                        .child(numeric_field("Y position", &self.geometry.y)),
                )
            })
    }

    fn properties(&self, cx: &mut Context<Self>) -> Div {
        let colors = *cx.global::<MaterialTheme>();
        let library = self.library.read(cx);
        let selected = library.selected.is_some();
        let preview_error = library.error.clone();
        let list = self.library.update(cx, |library, cx| {
            library.properties(true, cx).into_any_element()
        });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child("Property override")
                    .child(
                        Input::new(&self.raw_property)
                            .small()
                            .aria_label("Property NAME=VALUE"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                button("set-preview-property", "Use in preview")
                                    .disabled(!selected || self.property_pending)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.edit_property(false, window, cx)
                                    })),
                            )
                            .child(
                                button("set-live-property", "Apply to running wallpaper")
                                    .disabled(
                                        self.draft.mode == DisplayMode::Window
                                            || self.property_pending,
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.property_status = None;
                                        this.edit_property(true, window, cx);
                                    })),
                            ),
                    )
                    .when_some(self.property_status, |panel, status| {
                        panel.child(
                            div()
                                .text_sm()
                                .text_color(colors.on_surface_variant)
                                .child(status),
                        )
                    })
                    .when_some(preview_error.filter(|_| selected), |panel, error| {
                        panel.child(div().text_sm().text_color(colors.error).child(error))
                    }),
            )
            .child(
                div()
                    .pt_3()
                    .border_t_1()
                    .border_color(colors.outline_variant)
                    .child(if selected {
                        list
                    } else {
                        div()
                            .text_sm()
                            .text_color(colors.on_surface_variant)
                            .child("Select a wallpaper to view its properties.")
                            .into_any_element()
                    }),
            )
    }
}

fn row(label: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_2()
        .child(label)
}

fn choice(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<gpui_kit::SharedString>,
    active: bool,
) -> Button {
    button(id, label)
        .toggled(active)
        .when(active, |button| button.secondary())
}

impl Render for SettingsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = *cx.global::<MaterialTheme>();
        let body_height = (f32::from(window.viewport_size().height) - 148.).clamp(280., 600.);
        let section = self.section;
        let desktop_behavior = if self.draft.mode == DisplayMode::Window {
            match section {
                Section::Presentation => Some("The Wayland layer applies to desktop playback."),
                Section::Fullscreen => Some("Fullscreen rules apply to desktop playback."),
                Section::Audio => Some("Automatic mute applies to desktop playback."),
                Section::Input => Some("Mouse input applies to desktop playback."),
                _ => None,
            }
        } else {
            None
        };
        let panel = match section {
            Section::General => self.general(cx),
            Section::Appearance => self.appearance(cx),
            Section::Displays => self.displays(cx),
            Section::Properties => self.properties(cx),
            Section::Presentation => {
                self.controls
                    .render(PlaybackSection::Presentation, &self.draft, cx)
            }
            Section::Rendering => self
                .controls
                .render(PlaybackSection::Rendering, &self.draft, cx),
            Section::Fullscreen => {
                self.controls
                    .render(PlaybackSection::Fullscreen, &self.draft, cx)
            }
            Section::Audio => self
                .controls
                .render(PlaybackSection::Audio, &self.draft, cx),
            Section::Input => self
                .controls
                .render(PlaybackSection::Input, &self.draft, cx),
        };
        let library = self.library.read(cx);
        let can_apply =
            !library.busy && (library.selected.is_some() || self.draft.playlist.is_some());

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .h(px(body_height))
                    .min_h(px(0.))
                    .gap_3()
                    .child(
                        div()
                            .id("settings-navigation")
                            .flex_none()
                            .w(px(172.))
                            .h_full()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_2()
                            .rounded(px(16.))
                            .bg(colors.surface_container)
                            .children(Section::ALL.map(|item| {
                                let selected = item == section;
                                Button::new(item.title())
                                    .small()
                                    .w_full()
                                    .justify_start()
                                    .rounded(px(12.))
                                    .label(item.title())
                                    .ghost()
                                    .toggled(selected)
                                    .when(selected, |button| button.secondary())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.section = item;
                                        cx.notify();
                                    }))
                            })),
                    )
                    .child(
                        div()
                            .id(("settings-page", section as usize))
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .p_4()
                            .rounded(px(16.))
                            .bg(colors.surface_container_lowest)
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(section.title()),
                            )
                            .when_some(desktop_behavior, |pane, text| {
                                pane.child(
                                    div()
                                        .text_sm()
                                        .text_color(colors.on_surface_variant)
                                        .child(text),
                                )
                            })
                            .child(panel),
                    ),
            )
            .when_some(self.error.clone(), |settings, error| {
                settings.child(div().text_sm().text_color(colors.error).child(error))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("cancel-settings", "Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        button("save-settings", "Save")
                            .disabled(self.source_pending)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save(false, window, cx)),
                            ),
                    )
                    .child(
                        button("apply-settings", "Save and apply")
                            .primary()
                            .disabled(!can_apply || self.source_pending)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save(true, window, cx)),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::raw_property;

    #[test]
    fn property_input_preserves_the_entire_value_after_the_first_equals() {
        let property = raw_property(" caption = a=b ").unwrap();
        assert_eq!(property.name.as_str(), "caption");
        assert_eq!(property.value, " a=b ");
        assert_eq!(raw_property("caption=").unwrap().value, "");
        assert!(raw_property("=missing-name").is_err());
        assert!(raw_property("caption").is_err());
    }
}
