mod support;
use serde_json::json;
use std::{fs, io, path::Path, time::Duration};
use support::TempDir;
use wallpaperengine_app::{discovery::SteamDiscovery, playlist::*};

#[test]
fn steam_discovers_app_and_workshop_in_separate_library_folders() {
    let temp = TempDir::new();
    let app = temp.dir("external-app/steamapps/common/wallpaper_engine/assets");
    let item = temp.dir("external-workshop/steamapps/workshop/content/431960/123");
    fs::write(item.join("project.json"), "{}").unwrap();
    let steamapps = temp.dir(".steam/steam/steamapps");
    fs::write(
        steamapps.join("libraryfolders.vdf"),
        format!(
            "\"libraryfolders\" {{ \"1\" {{ \"path\" \"{}\" \"apps\" {{ \"431960\" \"1\" }} }} \"2\" {{ \"path\" \"{}\" }} }}",
            temp.0.join("external-app").display(),
            temp.0.join("external-workshop").display()
        ),
    )
    .unwrap();
    let discovery = SteamDiscovery::new(&temp.0, temp.0.join("bin/app")).unwrap();
    assert_eq!(discovery.assets_directory(None), app);
    assert_eq!(discovery.app_directory().unwrap(), app.parent().unwrap());
    assert_eq!(discovery.workshop_directory("123").unwrap(), item);
    assert_eq!(
        discovery
            .workshop_projects()
            .collect::<io::Result<Vec<_>>>()
            .unwrap(),
        [item]
    );
}

#[test]
fn steam_reads_old_library_lists_and_ignores_invalid_and_duplicate_entries() {
    let temp = TempDir::new();
    let external = temp.dir("external/steamapps/workshop/content/431960/456");
    fs::write(external.join("project.json"), "{}").unwrap();
    let app = temp.dir(".steam/steam/steamapps/common/wallpaper_engine/assets");
    let standard = temp.dir(".local/share/Steam/steamapps/workshop/content/431960/456");
    fs::write(standard.join("project.json"), "{}").unwrap();
    let steamapps = temp.dir(".steam/steam/steamapps");
    fs::write(
        steamapps.join("libraryfolders.vdf"),
        "\"libraryfolders\" { broken",
    )
    .unwrap();
    let config = temp.dir(".steam/steam/config");
    fs::write(config.join("libraryfolders.vdf"), format!(
        "// older format\n\"LibraryFolders\" {{ \"1\" \"{}\" \"2\" \"{}\" \"3\" \"relative\" }}",
        temp.0.join("external").display(), temp.0.join("external").display()
    )).unwrap();
    let discovery = SteamDiscovery::new(&temp.0, temp.0.join("app")).unwrap();
    assert_eq!(discovery.assets_directory(None), app);
    assert_eq!(discovery.workshop_directory("456").unwrap(), standard);
    assert_eq!(
        discovery
            .workshop_projects()
            .collect::<io::Result<Vec<_>>>()
            .unwrap(),
        [standard, external]
    );
}

#[test]
fn steam_prefers_first_extra_library_and_decodes_escaped_paths() {
    let temp = TempDir::new();
    let first = temp.dir("disk \\\"one/steamapps/common/wallpaper_engine/assets");
    temp.dir("disk-two/steamapps/common/wallpaper_engine/assets");
    let config = temp.dir(".local/share/Steam/config");
    let escaped = temp
        .0
        .join("disk \\\"one")
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    fs::write(
        config.join("libraryfolders.vdf"),
        format!(
            "\"libraryfolders\" {{ \"1\" {{ \"path\" \"{escaped}\" }} \"2\" \"{}\" }}",
            temp.0.join("disk-two").display()
        ),
    )
    .unwrap();
    let discovery = SteamDiscovery::new(&temp.0, temp.0.join("bin/app")).unwrap();
    assert_eq!(discovery.assets_directory(None), first);
}

#[test]
fn steam_explicit_directories_override_app_and_workshop_independently() {
    let temp = TempDir::new();
    let app = temp.dir("custom-app");
    let workshop = temp.dir("custom-workshop");
    let item = temp.dir("custom-workshop/123");
    fs::write(item.join("project.json"), "{}").unwrap();
    temp.dir(".steam/steam/steamapps/common/wallpaper_engine/assets");
    temp.dir(".local/share/Steam/steamapps/workshop/content/431960/123");
    let discovery = SteamDiscovery::new(&temp.0, temp.0.join("bin/app"))
        .unwrap()
        .with_directories(Some(app.clone()), Some(workshop));
    assert_eq!(discovery.app_directory().unwrap(), app);
    assert_eq!(discovery.config_path().unwrap(), app.join("config.json"));
    assert_eq!(discovery.assets_directory(None), app.join("assets"));
    assert_eq!(
        discovery.assets_directory(Some(Path::new("/explicit"))),
        Path::new("/explicit")
    );
    assert_eq!(discovery.workshop_directory("123").unwrap(), item);
    assert_eq!(
        discovery
            .workshop_projects()
            .collect::<io::Result<Vec<_>>>()
            .unwrap(),
        [item]
    );
    assert_eq!(
        discovery.workshop_directory("missing").unwrap_err().kind(),
        io::ErrorKind::NotFound
    );

    let app_only = SteamDiscovery::new(&temp.0, temp.0.join("bin/app"))
        .unwrap()
        .with_directories(Some(app), None);
    assert_eq!(
        app_only.workshop_directory("123").unwrap(),
        temp.0
            .join(".local/share/Steam/steamapps/workshop/content/431960/123")
    );
    let workshop_only = SteamDiscovery::new(&temp.0, temp.0.join("bin/app"))
        .unwrap()
        .with_directories(None, Some(temp.0.join("custom-workshop")));
    assert_eq!(
        workshop_only.assets_directory(None),
        temp.0
            .join(".steam/steam/steamapps/common/wallpaper_engine/assets")
    );
}

#[test]
fn steam_app_and_workshop_have_distinct_priorities_and_assets_fallback() {
    let temp = TempDir::new();
    let discovery = SteamDiscovery::new(&temp.0, temp.0.join("bin/app")).unwrap();
    assert_eq!(discovery.assets_directory(None), temp.0.join("bin/assets"));
    assert_eq!(
        discovery.assets_directory(Some(Path::new("/explicit"))),
        Path::new("/explicit")
    );
    let app_first = temp.dir(".steam/steam/steamapps/common/wallpaper_engine/assets");
    temp.dir(".local/share/Steam/steamapps/common/wallpaper_engine/assets");
    let workshop_first = temp.dir(".local/share/Steam/steamapps/workshop/content/431960/123");
    temp.dir(".steam/steam/steamapps/workshop/content/431960/123");
    assert_eq!(discovery.assets_directory(None), app_first);
    assert_eq!(
        discovery.config_path().unwrap(),
        app_first.parent().unwrap().join("config.json")
    );
    assert_eq!(discovery.workshop_directory("123").unwrap(), workshop_first);
    assert_eq!(
        discovery.workshop_directory("missing").unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        discovery.workshop_directory("..").unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
}
#[test]
fn flatpak_and_snap_directories_are_discovered_in_order() {
    let temp = TempDir::new();
    let discovery = SteamDiscovery::new(&temp.0, temp.0.join("app")).unwrap();
    let snap = temp.dir("snap/steam/common/.local/share/Steam/steamapps/common/wallpaper_engine");
    assert_eq!(discovery.app_directory().unwrap(), snap);
    let flatpak = temp.dir(
        ".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/wallpaper_engine",
    );
    assert_eq!(discovery.app_directory().unwrap(), flatpak);
    let flatpak_item = temp.dir(
        ".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/workshop/content/431960/99",
    );
    temp.dir("snap/steam/common/.local/share/Steam/steamapps/workshop/content/431960/99");
    assert_eq!(discovery.workshop_directory("99").unwrap(), flatpak_item);
}
#[test]
fn selected_playlist_overrides_general_and_falls_back_to_selection_name() {
    let temp = TempDir::new();
    let first = temp.dir("first");
    let second = temp.dir("second");
    let file = second.join("project.json");
    fs::write(&file, "{}").unwrap();
    let windows = format!("\\\\?\\C:{}", file.display()).replace('/', "\\");
    let config = json!({"steamuser": {
        "general": {"playlists": [{"name": "same", "items": [first]}]},
        "wallpaperconfig": {"selectedwallpapers": {"same": {"playlist": {"items": [windows], "settings": {"delay": 15, "timeunit": "seconds", "order": "random"}}}}}
    }});
    let path = temp.0.join("config.json");
    fs::write(&path, config.to_string()).unwrap();
    let catalog = PlaylistCatalog::load(&path).unwrap();
    assert!(catalog.diagnostics.is_empty(), "{:?}", catalog.diagnostics);
    assert_eq!(catalog.playlists.len(), 1);
    let playlist = &catalog.playlists["same"];
    assert_eq!(playlist.items, [second]);
    assert_eq!(
        playlist.origin,
        PlaylistOrigin::SelectedWallpaper("same".into())
    );
    assert_eq!(playlist.settings.order, PlaylistOrder::Random);
    assert_eq!(playlist.settings.delay.unit, TimeUnit::Seconds);
    assert_eq!(playlist.settings.delay.duration(), Duration::from_secs(15));
}
#[test]
fn playlist_time_units_are_preserved_and_unknown_units_reject_the_definition() {
    let temp = TempDir::new();
    let item = temp.dir("item");
    for (unit, duration) in [("seconds", 2), ("minutes", 120), ("hours", 7200)] {
        let config = json!({"steamuser": {"general": {"playlists": [{"name": "test", "items": [item], "settings": {"delay": 2, "timeunit": unit}}]}}});
        let catalog = PlaylistCatalog::parse(&config.to_string()).unwrap();
        assert_eq!(
            catalog.playlists["test"].settings.delay.duration(),
            Duration::from_secs(duration)
        );
    }
    for settings in [
        json!({"timeunit":"fortnights"}),
        json!({"delay":-1}),
        json!({"delay":1.5}),
        json!({"delay":4294967296u64}),
        json!({"order":"unknown"}),
        json!({"updateonpause":"yes"}),
    ] {
        let config = json!({"steamuser": {"general": {"playlists": [{"name":"test", "items":[item], "settings":settings}]}}});
        let catalog = PlaylistCatalog::parse(&config.to_string()).unwrap();
        assert!(catalog.playlists.is_empty());
        assert!(!catalog.diagnostics.is_empty());
    }
}
#[test]
fn malformed_config_is_an_error_and_invalid_items_are_reported_without_losing_valid_items() {
    assert!(PlaylistCatalog::parse("{").is_err());
    assert!(PlaylistCatalog::parse("{}").is_err());
    let temp = TempDir::new();
    let item = temp.dir("item");
    assert!(PlaylistCatalog::load(&temp.0.join("absent.json")).is_err());
    let config = json!({"steamuser": {"general": {"playlists": [
        {"name":"test", "items":[item, temp.0.join("absent"), 42, ""]},
        {"name":"no-items"}, {"name":"empty", "items":[]}, 42
    ]}}});
    let catalog = PlaylistCatalog::parse(&config.to_string()).unwrap();
    assert_eq!(catalog.playlists.len(), 1);
    assert_eq!(catalog.playlists["test"].items, [item]);
    assert_eq!(
        catalog.playlists["test"].settings.delay,
        PlaylistDelay {
            value: 60,
            unit: TimeUnit::Minutes
        }
    );
    assert_eq!(catalog.diagnostics.len(), 6);
}
#[test]
fn playlist_settings_require_an_object() {
    let temp = TempDir::new();
    let item = temp.dir("item");
    let config = json!({"steamuser": {"general": {"playlists": [{"name":"test", "items":[item], "settings":[15,"seconds","timer","random",false,false]}]}}});
    let catalog = PlaylistCatalog::parse(&config.to_string()).unwrap();
    assert!(catalog.playlists.is_empty());
    assert_eq!(catalog.diagnostics.len(), 1);
}
#[test]
fn parsed_wallpaper_inputs_resolve_through_the_public_discovery_api() {
    use wallpaperengine_app::cli::{Command, Wallpaper, parse_args};
    let temp = TempDir::new();
    let item = temp.dir(".local/share/Steam/steamapps/workshop/content/431960/123");
    let discovery = SteamDiscovery::new(&temp.0, temp.0.join("app")).unwrap();
    let catalog = PlaylistCatalog::parse(
        &json!({"steamuser":{"general":{"playlists":[{"name":"chosen","items":[item]}]}}})
            .to_string(),
    )
    .unwrap();
    for args in [vec!["123"], vec!["--playlist", "chosen"]] {
        let Command::Run(options) = parse_args(args).unwrap() else {
            panic!("expected run")
        };
        assert_eq!(
            discovery
                .wallpaper_path(options.default.wallpaper.as_ref().unwrap(), &catalog)
                .unwrap(),
            item
        );
    }
    assert_eq!(
        discovery
            .wallpaper_path(&Wallpaper::Path("./local".into()), &catalog)
            .unwrap(),
        Path::new("./local")
    );
    assert!(
        discovery
            .wallpaper_path(&Wallpaper::PlaylistFirst("missing".into()), &catalog)
            .is_err()
    );
}

#[test]
fn explicit_workshop_scan_reports_the_failed_directory() {
    let temp = TempDir::new();
    let root = temp.0.join("missing-workshop");
    let discovery = SteamDiscovery::new(&temp.0, temp.0.join("app"))
        .unwrap()
        .with_directories(None, Some(root.clone()));
    let errors = discovery
        .workshop_projects()
        .collect::<io::Result<Vec<_>>>()
        .unwrap_err();
    assert!(errors.to_string().contains(root.to_str().unwrap()));
    assert_eq!(errors.kind(), io::ErrorKind::NotFound);
}

#[test]
fn workshop_scan_keeps_other_libraries_when_one_root_is_unreadable() {
    let temp = TempDir::new();
    let good = temp.dir(".local/share/Steam/steamapps/workshop/content/431960/123");
    fs::write(good.join("project.json"), "{}").unwrap();
    let broken_parent = temp.dir(".steam/steam/steamapps/workshop/content");
    let broken = broken_parent.join("431960");
    fs::write(&broken, b"not a directory").unwrap();
    let discovery = SteamDiscovery::new(&temp.0, temp.0.join("app")).unwrap();
    let mut paths = Vec::new();
    let mut errors = Vec::new();
    for result in discovery.workshop_projects() {
        match result {
            Ok(path) => paths.push(path),
            Err(error) => errors.push(error.to_string()),
        }
    }
    assert_eq!(paths, [good]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains(broken.to_str().unwrap()));
}
