use gpui::RenderImage;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use wallpaperengine_app::{
    cli_client,
    daemon::{Endpoint, playback::settings_directory},
    discovery::SteamDiscovery,
};
use wallpaperengine_platform::wayland::WaylandHost;
use wallpaperengine_protocol::{client::Client, *};
use wallpaperengine_runtime::settings::{GeneralPatch, SettingsStore};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone)]
pub struct Project {
    pub title: String,
    pub path: FilePath,
    pub web: bool,
}

impl Project {
    pub fn open(path: &Path) -> Result<Self> {
        let path = path.canonicalize()?;
        let project = path.join("project.json");
        if !project.metadata()?.is_file() {
            return Err(io::Error::other("Wallpaper project requires a project.json file").into());
        }
        let mut json = Vec::new();
        File::open(project)?
            .take(MAX_BODY_BYTES as u64 + 1)
            .read_to_end(&mut json)?;
        if json.len() > MAX_BODY_BYTES {
            return Err(io::Error::other("Project metadata exceeds 1 MiB").into());
        }
        let metadata: serde_json::Value = serde_json::from_slice(&json)?;
        let kind = metadata["type"].as_str().unwrap_or_default();
        if !matches!(kind, "scene" | "video" | "web") {
            return Err(io::Error::other("Unsupported wallpaper type").into());
        }
        Ok(Self {
            title: metadata["title"]
                .as_str()
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("Wallpaper")
                })
                .into(),
            path: FilePath::new(
                path.to_str()
                    .ok_or_else(|| io::Error::other("Wallpaper path is not UTF-8"))?,
            )?,
            web: kind == "web",
        })
    }

    pub fn wallpaper(&self, properties: Vec<RawProperty>) -> Wallpaper {
        let mut wallpaper = Wallpaper::new(WallpaperSource::Path {
            path: self.path.clone(),
        });
        wallpaper.raw_properties = properties;
        wallpaper.playback.layer = Layer::Background;
        wallpaper.playback.pause_on_fullscreen = false;
        wallpaper.playback.automute = false;
        wallpaper.playback.mouse_enabled = false;
        wallpaper.playback.audio_processing = !self.web;
        wallpaper.presentation.scaling = Scaling::Stretch;
        wallpaper
    }

    pub fn properties(&self, raw_properties: Vec<RawProperty>) -> Result<Vec<PropertyDefinition>> {
        let Message::Completed {
            outcome:
                TerminalOutcome::Success {
                    result: SuccessResult::Properties { properties },
                },
            ..
        } = run(Operation::ListProperties {
            query: ProjectQuery {
                source: ProjectSource::Path {
                    path: self.path.clone(),
                },
                caller_directory: self.path.clone(),
                assets_override: None,
                raw_properties,
            },
        })?
        else {
            return Err(io::Error::other("Expected the wallpaper property list").into());
        };
        Ok(properties)
    }
}

pub struct Catalog {
    pub projects: Vec<Project>,
    pub outputs: Vec<OutputId>,
    pub autostart: bool,
}

fn store() -> Result<SettingsStore> {
    Ok(SettingsStore::open(settings_directory()?)?)
}

pub fn set_autostart(value: bool) -> std::result::Result<bool, String> {
    (|| -> Result<bool> {
        store()?.update_general(GeneralPatch {
            autostart: Some(value),
            ..Default::default()
        })?;
        Ok(value)
    })()
    .map_err(|error| error.to_string())
}

pub fn discover() -> std::result::Result<Catalog, String> {
    (|| -> Result<Catalog> {
        let snapshot = store()?.read()?;
        let mut paths = BTreeSet::new();
        if let Some(discovery) = std::env::var_os("HOME")
            .and_then(|home| SteamDiscovery::new(home, std::env::current_exe().ok()?).ok())
        {
            paths.extend(discovery.workshop_projects());
        }
        for assignment in snapshot.assignments.values() {
            if let WallpaperSource::Path { path } = &assignment.wallpaper.source {
                paths.insert(PathBuf::from(path.as_str()));
            }
        }
        let mut projects: Vec<_> = paths
            .iter()
            .filter_map(|path| Project::open(path).ok())
            .collect();
        projects.sort_by(|a, b| a.title.cmp(&b.title));
        let mut seen = BTreeSet::new();
        projects.retain(|project| seen.insert(project.path.clone()));
        let mut outputs: BTreeSet<_> = snapshot.assignments.keys().cloned().collect();
        if let Ok(host) = WaylandHost::<()>::connect(30) {
            outputs.extend(
                host.outputs()
                    .into_iter()
                    .filter_map(|info| OutputId::new(info.name?).ok()),
            );
        }
        Ok(Catalog {
            projects,
            outputs: outputs.into_iter().collect(),
            autostart: snapshot.general.autostart,
        })
    })()
    .map_err(|error| error.to_string())
}

fn endpoint() -> Result<(Endpoint, PathBuf)> {
    let daemon = std::env::current_exe()?.with_file_name("wallpaperengine-app");
    Ok((Endpoint::from_environment()?, daemon))
}

fn run(operation: Operation) -> Result<Message> {
    let (endpoint, daemon) = endpoint()?;
    let mut client = endpoint.connect_or_start(&daemon)?;
    Ok(cli_client::execute(&mut client, operation, || {
        endpoint.connect()
    })?)
}

pub fn apply(output: OutputId, wallpaper: Wallpaper) -> std::result::Result<(), String> {
    run(Operation::Select {
        target: SelectionTarget::Independent {
            outputs: vec![output],
        },
        wallpaper,
    })
    .map(|_| ())
    .map_err(|error| error.to_string())
}

pub fn stop(output: OutputId) -> std::result::Result<(), String> {
    run(Operation::Stop {
        targets: Targets::Outputs {
            outputs: vec![output],
        },
    })
    .map(|_| ())
    .map_err(|error| error.to_string())
}

pub struct Preview {
    client: Client,
    scope: ClientScope,
    scope_expires: Instant,
    session: SessionId,
    release: Option<PreviewFrameId>,
    size: Dimensions,
    next_id: u64,
}

impl Preview {
    pub fn open(wallpaper: Wallpaper, size: Dimensions) -> Result<Self> {
        let (endpoint, daemon) = endpoint()?;
        let mut client = endpoint.connect_or_start(&daemon)?;
        let mut next_id = 0;
        let (scope, scope_expires) = acquire(&mut client, &mut next_id)?;
        let outcome = mutate(
            &mut client,
            &scope,
            &mut next_id,
            Operation::OpenPreview {
                wallpaper,
                size,
                muted: true,
            },
        )?;
        let SuccessResult::SessionOpened {
            session_id: session,
        } = outcome
        else {
            return Err(io::Error::other("Unexpected preview completion").into());
        };
        Ok(Self {
            client,
            scope,
            scope_expires,
            session,
            release: None,
            size,
            next_id,
        })
    }

    pub fn resize(&mut self, size: Dimensions) -> Result<()> {
        if size != self.size {
            if Instant::now() >= self.scope_expires {
                (self.scope, self.scope_expires) = acquire(&mut self.client, &mut self.next_id)?;
            }
            let outcome = mutate(
                &mut self.client,
                &self.scope,
                &mut self.next_id,
                Operation::ResizePreview {
                    session_id: self.session.clone(),
                    size,
                },
            )?;
            if !matches!(outcome, SuccessResult::PreviewResized { .. }) {
                return Err(io::Error::other("Unexpected preview resize completion").into());
            }
            self.size = size;
        }
        Ok(())
    }

    pub fn frame(&mut self) -> Result<Option<Arc<RenderImage>>> {
        let release = self.release.take();
        let Some(frame) = self.frame_reply(release)? else {
            return Ok(None);
        };
        self.release = Some(frame.id);
        read_image(frame, self.size).map(Some)
    }

    fn frame_reply(&mut self, release: Option<PreviewFrameId>) -> Result<Option<PreviewFrame>> {
        let id = next_request(&mut self.next_id)?;
        self.client.send(
            id.clone(),
            Some(self.scope.clone()),
            Operation::PreviewFrame {
                session_id: self.session.clone(),
                release,
            },
        )?;
        match self.client.receive()? {
            Message::Reply {
                id: reply,
                result: QueryResult::PreviewFrame { frame },
            } if reply == id => Ok(frame),
            Message::Rejected { error, .. } => Err(io::Error::other(error.message).into()),
            _ => Err(io::Error::other("Unexpected preview image response").into()),
        }
    }
}

fn next_request(next: &mut u64) -> Result<RequestId> {
    *next = next
        .checked_add(1)
        .ok_or_else(|| io::Error::other("Preview requests exhausted"))?;
    Ok(RequestId::new(format!("preview-{next}"))?)
}

fn acquire(client: &mut Client, next: &mut u64) -> Result<(ClientScope, Instant)> {
    let sent = Instant::now();
    let request = next_request(next)?;
    client.send(request.clone(), None, Operation::AcquireClient {})?;
    match client.receive()? {
        Message::Reply {
            id,
            result: QueryResult::Client { lease, server_time },
        } if id == request => {
            let remaining = lease.expires_at.0.saturating_sub(server_time.0);
            let renew = Duration::from_millis(remaining.saturating_sub(5_000));
            Ok((lease.scope, sent.checked_add(renew).unwrap_or(sent)))
        }
        Message::Rejected { error, .. } => Err(io::Error::other(error.message).into()),
        _ => Err(io::Error::other("Unexpected preview client response").into()),
    }
}

fn mutate(
    client: &mut Client,
    scope: &ClientScope,
    next: &mut u64,
    operation: Operation,
) -> Result<SuccessResult> {
    let id = next_request(next)?;
    client.send(id.clone(), Some(scope.clone()), operation)?;
    let key = RequestKey {
        scope: scope.clone(),
        request_id: id,
    };
    match client.receive()? {
        Message::Accepted { key: reply } if reply == key => {}
        Message::Rejected { error, .. } => return Err(io::Error::other(error.message).into()),
        _ => return Err(io::Error::other("Unexpected preview acceptance").into()),
    }
    match client.receive_blocking()? {
        Message::Completed {
            key: reply,
            outcome,
        } if reply == key => match outcome {
            TerminalOutcome::Success { result } => Ok(result),
            TerminalOutcome::Failed { error, .. } => Err(io::Error::other(error.message).into()),
            _ => Err(io::Error::other("Preview operation cancelled").into()),
        },
        _ => Err(io::Error::other("Unexpected preview completion").into()),
    }
}

fn read_image(frame: PreviewFrame, expected: Dimensions) -> Result<Arc<RenderImage>> {
    let width = frame.size.width.get();
    let height = frame.size.height.get();
    if frame.size != expected || frame.stride != width * 4 {
        return Err(io::Error::other("Unexpected preview image dimensions").into());
    }
    let mut rgba = vec![0; (frame.stride * height) as usize];
    File::open(frame.path.as_str())?.read_exact(&mut rgba)?;
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    if !frame.top_left {
        let stride = frame.stride as usize;
        for row in 0..height as usize / 2 {
            let opposite = (height as usize - 1 - row) * stride;
            let (first, second) = rgba.split_at_mut(opposite);
            first[row * stride..][..stride].swap_with_slice(&mut second[..stride]);
        }
    }
    let buffer =
        image::RgbaImage::from_raw(width, height, rgba).expect("validated frame dimensions");
    Ok(Arc::new(RenderImage::new(smallvec::smallvec![
        image::Frame::new(buffer)
    ])))
}
