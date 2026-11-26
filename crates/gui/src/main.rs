mod controller;

use controller::{Catalog, Preview, Project};
use gpui::{
    App, Application, Bounds, Context, FontWeight, ObjectFit, PathPromptOptions, Render,
    RenderImage, SharedString, Task, Window, WindowBounds, WindowOptions, div, img, prelude::*, px,
    rgb, size,
};
use std::{num::NonZeroU32, sync::Arc, time::Duration};
use wallpaperengine_protocol::{
    Dimensions, OutputId, PropertyConstraints, PropertyDefinition, PropertyName, PropertyValue,
    RawProperty,
};

const CANVAS: u32 = 0x19242c;
const SIDEBAR: u32 = 0x121a20;
const INK: u32 = 0xe6edf1;
const MUTED: u32 = 0xaabcc7;
const SELECTED: u32 = 0x345064;
const ACTION: u32 = 0x287787;

#[derive(Default)]
struct Library {
    projects: Vec<Project>,
    selected: Option<Project>,
    outputs: Vec<OutputId>,
    output: Option<OutputId>,
    autostart: bool,
    busy: bool,
    error: Option<String>,
    properties: Vec<PropertyDefinition>,
    edits: Vec<RawProperty>,
    preview: Option<Task<()>>,
    image: Option<Arc<RenderImage>>,
}

impl Library {
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let work = cx.background_spawn(async { controller::discover() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Catalog {
                        projects,
                        outputs,
                        autostart,
                    }) => {
                        for project in projects {
                            if !this
                                .projects
                                .iter()
                                .any(|candidate| candidate.path == project.path)
                            {
                                this.projects.push(project);
                            }
                        }
                        this.projects.sort_by(|a, b| a.title.cmp(&b.title));
                        this.output = this
                            .output
                            .take()
                            .filter(|id| outputs.contains(id))
                            .or_else(|| outputs.first().cloned());
                        this.outputs = outputs;
                        this.autostart = autostart;
                    }
                    Err(error) => this.error = Some(error),
                }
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
                            this.projects.sort_by(|a, b| a.title.cmp(&b.title));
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
        let size = preview_size(window);
        let executor = cx.background_executor().clone();
        self.preview = Some(cx.spawn_in(window, async move |this, cx| {
            let properties = executor
                .spawn(async move { project.properties(raw).map_err(|error| error.to_string()) })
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
                let Ok(size) = this.update_in(cx, |_, window, _| preview_size(window)) else {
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

    fn set_autostart(&mut self, cx: &mut Context<Self>) {
        let desired = !self.autostart;
        self.action(cx, move || controller::set_autostart(desired).map(Some));
    }

    fn action(
        &mut self,
        cx: &mut Context<Self>,
        execute: impl FnOnce() -> Result<Option<bool>, String> + Send + 'static,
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
                match result {
                    Ok(Some(value)) => this.autostart = value,
                    Ok(None) => {}
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn properties(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(self.properties.iter().enumerate().map(|(index, property)| {
                let name = &property.name;
                let label = if property.label.is_empty() {
                    name.as_str()
                } else {
                    &property.label
                };
                let mut row = div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(label.to_owned());
                match (&property.constraints, &property.current) {
                    (_, Some(PropertyValue::Bool { value })) => {
                        let next = (!value).to_string();
                        let name = name.clone();
                        row = row.child(
                            button(
                                ("property-bool", index),
                                if *value { "On" } else { "Off" },
                                *value,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.edit(name.clone(), next.clone(), window, cx)
                                },
                            )),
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
                            row = row.child(
                                button(("property-combo", index), label, false).on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.edit(name.clone(), next.clone(), window, cx)
                                    }),
                                ),
                            );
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
                                .child(button(("property-minus", index), "−", false).on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.edit(down_name.clone(), down.clone(), window, cx)
                                    }),
                                ))
                                .child(value.get().to_string())
                                .child(button(("property-plus", index), "+", false).on_click(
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
                                .gap_2()
                                .child(value.clone())
                                .child(
                                    button(("property-paste", index), "Paste value", false)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if let Some(value) = cx
                                                .read_from_clipboard()
                                                .and_then(|item| item.text())
                                            {
                                                this.edit(name.clone(), value, window, cx);
                                            }
                                        })),
                                ),
                        );
                    }
                    _ => {}
                }
                row
            }))
    }
}

fn preview_size(window: &Window) -> Dimensions {
    let available = f32::from(window.viewport_size().width) - 320.;
    let width = (available.clamp(320., 1280.) / 32.) as u32 * 32;
    Dimensions {
        width: NonZeroU32::new(width).expect("positive preview width"),
        height: NonZeroU32::new(width * 9 / 16).expect("positive preview height"),
    }
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    accent: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .bg(rgb(if accent { ACTION } else { SELECTED }))
        .rounded_sm()
        .px_3()
        .py_1()
        .cursor_pointer()
        .hover(|button| button.opacity(0.85))
        .child(label.into())
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let project_list = div()
            .id("wallpapers")
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .children(self.projects.iter().enumerate().map(|(index, project)| {
                let active = self
                    .selected
                    .as_ref()
                    .is_some_and(|selected| selected.path == project.path);
                let project = project.clone();
                div()
                    .id(("wallpaper", index))
                    .rounded_sm()
                    .px_3()
                    .py_2()
                    .cursor_pointer()
                    .when(active, |row| row.bg(rgb(SELECTED)))
                    .hover(|row| row.bg(rgb(SELECTED)))
                    .child(project.title.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select(project.clone(), window, cx);
                    }))
            }))
            .when(self.projects.is_empty(), |list| {
                list.text_color(rgb(MUTED)).child("No wallpapers found")
            });

        let output_list = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(self.outputs.iter().enumerate().map(|(index, output)| {
                let output = output.clone();
                button(
                    ("output", index),
                    output.as_str().to_owned(),
                    self.output.as_ref() == Some(&output),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.output = Some(output.clone());
                    cx.notify();
                }))
            }))
            .when(self.outputs.is_empty(), |list| {
                list.text_color(rgb(MUTED)).child("No displays found")
            });

        let preview_size = preview_size(window);
        let preview = div()
            .w_full()
            .h(px(preview_size.height.get() as f32))
            .bg(rgb(SIDEBAR))
            .flex()
            .items_center()
            .justify_center()
            .when_some(self.image.clone(), |surface, image| {
                surface.child(img(image).size_full().object_fit(ObjectFit::Contain))
            })
            .when(self.image.is_none(), |surface| {
                surface
                    .text_color(rgb(MUTED))
                    .child(if self.selected.is_some() {
                        "Waiting for preview"
                    } else {
                        "Choose a wallpaper"
                    })
            });

        let mut controls = div().flex().items_center().gap_2().child(
            button("refresh", "Refresh displays", false)
                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
        );
        if let Some(output) = &self.output {
            let stop_output = output.clone();
            controls = controls.child(button("stop", "Stop", false).on_click(cx.listener(
                move |this, _, _, cx| {
                    let output = stop_output.clone();
                    this.action(cx, move || controller::stop(output).map(|()| None));
                },
            )));
            if let Some(project) = &self.selected {
                let output = output.clone();
                let wallpaper = project.wallpaper(self.edits.clone());
                controls = controls.child(button("apply", "Apply wallpaper", true).on_click(
                    cx.listener(move |this, _, _, cx| {
                        let output = output.clone();
                        let wallpaper = wallpaper.clone();
                        this.action(cx, move || {
                            controller::apply(output, wallpaper).map(|()| None)
                        });
                    }),
                ));
            }
        }
        div()
            .size_full()
            .flex()
            .bg(rgb(CANVAS))
            .text_color(rgb(INK))
            .child(
                div()
                    .w(px(278.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .bg(rgb(SIDEBAR))
                    .p_4()
                    .gap_4()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Wallpapers"),
                    )
                    .child(button("open", "Open folder", false).on_click(
                        cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                    ))
                    .child(project_list)
                    .child(
                        button(
                            "autostart",
                            if self.autostart {
                                "Start at login · On"
                            } else {
                                "Start at login · Off"
                            },
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.set_autostart(cx))),
                    ),
            )
            .child(
                div()
                    .id("details")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .overflow_y_scroll()
                    .p_5()
                    .gap_4()
                    .when_some(self.selected.as_ref(), |panel, project| {
                        panel.child(
                            div()
                                .text_xl()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(project.title.clone()),
                        )
                    })
                    .child(preview)
                    .child(output_list)
                    .child(controls)
                    .when(self.busy, |panel| {
                        panel.text_color(rgb(MUTED)).child("Applying changes…")
                    })
                    .when_some(self.error.clone(), |panel, error| {
                        panel.child(div().text_color(rgb(0xffbdad)).child(error))
                    })
                    .child(self.properties(cx)),
            )
    }
}

fn main() {
    Application::new().run(|cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1060.), px(760.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(660.), px(500.))),
                app_id: Some("linux-wallpaperengine".to_owned()),
                ..Default::default()
            },
            |window, cx| {
                window.set_window_title("Linux Wallpaper Engine");
                cx.new(|cx| {
                    let mut library = Library::default();
                    library.refresh(cx);
                    library
                })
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
