#[allow(dead_code)]
mod support;

use serde_json::json;
use std::{collections::BTreeSet, fs, path::PathBuf, time::Duration};
use support::TempDir;
use wallpaperengine_app::playlist::playback::Cursor;
use wallpaperengine_protocol::{
    FilePath, PlaylistName, ProjectSource, PropertyName, RawProperty, Wallpaper, WallpaperSource,
};

fn fixture(items: usize, settings: serde_json::Value) -> (TempDir, Wallpaper, Vec<PathBuf>) {
    let temp = TempDir::new();
    let paths = (0..items)
        .map(|i| temp.dir(&format!("item-{i}")))
        .collect::<Vec<_>>();
    let catalog = temp.0.join("config.json");
    fs::write(
        &catalog,
        json!({"steamuser":{"general":{"playlists":[{
            "name":"evening", "items":paths, "settings":settings,
        }]}}})
        .to_string(),
    )
    .unwrap();
    let wallpaper = Wallpaper::new(WallpaperSource::Playlist {
        name: PlaylistName::new("evening").unwrap(),
        catalog_path: FilePath::new(catalog.to_str().unwrap()).unwrap(),
        initial_project: None,
    });
    (temp, wallpaper, paths)
}

fn path(cursor: &Cursor) -> PathBuf {
    let WallpaperSource::Path { path } = cursor.wallpaper().source else {
        panic!("playback resolves each item to a path")
    };
    path.as_str().into()
}

#[test]
fn sequential_items_wrap_and_preserve_options_and_raw_properties() {
    let (_temp, mut wallpaper, items) = fixture(3, json!({"delay":2,"timeunit":"seconds"}));
    wallpaper.playback.audio_enabled = false;
    wallpaper.playback.fps = 15.try_into().unwrap();
    wallpaper.raw_properties.push(RawProperty {
        name: PropertyName::new("enabled").unwrap(),
        value: "true".into(),
    });
    let cursor = Cursor::load(wallpaper.clone()).unwrap();
    assert_eq!(path(&cursor), items[0]);
    assert_eq!(path(&cursor.next()), items[1]);
    assert_eq!(path(&cursor.next().next()), items[2]);
    assert_eq!(path(&cursor.next().next().next()), items[0]);
    let mut expected = wallpaper;
    expected.source = WallpaperSource::Path {
        path: FilePath::new(items[1].to_str().unwrap()).unwrap(),
    };
    assert_eq!(cursor.next().wallpaper(), expected);
    assert_eq!(cursor.interval(), Some(Duration::from_secs(2)));
    assert!(!cursor.update_on_pause());
}

#[test]
fn explicit_initial_project_continues_from_its_catalog_position() {
    let (_temp, mut wallpaper, items) = fixture(3, json!({}));
    let WallpaperSource::Playlist {
        initial_project, ..
    } = &mut wallpaper.source
    else {
        unreachable!()
    };
    *initial_project = Some(ProjectSource::Path {
        path: FilePath::new(items[1].to_str().unwrap()).unwrap(),
    });
    let cursor = Cursor::load(wallpaper).unwrap();
    assert_eq!(path(&cursor), items[1]);
    assert_eq!(path(&cursor.next()), items[2]);
    assert_eq!(path(&cursor.next().next()), items[0]);
}

#[test]
fn relative_components_in_the_initial_project_use_the_catalog_position() {
    let (temp, mut wallpaper, items) = fixture(3, json!({}));
    let WallpaperSource::Playlist {
        initial_project, ..
    } = &mut wallpaper.source
    else {
        unreachable!()
    };
    *initial_project = Some(ProjectSource::Path {
        path: FilePath::new(format!("{}/./item-1", temp.0.display())).unwrap(),
    });
    let cursor = Cursor::load(wallpaper).unwrap();
    assert_eq!(path(&cursor.next()), items[2]);
}

#[test]
fn initial_project_outside_the_catalog_is_followed_by_the_first_item() {
    let (temp, mut wallpaper, items) = fixture(2, json!({}));
    let initial = temp.dir("explicit");
    let WallpaperSource::Playlist {
        initial_project, ..
    } = &mut wallpaper.source
    else {
        unreachable!()
    };
    *initial_project = Some(ProjectSource::Path {
        path: FilePath::new(initial.to_str().unwrap()).unwrap(),
    });
    let cursor = Cursor::load(wallpaper).unwrap();
    assert_eq!(path(&cursor), initial);
    assert_eq!(path(&cursor.next()), items[0]);
    assert_eq!(path(&cursor.next().next()), items[1]);
}

#[test]
fn random_order_visits_every_item_once_per_cycle() {
    let (_temp, wallpaper, items) = fixture(5, json!({"order":"random"}));
    let mut cursor = Cursor::load(wallpaper).unwrap();
    assert_eq!(path(&cursor), items[0]);
    let expected = items.into_iter().collect::<BTreeSet<_>>();
    for _ in 0..4 {
        let mut visited = BTreeSet::new();
        for _ in 0..5 {
            assert!(
                visited.insert(path(&cursor)),
                "an item repeated before the cycle ended"
            );
            cursor = cursor.next();
        }
        assert_eq!(visited, expected);
    }
}

#[test]
fn single_item_random_playlist_can_continue() {
    let (_temp, wallpaper, items) = fixture(1, json!({"order":"random"}));
    let cursor = Cursor::load(wallpaper).unwrap();
    assert_eq!(path(&cursor.next()), items[0]);
}

#[test]
fn timer_units_and_pause_policy_are_retained() {
    for (unit, seconds) in [("seconds", 2), ("minutes", 120), ("hours", 7200)] {
        let (_temp, wallpaper, _) =
            fixture(1, json!({"delay":2,"timeunit":unit,"updateonpause":true}));
        let cursor = Cursor::load(wallpaper).unwrap();
        assert_eq!(cursor.interval(), Some(Duration::from_secs(seconds)));
        assert!(cursor.update_on_pause());
    }
    let (_temp, wallpaper, _) = fixture(1, json!({"mode":"manual"}));
    assert_eq!(Cursor::load(wallpaper).unwrap().interval(), None);
}

#[test]
fn zero_delay_and_video_sequence_are_explicit_errors() {
    for (settings, message) in [
        (json!({"delay":0}), "delay must be positive"),
        (
            json!({"videosequence":true}),
            "video sequence is unsupported",
        ),
    ] {
        let (_temp, wallpaper, _) = fixture(1, settings);
        let error = Cursor::load(wallpaper).err().unwrap();
        assert!(error.to_string().contains(message), "{error}");
    }
}

#[test]
fn catalog_and_item_capacity_are_bounded() {
    let (_temp, wallpaper, _) = fixture(257, json!({}));
    assert!(
        Cursor::load(wallpaper)
            .err()
            .unwrap()
            .to_string()
            .contains("256 items")
    );
    let (_temp, wallpaper, _) = fixture(1, json!({}));
    let WallpaperSource::Playlist { catalog_path, .. } = &wallpaper.source else {
        unreachable!()
    };
    fs::write(catalog_path.as_str(), " ".repeat(1024 * 1024 + 1)).unwrap();
    assert!(
        Cursor::load(wallpaper)
            .err()
            .unwrap()
            .to_string()
            .contains("1 MiB")
    );
}

#[test]
fn missing_and_invalid_selections_fail_without_a_concrete_wallpaper() {
    let (_temp, mut wallpaper, _) = fixture(1, json!({}));
    let WallpaperSource::Playlist { name, .. } = &mut wallpaper.source else {
        unreachable!()
    };
    *name = PlaylistName::new("absent").unwrap();
    assert_eq!(
        Cursor::load(wallpaper).err().unwrap().kind(),
        std::io::ErrorKind::NotFound
    );

    let (_temp, mut wallpaper, _) = fixture(1, json!({}));
    let WallpaperSource::Playlist { catalog_path, .. } = &mut wallpaper.source else {
        unreachable!()
    };
    *catalog_path = FilePath::new("config.json").unwrap();
    assert!(
        Cursor::load(wallpaper)
            .err()
            .unwrap()
            .to_string()
            .contains("must be absolute")
    );

    let (_temp, mut wallpaper, _) = fixture(1, json!({}));
    let WallpaperSource::Playlist {
        initial_project, ..
    } = &mut wallpaper.source
    else {
        unreachable!()
    };
    *initial_project = Some(ProjectSource::Path {
        path: FilePath::new("relative").unwrap(),
    });
    assert!(
        Cursor::load(wallpaper)
            .err()
            .unwrap()
            .to_string()
            .contains("must be absolute")
    );
}

#[test]
fn workshop_initial_project_resolves_using_worker_steam_discovery() {
    const CHILD: &str = "LWE_PLAYLIST_WORKSHOP_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let mut wallpaper = Wallpaper::new(WallpaperSource::Playlist {
            name: PlaylistName::new("evening").unwrap(),
            catalog_path: FilePath::new(root.join("config.json").to_str().unwrap()).unwrap(),
            initial_project: Some(ProjectSource::Workshop {
                id: "99".to_string().try_into().unwrap(),
            }),
        });
        wallpaper.playback.audio_enabled = false;
        let cursor = Cursor::load(wallpaper).unwrap();
        assert_eq!(
            path(&cursor),
            root.join(".local/share/Steam/steamapps/workshop/content/431960/99")
        );
        assert_eq!(path(&cursor.next()), root.join("item-0"));
        return;
    }
    let (temp, _, _) = fixture(1, json!({}));
    temp.dir(".local/share/Steam/steamapps/workshop/content/431960/99");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "workshop_initial_project_resolves_using_worker_steam_discovery",
            "--nocapture",
        ])
        .env("HOME", &temp.0)
        .env(CHILD, &temp.0)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
