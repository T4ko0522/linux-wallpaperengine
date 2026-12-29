use gpui_kit::{
    App, Context, Div, Entity, IntoElement, PathPromptOptions, SharedString, Window,
    component::{
        Disableable, IndexPath, Sizable,
        button::Button,
        input::{Input, InputState, NumberInput, Textarea, TextareaState},
        label::Label,
        select::{SearchableVec, Select, SelectItem, SelectState},
        switch::Switch,
    },
    div,
    prelude::*,
    px,
};
use wallpaperengine_app::render::scene_backend::SceneCatalog;
use wallpaperengine_protocol::{
    Clamp, FilePath, FrameRate, HardwareDecoder, Layer, LowVramPolicy, Scaling, VideoDecodeSize,
    Volume, WebRenderScale,
};

use crate::{
    material_theme::MaterialTheme,
    playback_preferences::{DisplayMode, PlaybackPreferences},
    settings_dialog::SettingsDialog,
};

pub(crate) const SCALING_CHOICES: [(Scaling, &str); 4] = [
    (Scaling::Default, "Default"),
    (Scaling::Fit, "Fit"),
    (Scaling::Fill, "Fill"),
    (Scaling::Stretch, "Stretch"),
];

#[derive(Clone, Copy)]
pub(crate) enum PlaybackSection {
    Presentation,
    Rendering,
    Fullscreen,
    Audio,
    Input,
}

#[derive(Clone)]
struct OptionItem<T> {
    value: T,
    title: &'static str,
}

impl<T: Copy + PartialEq> SelectItem for OptionItem<T> {
    type Value = T;

    fn title(&self) -> SharedString {
        self.title.into()
    }

    fn value(&self) -> &T {
        &self.value
    }
}

type Choice<T> = Entity<SelectState<SearchableVec<OptionItem<T>>>>;

struct LowVramControls {
    suspend_below_mib: Entity<InputState>,
    suspend_after_secs: Entity<InputState>,
    resume_at_mib: Entity<InputState>,
    resume_after_secs: Entity<InputState>,
}

impl LowVramControls {
    fn new(policy: LowVramPolicy, window: &mut Window, cx: &mut App) -> Self {
        let mut input = |value| number(value, 1., f64::from(u32::MAX), window, cx);
        Self {
            suspend_below_mib: input(policy.suspend_below_mib),
            suspend_after_secs: input(policy.suspend_after_secs),
            resume_at_mib: input(policy.resume_at_mib),
            resume_after_secs: input(policy.resume_after_secs),
        }
    }

    fn read(&self, cx: &App) -> Result<LowVramPolicy, String> {
        let read = |input: &Entity<InputState>| {
            input.read(cx).value().trim().parse::<u32>().map_err(|_| {
                "VRAM thresholds and delays must be positive whole numbers.".to_owned()
            })
        };
        let policy = LowVramPolicy {
            enabled: true,
            suspend_below_mib: read(&self.suspend_below_mib)?,
            suspend_after_secs: read(&self.suspend_after_secs)?,
            resume_at_mib: read(&self.resume_at_mib)?,
            resume_after_secs: read(&self.resume_after_secs)?,
        };
        policy.validate().map_err(|error| error.to_string())?;
        Ok(policy)
    }

    fn render(&self, draft: &PlaybackPreferences, cx: &mut Context<SettingsDialog>) -> Div {
        let enabled = draft.playback.low_vram.enabled;
        let desktop = draft.mode != DisplayMode::Window;
        div()
            .flex()
            .flex_col()
            .child(toggle(
                "Suspend on low VRAM",
                enabled,
                desktop,
                cx,
                |draft, checked| draft.playback.low_vram.enabled = checked,
            ))
            .when(desktop && enabled, |panel| {
                panel.children(
                    [
                        ("Suspend below (MiB free)", &self.suspend_below_mib),
                        ("Suspend delay (seconds)", &self.suspend_after_secs),
                        ("Resume at or above (MiB free)", &self.resume_at_mib),
                        ("Resume delay (seconds)", &self.resume_after_secs),
                    ]
                    .map(|(label, input)| row(label, numeric(input, label))),
                )
            })
    }
}

pub(crate) struct PlaybackControls {
    scaling: Choice<Scaling>,
    clamp: Choice<Clamp>,
    layer: Choice<Layer>,
    fade_ms: Entity<InputState>,
    fade_ms_available: bool,
    fps: Entity<InputState>,
    web_scale: Entity<InputState>,
    decoder: Choice<HardwareDecoder>,
    video_decode_size: Choice<VideoDecodeSize>,
    low_vram: LowVramControls,
    ignore_app_ids: Entity<TextareaState>,
    volume: Entity<InputState>,
    audio_processing: Choice<Option<bool>>,
}

impl PlaybackControls {
    pub(crate) fn new(
        draft: &PlaybackPreferences,
        fade_ms: Option<u64>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        Self {
            scaling: choice(SCALING_CHOICES, draft.presentation.scaling, window, cx),
            clamp: choice(
                [
                    (Clamp::Clamp, "Clamp"),
                    (Clamp::Border, "Border"),
                    (Clamp::Repeat, "Repeat"),
                ],
                draft.presentation.clamp,
                window,
                cx,
            ),
            layer: choice(
                [
                    (Layer::Background, "Background"),
                    (Layer::Bottom, "Bottom"),
                    (Layer::Top, "Top"),
                    (Layer::Overlay, "Overlay"),
                ],
                draft.playback.layer,
                window,
                cx,
            ),
            fade_ms: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(fade_ms.map(|value| value.to_string()).unwrap_or_default())
                    .placeholder("Unavailable")
            }),
            fade_ms_available: fade_ms.is_some(),
            fps: number(
                draft.playback.fps.get(),
                1.,
                f64::from(SceneCatalog::MAX_PRODUCT_FPS),
                window,
                cx,
            ),
            web_scale: number(draft.playback.web_render_scale.get(), 1., 100., window, cx),
            decoder: choice(
                [
                    (HardwareDecoder::Auto, "Automatic"),
                    (HardwareDecoder::NvdecCopy, "NVIDIA NVDEC (copy)"),
                    (HardwareDecoder::No, "Disabled"),
                ],
                draft.playback.hwdec,
                window,
                cx,
            ),
            video_decode_size: choice(
                [
                    (VideoDecodeSize::Original, "Original"),
                    (VideoDecodeSize::Output, "Match output"),
                ],
                draft.playback.video_decode_size,
                window,
                cx,
            ),
            low_vram: LowVramControls::new(draft.playback.low_vram, window, cx),
            ignore_app_ids: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .default_value(draft.playback.fullscreen_pause_ignore_app_ids.join("\n"))
                    .placeholder("One app ID or substring per line")
            }),
            volume: number(draft.playback.volume.get(), 0., 128., window, cx),
            audio_processing: choice(
                [
                    (None, "Automatic"),
                    (Some(true), "Enabled"),
                    (Some(false), "Disabled"),
                ],
                draft.audio_processing,
                window,
                cx,
            ),
        }
    }

    pub(crate) fn crossfade_ms(&self, cx: &App) -> Result<u64, String> {
        self.fade_ms
            .read(cx)
            .value()
            .trim()
            .parse::<u64>()
            .map_err(|_| "Crossfade duration must be a whole number from 0 to 18446744073709551615 milliseconds.".to_owned())
    }

    pub(crate) fn validate(&self, draft: &mut PlaybackPreferences, cx: &App) -> Result<(), String> {
        let fps = self
            .fps
            .read(cx)
            .value()
            .trim()
            .parse()
            .ok()
            .and_then(|value| FrameRate::new(value).ok())
            .filter(|value| value.get() <= SceneCatalog::MAX_PRODUCT_FPS)
            .ok_or_else(|| {
                format!(
                    "Frame rate limit must be a whole number from 1 to {}.",
                    SceneCatalog::MAX_PRODUCT_FPS
                )
            })?;
        let web_scale = self
            .web_scale
            .read(cx)
            .value()
            .trim()
            .parse()
            .ok()
            .and_then(|value| WebRenderScale::new(value).ok())
            .ok_or_else(|| "Web render scale must be a whole number from 1 to 100.".to_owned())?;
        let volume = self
            .volume
            .read(cx)
            .value()
            .trim()
            .parse()
            .ok()
            .and_then(|value| Volume::new(value).ok())
            .ok_or_else(|| "Volume must be a whole number from 0 to 128.".to_owned())?;
        let ignored = ignored_app_ids(&self.ignore_app_ids.read(cx).value())?;

        if draft.playback.low_vram.enabled && draft.mode != DisplayMode::Window {
            draft.playback.low_vram = self.low_vram.read(cx)?;
        }
        draft.playback.fps = fps;
        draft.playback.web_render_scale = web_scale;
        draft.playback.volume = volume;
        draft.playback.fullscreen_pause_ignore_app_ids = ignored;
        if let Some(scaling) = self.scaling.read(cx).selected_value() {
            draft.presentation.scaling = *scaling;
        }
        if let Some(clamp) = self.clamp.read(cx).selected_value() {
            draft.presentation.clamp = *clamp;
        }
        if let Some(layer) = self.layer.read(cx).selected_value() {
            draft.playback.layer = *layer;
        }
        if let Some(decoder) = self.decoder.read(cx).selected_value() {
            draft.playback.hwdec = *decoder;
        }
        if let Some(size) = self.video_decode_size.read(cx).selected_value() {
            draft.playback.video_decode_size = *size;
        }
        if let Some(audio_processing) = self.audio_processing.read(cx).selected_value() {
            draft.audio_processing = *audio_processing;
            if let Some(enabled) = audio_processing {
                draft.playback.audio_processing = *enabled;
            }
        }
        Ok(())
    }

    pub(crate) fn render(
        &self,
        section: PlaybackSection,
        draft: &PlaybackPreferences,
        cx: &mut Context<SettingsDialog>,
    ) -> Div {
        let colors = *cx.global::<MaterialTheme>();
        let playback = &draft.playback;
        let settings = div().flex().flex_col();
        match section {
            PlaybackSection::Presentation => settings
                .child(row("Scaling", dropdown(&self.scaling, "Scaling")))
                .child(row("Edge handling", dropdown(&self.clamp, "Edge handling")))
                .child(row("Wayland layer", dropdown(&self.layer, "Wayland layer")))
                .child(row(
                    "Crossfade duration (ms)",
                    Input::new(&self.fade_ms)
                        .small()
                        .w(px(177.))
                        .max_w_full()
                        .disabled(!self.fade_ms_available)
                        .aria_label("Crossfade duration in milliseconds"),
                )),
            PlaybackSection::Rendering => settings
                .child(toggle(
                    "Limit rendering to 15 FPS after 10 minutes of inactivity",
                    playback.idle_fps_limit,
                    true,
                    cx,
                    |draft, checked| {
                        draft.playback.idle_fps_limit = checked;
                    },
                ))
                .child(row(
                    "Frame rate limit (FPS)",
                    numeric(&self.fps, "Frame rate limit"),
                ))
                .child(row(
                    "Web render scale (%)",
                    numeric(&self.web_scale, "Web render scale"),
                ))
                .child(row(
                    "Hardware decoding",
                    dropdown(&self.decoder, "Hardware decoding"),
                ))
                .child(row(
                    "Video decode size",
                    dropdown(&self.video_decode_size, "Video decode size")
                        .disabled(draft.mode == DisplayMode::Window),
                ))
                .child(toggle(
                    "Limit Scene buffers to output size",
                    playback.limit_scene_buffers,
                    true,
                    cx,
                    |draft, checked| {
                        draft.playback.limit_scene_buffers = checked;
                    },
                ))
                .child(assets(draft, colors, cx))
                .child(self.low_vram.render(draft, cx)),
            PlaybackSection::Fullscreen => settings
                .child(toggle(
                    "Pause while fullscreen",
                    playback.pause_on_fullscreen,
                    true,
                    cx,
                    |draft, checked| {
                        draft.playback.pause_on_fullscreen = checked;
                    },
                ))
                .child(toggle(
                    "Only pause for the active fullscreen app",
                    playback.fullscreen_pause_only_active,
                    playback.pause_on_fullscreen,
                    cx,
                    |draft, checked| {
                        draft.playback.fullscreen_pause_only_active = checked;
                    },
                ))
                .child(toggle(
                    "Pause only on affected outputs",
                    playback.fullscreen_pause_per_output,
                    playback.pause_on_fullscreen,
                    cx,
                    |draft, checked| {
                        draft.playback.fullscreen_pause_per_output = checked;
                    },
                ))
                .child(toggle(
                    "Release resources while fullscreen",
                    playback.fullscreen_release_resources,
                    playback.pause_on_fullscreen,
                    cx,
                    |draft, checked| {
                        draft.playback.fullscreen_release_resources = checked;
                    },
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .px_4()
                        .py_3()
                        .child(Label::new("Fullscreen app IDs to ignore"))
                        .child(
                            Textarea::new(&self.ignore_app_ids)
                                .h(px(76.))
                                .w_full()
                                .aria_label("Fullscreen app IDs to ignore")
                                .disabled(!playback.pause_on_fullscreen),
                        ),
                ),
            PlaybackSection::Audio => settings
                .child(toggle(
                    "Mute wallpaper",
                    !playback.audio_enabled,
                    true,
                    cx,
                    |draft, checked| {
                        draft.playback.audio_enabled = !checked;
                    },
                ))
                .child(row(
                    "Volume (0–128)",
                    numeric(&self.volume, "Volume").disabled(!playback.audio_enabled),
                ))
                .child(toggle(
                    "Mute when other apps play audio",
                    playback.automute,
                    playback.audio_enabled,
                    cx,
                    |draft, checked| {
                        draft.playback.automute = checked;
                    },
                ))
                .child(row(
                    "Audio processing",
                    dropdown(&self.audio_processing, "Audio processing"),
                )),
            PlaybackSection::Input => settings
                .child(toggle(
                    "Mouse trails",
                    playback.mouse_trails_enabled,
                    true,
                    cx,
                    |draft, checked| {
                        draft.playback.mouse_trails_enabled = checked;
                    },
                ))
                .child(toggle(
                    "Mouse input",
                    playback.mouse_enabled,
                    true,
                    cx,
                    |draft, checked| {
                        draft.playback.mouse_enabled = checked;
                    },
                ))
                .child(toggle(
                    "Parallax",
                    playback.parallax_enabled,
                    true,
                    cx,
                    |draft, checked| {
                        draft.playback.parallax_enabled = checked;
                    },
                ))
                .child(toggle(
                    "Particles",
                    playback.particles_enabled,
                    true,
                    cx,
                    |draft, checked| {
                        draft.playback.particles_enabled = checked;
                    },
                )),
        }
    }
}

fn choice<T: Copy + PartialEq + 'static>(
    options: impl IntoIterator<Item = (T, &'static str)>,
    current: T,
    window: &mut Window,
    cx: &mut App,
) -> Choice<T> {
    let items = options
        .into_iter()
        .map(|(value, title)| OptionItem { value, title })
        .collect::<Vec<_>>();
    let selected = items
        .iter()
        .position(|item| item.value == current)
        .map(IndexPath::new);
    cx.new(|cx| SelectState::new(SearchableVec::new(items), selected, window, cx))
}

fn dropdown<T: Copy + PartialEq + 'static>(
    state: &Choice<T>,
    label: &'static str,
) -> Select<SearchableVec<OptionItem<T>>> {
    Select::new(state)
        .small()
        .w(px(177.))
        .max_w_full()
        .accessibility_label(label)
}

fn number(
    value: impl ToString,
    min: f64,
    max: f64,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(value.to_string())
            .min(min)
            .max(max)
    })
}

fn numeric(state: &Entity<InputState>, label: &'static str) -> NumberInput {
    NumberInput::new(state)
        .small()
        .w(px(132.))
        .max_w_full()
        .accessibility_label(label)
}

fn row(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_x_4()
        .gap_y_2()
        .px_4()
        .py_3()
        .child(div().flex_1().min_w(px(120.)).child(Label::new(label)))
        .child(control)
}

fn toggle(
    label: &'static str,
    checked: bool,
    enabled: bool,
    cx: &mut Context<SettingsDialog>,
    update: impl Fn(&mut PlaybackPreferences, bool) + 'static,
) -> Div {
    row(
        label,
        Switch::new(label)
            .small()
            .checked(checked)
            .disabled(!enabled)
            .accessibility_label(label)
            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                update(&mut this.draft, *checked);
                this.error = None;
                cx.notify();
            })),
    )
}

fn assets(
    draft: &PlaybackPreferences,
    colors: MaterialTheme,
    cx: &mut Context<SettingsDialog>,
) -> Div {
    let path = draft
        .assets_override
        .as_ref()
        .map_or("Steam default", FilePath::as_str)
        .to_owned();
    let actions = div()
        .flex()
        .flex_wrap()
        .gap_2()
        .child(
            Button::new("choose-assets-folder")
                .small()
                .label("Choose folder")
                .on_click(cx.listener(|_, _, window, cx| {
                    let request = cx.prompt_for_paths(PathPromptOptions {
                        files: false,
                        directories: true,
                        multiple: false,
                        prompt: Some("Choose assets folder".into()),
                    });
                    cx.spawn_in(window, async move |editor, cx| {
                        let selection = match request.await {
                            Ok(Ok(Some(paths))) => paths.into_iter().next().map(|path| {
                                let text = path.to_str().ok_or_else(|| {
                                    "The assets folder path is not UTF-8.".to_owned()
                                })?;
                                FilePath::new(text).map_err(|error| error.to_string())
                            }),
                            Ok(Err(error)) => {
                                Some(Err(format!("Could not choose an assets folder. {error}")))
                            }
                            _ => None,
                        };
                        if let Some(selection) = selection {
                            let _ = editor.update_in(cx, |editor, _, cx| {
                                match selection {
                                    Ok(path) => {
                                        editor.draft.assets_override = Some(path);
                                        editor.error = None;
                                    }
                                    Err(error) => editor.error = Some(error),
                                }
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                })),
        )
        .when(draft.assets_override.is_some(), |actions| {
            actions.child(
                Button::new("reset-assets-folder")
                    .small()
                    .label("Use default")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.draft.assets_override = None;
                        this.error = None;
                        cx.notify();
                    })),
            )
        });

    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_4()
        .py_3()
        .child(Label::new("Assets folder"))
        .child(
            div()
                .min_w(px(0.))
                .text_sm()
                .text_color(colors.on_surface_variant)
                .child(path),
        )
        .child(actions)
}

fn ignored_app_ids(text: &str) -> Result<Vec<String>, String> {
    if text.contains('\0') || text.len() > wallpaperengine_protocol::MAX_BODY_BYTES {
        return Err("The fullscreen app ID list is invalid or too long.".into());
    }
    Ok(text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::ignored_app_ids;

    #[test]
    fn fullscreen_filter_keeps_one_pattern_per_line() {
        assert_eq!(
            ignored_app_ids(" game.one \n\n  \napp,variant\r\nother app").unwrap(),
            [" game.one ", "app,variant", "other app"]
        );
        assert!(ignored_app_ids("game\0app").is_err());
    }
}
