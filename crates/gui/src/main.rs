mod controller;
mod icons;
mod material_theme;
mod playback_preferences;
mod preferences_file;
mod property_label;
mod property_presentation;
mod settings_dialog;
mod settings_playback;
mod slider_display;
mod smooth_scroll;
mod theme_preferences;
mod wheel_motion;

use controller::{Catalog, Preview, Project, WALLPAPER_IMAGE_CORNER_RATIO};
use gpui_kit::{
    AnyElement, Axis, Bounds, Context, Div, DragMoveEvent, ElementId, Empty, Entity, FontWeight,
    Hsla, ObjectFit, PathPromptOptions, Render, RenderImage, ScrollHandle, SharedString, Stateful,
    Task, UniformListScrollHandle, Window, WindowBounds, WindowOptions,
    component::{
        Disableable, IconName, Sizable,
        button::{Button, ButtonVariants},
        input::{Enter, Escape, Input, InputEvent, InputState},
        resizable::resize_handle,
        switch::Switch,
        text::TextView,
    },
    div, img,
    prelude::*,
    px, size, uniform_list,
};
use material_theme::MaterialTheme;
use playback_preferences::{DisplayMode, PlaybackPreferences};
use property_label::PropertyLabel;
use slider_display::{slider_display, slider_edit_value, slider_input};
use smooth_scroll::SmoothWheel;
use std::{num::NonZeroU32, sync::Arc, time::Duration};
use theme_preferences::ThemePreferences;
use wallpaperengine_app::daemon::playback::settings_directory;
use wallpaperengine_protocol::{
    Dimensions, OutputId, ProjectSource, PropertyConstraints, PropertyDefinition, PropertyName,
    PropertyValue, RawProperty, Scaling, WallpaperSource, WorkshopId,
};

const GALLERY_PADDING: f32 = 24.;
const GALLERY_GAP: f32 = 16.;
const GALLERY_MIN_CARD_WIDTH: f32 = 216.;
const INSPECTOR_PADDING: f32 = 20.;
const INSPECTOR_MIN_WIDTH: f32 = 264.;
const INSPECTOR_MAX_WIDTH: f32 = 720.;
const PROPERTY_LABEL_MIN_WIDTH: f32 = 128.;

struct Gallery {
    columns: usize,
    card_width: f32,
}

impl Gallery {
    fn new(width: f32) -> Self {
        let width = (width - 2. * GALLERY_PADDING).max(1.);
        let columns =
            (((width + GALLERY_GAP) / (GALLERY_MIN_CARD_WIDTH + GALLERY_GAP)) as usize).max(1);
        let card_width = ((width - (columns - 1) as f32 * GALLERY_GAP) / columns as f32).floor();
        Self {
            columns,
            card_width,
        }
    }
}

fn matching_project_indices(projects: &[Project], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let numeric = query.bytes().all(|byte| byte.is_ascii_digit());
    projects
        .iter()
        .enumerate()
        .filter(|(_, project)| {
            project.title.to_lowercase().contains(&query)
                || (numeric
                    && project
                        .workshop_id()
                        .is_some_and(|id| id.to_string().contains(&query)))
        })
        .map(|(index, _)| index)
        .collect()
}

fn inspector_width(viewport_width: f32, preferred_width: Option<f32>) -> f32 {
    let gallery_min_width = GALLERY_MIN_CARD_WIDTH + 2. * GALLERY_PADDING;
    let maximum =
        (viewport_width - gallery_min_width).clamp(INSPECTOR_MIN_WIDTH, INSPECTOR_MAX_WIDTH);
    let default = (viewport_width * 0.34).min(344.);
    preferred_width
        .unwrap_or(default)
        .clamp(INSPECTOR_MIN_WIDTH, maximum)
}

fn preview_width(inspector_width: f32) -> f32 {
    inspector_width - 2. * INSPECTOR_PADDING
}

struct ResizeInspector;

impl Render for ResizeInspector {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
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

struct SliderEdit {
    name: PropertyName,
    show_keys: bool,
    original: String,
    input: Entity<InputState>,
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
    search_input: Option<Entity<InputState>>,
    selected: Option<Project>,
    outputs: Vec<OutputId>,
    playlist_outputs: Vec<OutputId>,
    playlist_watch: Option<Task<()>>,
    output: Option<OutputId>,
    playback_preferences: PlaybackPreferences,
    preview_scaling: Option<Scaling>,
    login: LoginSetting,
    busy: bool,
    error: Option<String>,
    playback_load_error: Option<String>,
    theme_load_error: Option<String>,
    catalog_warnings: Vec<String>,
    catalog_refresh: Option<Arc<()>>,
    properties: Vec<InspectorProperty>,
    edits: Vec<RawProperty>,
    reset_properties: Vec<PropertyName>,
    slider_edit: Option<SliderEdit>,
    preferred_inspector_width: Option<f32>,
    gallery_scroll: UniformListScrollHandle,
    gallery_wheel: SmoothWheel,
    inspector_scroll: ScrollHandle,
    inspector_wheel: SmoothWheel,
    preview: Option<Task<()>>,
    image: Option<Arc<RenderImage>>,
}

impl Library {
    fn with_search(mut self, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search title or Workshop ID"));
        cx.subscribe(&input, |library, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                library.gallery_wheel.cancel();
                library
                    .gallery_scroll
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(Default::default());
                cx.notify();
            }
        })
        .detach();
        self.search_input = Some(input);
        self.watch_playlist(cx);
        self
    }

    fn apply_playback(&mut self, scaling: Option<Scaling>, cx: &mut Context<Self>) {
        let mut preferences = self.playback_preferences.clone();
        if let Some(scaling) = scaling {
            preferences.presentation.scaling = scaling;
        }
        let selected = self.selected.clone();
        let properties = self.edits.clone();
        let reset_properties = self.reset_properties.clone();
        let output = self.output.clone();
        self.action(cx, move || {
            let project = if let Some(name) = &preferences.playlist {
                controller::playlist_preview(name)?
            } else {
                selected.clone().ok_or("Choose a wallpaper first.")?
            };
            let selected_matches = selected.is_some_and(|selected| selected.path == project.path);
            let properties = if selected_matches {
                properties
            } else {
                Vec::new()
            };
            let reset_properties = if selected_matches {
                reset_properties
            } else {
                Vec::new()
            };
            let workshop_id = project
                .workshop_id()
                .map(|id| WorkshopId::new(id.to_string()))
                .transpose()
                .map_err(|error| error.to_string())?;
            let project_path = project.path;
            let mut wallpaper = preferences.wallpaper(
                WallpaperSource::Path {
                    path: project_path.clone(),
                },
                project.web,
                properties,
            );
            wallpaper.workshop_id = workshop_id;
            wallpaper.overrides.reset_properties = reset_properties;
            if scaling.is_some() {
                wallpaper
                    .overrides
                    .explicit_options
                    .insert("scaling".into());
            }
            if let Some(name) = &preferences.playlist {
                wallpaper = controller::playlist_wallpaper(
                    wallpaper,
                    name.clone(),
                    Some(ProjectSource::Path { path: project_path }),
                )?;
            }
            let operation = preferences.operation(wallpaper, output.as_ref())?;
            controller::execute_wallpaper(operation)
        });
    }

    fn inspector_width(&self, window: &Window) -> f32 {
        inspector_width(
            window.viewport_size().width.into(),
            self.preferred_inspector_width,
        )
    }

    fn save_playback_preferences(
        &mut self,
        preferences: PlaybackPreferences,
        directory: &std::path::Path,
        store: &wallpaperengine_runtime::settings::SettingsStore,
    ) -> std::io::Result<preferences_file::SavedValue<()>> {
        let config = store.config().map_err(std::io::Error::other)?;
        let (playback, presentation) = config.resolve(None);
        if playback != preferences.playback || presentation != preferences.presentation {
            store
                .save_playback(&preferences.playback, &preferences.presentation)
                .map_err(std::io::Error::other)?;
        }
        let saved = preferences.save_to(directory)?;
        self.playback_preferences = preferences;
        self.playback_load_error = None;
        Ok(saved)
    }

    fn load_preferences(
        &mut self,
        directory: &std::path::Path,
        store: &wallpaperengine_runtime::settings::SettingsStore,
    ) -> ThemePreferences {
        let config = store.config();
        self.playback_load_error = None;
        self.theme_load_error = None;
        self.playback_preferences =
            PlaybackPreferences::load_from(directory).unwrap_or_else(|error| {
                self.playback_load_error = Some(format!(
                    "Could not load playback preferences. Repair gui.json before saving. {error}"
                ));
                PlaybackPreferences::default()
            });
        match config {
            Ok(config) => {
                let (playback, presentation) = config.resolve(None);
                self.playback_preferences.audio_processing = Some(playback.audio_processing);
                self.playback_preferences.playback = playback;
                self.playback_preferences.presentation = presentation;
            }
            Err(error) => {
                self.playback_load_error = Some(format!("Could not load config.json. {error}"))
            }
        }
        ThemePreferences::load_from(directory).unwrap_or_else(|error| {
            self.theme_load_error = Some(format!(
                "Could not load the theme. Repair gui-theme.json before saving. {error}"
            ));
            ThemePreferences::default()
        })
    }

    fn load_catalog(&mut self, result: Result<Catalog, String>) {
        let Catalog {
            mut projects,
            outputs,
            playlist_outputs,
            warnings,
        } = match result {
            Ok(catalog) => catalog,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        self.catalog_warnings = warnings;
        for mut project in self.projects.drain(..) {
            if !projects
                .iter()
                .any(|candidate| candidate.path == project.path)
            {
                project.outputs.clear();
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
        self.playlist_outputs = playlist_outputs;
    }

    fn show_playlist_items(&mut self, items: Vec<(OutputId, Project)>) {
        for project in &mut self.projects {
            project
                .outputs
                .retain(|output| !self.playlist_outputs.contains(output));
        }
        for (output, mut item) in items {
            if let Some(project) = self.projects.iter_mut().find(|p| p.path == item.path) {
                project.outputs.push(output);
                project.outputs.sort();
            } else {
                item.outputs = vec![output];
                self.projects.push(item);
            }
        }
        controller::sort_projects(&mut self.projects);
    }

    fn watch_playlist(&mut self, cx: &mut Context<Self>) {
        self.playlist_watch.take();
        if self.playlist_outputs.is_empty() {
            return;
        }
        let outputs = self.playlist_outputs.clone();
        let executor = cx.background_executor().clone();
        self.playlist_watch = Some(cx.spawn(async move |this, cx| {
            let mut previous = std::collections::BTreeMap::new();
            loop {
                let watched = outputs.clone();
                let paths = executor
                    .spawn(async move { controller::playlist_paths(&watched).unwrap_or_default() })
                    .await;
                if paths != previous {
                    previous = paths.clone();
                    let items = executor
                        .spawn(async move {
                            paths
                                .into_iter()
                                .filter_map(|(output, path)| {
                                    let project =
                                        Project::open(std::path::Path::new(path.as_str())).ok()?;
                                    Some((output, project))
                                })
                                .collect()
                        })
                        .await;
                    if this
                        .update(cx, |this, cx| {
                            this.show_playlist_items(items);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                executor.timer(Duration::from_secs(1)).await;
            }
        }));
    }

    fn begin_catalog_refresh(&mut self) -> Arc<()> {
        let request = Arc::new(());
        self.catalog_refresh = Some(Arc::clone(&request));
        request
    }

    fn finish_catalog_refresh(
        &mut self,
        request: &Arc<()>,
        result: Result<Catalog, String>,
    ) -> bool {
        if !self
            .catalog_refresh
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, request))
        {
            return false;
        }
        self.catalog_refresh = None;
        self.load_catalog(result);
        true
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let request = self.begin_catalog_refresh();
        let work = cx.background_spawn(async { controller::discover() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let loaded = result.is_ok();
                if this.finish_catalog_refresh(&request, result) {
                    if loaded {
                        this.watch_playlist(cx);
                    }
                    cx.notify();
                }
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
                    Ok(project) => this.add_and_select(project, window, cx),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn add_and_select(&mut self, project: Project, window: &mut Window, cx: &mut Context<Self>) {
        if !self.projects.iter().any(|item| item.path == project.path) {
            self.projects.push(project.clone());
            controller::sort_projects(&mut self.projects);
        }
        self.select(project, window, cx);
    }

    fn select(&mut self, project: Project, window: &mut Window, cx: &mut Context<Self>) {
        self.inspector_wheel.cancel();
        if let Some(image) = self.image.take() {
            let _ = window.drop_image(image);
        }
        self.selected = Some(project);
        self.preview_scaling = None;
        self.slider_edit = None;
        self.edits.clear();
        self.reset_properties.clear();
        self.properties.clear();
        self.preview(window, cx);
    }

    fn close_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.inspector_wheel.cancel();
        self.inspector_scroll.set_offset(Default::default());
        self.preview.take();
        if let Some(image) = self.image.take() {
            let _ = window.drop_image(image);
        }
        self.selected = None;
        self.preview_scaling = None;
        self.slider_edit = None;
        self.error = None;
        cx.notify();
    }

    fn edit(&mut self, name: PropertyName, value: String, window: &Window, cx: &mut Context<Self>) {
        self.slider_edit = None;
        self.reset_properties.retain(|property| property != &name);
        self.edits.retain(|property| property.name != name);
        self.edits.push(RawProperty { name, value });
        self.preview(window, cx);
    }

    fn preview(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(project) = self.selected.clone() else {
            return;
        };
        self.error = None;
        let mut wallpaper = self.playback_preferences.wallpaper(
            WallpaperSource::Path {
                path: project.path.clone(),
            },
            project.web,
            self.edits.clone(),
        );
        wallpaper.workshop_id = project
            .workshop_id()
            .and_then(|id| WorkshopId::new(id.to_string()).ok());
        wallpaper.overrides.reset_properties = self.reset_properties.clone();
        let size = preview_size(self.inspector_width(window));
        let executor = cx.background_executor().clone();
        self.preview = Some(cx.spawn_in(window, async move |this, cx| {
            let restored = executor
                .spawn(async move {
                    controller::restore_properties(&mut wallpaper)?;
                    Ok::<_, String>(wallpaper)
                })
                .await;
            let wallpaper = match restored {
                Ok(wallpaper) => wallpaper,
                Err(error) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.error =
                            Some(format!("Could not restore wallpaper properties. {error}"));
                        cx.notify();
                    });
                    return;
                }
            };
            let raw = wallpaper.raw_properties.clone();
            let typed = wallpaper.properties.clone();
            let assets_override = wallpaper.assets_override.clone();
            let properties = executor
                .spawn(async move {
                    project
                        .properties_with_assets(raw, assets_override)
                        .map(|mut properties| {
                            for property in &mut properties {
                                if let Some(saved) =
                                    typed.iter().find(|saved| saved.name == property.name)
                                {
                                    property.current = Some(saved.value.clone());
                                }
                            }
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
                let Ok(size) = this.update_in(cx, |this, window, _| {
                    preview_size(this.inspector_width(window))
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
        operation: impl FnOnce() -> Result<preferences_file::SavedValue<bool>, String> + Send + 'static,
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
                    Ok(saved) => {
                        this.login.value = Some(saved.value);
                        this.login.error = saved.warning;
                    }
                    Err(error) => {
                        this.login.value = None;
                        this.login.error = Some(error);
                    }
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
                match result {
                    Ok(()) => this.refresh(cx),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn slider_readout(
        &self,
        name: &PropertyName,
        value: f64,
        bounds: (f64, f64),
        row: (usize, bool),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (index, show_keys) = row;
        if let Some(edit) = &self.slider_edit
            && &edit.name == name
            && edit.show_keys == show_keys
        {
            return div()
                .w(px(120.))
                .capture_action(cx.listener(move |this, _: &Enter, window, cx| {
                    cx.stop_propagation();
                    let Some(edit) = this.slider_edit.take() else {
                        return;
                    };
                    let text = edit.input.read(cx).value();
                    if text.trim() != edit.original.as_str() {
                        if let Some(value) = slider_input(&text, bounds) {
                            this.edit(edit.name, value.to_owned(), window, cx);
                        } else {
                            this.error = Some(format!(
                                "Enter a number between {} and {}.",
                                slider_edit_value(bounds.0),
                                slider_edit_value(bounds.1),
                            ));
                        }
                    }
                    cx.notify();
                }))
                .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                    cx.stop_propagation();
                    this.slider_edit = None;
                    cx.notify();
                }))
                .child(Input::new(&edit.input).small().aria_label("Property value"))
                .into_any_element();
        }

        let name = name.clone();
        let display = slider_display(value);
        button(("property-slider-value", index), display.clone())
            .ghost()
            .accessibility_label(format!("Edit property value ({display})"))
            .on_click(
                cx.listener(move |this, event: &gpui_kit::ClickEvent, window, cx| {
                    if event.click_count() == 2 || event.is_keyboard() {
                        let original = slider_edit_value(value);
                        let input = cx
                            .new(|cx| InputState::new(window, cx).default_value(original.clone()));
                        input.update(cx, |input, cx| input.focus(window, cx));
                        this.slider_edit = Some(SliderEdit {
                            name: name.clone(),
                            show_keys,
                            original,
                            input,
                        });
                        cx.notify();
                    }
                }),
            )
            .into_any_element()
    }

    fn properties(&self, show_keys: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = *cx.global::<MaterialTheme>();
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
                    .gap_x_3()
                    .gap_y_1()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(PROPERTY_LABEL_MIN_WIDTH))
                            .child(item.label.element(colors.outline_variant))
                            .when(show_keys, |label| {
                                label.child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.on_surface_variant)
                                        .child(name.as_str().to_owned()),
                                )
                            }),
                    );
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
                            row = row.child(
                                button(("property-combo", index), label)
                                    .ml_auto()
                                    .max_w_full()
                                    .overflow_hidden()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.edit(name.clone(), next.clone(), window, cx)
                                    })),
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
                                .flex_none()
                                .ml_auto()
                                .items_center()
                                .gap_2()
                                .child(button(("property-minus", index), "−").on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.edit(down_name.clone(), down.clone(), window, cx)
                                    }),
                                ))
                                .child(self.slider_readout(
                                    name,
                                    value.get(),
                                    (min.get(), max.get()),
                                    (index, show_keys),
                                    cx,
                                ))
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
                                .ml_auto()
                                .max_w_full()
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
                    (_, Some(PropertyValue::Color { rgba })) if show_keys => {
                        let components = rgba
                            .iter()
                            .take(3)
                            .map(|channel| slider_edit_value(channel.get()))
                            .collect::<Vec<_>>()
                            .join(" ");
                        row = row.child(div().ml_auto().text_sm().child(components));
                    }
                    _ => {}
                }
                let name = property.name.clone();
                row.child(
                    button(("property-reset", index), "Reset")
                        .disabled(property.default.is_none())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.edits.retain(|property| property.name != name);
                            if !this.reset_properties.contains(&name) {
                                this.reset_properties.push(name.clone());
                            }
                            this.preview(window, cx);
                        })),
                )
            }))
    }
}

fn preview_size(inspector_width: f32) -> Dimensions {
    let available = preview_width(inspector_width);
    let width = (available / 32.).ceil() as u32 * 32;
    Dimensions {
        width: NonZeroU32::new(width).expect("positive preview width"),
        height: NonZeroU32::new(width * 9 / 16).expect("positive preview height"),
    }
}

fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).small().rounded(px(16.)).label(label)
}

fn preview_title_html(title: &str) -> String {
    let escaped = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!("<p>{escaped}</p>")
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
        let card_radius = px(1. + (width - 2.) * WALLPAPER_IMAGE_CORNER_RATIO);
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
                    .relative()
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
                    })
                    .when(!project.outputs.is_empty(), |thumbnail| {
                        let outputs = project
                            .outputs
                            .iter()
                            .map(OutputId::as_str)
                            .collect::<Vec<_>>()
                            .join(", ");
                        thumbnail.child(
                            div()
                                .absolute()
                                .top_2()
                                .left_2()
                                .max_w(px(width - 18.))
                                .rounded_full()
                                .px_2()
                                .py_1()
                                .bg(colors.primary_container)
                                .text_color(colors.on_primary_container)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .truncate()
                                .child(format!("Set on {outputs}")),
                        )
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
        let query = self
            .search_input
            .as_ref()
            .map(|input| input.read(cx).value())
            .unwrap_or_default();
        let searching = !query.trim().is_empty();
        let matches = searching.then(|| matching_project_indices(&self.projects, &query));
        let count = matches.as_ref().map_or(self.projects.len(), Vec::len);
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
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .pt_5()
                    .pb_4()
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Wallpapers"),
                    )
                    .when_some(self.search_input.as_ref(), |heading, input| {
                        heading.child(
                            div().flex_1().min_w(px(160.)).max_w(px(360.)).child(
                                Input::new(input)
                                    .aria_label("Search wallpapers by title or Workshop ID")
                                    .cleanable(true),
                            ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .ml_auto()
                            .items_center()
                            .gap_2()
                            .when(searching || count > 0, |actions| {
                                actions.child(
                                    div().text_sm().text_color(muted).child(count.to_string()),
                                )
                            })
                            .child(
                                Button::new("refresh-wallpapers")
                                    .small()
                                    .rounded(px(16.))
                                    .icon(IconName::RefreshCw)
                                    .accessibility_label("Refresh wallpapers")
                                    .tooltip("Refresh wallpapers")
                                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                            ),
                    ),
            )
            .when(count == 0, |gallery| {
                let message = if searching {
                    "No matching wallpapers."
                } else {
                    "Open a wallpaper folder to add it to your library."
                };
                gallery.child(div().py_8().text_color(muted).child(message))
            })
            .when(count > 0, |gallery| {
                let list = uniform_list(
                    "wallpaper-gallery",
                    count.div_ceil(layout.columns),
                    cx.processor(move |this, rows: std::ops::Range<usize>, _, cx| {
                        rows.map(|row| {
                            let start = row * layout.columns;
                            let end = (start + layout.columns).min(count);
                            div().w_full().flex().gap(px(GALLERY_GAP)).pb_4().children(
                                (start..end).map(|index| {
                                    let index =
                                        matches.as_ref().map_or(index, |items| items[index]);
                                    this.wallpaper_card(index, layout.card_width, cx)
                                }),
                            )
                        })
                        .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.gallery_scroll)
                .size_full();
                let scroll = self.gallery_scroll.0.borrow().base_handle.clone();
                gallery.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h(px(0.))
                        .w_full()
                        .child(list)
                        .child(self.gallery_wheel.overlay(scroll)),
                )
            })
    }

    fn display_settings(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.global::<MaterialTheme>().on_surface_variant;
        let preferences = &self.playback_preferences;
        let mut settings = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .children(self.outputs.iter().enumerate().map(|(index, output)| {
                let output = output.clone();
                let selected = match preferences.mode {
                    DisplayMode::Single => {
                        preferences.output.as_ref().or(self.output.as_ref()) == Some(&output)
                    }
                    DisplayMode::Span => preferences.span_outputs.contains(&output),
                    DisplayMode::Window => false,
                };
                button(("output", index), output.as_str().to_owned())
                    .when(selected, |button| button.secondary())
                    .toggled(selected)
                    .disabled(preferences.mode != DisplayMode::Single)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.playback_preferences.output = Some(output.clone());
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
        if let Ok(targets) = preferences.desktop_targets(self.output.as_ref()) {
            settings = settings.child(
                button("stop", "Stop")
                    .danger()
                    .icon(gpui_kit::assets::IconName::Power)
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let targets = targets.clone();
                        this.action(cx, move || controller::stop_targets(targets));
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
        let image_width = preview_width(width);
        let selected_scaling = self
            .preview_scaling
            .unwrap_or(self.playback_preferences.presentation.scaling);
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
            .size_full()
            .min_h(px(0.))
            .bg(colors.surface_container)
            .overflow_y_scroll()
            .track_scroll(&self.inspector_scroll)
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
                            .child(
                                button("close-preview", "Close")
                                    .icon(IconName::Close)
                                    .accessibility_label("Close preview")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_inspector(window, cx)
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(image_width * 9. / 16.))
                    .flex_none()
                    .rounded(px(image_width * WALLPAPER_IMAGE_CORNER_RATIO))
                    .overflow_hidden()
                    .bg(colors.surface_container_lowest)
                    .child(preview),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        TextView::html(
                            format!("preview-title-{}", project.title),
                            preview_title_html(&project.title),
                        )
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .selectable(true),
                    )
                    .when_some(project.workshop_id(), |metadata, id| {
                        metadata.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_sm()
                                .text_color(colors.on_surface_variant)
                                .child("Workshop ID")
                                .child(
                                    TextView::html(
                                        format!("preview-workshop-id-{id}"),
                                        format!("<p>{id}</p>"),
                                    )
                                    .selectable(true),
                                ),
                        )
                    }),
            )
            .child(displays)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().child("Scaling"))
                    .child(
                        div().flex().flex_wrap().gap_1().children(
                            settings_playback::SCALING_CHOICES
                                .into_iter()
                                .enumerate()
                                .map(|(index, (scaling, label))| {
                                    let selected = selected_scaling == scaling;
                                    button(("preview-scaling", index), label)
                                        .accessibility_label(format!("{label} scaling"))
                                        .when(selected, |button| button.secondary())
                                        .toggled(selected)
                                        .disabled(self.busy)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.preview_scaling = Some(scaling);
                                            cx.notify();
                                        }))
                                }),
                        ),
                    ),
            );

        let label = if self.playback_preferences.mode == DisplayMode::Window {
            "Open wallpaper window"
        } else if self.playback_preferences.playlist.is_some() {
            "Apply playlist"
        } else {
            "Apply wallpaper"
        };
        content = content.child(
            button("apply", label)
                .primary()
                .disabled(self.busy)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.apply_playback(this.preview_scaling, cx);
                })),
        );

        let content = content.when(!self.properties.is_empty(), |content| {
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
                .child(self.properties(false, cx))
        });

        div()
            .relative()
            .w(px(width))
            .h_full()
            .flex_none()
            .child(content)
            .child(self.inspector_wheel.overlay(self.inspector_scroll.clone()))
            .child(
                resize_handle("resize-preview", Axis::Horizontal)
                    .on_drag(ResizeInspector, |_, _, _, cx| cx.new(|_| ResizeInspector))
                    .on_drag_move(cx.listener(
                        |this, event: &DragMoveEvent<ResizeInspector>, window, cx| {
                            let viewport_width = f32::from(window.viewport_size().width);
                            let requested = viewport_width - f32::from(event.event.position.x);
                            let width = inspector_width(viewport_width, Some(requested.round()));
                            if this.preferred_inspector_width != Some(width) {
                                this.preferred_inspector_width = Some(width);
                                cx.notify();
                            }
                        },
                    )),
            )
    }
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = *cx.global::<MaterialTheme>();
        let width = f32::from(window.viewport_size().width);
        let panel_width = self.inspector_width(window);
        let gallery_width = if self.selected.is_some() {
            width - panel_width
        } else {
            width
        };
        let layout = Gallery::new(gallery_width);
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
            .children(
                self.playback_load_error
                    .iter()
                    .chain(self.theme_load_error.iter())
                    .chain(&self.catalog_warnings)
                    .map(|warning| {
                        div()
                            .px(px(GALLERY_PADDING))
                            .py_2()
                            .text_sm()
                            .text_color(colors.error)
                            .child(warning.clone())
                    }),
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
            body = body.child(self.inspector(project, panel_width, displays, cx));
        } else {
            root = root.child(div().px(px(GALLERY_PADDING)).pt_3().child(displays));
        }
        root.child(body)
    }
}

fn main() {
    let mut library = Library::default();
    library.load_catalog(controller::discover());
    let preferences = match settings_directory().and_then(|directory| {
        wallpaperengine_app::daemon::playback::settings_store().map(|store| (directory, store))
    }) {
        Ok((directory, store)) => library.load_preferences(&directory, &store),
        Err(error) => {
            library.playback_load_error =
                Some(format!("Could not open the settings directory. {error}"));
            ThemePreferences::default()
        }
    };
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
                    // Wheel scrolling remains interactive without keyboard focus.
                    inactive_frame_interval: None,
                    app_id: Some("linux-wallpaperengine".to_owned()),
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    window.set_window_title("Linux Wallpaper Engine");
                    cx.new(|cx| library.with_search(window, cx))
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

    fn preferences_store(
        directory: &std::path::Path,
    ) -> wallpaperengine_runtime::settings::SettingsStore {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        wallpaperengine_runtime::settings::SettingsStore::open(directory).unwrap()
    }

    fn search_project(title: &str, workshop_id: Option<u64>) -> Project {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(
            folder.path().join("project.json"),
            serde_json::json!({
                "type": "scene",
                "title": title,
                "workshopid": workshop_id,
            })
            .to_string(),
        )
        .unwrap();
        Project::open(folder.path()).unwrap()
    }

    fn refresh_catalog(output: &str, warning: &str) -> Catalog {
        Catalog {
            projects: Vec::new(),
            outputs: vec![OutputId::new(output).unwrap()],
            playlist_outputs: Vec::new(),
            warnings: vec![warning.to_owned()],
        }
    }

    #[test]
    fn playlist_moves_between_cards_without_removing_a_fixed_output() {
        let fixed = OutputId::new("DP-1").unwrap();
        let rotating = OutputId::new("DP-2").unwrap();
        let mut first = search_project("Autumn", None);
        first.outputs.push(fixed.clone());
        let next = search_project("Winter", None);
        let mut library = Library {
            projects: vec![first.clone()],
            playlist_outputs: vec![rotating.clone()],
            ..Default::default()
        };

        library.show_playlist_items(vec![(rotating.clone(), first)]);
        assert_eq!(library.projects.len(), 1);
        assert_eq!(
            library.projects[0].outputs,
            [fixed.clone(), rotating.clone()]
        );
        library.show_playlist_items(vec![(rotating.clone(), next)]);
        assert_eq!(library.projects[0].outputs, [fixed]);
        assert_eq!(library.projects[1].outputs, [rotating]);
        library.show_playlist_items(vec![]);
        assert!(library.projects[1].outputs.is_empty());
    }

    #[test]
    fn catalog_refresh_moves_the_output_to_the_new_wallpaper_and_preserves_selection() {
        let mut library = Library::default();
        let mut previous = search_project("Autumn", None);
        previous.outputs.push(OutputId::new("DP-1").unwrap());
        library.selected = Some(previous.clone());
        library.projects.push(previous);
        let mut catalog = refresh_catalog("DP-1", "");
        let mut current = search_project("Winter", None);
        current.outputs = catalog.outputs.clone();
        catalog.projects.push(current);

        library.load_catalog(Ok(catalog));

        assert_eq!(library.projects[0].title, "Winter");
        assert!(library.projects[1].outputs.is_empty());
        assert_eq!(library.selected.unwrap().title, "Autumn");
    }

    #[test]
    fn catalog_refresh_ignores_older_completion_while_newer_request_is_pending() {
        let mut library = Library::default();
        library.load_catalog(Ok(refresh_catalog("DP-2", "existing warning")));
        let old = library.begin_catalog_refresh();
        let new = library.begin_catalog_refresh();
        assert!(
            !library.finish_catalog_refresh(&old, Ok(refresh_catalog("DP-1", "stale warning")))
        );
        assert_eq!(library.output, Some(OutputId::new("DP-2").unwrap()));
        assert!(
            library.finish_catalog_refresh(&new, Ok(refresh_catalog("DP-3", "current warning")))
        );
        assert_eq!(library.output, Some(OutputId::new("DP-3").unwrap()));
    }

    #[test]
    fn catalog_refresh_ignores_older_success_after_newer_success() {
        let mut library = Library::default();
        let old = library.begin_catalog_refresh();
        let new = library.begin_catalog_refresh();
        library.finish_catalog_refresh(&new, Ok(refresh_catalog("DP-2", "current warning")));
        library.finish_catalog_refresh(&old, Ok(refresh_catalog("DP-1", "stale warning")));
        let current = OutputId::new("DP-2").unwrap();
        assert_eq!(library.outputs.as_slice(), std::slice::from_ref(&current));
        assert_eq!(library.output, Some(current));
        assert_eq!(library.catalog_warnings, ["current warning"]);
    }

    #[test]
    fn catalog_refresh_ignores_older_error_after_newer_success() {
        let mut library = Library::default();
        let old = library.begin_catalog_refresh();
        let new = library.begin_catalog_refresh();
        library.finish_catalog_refresh(&new, Ok(refresh_catalog("DP-2", "current warning")));
        library.finish_catalog_refresh(&old, Err("stale failure".to_owned()));
        assert!(library.error.is_none());
        assert_eq!(library.output, Some(OutputId::new("DP-2").unwrap()));
        assert_eq!(library.catalog_warnings, ["current warning"]);
    }

    #[test]
    fn catalog_refresh_ignores_older_success_after_newer_error() {
        let mut library = Library::default();
        library.load_catalog(Ok(refresh_catalog("DP-2", "existing warning")));
        let old = library.begin_catalog_refresh();
        let new = library.begin_catalog_refresh();
        library.finish_catalog_refresh(&new, Err("current failure".to_owned()));
        library.finish_catalog_refresh(&old, Ok(refresh_catalog("DP-1", "stale warning")));
        assert_eq!(library.error.as_deref(), Some("current failure"));
        assert_eq!(library.output, Some(OutputId::new("DP-2").unwrap()));
        assert_eq!(library.catalog_warnings, ["existing warning"]);
    }

    #[test]
    fn gallery_search_matches_title_fragments_ignoring_case_and_outer_whitespace() {
        let projects = [
            search_project("Ocean", Some(12345)),
            search_project("Étoile 夜空", None),
        ];

        assert_eq!(matching_project_indices(&projects, "  ÉTOILE 夜  "), [1]);
    }

    #[test]
    fn gallery_search_matches_workshop_ids_without_requiring_a_title_match() {
        let projects = [
            search_project("Ocean", Some(4294967801)),
            search_project("Night Sky", None),
            search_project("Forest", Some(87654)),
        ];

        assert_eq!(matching_project_indices(&projects, "4294967801"), [0]);
        assert_eq!(matching_project_indices(&projects, "67801"), [0]);
        assert!(matching_project_indices(&projects, "00000").is_empty());
    }

    #[test]
    fn read_only_config_allows_gui_state_changes_and_rejects_playback_changes() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let store = preferences_store(directory.path());
        let (playback, presentation) = store.config().unwrap().resolve(None);
        store.save_playback(&playback, &presentation).unwrap();
        let path = directory.path().join("config.json");
        let original = std::fs::read(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        let mut preferences = PlaybackPreferences {
            playback,
            presentation,
            output: Some(OutputId::new("DP-2").unwrap()),
            ..Default::default()
        };
        let mut library = Library::default();
        library
            .save_playback_preferences(preferences.clone(), directory.path(), &store)
            .unwrap();
        assert_eq!(
            PlaybackPreferences::load_from(directory.path())
                .unwrap()
                .output,
            preferences.output
        );
        preferences.playback.volume = wallpaperengine_protocol::Volume::new(42).unwrap();
        assert!(
            library
                .save_playback_preferences(preferences, directory.path(), &store)
                .is_err()
        );
        assert_eq!(std::fs::read(path).unwrap(), original);
    }

    #[test]
    fn playback_state_matches_the_file_when_a_later_general_settings_save_fails() {
        use wallpaperengine_runtime::settings::{GeneralPatch, SettingsStore};
        let directory = tempfile::tempdir().unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut library = Library::default();
        let mut next = PlaybackPreferences::default();
        next.playback.volume = wallpaperengine_protocol::Volume::new(42).unwrap();
        library
            .save_playback_preferences(
                next.clone(),
                directory.path(),
                &preferences_store(directory.path()),
            )
            .unwrap();
        let store = SettingsStore::open(directory.path()).unwrap();
        std::fs::write(directory.path().join("state.json"), b"{broken").unwrap();
        assert!(
            store
                .update_general(GeneralPatch {
                    fade_ms: Some(700),
                    ..Default::default()
                })
                .is_err()
        );
        assert_eq!(library.playback_preferences, next);
        assert_eq!(
            store.config().unwrap().resolve(None).0.volume,
            next.playback.volume
        );
        assert_eq!(
            PlaybackPreferences::load_from(directory.path())
                .unwrap()
                .mode,
            next.mode
        );
    }

    #[test]
    fn saving_playback_keeps_an_unreadable_theme_and_its_warning() {
        let directory = tempfile::tempdir().unwrap();
        let theme = directory.path().join("gui-theme.json");
        std::fs::write(&theme, b"{broken").unwrap();
        let mut library = Library::default();
        library.load_preferences(directory.path(), &preferences_store(directory.path()));
        library
            .save_playback_preferences(
                PlaybackPreferences::default(),
                directory.path(),
                &preferences_store(directory.path()),
            )
            .unwrap();
        assert!(library.playback_load_error.is_none());
        assert!(library.theme_load_error.is_some());
        assert_eq!(std::fs::read(theme).unwrap(), b"{broken");
    }

    #[test]
    fn failed_preference_loading_remains_visible_and_preserves_the_files() {
        let directory = tempfile::tempdir().unwrap();
        for name in ["gui.json", "gui-theme.json"] {
            std::fs::write(directory.path().join(name), b"{broken").unwrap();
        }
        let mut library = Library::default();
        assert_eq!(
            library.load_preferences(directory.path(), &preferences_store(directory.path())),
            ThemePreferences::default()
        );
        assert!(
            library
                .playback_load_error
                .as_ref()
                .unwrap()
                .contains("gui.json")
        );
        assert!(
            library
                .theme_load_error
                .as_ref()
                .unwrap()
                .contains("gui-theme.json")
        );
        for name in ["gui.json", "gui-theme.json"] {
            assert_eq!(
                std::fs::read(directory.path().join(name)).unwrap(),
                b"{broken"
            );
        }
    }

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
        let closed = Gallery::new(1280.);
        let open = Gallery::new(1280. - inspector_width(1280., None));
        assert_eq!((closed.columns, closed.card_width), (5, 233.));
        assert_eq!((open.columns, open.card_width), (3, 285.));
        assert_eq!(Gallery::new(660. - inspector_width(660., None)).columns, 1);
    }

    #[test]
    fn inspector_resize_keeps_room_for_a_wallpaper_card() {
        assert_eq!(inspector_width(1280., Some(100.)), 264.);
        assert_eq!(inspector_width(1280., Some(520.)), 520.);
        assert_eq!(inspector_width(1280., Some(1000.)), 720.);
        let width = inspector_width(660., Some(520.));
        assert_eq!(width, 396.);
        let gallery = Gallery::new(660. - width);
        assert_eq!((gallery.columns, gallery.card_width), (1, 216.));
    }
}
