use std::{error::Error, io, time::Instant};
use wallpaperengine_app::{
    cli, cli_client,
    daemon::{
        Endpoint, PropertyQueries, Server, format_properties,
        playback::{Playback, config_path, settings_directory, settings_store},
    },
    discovery::SteamDiscovery,
};
use wallpaperengine_protocol::*;
use wallpaperengine_runtime::settings::{Config, SettingsStore};
fn discovery() -> io::Result<Option<SteamDiscovery>> {
    match SteamDiscovery::from_environment() {
        Ok(discovery) => Ok(Some(discovery)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag, path] if flag == "--check-config" => {
            Config::read(std::path::Path::new(path))?;
            return Ok(());
        }
        [flag] if flag == "--reload" => return Ok(settings_store()?.reload()?),
        [flag] if flag == "--dump-config" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&settings_store()?.config()?.effective())?
            );
            return Ok(());
        }
        [flag, patch] if flag == "--set-config" => {
            return Ok(settings_store()?.patch_config(patch)?);
        }
        _ => {}
    }
    let custom = args.len() == 3 && args[0] == "--daemon" && args[1] == "--config";
    let autostart = args == ["--autostart"];
    if autostart
        || custom
        || args == ["--daemon"]
        || (args.len() == 3 && args[0] == "--daemon" && args[1] == "--expected-socket")
    {
        let screenshot_timer_start = (std::env::var_os("LWE_SCREENSHOT_DELAY_FROM_DAEMON_START")
            .as_deref()
            == Some(std::ffi::OsStr::new("1")))
        .then(Instant::now);
        let settings = settings_directory()?;
        let default = config_path()?;
        let path = if custom {
            let p = std::env::current_dir()?.join(&args[2]);
            Config::read(&p)?;
            p
        } else {
            default.clone()
        };
        let active_path = path.clone();
        let open_store = move || {
            SettingsStore::open_at(&settings, &path, default.parent().unwrap())
                .map_err(io::Error::other)
        };
        if autostart && !open_store()?.read()?.general.autostart {
            return Ok(());
        }
        // Keep the guard through worker destruction and the final SDL drain.
        let _signals = unsafe { wallpaperengine_app::daemon::signal::Signals::install()? };
        let endpoint = Endpoint::from_environment()?;
        if !custom && args.len() == 3 && endpoint.socket() != std::path::Path::new(&args[2]) {
            return Err(io::Error::other("desktop identity changed during startup").into());
        }
        // This branch is the only SDL owner in this process. Every enabled
        // Scene and Web use this managed service; CLI clients never claim SDL.
        return unsafe {
            wallpaperengine_app::daemon::audio_service::run(move |audio| {
                match Server::with_config_factory(&endpoint, Some(&active_path), || {
                    let playback = Playback::from_store(open_store()?, custom || args.len() == 1)?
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
                    print!("{}", include_str!("help.txt"));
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
