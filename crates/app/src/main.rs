use std::{error::Error, io};
use wallpaperengine_app::{
    cli, cli_client,
    daemon::{
        Endpoint, PropertyQueries, Server, format_properties,
        playback::{Playback, settings_directory},
    },
    discovery::SteamDiscovery,
};
use wallpaperengine_protocol::*;
fn discovery() -> Option<SteamDiscovery> {
    SteamDiscovery::new(std::env::var_os("HOME")?, std::env::current_exe().ok()?).ok()
}
fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--daemon"]
        || (args.len() == 3 && args[0] == "--daemon" && args[1] == "--expected-socket")
    {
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
                    let playback = Playback::open(settings_directory()?, args.len() == 1)?
                        .with_audio_client(audio);
                    PropertyQueries::new(playback, discovery())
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
    let operations = match args.as_slice() {
        [flag] if flag == "--status" => vec![Operation::Status {}],
        [flag] if flag == "--resync" => vec![Operation::Resync {}],
        [flag] if flag == "--acquire-client" => vec![Operation::AcquireClient {}],
        [flag, key] if flag == "--result" => vec![Operation::Result {
            target: serde_json::from_str(key)?,
        }],
        _ => match cli::parse_args(args.iter().map(String::as_str))? {
            cli::Command::Help => {
                println!(
                    "linux-wallpaperengine: --status | --resync | --acquire-client | --result <request-key-json>\nScene, Video and Web desktop playback supports repeated --screen-root or --screen-span OUTPUT,OUTPUT,... and requires --scaling stretch, --layer background, --no-fullscreen-pause, --noautomute and --disable-mouse. Web additionally requires --no-audio-processing. Use --fps <1-60> to set the frame rate limit (default 30).\nUse --playlist NAME in window mode or after --screen-root or --screen-span to select a configured playlist.\nChange a running Scene property with --screen-root OUTPUT --set-property NAME=VALUE, or use --screen-span with all outputs of a span.\nOpen an independent Xwayland window with --window <x>x<y>x<width>x<height> (default size 1280x720).\nCapture a wallpaper with --screenshot <ms> --screenshot-output <path>. Use --window <x>x<y>x<width>x<height> to set the capture dimensions (default 1920x1080)."
                );
                return Ok(());
            }
            cli::Command::Run(options) if options.operation == cli::Operation::ListProperties => {
                vec![Operation::ListProperties {
                    query: cli::property_query(
                        &options,
                        &std::env::current_dir()?,
                        discovery().as_ref(),
                    )?,
                }]
            }
            cli::Command::Run(options) if options.operation == cli::Operation::Desktop => {
                cli::desktop_operations(&options, &std::env::current_dir()?, discovery().as_ref())?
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
                    discovery().as_ref(),
                )?]
            }
            cli::Command::Run(options) => vec![cli::window_operation(
                &options,
                &std::env::current_dir()?,
                discovery().as_ref(),
            )?],
        },
    };
    if operations.iter().any(|operation| {
        matches!(operation, Operation::Select { .. })
            && !wallpaperengine_app::daemon::playback::supported(operation)
    }) {
        return Err(io::Error::new(io::ErrorKind::Unsupported,
            "unsupported_operation: desktop playback requires 1-60 FPS, background layer, stretch/clamp, and disabled fullscreen pause, automute and mouse; typed properties and render debug are not supported (see --help)").into());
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
