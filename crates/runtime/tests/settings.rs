use wallpaperengine_runtime::settings::{GeneralPatch, SettingsStore};
#[test]
fn settings_merges_only_changed_fields() {
    let dir = std::env::temp_dir().join(format!("lwe-settings-{}", std::process::id()));
    let a = SettingsStore::open(&dir).unwrap();
    let b = SettingsStore::open(&dir).unwrap();
    a.update_general(GeneralPatch {
        autostart: Some(true),
        ..Default::default()
    })
    .unwrap();
    b.update_general(GeneralPatch {
        fade_ms: Some(700),
        ..Default::default()
    })
    .unwrap();
    let saved = a.read().unwrap();
    assert!(saved.general.autostart);
    assert_eq!(saved.general.fade_ms, 700);
    assert_eq!(saved.generation.0, 2);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn fade_duration_survives_reopening_and_is_read_at_the_apply_check() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    assert_eq!(store.read().unwrap().general.fade_ms, 300);
    let change = store.accept(switch(&["DP-1"], false)).unwrap();
    assert_eq!(
        store.general_if_current(&change).unwrap().unwrap().fade_ms,
        300
    );
    SettingsStore::open(&dir.0)
        .unwrap()
        .update_general(GeneralPatch {
            fade_ms: Some(1000),
            ..Default::default()
        })
        .unwrap();

    assert_eq!(
        store.general_if_current(&change).unwrap().unwrap().fade_ms,
        1000
    );
    assert_eq!(
        SettingsStore::open(&dir.0)
            .unwrap()
            .read()
            .unwrap()
            .general
            .fade_ms,
        1000
    );
}

#[test]
fn span_scale_defaults_in_existing_settings_and_can_be_changed() {
    use wallpaperengine_runtime::settings::SpanScale;

    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    store.update_general(GeneralPatch::default()).unwrap();
    let path = dir.0.join("config.json");
    let mut document: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    document["general"]
        .as_object_mut()
        .unwrap()
        .remove("span_scale");
    fs::write(path, serde_json::to_vec(&document).unwrap()).unwrap();

    assert_eq!(store.read().unwrap().general.span_scale, SpanScale::Highest);
    store
        .update_general(GeneralPatch {
            span_scale: Some(SpanScale::Lowest),
            ..Default::default()
        })
        .unwrap();
    let reopened = SettingsStore::open(&dir.0).unwrap().read().unwrap();
    assert_eq!(reopened.general.span_scale, SpanScale::Lowest);
}
use wallpaperengine_protocol::{FilePath, OutputId, SelectionTarget, Wallpaper, WallpaperSource};
use wallpaperengine_runtime::settings::{Change, StoreError};
fn output(s: &str) -> OutputId {
    OutputId::new(s).unwrap()
}
fn switch(outputs: &[&str], span: bool) -> Change {
    let outputs = outputs.iter().map(|s| output(s)).collect();
    Change::Switch {
        target: if span {
            SelectionTarget::Span { outputs }
        } else {
            SelectionTarget::Independent { outputs }
        },
        wallpaper: Box::new(Wallpaper {
            workshop_id: None,
            source: WallpaperSource::Path {
                path: FilePath::new("/fixture").unwrap(),
            },
            properties: vec![],
            raw_properties: vec![],
            overrides: Default::default(),
            playback: Default::default(),
            presentation: Default::default(),
            assets_override: None,
        }),
    }
}
#[test]
fn settings_overlap_stop_invalidates_old_switch_but_not_unrelated_outputs() {
    let dir = std::env::temp_dir().join(format!("lwe-generations-{}", std::process::id()));
    let store = SettingsStore::open(&dir).unwrap();
    let old = store.accept(switch(&["A", "B"], true)).unwrap();
    let separate = store.accept(switch(&["C"], false)).unwrap();
    assert_eq!(store.read().unwrap().generation.0, 0);
    let stop = store
        .accept(Change::Stop {
            outputs: vec![output("B")],
        })
        .unwrap();
    assert!(!store.is_current(&old).unwrap());
    assert!(store.is_current(&separate).unwrap());
    store.persist(&stop).unwrap();
    assert!(matches!(store.persist(&old), Err(StoreError::Stale)));
    store.persist(&separate).unwrap();
    let saved = store.read().unwrap();
    assert!(saved.assignments.contains_key(&output("C")));
    assert!(!saved.assignments.contains_key(&output("A")));
    assert_eq!(
        saved.intents[&output("B")],
        wallpaperengine_runtime::settings::PlaybackIntent::Stopped
    );
    std::fs::remove_dir_all(dir).unwrap();
}
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use wallpaperengine_runtime::settings::{FollowCursor, Ownership, PlaybackIntent};
static SERIAL: AtomicU64 = AtomicU64::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "lwe-settings-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        )))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn child(dir: &Temp, mode: &str) -> Command {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(["--exact", "settings_child", "--nocapture"])
        .env("LWE_SETTINGS_TEST_DIR", &dir.0)
        .env("LWE_SETTINGS_TEST_MODE", mode)
        .stdout(Stdio::null());
    c
}
fn wait_file(path: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < deadline, "child barrier timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn settings_child() {
    let Ok(dir) = std::env::var("LWE_SETTINGS_TEST_DIR") else {
        return;
    };
    let mode = std::env::var("LWE_SETTINGS_TEST_MODE").unwrap();
    if mode == "reject_fifo" {
        assert!(SettingsStore::open(&dir).is_err());
        return;
    }
    if mode == "relative" {
        let store = SettingsStore::open("settings").unwrap();
        store.update_general(GeneralPatch::default()).unwrap();
        return;
    }
    let store = SettingsStore::open(&dir).unwrap();
    if mode == "fanout" {
        use wallpaperengine_protocol::{Property, PropertyName, PropertyValue};
        let names: Vec<_> = (0..4096).map(|n| format!("out-{n}")).collect();
        let refs: Vec<_> = names.iter().map(String::as_str).collect();
        let mut change = switch(&refs, false);
        if let Change::Switch { wallpaper, .. } = &mut change {
            wallpaper.properties.push(Property {
                name: PropertyName::new("text").unwrap(),
                value: PropertyValue::Text {
                    value: "x".repeat(262_144),
                },
            });
        }
        let token = store.accept(change).unwrap();
        assert!(matches!(
            store.persist(&token),
            Err(StoreError::CapacityExceeded)
        ));
        return;
    }
    if mode == "hold_lock" {
        let f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(PathBuf::from(&dir).join("settings.lock"))
            .unwrap();
        rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive).unwrap();
        fs::write(PathBuf::from(&dir).join("holding"), "").unwrap();
        loop {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    if mode == "crash" {
        store
            .accept(Change::Stop {
                outputs: vec![output("A")],
            })
            .unwrap();
        std::process::exit(17);
    }
    if mode == "short_write" {
        let mut change = switch(&["B"], false);
        if let Change::Switch { wallpaper, .. } = &mut change {
            wallpaper.source = WallpaperSource::Path {
                path: FilePath::new("x".repeat(16_000)).unwrap(),
            };
        }
        let token = store.accept(change).unwrap();
        let before = fs::read(PathBuf::from(&dir).join("state.json")).unwrap();
        assert!(matches!(store.persist(&token), Err(StoreError::Io(_))));
        assert_eq!(
            fs::read(PathBuf::from(&dir).join("state.json")).unwrap(),
            before
        );
        assert!(!store.read().unwrap().assignments.contains_key(&output("B")));
        return;
    }
    fs::write(PathBuf::from(&dir).join(format!("ready-{mode}")), "").unwrap();
    wait_file(&PathBuf::from(&dir).join("go"));
    for n in 1..=4 {
        let patch = if mode == "a" {
            GeneralPatch {
                autostart: Some(true),
                ..Default::default()
            }
        } else {
            GeneralPatch {
                fade_ms: Some(if mode == "c" { n + 1000 } else { n }),
                ..Default::default()
            }
        };
        store.update_general(patch).unwrap();
        let token = store.accept(switch(&[&mode], false)).unwrap();
        store.persist(&token).unwrap();
    }
}
#[test]
fn settings_real_processes_merge_different_fields_and_assignments() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let mut a = child(&dir, "a").spawn().unwrap();
    let mut b = child(&dir, "b").spawn().unwrap();
    wait_file(&dir.0.join("ready-a"));
    wait_file(&dir.0.join("ready-b"));
    fs::write(dir.0.join("go"), "").unwrap();
    assert!(a.wait().unwrap().success());
    assert!(b.wait().unwrap().success());
    let saved = store.read().unwrap();
    assert!(saved.general.autostart);
    assert_eq!(saved.general.fade_ms, 4);
    assert_eq!(saved.assignments.len(), 2);
    assert_eq!(saved.generation.0, 16);
    let later = SettingsStore::open(&dir.0).unwrap();
    later
        .update_general(GeneralPatch {
            fade_ms: Some(999),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(store.read().unwrap().general.fade_ms, 999);
}
#[test]
fn settings_crash_keeps_saved_intent_and_invalidates_inflight_work() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let saved = store.accept(switch(&["A"], false)).unwrap();
    store.persist(&saved).unwrap();
    let old = store.accept(switch(&["A"], false)).unwrap();
    let before = store.read().unwrap();
    assert_eq!(child(&dir, "crash").status().unwrap().code(), Some(17));
    assert_eq!(store.read().unwrap(), before);
    assert!(matches!(store.persist(&old), Err(StoreError::Stale)));
    let reopened = SettingsStore::open(&dir.0).unwrap();
    assert_eq!(reopened.read().unwrap(), before);
    assert!(matches!(reopened.persist(&old), Err(StoreError::Stale)));
    let fresh = reopened
        .accept(Change::Stop {
            outputs: vec![output("A")],
        })
        .unwrap();
    reopened.persist(&fresh).unwrap();
    assert_eq!(
        store.read().unwrap().intents[&output("A")],
        PlaybackIntent::Stopped
    );
}
#[test]
fn settings_partial_write_failure_keeps_previous_readable_document() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    store
        .update_general(GeneralPatch {
            autostart: Some(true),
            ..Default::default()
        })
        .unwrap();
    // Kernel file-size limit fails the real write after some bytes. SIGXFSZ is
    // ignored by the shell and inherited across exec, so write returns EFBIG.
    let status = Command::new("sh")
        .args([
            "-c",
            "trap '' XFSZ; ulimit -f 4; exec \"$1\" --exact settings_child --nocapture",
            "settings-test",
        ])
        .arg(std::env::current_exe().unwrap())
        .env("LWE_SETTINGS_TEST_DIR", &dir.0)
        .env("LWE_SETTINGS_TEST_MODE", "short_write")
        .status()
        .unwrap();
    assert!(status.success());
    assert!(store.read().unwrap().general.autostart);
}
#[test]
fn settings_save_retry_requires_current_generation() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let old = store.accept(switch(&["A"], false)).unwrap();
    fs::create_dir(dir.0.join("settings.pending")).unwrap();
    let failure = store.persist_with_receipt(&old).unwrap_err();
    assert!(matches!(failure.error, StoreError::Io(_)));
    assert!(failure.committed.is_none());
    assert_eq!(store.read().unwrap().generation.0, 0);
    fs::remove_dir(dir.0.join("settings.pending")).unwrap();
    store.persist(&old).unwrap();
    let next = store
        .accept(Change::Stop {
            outputs: vec![output("A")],
        })
        .unwrap();
    assert!(matches!(store.persist(&old), Err(StoreError::Stale)));
    store.persist(&next).unwrap();
}
#[test]
fn settings_offline_assignments_and_span_ownership_survive_reopen() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let token = store.accept(switch(&["A", "offline"], true)).unwrap();
    store.persist(&token).unwrap();
    let stop = store
        .accept(Change::Stop {
            outputs: vec![output("A")],
        })
        .unwrap();
    assert_eq!(stop.outputs().len(), 2);
    store.persist(&stop).unwrap();
    let independent = store.accept(switch(&["A", "C"], false)).unwrap();
    store.persist(&independent).unwrap();
    let saved = SettingsStore::open(&dir.0).unwrap().read().unwrap();
    assert!(matches!(
        saved.assignments[&output("offline")].ownership,
        Ownership::Span { .. }
    ));
    assert_eq!(
        saved.assignments[&output("A")].ownership,
        Ownership::Independent
    );
    assert_eq!(
        saved.assignments[&output("C")].ownership,
        Ownership::Independent
    );
    assert_eq!(saved.intents[&output("offline")], PlaybackIntent::Stopped);
    assert_eq!(saved.saved_requests[&output("offline")], stop.generation());
    assert_eq!(saved.saved_requests[&output("A")], independent.generation());
    assert_eq!(saved.saved_requests[&output("C")], independent.generation());
}
#[test]
fn settings_accept_within_rejects_saved_span_expansion_without_advancing_generations() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let restricted = SettingsStore::open(&dir.0).unwrap();
    let saved = store.accept(switch(&["A", "B"], true)).unwrap();
    store.persist(&saved).unwrap();
    let pending = store.accept(switch(&["A", "B"], true)).unwrap();
    let path = dir.0.join("state.json");
    let before = fs::read(&path).unwrap();
    let allowed = [output("A")].into_iter().collect();

    for change in [
        switch(&["A"], false),
        Change::Stop {
            outputs: vec![output("A")],
        },
    ] {
        let result = restricted.accept_within(change, &allowed);
        assert!(store.is_current(&pending).unwrap());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(matches!(result, Err(StoreError::UnsupportedTargets)));
    }
}
#[test]
fn settings_invalid_config_keeps_previous_values() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let before = store.read().unwrap();
    assert!(
        store
            .update_general(GeneralPatch {
                cef_shutdown_ms: Some(0),
                ..Default::default()
            })
            .is_err()
    );
    assert!(
        store
            .update_general(GeneralPatch {
                cpu_active_bytes: Some(1),
                ..Default::default()
            })
            .is_err()
    );
    assert_eq!(store.read().unwrap(), before);
}
#[test]
fn settings_corruption_is_never_overwritten() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    store.update_general(GeneralPatch::default()).unwrap();
    let path = dir.0.join("state.json");
    let valid = fs::read_to_string(&path).unwrap();
    for bad in [
        "{".to_string(),
        valid.replace("\"v2\"", "\"v1\""),
        valid.replace("\"generation\":1", "\"generation\":1,\"unexpected\":0"),
        valid.replace("\"requests\":{}", "\"requests\":{\"A\":1,\"A\":1}"),
    ] {
        fs::write(&path, &bad).unwrap();
        assert!(store.read().is_err());
        assert!(store.update_general(GeneralPatch::default()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), bad);
    }
}
#[test]
fn settings_follow_cursor_suppresses_failed_generation_until_explicit_trigger() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let mut cursor = FollowCursor::default();
    let first = store.read().unwrap();
    assert!(cursor.claim(&first, false));
    assert!(!cursor.claim(&first, false));
    assert!(cursor.claim(&first, true));
    assert!(!cursor.claim(&first, false));
    let next = store.update_general(GeneralPatch::default()).unwrap();
    assert!(cursor.claim(&next, false));
    assert!(!cursor.claim(&first, true));
}
#[test]
fn settings_successful_save_retry_does_not_publish_a_new_generation() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let token = store.accept(switch(&["A"], false)).unwrap();
    let saved = store.persist(&token).unwrap();
    assert_eq!(store.persist(&token).unwrap(), saved);
}
#[test]
fn settings_fifo_input_is_rejected_without_holding_all_clients() {
    let dir = Temp::new();
    SettingsStore::open(&dir.0).unwrap();
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        dir.0.join("state.json"),
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
    )
    .unwrap();
    let mut process = child(&dir, "reject_fifo").spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = process.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if Instant::now() >= deadline {
            process.kill().unwrap();
            process.wait().unwrap();
            panic!("FIFO blocked settings lock");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn settings_kernel_releases_lock_on_process_kill_without_replacing_inode() {
    use std::os::unix::fs::MetadataExt;
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let before = fs::metadata(dir.0.join("settings.lock")).unwrap().ino();
    let mut process = child(&dir, "hold_lock").spawn().unwrap();
    wait_file(&dir.0.join("holding"));
    process.kill().unwrap();
    process.wait().unwrap();
    store
        .update_general(GeneralPatch {
            autostart: Some(true),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        fs::metadata(dir.0.join("settings.lock")).unwrap().ino(),
        before
    );
}
#[test]
fn settings_stop_all_covers_unsaved_requests_from_other_processes() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let other = SettingsStore::open(&dir.0).unwrap();
    let unsaved = other.accept(switch(&["new-output"], false)).unwrap();
    let stop = store.accept(Change::StopAll).unwrap();
    store.persist(&stop).unwrap();
    assert!(matches!(other.persist(&unsaved), Err(StoreError::Stale)));
    assert_eq!(
        store.read().unwrap().intents[&output("new-output")],
        PlaybackIntent::Stopped
    );
    let later = other.accept(switch(&["later-output"], false)).unwrap();
    other.persist(&later).unwrap();
}
#[test]
fn settings_real_processes_same_field_has_one_last_writer() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let mut b = child(&dir, "b").spawn().unwrap();
    let mut c = child(&dir, "c").spawn().unwrap();
    wait_file(&dir.0.join("ready-b"));
    wait_file(&dir.0.join("ready-c"));
    fs::write(dir.0.join("go"), "").unwrap();
    assert!(b.wait().unwrap().success());
    assert!(c.wait().unwrap().success());
    let saved = store.read().unwrap();
    assert!([4, 1004].contains(&saved.general.fade_ms));
    assert_eq!(saved.generation.0, 16);
    assert_eq!(saved.assignments.len(), 2);
}
#[test]
fn settings_relative_directory_and_private_file_permissions() {
    use std::os::unix::fs::MetadataExt;
    let dir = Temp::new();
    SettingsStore::open(&dir.0).unwrap();
    assert!(
        child(&dir, "relative")
            .current_dir(&dir.0)
            .status()
            .unwrap()
            .success()
    );
    for (path, mode) in [
        ("settings", 0o700),
        ("settings/state.json", 0o600),
        ("settings/settings.lock", 0o600),
    ] {
        assert_eq!(fs::metadata(dir.0.join(path)).unwrap().mode() & 0o777, mode);
    }
}
#[test]
fn settings_symlinks_and_public_directories_are_rejected() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    fs::write(dir.0.join("unrelated"), "keep me").unwrap();
    symlink(dir.0.join("unrelated"), dir.0.join("state.json")).unwrap();
    assert!(store.update_general(GeneralPatch::default()).is_err());
    assert_eq!(
        fs::read_to_string(dir.0.join("unrelated")).unwrap(),
        "keep me"
    );
    fs::remove_file(dir.0.join("state.json")).unwrap();
    fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(SettingsStore::open(&dir.0).is_err());
}
#[test]
fn settings_default_budgets_match_acceptance_and_wire_cap_cannot_grow() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let g = store.read().unwrap().general;
    assert_eq!((g.cpu_active_bytes, g.gpu_active_bytes), (2_147_483_648, 0));
    assert_eq!(
        (g.cpu_cache_bytes, g.gpu_cache_bytes, g.disk_cache_bytes),
        (268_435_456, 268_435_456, 1_073_741_824)
    );
    assert_eq!(
        (
            g.gpu_cache_programs,
            g.image_buffers_per_path,
            g.image_buffer_bytes
        ),
        (256, 3, 268_435_456)
    );
    assert_eq!(
        (g.operation_queue, g.cpu_queue, g.cpu_queue_bytes),
        (64, 64, 134_217_728)
    );
    assert_eq!(
        (
            g.control_message_bytes,
            g.result_history,
            g.client_lease_ms,
            g.cef_shutdown_ms,
            g.fade_ms
        ),
        (1_048_576, 4096, 600_000, 5000, 300)
    );
    assert!(
        store
            .update_general(GeneralPatch {
                control_message_bytes: Some(1_048_577),
                ..Default::default()
            })
            .is_err()
    );
    let over_wire_limit = Some(u64::from(u32::MAX) + 1);
    for patch in [
        GeneralPatch {
            cef_shutdown_ms: over_wire_limit,
            ..Default::default()
        },
        GeneralPatch {
            image_buffers_per_path: over_wire_limit,
            ..Default::default()
        },
    ] {
        assert!(matches!(
            store.update_general(patch),
            Err(StoreError::Invalid(_))
        ));
    }
}

#[test]
fn low_vram_policy_can_be_saved_and_overridden_per_output() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    store
        .patch_config(
            r#"{
                "playback":{"low_vram":{"enabled":true,"suspend_below_mib":1536}},
                "outputs":{"DP-1":{"playback":{"low_vram":{"enabled":false}}}}
            }"#,
        )
        .unwrap();
    let config = store.config().unwrap();
    let (options, presentation) = config.resolve(None);
    assert!(options.low_vram.enabled);
    assert_eq!(options.low_vram.suspend_below_mib, 1536);
    assert_eq!(options.low_vram.resume_at_mib, 5120);
    assert!(!config.resolve(Some(&output("DP-1"))).0.low_vram.enabled);
    store.save_playback(&options, &presentation).unwrap();
    let mut wallpaper = Wallpaper::new(WallpaperSource::Path {
        path: FilePath::new("/fixture").unwrap(),
    });
    store
        .resolve_selection(&mut wallpaper, Some(&output("DP-2")))
        .unwrap();
    assert_eq!(wallpaper.playback.low_vram, options.low_vram);
    assert!(
        store
            .patch_config(r#"{"playback":{"low_vram":{"resume_at_mib":1000}}}"#)
            .is_err()
    );
}

#[test]
fn gpu_budget_can_be_enabled_and_disabled_in_saved_settings() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    for limit in [512 * 1024 * 1024, 0] {
        store
            .update_general(GeneralPatch {
                gpu_active_bytes: Some(limit),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(store.read().unwrap().general.gpu_active_bytes, limit);
    }
}
#[test]
fn settings_request_metadata_is_bounded_without_evicting_offline_assignments() {
    use wallpaperengine_runtime::settings::MAX_REQUEST_OUTPUTS;
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let names: Vec<_> = (0..MAX_REQUEST_OUTPUTS)
        .map(|n| format!("offline-{n}"))
        .collect();
    let refs: Vec<_> = names.iter().map(String::as_str).collect();
    let token = store.accept(switch(&refs, false)).unwrap();
    store.persist(&token).unwrap();
    assert!(matches!(
        store.accept(switch(&["one-too-many"], false)),
        Err(StoreError::CapacityExceeded)
    ));
    assert!(store.is_current(&token).unwrap());
    assert_eq!(
        store.persist(&token).unwrap().assignments.len(),
        MAX_REQUEST_OUTPUTS
    );
    let stop = store
        .accept(Change::Stop {
            outputs: vec![output("offline-0")],
        })
        .unwrap();
    store.persist(&stop).unwrap();
    assert_eq!(store.read().unwrap().assignments.len(), MAX_REQUEST_OUTPUTS);
}
#[test]
fn settings_document_bytes_are_bounded_on_read_and_write() {
    use wallpaperengine_protocol::{Property, PropertyName, PropertyValue};
    use wallpaperengine_runtime::settings::MAX_DOCUMENT_BYTES;
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    store.update_general(GeneralPatch::default()).unwrap();
    let before = store.read().unwrap();
    let mut change = switch(&["A"], false);
    if let Change::Switch { wallpaper, .. } = &mut change {
        wallpaper.properties.push(Property {
            name: PropertyName::new("text").unwrap(),
            value: PropertyValue::Text {
                value: "x".repeat(MAX_DOCUMENT_BYTES),
            },
        });
    }
    let token = store.accept(change).unwrap();
    assert!(matches!(
        store.persist(&token),
        Err(StoreError::CapacityExceeded)
    ));
    assert_eq!(store.read().unwrap(), before);
    let file = fs::OpenOptions::new()
        .write(true)
        .open(dir.0.join("state.json"))
        .unwrap();
    file.set_len(MAX_DOCUMENT_BYTES as u64 + 1).unwrap();
    assert!(matches!(store.read(), Err(StoreError::CapacityExceeded)));
}
#[test]
fn settings_wallpaper_fanout_is_rejected_before_gigabyte_allocation() {
    let dir = Temp::new();
    SettingsStore::open(&dir.0).unwrap();
    let status = Command::new("sh")
        .args([
            "-c",
            "ulimit -v 262144; exec \"$1\" --exact settings_child --nocapture",
            "settings-test",
        ])
        .arg(std::env::current_exe().unwrap())
        .env("LWE_SETTINGS_TEST_DIR", &dir.0)
        .env("LWE_SETTINGS_TEST_MODE", "fanout")
        .status()
        .unwrap();
    assert!(status.success());
}
#[test]
fn settings_near_capacity_can_stop_across_counter_digit_growth() {
    use wallpaperengine_protocol::{Property, PropertyName, PropertyValue};
    use wallpaperengine_runtime::settings::MAX_DOCUMENT_BYTES;
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    for _ in 0..8 {
        store
            .accept(Change::Stop {
                outputs: vec![output("A")],
            })
            .unwrap();
    }
    let mut change = switch(&["A"], false);
    if let Change::Switch { wallpaper, .. } = &mut change {
        wallpaper.properties.push(Property {
            name: PropertyName::new("text").unwrap(),
            value: PropertyValue::Text {
                value: "x".repeat(MAX_DOCUMENT_BYTES - 4096),
            },
        });
    }
    let token = store.accept(change).unwrap();
    assert_eq!(token.generation().0, 9);
    store.persist(&token).unwrap();
    let stop = store.accept(Change::StopAll).unwrap();
    assert_eq!(stop.generation().0, 10);
    let saved = store.persist(&stop).unwrap();
    assert_eq!(saved.intents[&output("A")], PlaybackIntent::Stopped);
}
#[test]
fn settings_saved_intents_without_generation_are_corrupt() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let token = store.accept(switch(&["A"], false)).unwrap();
    store.persist(&token).unwrap();
    let path = dir.0.join("state.json");
    let mut document: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    document["requests"] = serde_json::json!({});
    let invalid = serde_json::to_vec(&document).unwrap();
    fs::write(&path, &invalid).unwrap();
    assert!(matches!(
        store.accept(Change::StopAll),
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), invalid);
}
#[test]
fn settings_document_under_byte_cap_must_still_reserve_stop_metadata() {
    use wallpaperengine_protocol::{Property, PropertyName, PropertyValue};
    use wallpaperengine_runtime::settings::MAX_DOCUMENT_BYTES;
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let mut change = switch(&["A"], false);
    if let Change::Switch { wallpaper, .. } = &mut change {
        wallpaper.properties.push(Property {
            name: PropertyName::new("text").unwrap(),
            value: PropertyValue::Text {
                value: String::new(),
            },
        });
    }
    let token = store.accept(change).unwrap();
    store.persist(&token).unwrap();
    let path = dir.0.join("state.json");
    let mut document: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let base = serde_json::to_vec(&document).unwrap().len();
    document["saved"]["assignments"]["A"]["wallpaper"]["properties"][0]["value"]["value"] =
        serde_json::Value::String("x".repeat(MAX_DOCUMENT_BYTES - 1 - base));
    let input = serde_json::to_vec(&document).unwrap();
    assert_eq!(input.len(), MAX_DOCUMENT_BYTES - 1);
    fs::write(&path, &input).unwrap();
    assert!(matches!(store.read(), Err(StoreError::CapacityExceeded)));
    assert_eq!(fs::read(&path).unwrap(), input);
}

#[test]
fn saved_target_generation_advances_only_when_that_target_is_saved() {
    let dir = Temp::new();
    let first = SettingsStore::open(&dir.0).unwrap();
    let second = SettingsStore::open(&dir.0).unwrap();
    let target = output("A");
    let initial = first.accept(switch(&["A"], false)).unwrap();
    assert!(!second.read().unwrap().saved_requests.contains_key(&target));
    let first_save = first.persist(&initial).unwrap();
    assert_eq!(first_save.saved_requests[&target], initial.generation());

    let next = second.accept(switch(&["A"], false)).unwrap();
    let unrelated = first.accept(switch(&["B"], false)).unwrap();
    first.persist(&unrelated).unwrap();
    first
        .update_general(GeneralPatch {
            autostart: Some(true),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        first.read().unwrap().saved_requests[&target],
        initial.generation()
    );

    let second_save = second.persist(&next).unwrap();
    assert_eq!(
        second_save.assignments[&target],
        first_save.assignments[&target]
    );
    assert_eq!(second_save.intents[&target], first_save.intents[&target]);
    assert_eq!(second_save.saved_requests[&target], next.generation());
    assert_eq!(
        second_save.saved_requests[&output("B")],
        unrelated.generation()
    );
    assert_eq!(first.read().unwrap(), second_save);
}

#[test]
#[ignore = "requires directory-fsync LD_PRELOAD fault injector"]
fn uncertain_persist_returns_the_snapshot_renamed_by_that_request() {
    assert_eq!(std::env::var("LWE_FSYNC_FAULT").as_deref(), Ok("1"));
    let dir = Temp::new();
    let first = SettingsStore::open(&dir.0).unwrap();
    let second = SettingsStore::open(&dir.0).unwrap();
    let target = output("A");
    let first_request = first.accept(switch(&["A"], false)).unwrap();
    let marker = dir.0.join("fail-directory-sync");
    fs::write(&marker, b"inject").unwrap();

    let failure = first.persist_with_receipt(&first_request).unwrap_err();
    assert!(matches!(failure.error, StoreError::DurabilityUnknown(_)));
    let committed = failure.committed.unwrap();
    assert_eq!(committed.generation.0, 1);
    assert_eq!(
        committed.saved_requests[&target],
        first_request.generation()
    );
    assert_eq!(first.read().unwrap(), *committed);

    let retry = first.persist_with_receipt(&first_request).unwrap_err();
    assert!(matches!(retry.error, StoreError::DurabilityUnknown(_)));
    assert_eq!(retry.committed, Some(committed.clone()));
    fs::remove_file(&marker).unwrap();
    let unrelated = second
        .update_general(GeneralPatch {
            autostart: Some(true),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        unrelated.saved_requests[&target],
        first_request.generation()
    );
    assert_eq!(
        first.persist_with_receipt(&first_request).unwrap(),
        unrelated
    );

    let later_request = second.accept(switch(&["A"], false)).unwrap();
    let later = second.persist(&later_request).unwrap();
    assert_eq!(committed.assignments[&target], later.assignments[&target]);
    assert_eq!(committed.intents[&target], later.intents[&target]);
    assert_eq!(later.saved_requests[&target], later_request.generation());
    assert_ne!(
        committed.saved_requests[&target],
        later.saved_requests[&target]
    );
    let stale = first.persist_with_receipt(&first_request).unwrap_err();
    assert!(matches!(stale.error, StoreError::Stale));
    assert!(stale.committed.is_none());
}

#[test]
fn saved_target_generation_must_match_intents_and_reservations() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let token = store.accept(switch(&["A"], false)).unwrap();
    store.persist(&token).unwrap();
    let path = dir.0.join("state.json");
    let valid = fs::read_to_string(&path).unwrap();
    for invalid in [
        "{}",
        r#"{"A":0}"#,
        r#"{"A":2}"#,
        r#"{"B":1}"#,
        r#"{"A":1,"A":1}"#,
    ] {
        let bad = valid.replace(
            r#""saved_requests":{"A":1}"#,
            &format!(r#""saved_requests":{invalid}"#),
        );
        fs::write(&path, &bad).unwrap();
        assert!(
            matches!(store.read(), Err(StoreError::Invalid(_))),
            "{invalid}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), bad);
    }
}

#[test]
fn saved_target_generation_reserves_space_for_pending_stop() {
    use wallpaperengine_runtime::settings::MAX_DOCUMENT_BYTES;
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let mut change = switch(&["A"], false);
    if let Change::Switch { wallpaper, .. } = &mut change {
        wallpaper
            .properties
            .push(wallpaperengine_protocol::Property {
                name: wallpaperengine_protocol::PropertyName::new("text").unwrap(),
                value: wallpaperengine_protocol::PropertyValue::Text {
                    value: String::new(),
                },
            });
    }
    let token = store.accept(change).unwrap();
    store.persist(&token).unwrap();
    let pending = "B".repeat(8 * 1024);
    store.accept(switch(&[&pending], false)).unwrap();
    let path = dir.0.join("state.json");
    let mut document: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    // This leaves room for the pending output's Stop intent, but its key
    // must also fit in the saved request map once Stop is persisted.
    let size = MAX_DOCUMENT_BYTES - 12 * 1024;
    let base = serde_json::to_vec(&document).unwrap().len();
    document["saved"]["assignments"]["A"]["wallpaper"]["properties"][0]["value"]["value"] =
        serde_json::Value::String("x".repeat(size - base));
    let input = serde_json::to_vec(&document).unwrap();
    assert_eq!(input.len(), size);
    fs::write(&path, &input).unwrap();
    assert!(matches!(store.read(), Err(StoreError::CapacityExceeded)));
    assert_eq!(fs::read(&path).unwrap(), input);
}

#[test]
fn saved_span_requires_one_request_generation_at_least_its_identity() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    store.accept(switch(&["C"], false)).unwrap();
    let span = store.accept(switch(&["A", "B"], true)).unwrap();
    store.persist(&span).unwrap();
    let stop = store
        .accept(Change::Stop {
            outputs: vec![output("A")],
        })
        .unwrap();
    store.persist(&stop).unwrap();
    assert_eq!(span.generation().0, 2);
    assert_eq!(stop.generation().0, 3);

    let path = dir.0.join("state.json");
    let mut document: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let rejected = [(2, 3), (1, 1)].map(|(a, b)| {
        document["saved"]["saved_requests"] = serde_json::json!({"A": a, "B": b});
        let invalid = serde_json::to_vec(&document).unwrap();
        fs::write(&path, &invalid).unwrap();
        let rejected = matches!(store.read(), Err(StoreError::Invalid(_)));
        assert_eq!(fs::read(&path).unwrap(), invalid);
        rejected
    });
    assert_eq!(
        rejected,
        [true, true],
        "mixed span generations and generations older than the span identity must both be rejected"
    );
}

#[test]
fn invalid_playback_options_are_rejected_before_reserving_a_generation() {
    use wallpaperengine_protocol::{
        MAX_BODY_BYTES, Property, PropertyName, PropertyValue, RawProperty,
    };
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let pending = store.accept(switch(&["A"], false)).unwrap();
    store.persist(&pending).unwrap();
    let before = fs::read(dir.0.join("state.json")).unwrap();
    let snapshot = store.read().unwrap();
    let Change::Switch {
        wallpaper: base, ..
    } = switch(&["A"], false)
    else {
        panic!()
    };
    let raw = RawProperty {
        name: PropertyName::new("speed").unwrap(),
        value: "1".into(),
    };
    let mut duplicate_raw = base.clone();
    duplicate_raw.raw_properties = vec![raw.clone(), raw.clone()];
    let mut conflicting = base.clone();
    conflicting.raw_properties = vec![raw.clone()];
    conflicting.properties = vec![Property {
        name: raw.name.clone(),
        value: PropertyValue::Bool { value: true },
    }];
    let mut oversized = base.clone();
    oversized.raw_properties = vec![RawProperty {
        value: "x".repeat(MAX_BODY_BYTES + 1),
        ..raw
    }];
    let mut invalid_pattern = base;
    invalid_pattern.playback.fullscreen_pause_ignore_app_ids = vec!["bad\0pattern".into()];
    let allowed = [output("A")].into_iter().collect();
    for wallpaper in [duplicate_raw, conflicting, oversized, invalid_pattern] {
        let change = Change::Switch {
            target: SelectionTarget::Independent {
                outputs: vec![output("A")],
            },
            wallpaper,
        };
        for result in [
            store.accept(change.clone()),
            store.accept_within(change, &allowed),
        ] {
            assert!(
                matches!(result, Err(StoreError::Invalid(_))),
                "invalid settings must be rejected before reserving a generation"
            );
        }
        assert_eq!(fs::read(dir.0.join("state.json")).unwrap(), before);
        assert_eq!(store.read().unwrap(), snapshot);
        assert!(store.is_current(&pending).unwrap());
    }
    let next = store.accept(switch(&["A"], false)).unwrap();
    assert_eq!(next.generation().0, pending.generation().0 + 1);
}

#[test]
fn general_configuration_is_separate_from_state() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    store
        .update_general(GeneralPatch {
            fade_ms: Some(900),
            ..Default::default()
        })
        .unwrap();
    let read = |name: &str| {
        serde_json::from_slice::<serde_json::Value>(&fs::read(dir.0.join(name)).unwrap()).unwrap()
    };
    assert_eq!(read("config.json")["general"]["fade_ms"], 900);
    assert!(read("state.json")["saved"].get("general").is_none());
}

#[test]
fn symlink_configuration_is_authoritative_only_when_read_only() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let target = dir.0.join("managed");
    fs::write(
        &target,
        r#"{"playback":{"fps":60},"outputs":{"DP-2":{"playback":{"fps":25},"scaling":"fit"}}}"#,
    )
    .unwrap();
    let path = dir.0.join("config.json");
    symlink(&target, &path).unwrap();
    let Change::Switch { mut wallpaper, .. } = switch(&["DP-2"], false) else {
        unreachable!()
    };
    wallpaper.overrides.explicit_options.insert("fps".into());
    wallpaper
        .overrides
        .explicit_options
        .insert("audio_enabled".into());
    wallpaper.playback.audio_enabled = false;
    store
        .resolve_selection(&mut wallpaper, Some(&output("DP-2")))
        .unwrap();
    assert_eq!(wallpaper.playback.fps.get(), 30);
    fs::set_permissions(&target, fs::Permissions::from_mode(0o444)).unwrap();
    store
        .resolve_selection(&mut wallpaper, Some(&output("DP-2")))
        .unwrap();
    assert_eq!(wallpaper.playback.fps.get(), 25);
    assert!(!wallpaper.playback.audio_enabled);
    assert!(store.update_general(GeneralPatch::default()).is_err());
    assert_eq!(fs::read_link(path).unwrap(), target);
    assert_eq!(store.config().unwrap().resolve(None).0.fps.get(), 60);
}

#[test]
fn reselect_restores_project_edits_but_not_temporary_options() {
    use wallpaperengine_protocol::{FrameRate, PropertyName, RawProperty};
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let select = |change| store.persist(&store.accept(change).unwrap()).unwrap();
    let mut first = switch(&["A"], false);
    let name = PropertyName::new("theme").unwrap();
    if let Change::Switch { wallpaper, .. } = &mut first {
        wallpaper.playback.fps = FrameRate::new(45).unwrap();
        wallpaper.overrides.explicit_options.insert("fps".into());
        wallpaper.raw_properties.push(RawProperty {
            name: name.clone(),
            value: "red".into(),
        });
    }
    select(first);
    let mut second = switch(&["A"], false);
    if let Change::Switch { wallpaper, .. } = &mut second {
        wallpaper.source = WallpaperSource::Path {
            path: FilePath::new("/other").unwrap(),
        };
    }
    assert!(
        select(second).assignments[&output("A")]
            .wallpaper
            .raw_properties
            .is_empty()
    );
    let restored = select(switch(&["A"], false));
    let w = &restored.assignments[&output("A")].wallpaper;
    assert_eq!(w.raw_properties[0].value, "red");
    assert_eq!(w.playback.fps.get(), 30);
    let mut reset = switch(&["A"], false);
    if let Change::Switch { wallpaper, .. } = &mut reset {
        wallpaper.overrides.reset_properties.push(name);
    }
    select(reset);
    assert!(
        select(switch(&["A"], false)).assignments[&output("A")]
            .wallpaper
            .raw_properties
            .is_empty()
    );
}

#[test]
fn migration_retains_selection_and_edits_without_touching_legacy_files() {
    use wallpaperengine_protocol::{PropertyName, RawProperty};
    let dir = Temp::new();
    let old = SettingsStore::open(&dir.0).unwrap();
    let mut change = switch(&["A"], false);
    if let Change::Switch { wallpaper, .. } = &mut change {
        wallpaper.raw_properties.push(RawProperty {
            name: PropertyName::new("name").unwrap(),
            value: "old".into(),
        });
    }
    old.persist(&old.accept(change).unwrap()).unwrap();
    let mut data: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.0.join("state.json")).unwrap()).unwrap();
    data["saved"]["general"] = serde_json::json!({"fade_ms":500});
    let bytes = serde_json::to_vec(&data).unwrap();
    fs::write(dir.0.join("settings.json"), &bytes).unwrap();
    fs::set_permissions(
        dir.0.join("settings.json"),
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .unwrap();
    fs::write(
        dir.0.join("gui-playback.json"),
        r#"{"playback":{"fps":45},"output":"A"}"#,
    )
    .unwrap();
    let dest = dir.0.join("state");
    let open = || SettingsStore::open_with_config(&dest, dir.0.join("config.json")).unwrap();
    let store = open();
    let snap = store.read().unwrap();
    assert_eq!(snap.general.fade_ms, 500);
    assert_eq!(
        snap.assignments[&output("A")].wallpaper.playback.fps.get(),
        45
    );
    let Change::Switch { mut wallpaper, .. } = switch(&["A"], false) else {
        unreachable!()
    };
    store.restore_properties(&mut wallpaper).unwrap();
    assert_eq!(wallpaper.raw_properties[0].value, "old");
    store
        .update_general(GeneralPatch {
            fade_ms: Some(200),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(open().read().unwrap().general.fade_ms, 200);
    assert_eq!(fs::read(dir.0.join("settings.json")).unwrap(), bytes);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(dest.join("gui.json")).unwrap())
            .unwrap(),
        serde_json::json!({"output":"A"})
    );
}

#[test]
fn playback_changes_and_valid_reloads_advance_the_generation() {
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let (mut options, presentation) = store.config().unwrap().resolve(None);
    options.audio_enabled = false;
    store.save_playback(&options, &presentation).unwrap();
    assert_eq!(store.read().unwrap().generation.0, 1);
    fs::write(dir.0.join("config.json"), r#"{"playback":{"fps":0}}"#).unwrap();
    assert!(store.reload().is_err());
    assert_eq!(store.read().unwrap().generation.0, 1);
    let Change::Switch { mut wallpaper, .. } = switch(&["A"], false) else {
        unreachable!()
    };
    store.resolve_selection(&mut wallpaper, None).unwrap();
    assert!(!wallpaper.playback.audio_enabled);
    fs::write(dir.0.join("config.json"), r#"{"playback":{"fps":55}}"#).unwrap();
    store.reload().unwrap();
    assert_eq!(store.read().unwrap().generation.0, 2);
    store.resolve_selection(&mut wallpaper, None).unwrap();
    assert_eq!(wallpaper.playback.fps.get(), 55);
}

#[test]
fn window_edits_share_properties_without_creating_a_desktop_assignment() {
    use wallpaperengine_protocol::{PropertyName, RawProperty};
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let Change::Switch { mut wallpaper, .. } = switch(&["A"], false) else {
        unreachable!()
    };
    let name = PropertyName::new("text").unwrap();
    wallpaper.raw_properties.push(RawProperty {
        name: name.clone(),
        value: "hello".into(),
    });
    store.save_selection_properties(&wallpaper).unwrap();
    wallpaper.raw_properties.clear();
    store.resolve_selection(&mut wallpaper, None).unwrap();
    assert_eq!(wallpaper.raw_properties[0].value, "hello");
    wallpaper.raw_properties.clear();
    wallpaper.overrides.reset_properties.push(name);
    store.save_selection_properties(&wallpaper).unwrap();
    wallpaper.overrides.reset_properties.clear();
    store.resolve_selection(&mut wallpaper, None).unwrap();
    assert!(wallpaper.raw_properties.is_empty());
    assert!(store.read().unwrap().assignments.is_empty());
}

#[test]
fn workshop_path_and_id_share_edits_across_libraries() {
    use wallpaperengine_protocol::{PropertyName, RawProperty, WorkshopId};
    let dir = Temp::new();
    let store = SettingsStore::open(&dir.0).unwrap();
    let mut old = Wallpaper::new(WallpaperSource::Path {
        path: FilePath::new("/first/steamapps/workshop/content/431960/123").unwrap(),
    });
    old.raw_properties.push(RawProperty {
        name: PropertyName::new("theme").unwrap(),
        value: "red".into(),
    });
    store.save_selection_properties(&old).unwrap();
    let mut new = Wallpaper::new(WallpaperSource::Path {
        path: FilePath::new("/second/copy").unwrap(),
    });
    new.workshop_id = Some(WorkshopId::new("123").unwrap());
    store.restore_properties(&mut new).unwrap();
    assert_eq!(new.raw_properties, old.raw_properties);
}
