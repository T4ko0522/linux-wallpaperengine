use std::{error::Error, io, time::Instant};
use wallpaperengine_app::{
    cli, cli_client,
    daemon::{
        Endpoint, PropertyQueries, Server, format_properties,
        playback::{Playback, settings_directory},
    },
    discovery::SteamDiscovery,
};
use wallpaperengine_protocol::*;
fn discovery() -> io::Result<Option<SteamDiscovery>> {
    match SteamDiscovery::from_environment() {
        Ok(discovery) => Ok(Some(discovery)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let autostart = args == ["--autostart"];
    if autostart
        || args == ["--daemon"]
        || (args.len() == 3 && args[0] == "--daemon" && args[1] == "--expected-socket")
    {
        let screenshot_timer_start = (std::env::var_os("LWE_SCREENSHOT_DELAY_FROM_DAEMON_START")
            .as_deref()
            == Some(std::ffi::OsStr::new("1")))
        .then(Instant::now);
        let settings = settings_directory()?;
        if autostart
            && !wallpaperengine_runtime::settings::SettingsStore::open(&settings)?
                .read()?
                .general
                .autostart
        {
            return Ok(());
        }
        // Keep the guard through worker destruction and the final SDL drain.
        let _signals = unsafe { wallpaperengine_app::daemon::signal::Signals::install()? };
        let endpoint = Endpoint::from_environment()?;
        if args.len() == 3 && endpoint.socket() != std::path::Path::new(&args[2]) {
            return Err(io::Error::other("desktop identity changed during startup").into());
        }
        // This branch is the only SDL owner in this process. Every enabled
        // Scene and Web use this managed service; CLI clients never claim SDL.
        return unsafe {
            wallpaperengine_app::daemon::audio_service::run(move |audio| {
                match Server::with_execution_factory(&endpoint, || {
                    let playback = Playback::open(&settings, args.len() == 1)?
                        .with_audio_client(audio)
                        .with_screenshot_timer_start(screenshot_timer_start);
                    PropertyQueries::new(playback, discovery()?)
                }) {
                    Ok(server) => {
                        server.run_until(wallpaperengine_app::daemon::signal::Signals::requested)
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
                    Err(e) => Err(e),
                }
            })
        }
        .map_err(Into::into);
    }
    let mut structure_query = None;
    let mut operations = match args.as_slice() {
        [flag] if flag == "--status" => vec![Operation::Status {}],
        [flag] if flag == "--resync" => vec![Operation::Resync {}],
        [flag] if flag == "--acquire-client" => vec![Operation::AcquireClient {}],
        [flag, key] if flag == "--result" => vec![Operation::Result {
            target: serde_json::from_str(key)?,
        }],
        _ => {
            let command = cli::parse_args(args.iter().map(String::as_str))?;
            if let cli::Command::Run(options) = &command {
                if options.playback.dump_structure {
                    structure_query = Some(cli::property_query(
                        options,
                        &std::env::current_dir()?,
                        discovery()?.as_ref(),
                    )?);
                }
            }
            match command {
                cli::Command::Help => {
                    println!(
                        "linux-wallpaperengine: --status | --resync | --acquire-client | --result <request-key-json>\nScene, Video and Web desktop playback supports repeated --screen-root or --screen-span OUTPUT,OUTPUT,...\nScene and Video support --scaling default|stretch|fit|fill and --clamp clamp|border|repeat. Use --disable-mouse to ignore pointer input.\nUse --no-fullscreen-pause to keep playing under fullscreen apps, --fullscreen-pause-only-active to pause for the active fullscreen app, and --fullscreen-pause-ignore-appid APP_ID to exclude matching apps. Use --noautomute to keep wallpaper audio playing alongside other apps. Use --fps <1-60> to set the frame rate limit (default 30). Use --web-render-scale <1-100> to set Web render dimensions as a percentage (default 100).\nUse --layer background|bottom|top|overlay to choose the desktop layer (default bottom). Layer changes require layer-shell v2.\nScene playback accepts --disable-particles, --disable-parallax and --render-debug base-only|no-solid-final|pass-log|object=<id>|skip-object=<id>|skip-effect=<id>. Use --dump-structure to print the parsed wallpaper structure. Use --hwdec auto|nvdec-copy|no for Video and embedded Scene video.\nUse --video-decode-size original|output for desktop Video wallpapers. Set it after --screen-root or --screen-span to apply it to that target. The output mode limits video dimensions and FPS and switches once the generated video is ready.\nUse --playlist NAME in window mode or after --screen-root or --screen-span to select a configured playlist.\nChange a running Scene or Web property with --screen-root OUTPUT --set-property NAME=VALUE, or use --screen-span with all outputs of a span.\nOpen an independent Xwayland window with --window <x>x<y>x<width>x<height> (default size 1280x720).\nCapture a wallpaper with --screenshot <ms> --screenshot-output <path>. Use --window <x>x<y>x<width>x<height> to set the capture dimensions (default 1920x1080)."
                    );
                    println!(
                        "Steam library folders are discovered automatically. Set LWE_STEAM_APP_DIR to the absolute wallpaper_engine directory and LWE_STEAM_WORKSHOP_DIR to the absolute parent of Workshop IDs to override discovery."
                    );
                    return Ok(());
                }
                cli::Command::Run(options)
                    if options.operation == cli::Operation::ListProperties =>
                {
                    vec![Operation::ListProperties {
                        query: cli::property_query(
                            &options,
                            &std::env::current_dir()?,
                            discovery()?.as_ref(),
                        )?,
                    }]
                }
                cli::Command::Run(options) if options.operation == cli::Operation::Desktop => {
                    cli::desktop_operations(
                        &options,
                        &std::env::current_dir()?,
                        discovery()?.as_ref(),
                    )?
                }
                cli::Command::Run(options) if options.operation == cli::Operation::SetProperty => {
                    vec![cli::live_property_operation(&options)?]
                }
                cli::Command::Run(options)
                    if matches!(options.operation, cli::Operation::Screenshot(_)) =>
                {
                    vec![cli::screenshot_operation(
                        &options,
                        &std::env::current_dir()?,
                        discovery()?.as_ref(),
                    )?]
                }
                cli::Command::Run(options) => vec![cli::window_operation(
                    &options,
                    &std::env::current_dir()?,
                    discovery()?.as_ref(),
                )?],
            }
        }
    };
    if let Some(query) = structure_query {
        operations.insert(0, Operation::DumpStructure { query });
    }
    if operations.iter().any(|operation| {
        matches!(operation, Operation::Select { .. })
            && !wallpaperengine_app::daemon::playback::supported(operation)
    }) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported_operation: invalid desktop playback options (see --help)",
        )
        .into());
    }
    let endpoint = Endpoint::from_environment()?;
    let mut client = if matches!(operations.as_slice(), [Operation::SetProperty { .. }]) {
        endpoint.connect()?
    } else {
        endpoint.connect_or_start(&std::env::current_exe()?)?
    };
    for operation in operations {
        execute(&endpoint, &mut client, operation)?;
    }
    Ok(())
}

fn execute(
    endpoint: &Endpoint,
    client: &mut wallpaperengine_protocol::client::Client,
    operation: Operation,
) -> Result<(), Box<dyn Error>> {
    let is_list = matches!(operation, Operation::ListProperties { .. });
    let is_structure = matches!(operation, Operation::DumpStructure { .. });
    let overrides = match &operation {
        Operation::ListProperties { query } => query.raw_properties.clone(),
        _ => vec![],
    };
    let reply = cli_client::execute(client, operation, || endpoint.connect())?;
    if let Message::Completed {
        outcome:
            TerminalOutcome::Success {
                result: SuccessResult::Properties { properties },
            },
        ..
    } = &reply
    {
        for property in properties {
            if let Some(raw) = overrides.iter().find(|raw| raw.name == property.name) {
                println!("Applying override value for {}", property.name.as_str());
                if let PropertyConstraints::Combo { options } = &property.constraints {
                    if !options.iter().any(|option| option.key == raw.value) {
                        eprintln!("Combo value not found in combo options: {}", raw.value);
                    }
                }
            }
            print!("{}", format_properties(std::slice::from_ref(property)));
        }
    } else if let Message::Completed {
        outcome:
            TerminalOutcome::Success {
                result: SuccessResult::Structure { structure },
            },
        ..
    } = &reply
    {
        print!("{structure}");
    } else if is_structure {
        return Err(io::Error::other("structure query did not return a complete dump").into());
    } else if is_list {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "property query did not return a complete property list",
        )
        .into());
    } else {
        println!("{}", serde_json::to_string(&reply)?);
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
