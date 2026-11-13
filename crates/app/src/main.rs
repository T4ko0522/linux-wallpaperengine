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
    let operation = match args.as_slice() {
        [flag] if flag == "--status" => Some(Operation::Status {}),
        [flag] if flag == "--resync" => Some(Operation::Resync {}),
        [flag] if flag == "--acquire-client" => Some(Operation::AcquireClient {}),
        [flag, key] if flag == "--result" => Some(Operation::Result {
            target: serde_json::from_str(key)?,
        }),
        _ => match cli::parse_args(args.iter().map(String::as_str))? {
            cli::Command::Help => {
                println!(
                    "linux-wallpaperengine: --status | --resync | --acquire-client | --result <request-key-json>\nScene/Web desktop playback requires one --screen-root, --scaling stretch, --layer background, --no-fullscreen-pause, --noautomute, --no-audio-processing --disable-mouse. Use --fps 60 to select 60 FPS (default 30)."
                );
                return Ok(());
            }
            cli::Command::Run(options) if options.operation == cli::Operation::ListProperties => {
                Some(Operation::ListProperties {
                    query: cli::property_query(
                        &options,
                        &std::env::current_dir()?,
                        discovery().as_ref(),
                    )?,
                })
            }
            cli::Command::Run(options) if options.operation == cli::Operation::Desktop => Some(
                cli::desktop_operation(&options, &std::env::current_dir()?, discovery().as_ref())?,
            ),
            cli::Command::Run(_) => None,
        },
    };
    if operation.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported_operation: renderer and configuration execution are not connected",
        )
        .into());
    }
    if let Some(operation @ Operation::Select { .. }) = &operation {
        if !wallpaperengine_app::daemon::playback::supported(operation) {
            return Err(io::Error::new(io::ErrorKind::Unsupported,
                "unsupported_operation: Scene/Web desktop requires 30 or 60 FPS, background layer, stretch/clamp, no fullscreen pause, automute, audio processing or mouse; property overrides and render debug are not supported (see --help)").into());
        }
    }
    let endpoint = Endpoint::from_environment()?;
    let mut client = endpoint.connect_or_start(&std::env::current_exe()?)?;
    let operation = operation.unwrap();
    let is_list = matches!(operation, Operation::ListProperties { .. });
    let overrides = match &operation {
        Operation::ListProperties { query } => query.raw_properties.clone(),
        _ => vec![],
    };
    let reply = cli_client::execute(&mut client, operation, || endpoint.connect())?;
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
