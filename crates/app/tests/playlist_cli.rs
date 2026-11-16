#[allow(dead_code)]
mod support;

use std::path::Path;
use support::TempDir;
use wallpaperengine_app::{cli, discovery::SteamDiscovery};
use wallpaperengine_protocol::{self as p, Operation, WallpaperSource};

fn options(args: &[&str]) -> Box<cli::CliOptions> {
    let cli::Command::Run(options) = cli::parse_args(args.iter().copied()).unwrap() else {
        panic!("expected playback options")
    };
    options
}

fn discovery(temp: &TempDir) -> SteamDiscovery {
    // The catalog intentionally does not exist: only the daemon resolves its contents.
    temp.dir(".steam/steam/steamapps/common/wallpaper_engine");
    SteamDiscovery::new(&temp.0, temp.0.join("app")).unwrap()
}

fn source(operation: &Operation) -> &WallpaperSource {
    let Operation::Select { wallpaper, .. } = operation else {
        panic!("expected desktop selection")
    };
    &wallpaper.source
}

#[test]
fn independent_playlists_preserve_names_and_argument_order_without_reading_catalog() {
    let temp = TempDir::new();
    let discovery = discovery(&temp);
    let options = options(&[
        "--assets-dir",
        "assets",
        "--property",
        "clock=on",
        "--screen-root",
        "A",
        "--playlist",
        "first",
        "--bg",
        "./chosen",
        "--screen-root",
        "B",
        "--bg",
        "./discarded",
        "--playlist",
        "second",
    ]);
    let operations =
        cli::desktop_operations(&options, Path::new("/caller"), Some(&discovery)).unwrap();
    assert_eq!(operations.len(), 2);
    for (index, (name, initial_project)) in [
        (
            "first",
            Some(p::ProjectSource::Path {
                path: p::FilePath::new("/caller/./chosen").unwrap(),
            }),
        ),
        ("second", None),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            source(&operations[index]),
            &WallpaperSource::Playlist {
                name: p::PlaylistName::new(name).unwrap(),
                catalog_path: p::FilePath::new(discovery.config_path().unwrap().to_str().unwrap())
                    .unwrap(),
                initial_project,
            }
        );
        let Operation::Select { wallpaper, .. } = &operations[index] else {
            unreachable!()
        };
        assert_eq!(
            wallpaper.raw_properties,
            vec![p::RawProperty {
                name: p::PropertyName::new("clock").unwrap(),
                value: "on".into(),
            }]
        );
        assert_eq!(
            wallpaper.assets_override.as_ref().unwrap().as_str(),
            "/caller/assets"
        );
    }
}

#[test]
fn span_playlist_keeps_explicit_workshop_initial_project_unresolved() {
    let temp = TempDir::new();
    let discovery = discovery(&temp);
    for args in [
        vec!["--screen-span", "A,B", "--bg", "111", "--playlist", "P"],
        vec!["--screen-span", "A,B", "--playlist", "P", "--bg", "111"],
    ] {
        let options = options(&args);
        let operations =
            cli::desktop_operations(&options, Path::new("/caller"), Some(&discovery)).unwrap();
        let WallpaperSource::Playlist {
            initial_project, ..
        } = source(&operations[0])
        else {
            panic!("playlist was collapsed")
        };
        assert_eq!(
            initial_project,
            &Some(p::ProjectSource::Workshop {
                id: p::WorkshopId::new("111").unwrap()
            })
        );
        assert!(
            matches!(&operations[0], Operation::Select { target: p::SelectionTarget::Span { outputs }, .. } if outputs.len() == 2)
        );
    }
}

#[test]
fn span_playlist_uses_final_default_background_only_as_explicit_initial_project() {
    let temp = TempDir::new();
    let discovery = discovery(&temp);
    let options = options(&[
        "./initial",
        "--screen-span",
        "A,B",
        "--playlist",
        "P",
        "--screen-root",
        "C",
        "--bg",
        "./final",
    ]);
    let operations =
        cli::desktop_operations(&options, Path::new("/caller"), Some(&discovery)).unwrap();
    assert!(matches!(source(&operations[0]), WallpaperSource::Playlist {
        initial_project: Some(p::ProjectSource::Path { path }), ..
    } if path.as_str() == "/caller/./final"));
    assert!(
        matches!(source(&operations[1]), WallpaperSource::Path { path } if path.as_str() == "/caller/./final")
    );
}

#[test]
fn default_window_playlist_does_not_override_an_explicit_desktop_background() {
    let options = options(&[
        "--playlist",
        "window-only",
        "--screen-root",
        "A",
        "--bg",
        "./scene",
        "--assets-dir",
        "assets",
    ]);
    let operations = cli::desktop_operations(&options, Path::new("/caller"), None).unwrap();
    assert!(
        matches!(source(&operations[0]), WallpaperSource::Path { path } if path.as_str() == "/caller/./scene")
    );
}

#[test]
fn window_playlist_keeps_latest_catalog_selection_without_an_explicit_initial_project() {
    let temp = TempDir::new();
    let discovery = discovery(&temp);
    for args in [
        vec!["--playlist", "old", "--playlist", "P"],
        vec!["123", "--playlist", "P", "--bg", "456"],
        vec!["--window", "10x20x160x96", "--playlist", "P"],
    ] {
        let options = options(&args);
        let operation =
            cli::window_operation(&options, Path::new("/caller"), Some(&discovery)).unwrap();
        let Operation::Window { wallpaper, .. } = operation else {
            panic!("expected window")
        };
        assert_eq!(
            wallpaper.source,
            WallpaperSource::Playlist {
                name: p::PlaylistName::new("P").unwrap(),
                catalog_path: p::FilePath::new(discovery.config_path().unwrap().to_str().unwrap())
                    .unwrap(),
                initial_project: None,
            }
        );
    }
}

#[test]
fn default_playlist_is_not_implicitly_inherited_by_desktop_targets() {
    let temp = TempDir::new();
    let discovery = discovery(&temp);
    let options = options(&["--playlist", "window-only", "--screen-root", "A"]);
    let error =
        cli::desktop_operations(&options, Path::new("/caller"), Some(&discovery)).unwrap_err();
    assert!(
        error.to_string().contains("must follow a target"),
        "{error}"
    );
}
