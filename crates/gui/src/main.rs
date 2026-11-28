mod controller;
mod icons;
mod material_theme;
mod property_label;
mod property_presentation;
mod settings_dialog;
mod theme_preferences;

use controller::{Catalog, Preview, Project, THUMBNAIL_CORNER_RATIO};
use gpui_kit::{
    Bounds, Context, Div, ElementId, FontWeight, Hsla, ObjectFit, PathPromptOptions, Render,
    RenderImage, SharedString, Stateful, Task, Window, WindowBounds, WindowOptions,
    component::{
        Disableable, IconName, Sizable,
        button::{Button, ButtonVariants},
        switch::Switch,
    },
    div, img,
    prelude::*,
    px, size, uniform_list,
};
use material_theme::MaterialTheme;
use property_label::PropertyLabel;
use std::{num::NonZeroU32, sync::Arc, time::Duration};
use theme_preferences::ThemePreferences;
use wallpaperengine_app::daemon::playback::settings_directory;
use wallpaperengine_protocol::{
    Dimensions, OutputId, PropertyConstraints, PropertyDefinition, PropertyName, PropertyValue,
    RawProperty,
};

const GALLERY_PADDING: f32 = 24.;
const GALLERY_GAP: f32 = 16.;
const GALLERY_MIN_CARD_WIDTH: f32 = 216.;
const INSPECTOR_PADDING: f32 = 20.;

struct Gallery {
    columns: usize,
    card_width: f32,
}

impl Gallery {
    fn new(width: f32, inspecting: bool) -> Self {
        let reserved = if inspecting {
            inspector_width(width)
        } else {
            0.
        };
        let width = (width - reserved - 2. * GALLERY_PADDING).max(1.);
        let columns =
            (((width + GALLERY_GAP) / (GALLERY_MIN_CARD_WIDTH + GALLERY_GAP)) as usize).max(1);
        let card_width = ((width - (columns - 1) as f32 * GALLERY_GAP) / columns as f32).floor();
        Self {
            columns,
            card_width,
        }
    }
}

fn inspector_width(width: f32) -> f32 {
    (width * 0.34).clamp(264., 344.)
}

fn preview_width(inspector_width: f32) -> f32 {
    inspector_width - 2. * INSPECTOR_PADDING
}

#[derive(Default)]
struct LoginSetting {
    value: Option<bool>,
    pending: bool,
    error: Option<String>,
}

struct InspectorProperty {
    definition: PropertyDefinition,
    label: PropertyLabel,
}

impl From<PropertyDefinition> for InspectorProperty {
    fn from(mut definition: PropertyDefinition) -> Self {
        let mut label = PropertyLabel::parse(&definition.label);
        if definition.label.is_empty()
            || (!matches!(
                definition.constraints,
                PropertyConstraints::Label {} | PropertyConstraints::Text {}
            ) && label.plain_text().trim().is_empty())
        {
            label = PropertyLabel::parse(definition.name.as_str());
        }
        if let PropertyConstraints::Combo { options } = &mut definition.constraints {
            for option in options {
                let text = PropertyLabel::parse(&option.label).plain_text();
                option.label = if text.trim().is_empty() {
                    option.key.clone()
                } else {
                    text
                };
            }
        }
        Self { definition, label }
    }
}

#[derive(Default)]
struct Library {
    projects: Vec<Project>,
    selected: Option<Project>,
    outputs: Vec<OutputId>,
    output: Option<OutputId>,
    login: LoginSetting,
    busy: bool,
    error: Option<String>,
    properties: Vec<InspectorProperty>,
    edits: Vec<RawProperty>,
    preview: Option<Task<()>>,
    image: Option<Arc<RenderImage>>,
}

impl Library {
    fn load_catalog(&mut self, result: Result<Catalog, String>) {
        let Catalog {
            mut projects,
            outputs,
        } = match result {
            Ok(catalog) => catalog,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        for project in self.projects.drain(..) {
            if !projects
                .iter()
                .any(|candidate| candidate.path == project.path)
            {
                projects.push(project);
            }
        }
        controller::sort_projects(&mut projects);
        self.projects = projects;
        self.output = self
            .output
            .take()
            .filter(|id| outputs.contains(id))
            .or_else(|| outputs.first().cloned());
        self.outputs = outputs;
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let work = cx.background_spawn(async { controller::discover() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.load_catalog(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open wallpaper folder".into()),
        });
        let background = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = match path.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => {
                        background
                            .spawn(async move {
                                Project::open(&path).map_err(|error| error.to_string())
                            })
                            .await
                    }
                    None => return,
                },
                Ok(Err(error)) => Err(error.to_string()),
                _ => return,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(project) => {
                        if !this.projects.iter().any(|item| item.path == project.path) {
                            this.projects.push(project.clone());
                            controller::sort_projects(&mut this.projects);
                        }
                        this.select(project, window, cx);
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select(&mut self, project: Project, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(image) = self.image.take() {
            let _ = window.drop_image(image);
        }
        self.selected = Some(project);
        self.edits.clear();
        self.properties.clear();
        self.preview(window, cx);
    }

    fn close_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview.take();
        if let Some(image) = self.image.take() {
            let _ = window.drop_image(image);
        }
        self.selected = None;
        self.error = None;
        cx.notify();
    }

    fn edit(&mut self, name: PropertyName, value: String, window: &Window, cx: &mut Context<Self>) {
        self.edits.retain(|property| property.name != name);
        self.edits.push(RawProperty { name, value });
        self.preview(window, cx);
    }

    fn preview(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(project) = self.selected.clone() else {
            return;
        };
        self.error = None;
        let raw = self.edits.clone();
        let wallpaper = project.wallpaper(raw.clone());
        let size = preview_size(f32::from(window.viewport_size().width));
        let executor = cx.background_executor().clone();
        self.preview = Some(cx.spawn_in(window, async move |this, cx| {
            let properties = executor
                .spawn(async move {
                    project
                        .properties(raw)
                        .map(|properties| {
                            properties
                                .into_iter()
                                .map(InspectorProperty::from)
                                .collect()
                        })
                        .map_err(|error| error.to_string())
                })
                .await;
            if this
                .update_in(cx, |this, _, cx| {
                    match properties {
                        Ok(properties) => this.properties = properties,
                        Err(error) => this.error = Some(error),
                    }
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            let open =
                executor
                    .spawn(async move {
                        Preview::open(wallpaper, size).map_err(|error| error.to_string())
                    })
                    .await;
            let mut preview = match open {
                Ok(preview) => preview,
                Err(error) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.error = Some(error);
                        cx.notify();
                    });
                    return;
                }
            };

            loop {
                executor.timer(Duration::from_millis(65)).await;
                let Ok(size) = this.update_in(cx, |_, window, _| {
                    preview_size(f32::from(window.viewport_size().width))
                }) else {
                    break;
                };
                let (next, frame) = executor
                    .spawn(async move {
                        let result = preview
                            .resize(size)
                            .and_then(|()| preview.frame())
                            .map_err(|error| error.to_string());
                        (preview, result)
                    })
                    .await;
                preview = next;
                let failed = frame.is_err();
                let update = this.update_in(cx, |this, window, cx| {
                    match frame {
                        Ok(Some(image)) => {
                            if let Some(old) = this.image.replace(image) {
                                let _ = window.drop_image(old);
                            }
                        }
                        Ok(None) => return,
                        Err(error) => this.error = Some(error),
                    }
                    cx.notify();
                });
                if update.is_err() || failed {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn update_login(
        &mut self,
        cx: &mut Context<Self>,
        operation: impl FnOnce() -> Result<bool, String> + Send + 'static,
    ) {
        if self.login.pending {
            return;
        }
        self.login.pending = true;
        self.login.error = None;
        let work = cx.background_spawn(async { operation() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.login.pending = false;
                match result {
                    Ok(value) => this.login.value = Some(value),
                    Err(error) => this.login.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn action(
        &mut self,
        cx: &mut Context<Self>,
        execute: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let work = cx.background_spawn(async { execute() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                if let Err(error) = result {
                    this.error = Some(error);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn properties(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let outline = cx.global::<MaterialTheme>().outline_variant;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(self.properties.iter().enumerate().map(|(index, item)| {
                let property = &item.definition;
                let name = &property.name;
                let mut row = div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .flex_wrap()
                    .gap_3()
                    .child(item.label.element(outline).flex_1());
                match (&property.constraints, &property.current) {
                    (_, Some(PropertyValue::Bool { value })) => {
                        let name = name.clone();
                        row = row.child(
                            Switch::new(("property-bool", index))
                                .small()
                                .checked(*value)
                                .accessibility_label(item.label.plain_text())
                                .on_change(cx.listener(move |this, checked: &bool, window, cx| {
                                    this.edit(name.clone(), checked.to_string(), window, cx)
                                })),
                        );
                    }
                    (
                        PropertyConstraints::Combo { options },
                        Some(PropertyValue::Text { value }),
                    ) => {
                        let selected = options.iter().position(|option| option.key == *value);
                        if !options.is_empty() {
                            let next = &options[selected.map_or(0, |i| (i + 1) % options.len())];
                            let next = next.key.clone();
                            let label =
                                selected.map_or(value.clone(), |i| options[i].label.clone());
                            let name = name.clone();
                            row = row.child(button(("property-combo", index), label).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.edit(name.clone(), next.clone(), window, cx)
                                }),
                            ));
                        }
                    }
                    (
                        PropertyConstraints::Slider { min, max, step },
                        Some(PropertyValue::Number { value }),
                    ) => {
                        let down = (value.get() - step.get()).max(min.get()).to_string();
                        let up = (value.get() + step.get()).min(max.get()).to_string();
                        let down_name = name.clone();
                        let up_name = name.clone();
                        row = row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(button(("property-minus", index), "−").on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.edit(down_name.clone(), down.clone(), window, cx)
                                    }),
                                ))
                                .child(value.get().to_string())
                                .child(button(("property-plus", index), "+").on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.edit(up_name.clone(), up.clone(), window, cx)
                                    }),
                                )),
                        );
                    }
                    (_, Some(PropertyValue::Text { value })) => {
                        let name = name.clone();
                        row = row.child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap_2()
                                .child(div().min_w(px(0.)).line_clamp(2).child(value.clone()))
                                .child(button(("property-paste", index), "Paste value").on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        if let Some(value) =
                                            cx.read_from_clipboard().and_then(|item| item.text())
                                        {
                                            this.edit(name.clone(), value, window, cx);
                                        }
                                    }),
                                )),
                        );
                    }
                    _ => {}
                }
                row
            }))
    }
}

fn preview_size(viewport_width: f32) -> Dimensions {
    let available = preview_width(inspector_width(viewport_width));
    let width = (available / 32.).ceil() as u32 * 32;
    Dimensions {
        width: NonZeroU32::new(width).expect("positive preview width"),
        height: NonZeroU32::new(width * 9 / 16).expect("positive preview height"),
    }
}

fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).small().rounded(px(16.)).label(label)
}

fn image_placeholder(label: &'static str, color: Hsla) -> Div {
    div()
        .size_full()
        .flex()
        .justify_center()
        .items_center()
        .text_xs()
        .text_color(color)
        .child(label)
}

impl Library {
    fn wallpaper_card(&self, index: usize, width: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let colors = *cx.global::<MaterialTheme>();
        let project = self.projects[index].clone();
        let active = self
            .selected
            .as_ref()
            .is_some_and(|selected| selected.path == project.path);
        let cover = project.thumbnail_source();
        let thumbnail_height = (width * 9. / 16.).floor();
        let card_radius = px(1. + (width - 2.) * THUMBNAIL_CORNER_RATIO);
        div()
            .id(("wallpaper", index))
            .w(px(width))
            .flex_none()
            .rounded(card_radius)
            .overflow_hidden()
            .when(active, |card| {
                card.bg(colors.primary_container)
                    .text_color(colors.on_primary_container)
            })
            .when(!active, |card| {
                card.hover(move |card| card.bg(colors.surface_container))
            })
            .cursor_pointer()
            .child(
                div()
                    .w_full()
                    .h(px(thumbnail_height))
                    .rounded(card_radius)
                    .overflow_hidden()
                    .border_1()
                    .border_color(if active {
                        colors.primary
                    } else {
                        colors.outline_variant
                    })
                    .bg(colors.surface_container_lowest)
                    .child(if let Some(source) = cover {
                        img(source)
                            .size_full()
                            .object_fit(ObjectFit::Fill)
                            .with_fallback(move || {
                                image_placeholder("No thumbnail", colors.on_surface_variant)
                                    .into_any_element()
                            })
                            .into_any_element()
                    } else {
                        image_placeholder("No thumbnail", colors.on_surface_variant)
                            .into_any_element()
                    }),
            )
            .child(
                div()
                    .h(px(49.))
                    .px_1()
                    .pt_2()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight::MEDIUM)
                    .line_clamp(2)
                    .child(project.title.clone()),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select(project.clone(), window, cx);
            }))
    }

    fn gallery(&self, layout: Gallery, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = self.projects.len();
        let muted = cx.global::<MaterialTheme>().on_surface_variant;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .px(px(GALLERY_PADDING))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt_5()
                    .pb_4()
                    .child(
                        div()
                            .text_size(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Wallpapers"),
                    )
                    .when(count > 0, |heading| {
                        heading.child(div().text_sm().text_color(muted).child(count.to_string()))
                    }),
            )
            .when(count == 0, |gallery| {
                gallery.child(
                    div()
                        .py_8()
                        .text_color(muted)
                        .child("Open a wallpaper folder to add it to your library."),
                )
            })
            .when(count > 0, |gallery| {
                gallery.child(
                    uniform_list(
                        "wallpaper-gallery",
                        count.div_ceil(layout.columns),
                        cx.processor(move |this, rows: std::ops::Range<usize>, _, cx| {
                            rows.map(|row| {
                                let start = row * layout.columns;
                                let end = (start + layout.columns).min(this.projects.len());
                                div().w_full().flex().gap(px(GALLERY_GAP)).pb_4().children(
                                    (start..end).map(|index| {
                                        this.wallpaper_card(index, layout.card_width, cx)
                                    }),
                                )
                            })
                            .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .min_h(px(0.))
                    .w_full(),
                )
            })
    }

    fn display_settings(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.global::<MaterialTheme>().on_surface_variant;
        let mut settings = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .children(self.outputs.iter().enumerate().map(|(index, output)| {
                let output = output.clone();
                let selected = self.output.as_ref() == Some(&output);
                button(("output", index), output.as_str().to_owned())
                    .when(selected, |button| button.secondary())
                    .toggled(selected)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.output = Some(output.clone());
                        cx.notify();
                    }))
            }))
            .when(self.outputs.is_empty(), |list| {
                list.child(div().text_sm().text_color(muted).child("No displays found"))
            })
            .child(
                button("refresh", "Refresh displays")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            );
        if let Some(output) = self.output.clone() {
            settings = settings.child(
                button("stop", "Stop")
                    .danger()
                    .icon(gpui_kit::assets::IconName::Power)
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let output = output.clone();
                        this.action(cx, move || controller::stop(output));
                    })),
            );
        }
        settings
    }

    fn inspector(
        &self,
        project: &Project,
        width: f32,
        displays: Div,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = *cx.global::<MaterialTheme>();
        let preview = if let Some(image) = self.image.clone() {
            img(image)
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element()
        } else if let Some(source) = project.thumbnail_source() {
            img(source)
                .size_full()
                .object_fit(ObjectFit::Cover)
                .with_fallback(move || {
                    image_placeholder("Waiting for preview", colors.on_surface_variant)
                        .into_any_element()
                })
                .into_any_element()
        } else {
            image_placeholder("Waiting for preview", colors.on_surface_variant).into_any_element()
        };
        let mut content = div()
            .id("wallpaper-inspector")
            .w(px(width))
            .flex_none()
            .min_h(px(0.))
            .border_l_1()
            .border_color(colors.outline_variant)
            .bg(colors.surface_container)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(INSPECTOR_PADDING))
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child("Preview"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when_some(project.workshop_url(), |actions, url| {
                                actions.child(
                                    button("open-workshop", "Workshop")
                                        .tooltip("Open Steam Workshop page")
                                        .accessibility_label("Open Steam Workshop page")
                                        .on_click(move |_, _, cx| cx.open_url(&url)),
                                )
                            })
                            .child(button("close-preview", "Close").on_click(
                                cx.listener(|this, _, window, cx| this.close_inspector(window, cx)),
                            )),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(preview_width(width) * 9. / 16.))
                    .flex_none()
                    .rounded_lg()
                    .overflow_hidden()
                    .bg(colors.surface_container_lowest)
                    .child(preview),
            )
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(project.title.clone()),
            )
            .child(displays);

        if let Some(output) = self.output.clone() {
            let wallpaper = project.wallpaper(self.edits.clone());
            content = content.child(
                button("apply", "Apply wallpaper")
                    .primary()
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let output = output.clone();
                        let wallpaper = wallpaper.clone();
                        this.action(cx, move || controller::apply(output, wallpaper));
                    })),
            );
        }

        content.when(!self.properties.is_empty(), |content| {
            content
                .child(
                    div()
                        .pt_3()
                        .border_t_1()
                        .border_color(colors.outline_variant)
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Properties"),
                )
                .child(self.properties(cx))
        })
    }
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = *cx.global::<MaterialTheme>();
        let width = f32::from(window.viewport_size().width);
        let layout = Gallery::new(width, self.selected.is_some());
        let displays = self.display_settings(cx);
        let mut body = div()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .child(self.gallery(layout, cx));
        let library = cx.entity();
        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.surface)
            .text_color(colors.on_surface)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px(px(GALLERY_PADDING))
                    .py_3()
                    .border_b_1()
                    .border_color(colors.outline_variant)
                    .bg(colors.surface_container)
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Linux Wallpaper Engine"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(button("open", "Open folder").on_click(
                                cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                            ))
                            .child(
                                Button::new("settings")
                                    .small()
                                    .rounded(px(16.))
                                    .icon(IconName::Settings)
                                    .accessibility_label("Settings")
                                    .tooltip("Settings")
                                    .on_click(move |_, window, cx| {
                                        settings_dialog::open(window, cx, library.clone());
                                    }),
                            ),
                    ),
            )
            .when_some(self.error.clone(), |root, error| {
                root.child(
                    div()
                        .px(px(GALLERY_PADDING))
                        .py_2()
                        .text_sm()
                        .text_color(colors.error)
                        .child(error),
                )
            })
            .when(self.busy, |root| {
                root.child(
                    div()
                        .px(px(GALLERY_PADDING))
                        .py_2()
                        .text_sm()
                        .text_color(colors.on_surface_variant)
                        .child("Applying changes…"),
                )
            });

        if let Some(project) = &self.selected {
            body = body.child(self.inspector(project, inspector_width(width), displays, cx));
        } else {
            root = root.child(div().px(px(GALLERY_PADDING)).pt_3().child(displays));
        }
        root.child(body)
    }
}

fn main() {
    let mut library = Library::default();
    library.load_catalog(controller::discover());
    let preferences = settings_directory()
        .and_then(|path| ThemePreferences::load_from(&path))
        .unwrap_or_else(|error| {
            eprintln!("Could not load the theme. {error}");
            ThemePreferences::default()
        });
    gpui_kit::application()
        .with_assets(icons::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            MaterialTheme::apply(preferences, cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1060.), px(760.)), cx);
            let window = gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(660.), px(500.))),
                    app_id: Some("linux-wallpaperengine".to_owned()),
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    window.set_window_title("Linux Wallpaper Engine");
                    cx.new(|_| library)
                },
            );
            if let Err(error) = window {
                eprintln!("{error}");
                cx.quit();
            } else {
                cx.activate(true);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_only_switch_label_preserves_the_control_name() {
        let property = InspectorProperty::from(PropertyDefinition {
            name: PropertyName::new("show_clock".to_owned()).unwrap(),
            label: "<img src='https://example.com/clock.png'>".into(),
            default: None,
            current: Some(PropertyValue::Bool { value: true }),
            constraints: PropertyConstraints::Bool {},
        });
        assert_eq!(property.label.plain_text(), "show_clock");
    }

    #[test]
    fn preview_transfer_follows_the_inspector_width() {
        let narrow = preview_size(264.);
        assert_eq!((narrow.width.get(), narrow.height.get()), (224, 126));

        let wide = preview_size(520.);
        assert_eq!((wide.width.get(), wide.height.get()), (480, 270));
    }

    #[test]
    fn gallery_sizes_thumbnails_for_the_available_width() {
        let closed = Gallery::new(1280., false);
        let open = Gallery::new(1280., true);
        assert_eq!((closed.columns, closed.card_width), (5, 233.));
        assert_eq!((open.columns, open.card_width), (3, 285.));
        assert_eq!(Gallery::new(660., true).columns, 1);
    }
}
