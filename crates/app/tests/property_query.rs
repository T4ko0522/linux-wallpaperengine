use wallpaperengine_app::cli::{self, Command, Operation};
#[test]
fn list_properties_accepts_playlist_and_matches_default_window_selection() {
    for args in [
        vec!["--playlist", "demo", "--list-properties"],
        vec!["--playlist", "demo", "./chosen", "--list-properties"],
        vec![
            "--playlist",
            "old",
            "--playlist",
            "latest",
            "--list-properties",
        ],
    ] {
        let Command::Run(options) = cli::parse_args(args).unwrap() else {
            panic!()
        };
        assert_eq!(options.operation, Operation::ListProperties);
        assert_eq!(
            options.default.wallpaper,
            Some(cli::Wallpaper::PlaylistFirst(
                options.default.playlist.unwrap()
            ))
        );
    }
    assert!(
        cli::parse_args([
            "--playlist",
            "demo",
            "--screenshot",
            "0",
            "--screenshot-output",
            "out.png"
        ])
        .is_err()
    );
}

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command as Process},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use wallpaperengine_app::daemon::Endpoint;
use wallpaperengine_protocol::{self as wire, client::Client, *};
struct Fixture {
    root: PathBuf,
    daemon: Child,
    endpoint: Endpoint,
}
impl Fixture {
    fn new() -> Self {
        Self::new_with_home(true)
    }
    fn new_with_home(with_home: bool) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "lwe-props-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(root.join("wallpaper")).unwrap();
        fs::create_dir_all(
            root.join(".local/share/Steam/steamapps/common/wallpaper_engine/assets"),
        )
        .unwrap();
        fs::write(root.join("saved.json"), "unchanged settings sentinel").unwrap();
        let endpoint = Endpoint::new(
            &root,
            &serde_json::to_string(&("x11", ":props", "property-query")).unwrap(),
        )
        .unwrap();
        let mut command = Self::command_at(&root);
        if !with_home {
            command.env_remove("HOME");
        }
        let daemon = command.arg("--daemon").spawn().unwrap();
        let fixture = Self {
            root,
            daemon,
            endpoint,
        };
        let until = Instant::now() + Duration::from_secs(5);
        while fixture.endpoint.connect().is_err() {
            assert!(Instant::now() < until, "daemon startup timeout");
            std::thread::sleep(Duration::from_millis(10));
        }
        fixture
    }
    fn command_at(root: &std::path::Path) -> Process {
        let mut command = Process::new(env!("CARGO_BIN_EXE_wallpaperengine-app"));
        command
            .env("XDG_RUNTIME_DIR", root)
            .env("XDG_CONFIG_HOME", root)
            .env("HOME", root)
            .env("DISPLAY", ":props")
            .env("XDG_SESSION_ID", "property-query")
            .env_remove("WAYLAND_DISPLAY")
            .current_dir(root);
        command
    }
    fn project(&self, value: &str) {
        fs::write(self.root.join("wallpaper/project.json"), value).unwrap();
    }
    fn client(&self) -> Client {
        self.endpoint.connect().unwrap()
    }
    fn query(&self, raw: Vec<wire::RawProperty>) -> wire::Operation {
        wire::Operation::ListProperties {
            query: ProjectQuery {
                caller_directory: FilePath::new(self.root.to_str().unwrap()).unwrap(),
                source: ProjectSource::Path {
                    path: FilePath::new(self.root.join("wallpaper").to_str().unwrap()).unwrap(),
                },
                assets_override: None,
                raw_properties: raw,
            },
        }
    }
    fn scope(&self, client: &mut Client) -> ClientScope {
        client
            .send(
                RequestId::new("lease").unwrap(),
                None,
                wire::Operation::AcquireClient {},
            )
            .unwrap();
        let Message::Reply {
            result: QueryResult::Client { lease, .. },
            ..
        } = client.receive().unwrap()
        else {
            panic!()
        };
        lease.scope
    }
    fn result(&self, key: &RequestKey) -> TerminalOutcome {
        let mut client = self.client();
        for _ in 0..500 {
            client
                .send(
                    RequestId::new("result").unwrap(),
                    None,
                    wire::Operation::Result {
                        target: key.clone(),
                    },
                )
                .unwrap();
            match client.receive().unwrap() {
                Message::Reply {
                    result:
                        QueryResult::Result {
                            result: ResultState::Terminal { outcome },
                            ..
                        },
                    ..
                } => return outcome,
                Message::Reply {
                    result:
                        QueryResult::Result {
                            result: ResultState::Pending {},
                            ..
                        },
                    ..
                } => std::thread::sleep(Duration::from_millis(10)),
                other => panic!("{other:?}"),
            }
        }
        panic!("query did not finish")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        assert_eq!(
            fs::read_to_string(self.root.join("saved.json")).unwrap(),
            "unchanged settings sentinel"
        );
        fs::remove_dir_all(&self.root).unwrap();
    }
}
const PROJECT: &str = r#"{"type":"web","title":"fixture","file":"index.html","general":{"properties":{"enabled":{"type":"bool","value":false,"text":"Enabled"},"text":{"type":"textinput","value":"initial","text":"Text"},"combo":{"type":"combo","value":9007199254740993,"options":[{"value":9007199254740993,"label":"Large"},{"value":18446744073709551615,"label":"Largest"}]}}}}"#;

#[test]
fn real_cli_lists_inherited_properties_with_workshop_preset_values() {
    let fixture = Fixture::new();
    let host = fixture
        .root
        .join(".local/share/Steam/steamapps/workshop/content/431960/123");
    fs::create_dir_all(&host).unwrap();
    fs::write(host.join("project.json"), PROJECT).unwrap();
    fixture.project(r#"{"title":"Preset","dependency":"123","preset":{"enabled":true}}"#);

    let output = Fixture::command_at(&fixture.root)
        .args(["./wallpaper", "--list-properties"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let properties = String::from_utf8(output.stdout).unwrap();
    assert!(properties.contains("enabled - boolean\n\tText: Enabled\n\tValue: 1\n"));
    assert!(properties.contains("text - textinput"));
}

#[test]
fn real_cli_lists_relative_project_without_rendering_or_settings_changes() {
    let fixture = Fixture::new();
    fixture.project(PROJECT);
    let out = Fixture::command_at(&fixture.root)
        .args([
            "./wallpaper",
            "--list-properties",
            "--set-property",
            "enabled=true",
            "--set-property",
            "text=1 2 3",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.contains("enabled - boolean\n\tText: Enabled\n\tValue: 1\n"),
        "{out}"
    );
    assert!(out.contains("\tValue: 9007199254740993\n"));
    assert!(out.contains("text - textinput\n\tText: Text\n\tValue: \n"));
    assert!(!out.contains("SDL"));
    // No rendering/audio/CEF resources are started: no display server exists
    // at this fixture's DISPLAY, no script or content file exists either.
    let fd_names: Vec<_> = fs::read_dir(format!("/proc/{}/fd", fixture.daemon.id()))
        .unwrap()
        .filter_map(|e| fs::read_link(e.ok()?.path()).ok())
        .collect();
    assert!(!fd_names.iter().any(|p| p.starts_with("/dev/dri")
        || p.starts_with("/dev/snd")
        || p.starts_with("/dev/nvidia")));
    let children =
        fs::read_to_string(format!("/proc/{0}/task/{0}/children", fixture.daemon.id())).unwrap();
    assert!(children.trim().is_empty());
}
#[test]
fn accepted_query_survives_disconnect_and_replay_preserves_original_result() {
    let fixture = Fixture::new();
    fixture.project(PROJECT);
    let raw = |name: &str, value: &str| wire::RawProperty {
        name: PropertyName::new(name).unwrap(),
        value: value.into(),
    };
    let operation = fixture.query(vec![
        raw("enabled", "true"),
        raw("text", "1 2 3"),
        raw("combo", "18446744073709551615"),
        raw("unknown", "ignored"),
    ]);
    let mut client = fixture.client();
    let scope = fixture.scope(&mut client);
    let key = RequestKey {
        scope,
        request_id: RequestId::new("query").unwrap(),
    };
    client
        .send(
            key.request_id.clone(),
            Some(key.scope.clone()),
            operation.clone(),
        )
        .unwrap();
    assert_eq!(
        client.receive().unwrap(),
        Message::Accepted { key: key.clone() }
    );
    drop(client);
    let outcome = fixture.result(&key);
    let TerminalOutcome::Success {
        result: SuccessResult::Properties { properties },
    } = &outcome
    else {
        panic!("{outcome:?}")
    };
    assert_eq!(properties.len(), 3);
    let find = |name| properties.iter().find(|p| p.name.as_str() == name).unwrap();
    assert_eq!(
        find("enabled").default,
        Some(PropertyValue::Bool { value: false })
    );
    assert_eq!(
        find("enabled").current,
        Some(PropertyValue::Bool { value: true })
    );
    assert_eq!(
        find("text").current,
        Some(PropertyValue::Text {
            value: "1 2 3".into()
        })
    );
    assert_eq!(
        find("combo").default,
        Some(PropertyValue::Text {
            value: "9007199254740993".into()
        })
    );
    assert_eq!(
        find("combo").current,
        Some(PropertyValue::Text {
            value: "18446744073709551615".into()
        })
    );
    fixture.project("invalid changed file");
    let mut client = fixture.client();
    client
        .send(key.request_id.clone(), Some(key.scope.clone()), operation)
        .unwrap();
    assert_eq!(
        client.receive().unwrap(),
        Message::Accepted { key: key.clone() }
    );
    assert_eq!(fixture.result(&key), outcome);
}
#[test]
fn invalid_project_and_oversized_result_fail_without_partial_success() {
    let fixture = Fixture::new();
    for body in ["invalid".to_owned(), r#"{"type":"unknown","file":"x","title":"x"}"#.to_owned(), r#"{"type":"scene","file":"x","title":"x","general":{"properties":{"bad":{"type":"slider","value":"x"}}}}"#.to_owned(), " ".repeat(MAX_BODY_BYTES + 1)] {
        fixture.project(&body);
        let output = Fixture::command_at(&fixture.root).args(["./wallpaper", "--list-properties"]).output().unwrap();
        assert!(!output.status.success()); assert!(output.stdout.is_empty());
    }
    // Three copies per string (label/default/current) make output > wire cap,
    // while the source remains below its independent 1 MiB limit.
    let value = "x".repeat(200_000);
    let body = serde_json::json!({"type":"web","file":"x","title":"x","general":{"properties":{"a":{"type":"textinput","text":value,"value":value},"b":{"type":"textinput","text":value,"value":value}}}});
    fixture.project(&body.to_string());
    let output = Fixture::command_at(&fixture.root)
        .args(["./wallpaper", "--list-properties"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("capacity_exceeded"));
    assert!(output.stdout.is_empty());
}
#[test]
fn bounded_admission_and_cancel_complete_once_on_existing_ledger() {
    use wallpaperengine_app::{
        daemon::{PropertyQueries, Server, Unavailable},
        discovery::SteamDiscovery,
    };
    let mut fixture = Fixture::new();
    fixture.project(PROJECT);
    fixture.daemon.kill().unwrap();
    fixture.daemon.wait().unwrap();
    let discovery = SteamDiscovery::new(&fixture.root, std::env::current_exe().unwrap()).unwrap();
    let mut server = Server::with_execution(
        &fixture.endpoint,
        PropertyQueries::new(Unavailable, discovery).unwrap(),
    )
    .unwrap();
    let mut client = fixture.client();
    client
        .send(
            RequestId::new("lease").unwrap(),
            None,
            wire::Operation::AcquireClient {},
        )
        .unwrap();
    server.tick().unwrap();
    let Message::Reply {
        result: QueryResult::Client { lease, .. },
        ..
    } = client.receive().unwrap()
    else {
        panic!()
    };
    let first = RequestKey {
        scope: lease.scope.clone(),
        request_id: RequestId::new("q0").unwrap(),
    };
    for i in 0..9 {
        client
            .send(
                RequestId::new(format!("q{i}")).unwrap(),
                Some(lease.scope.clone()),
                fixture.query(vec![]),
            )
            .unwrap();
    }
    client
        .send(
            RequestId::new("cancel").unwrap(),
            Some(lease.scope.clone()),
            wire::Operation::Cancel {
                target: first.clone(),
            },
        )
        .unwrap();
    server.tick().unwrap();
    // One writer frame per tick; pump enough to flush accepts and completions.
    for _ in 0..100 {
        server.tick().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut accepted = 0;
    let mut rejected = 0;
    let mut completed = Vec::new();
    for _ in 0..19 {
        match client.receive().unwrap() {
            Message::Accepted { .. } => accepted += 1,
            Message::Rejected { error, .. } => {
                assert_eq!(error.code, ErrorCode::CapacityExceeded);
                rejected += 1;
            }
            Message::Completed { key, outcome } => {
                assert!(!completed.contains(&key));
                if key == first {
                    assert!(matches!(outcome, TerminalOutcome::Cancelled { .. }));
                }
                completed.push(key);
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!((accepted, rejected, completed.len()), (9, 1, 9));
    // Reclaimed admission capacity allows the next real read.
    client
        .send(
            RequestId::new("later").unwrap(),
            Some(lease.scope),
            fixture.query(vec![]),
        )
        .unwrap();
    server.tick().unwrap();
    assert!(matches!(
        client.receive().unwrap(),
        Message::Accepted { .. }
    ));
}
#[test]
fn workshop_and_playlist_mapping_follow_default_window_selection() {
    let fixture = Fixture::new();
    fixture.project(PROJECT);
    let workshop = fixture
        .root
        .join(".local/share/Steam/steamapps/workshop/content/431960/123");
    fs::create_dir_all(&workshop).unwrap();
    fs::write(workshop.join("project.json"), PROJECT).unwrap();
    let output = Fixture::command_at(&fixture.root)
        .args(["123", "--list-properties"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let app = fixture
        .root
        .join(".local/share/Steam/steamapps/common/wallpaper_engine");
    fs::create_dir_all(&app).unwrap();
    let catalog = serde_json::json!({"steamuser":{"general":{"playlists":[{"name":"demo","items":[workshop.to_str().unwrap()]}]}}});
    fs::write(app.join("config.json"), catalog.to_string()).unwrap();
    let output = Fixture::command_at(&fixture.root)
        .args(["--playlist", "demo", "--list-properties"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fixture.project(r#"{"type":"video","title":"empty","file":"missing"}"#);
    let output = Fixture::command_at(&fixture.root)
        .args(["--playlist", "demo", "./wallpaper", "--list-properties"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("enabled - boolean"));
}
#[test]
fn asset_and_caller_directory_metadata_fallback_follow_legacy_order() {
    let fixture = Fixture::new();
    let assets = fixture.root.join("assets");
    fs::create_dir(&assets).unwrap();
    let metadata = |name: &str| {
        serde_json::json!({"type":"web","title":"x","file":"x","general":{"properties":{name:{"type":"bool"}}}}).to_string()
    };
    fs::write(assets.join("project.json"), metadata("asset")).unwrap();
    fs::write(fixture.root.join("project.json"), metadata("caller")).unwrap();
    let invoke = || {
        Fixture::command_at(&fixture.root)
            .args([
                "./wallpaper",
                "--assets-dir",
                "./assets",
                "--list-properties",
            ])
            .output()
            .unwrap()
    };
    let output = invoke();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("asset -"));
    fs::remove_file(assets.join("project.json")).unwrap();
    let output = invoke();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("caller -"));
    fixture.project(&metadata("project"));
    let output = invoke();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("project -"));
    fixture.project("malformed");
    assert!(!invoke().status.success());
}
#[test]
fn property_listing_matches_current_cpp_dump_oracle() {
    let fixture = Fixture::new();
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/property_query/oracle-input.json")).unwrap();
    let oracle: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/property_query/oracle-output.json")).unwrap();
    for (case, expected) in cases
        .as_array()
        .unwrap()
        .iter()
        .zip(oracle.as_array().unwrap())
    {
        let name = case[0].as_str().unwrap();
        let project = serde_json::json!({"type":"web","file":"missing","title":"oracle","general":{"properties":{name:case[1]}}});
        fixture.project(&project.to_string());
        let plain = Fixture::command_at(&fixture.root)
            .args(["./wallpaper", "--list-properties"])
            .output()
            .unwrap();
        assert!(plain.status.success());
        assert_eq!(
            String::from_utf8(plain.stdout).unwrap(),
            format!("{}\n", expected["default_dump"].as_str().unwrap()),
            "{name}"
        );
        let overridden = Fixture::command_at(&fixture.root)
            .args([
                "./wallpaper",
                "--list-properties",
                "--set-property",
                &format!("{name}={}", case[2].as_str().unwrap()),
            ])
            .output()
            .unwrap();
        if expected["current_dump"] == "rejected" {
            assert!(!overridden.status.success());
        } else {
            assert!(overridden.status.success());
            assert_eq!(
                String::from_utf8(overridden.stdout).unwrap(),
                format!(
                    "Applying override value for {name}\n{}\n",
                    expected["current_dump"].as_str().unwrap()
                ),
                "{name}"
            );
        }
    }
}
fn package_with_project(body: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(b"PKGV0001");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&12u32.to_le_bytes());
    out.extend_from_slice(b"project.json");
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body.as_bytes());
    out
}
#[test]
fn package_search_order_and_errors_do_not_hide_corrupt_project_or_permission_failure() {
    let fixture = Fixture::new();
    let metadata = |name: &str| {
        serde_json::json!({"type":"web","title":"x","file":"x","general":{"properties":{name:{"type":"bool"}}}}).to_string()
    };
    fs::write(fixture.root.join("project.json"), metadata("caller")).unwrap();
    let scene = fixture.root.join("wallpaper/scene.pkg");
    let gif = fixture.root.join("wallpaper/gifscene.pkg");
    fs::write(&scene, package_with_project(&metadata("scene"))).unwrap();
    fs::write(&gif, package_with_project(&metadata("gif"))).unwrap();
    let invoke = || {
        Fixture::command_at(&fixture.root)
            .args(["./wallpaper", "--list-properties"])
            .output()
            .unwrap()
    };
    assert!(String::from_utf8_lossy(&invoke().stdout).starts_with("scene -"));
    fs::write(&scene, [4u32.to_le_bytes().as_slice(), b"NOPE"].concat()).unwrap();
    assert!(String::from_utf8_lossy(&invoke().stdout).starts_with("gif -"));
    fs::remove_file(&gif).unwrap();
    assert!(String::from_utf8_lossy(&invoke().stdout).starts_with("caller -"));
    fs::write(&scene, package_with_project("invalid project JSON")).unwrap();
    assert!(!invoke().status.success());
    fs::remove_file(&scene).unwrap();
    fixture.project(&metadata("unreadable"));
    let path = fixture.root.join("wallpaper/project.json");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o0)).unwrap();
    if unsafe { libc::geteuid() } != 0 {
        assert!(!invoke().status.success());
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}
#[test]
fn no_home_daemon_preserves_diagnostics_and_explicit_path_queries() {
    let fixture = Fixture::new_with_home(false);
    fixture.project(PROJECT);
    let out = Fixture::command_at(&fixture.root)
        .env_remove("HOME")
        .arg("--status")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Fixture::command_at(&fixture.root)
        .env_remove("HOME")
        .args([
            "./wallpaper",
            "--assets-dir",
            "./.local/share/Steam/steamapps/common/wallpaper_engine/assets",
            "--list-properties",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
#[test]
fn metadata_in_package_is_not_limited_by_unread_texture_size() {
    let fixture = Fixture::new();
    let texture_len = MAX_BODY_BYTES + 1;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&8u32.to_le_bytes());
    bytes.extend_from_slice(b"PKGV0001");
    bytes.extend_from_slice(&2u32.to_le_bytes());
    for (name, offset, length) in [
        ("project.json", 0, PROJECT.len()),
        ("texture.tex", PROJECT.len(), texture_len),
    ] {
        bytes.extend_from_slice(&(name.len() as u32).to_le_bytes());
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(&(offset as u32).to_le_bytes());
        bytes.extend_from_slice(&(length as u32).to_le_bytes());
    }
    bytes.extend_from_slice(PROJECT.as_bytes());
    bytes.resize(bytes.len() + texture_len, 0);
    fs::write(fixture.root.join("wallpaper/scene.pkg"), bytes).unwrap();
    let out = Fixture::command_at(&fixture.root)
        .args(["./wallpaper", "--list-properties"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("enabled - boolean"));
}
#[test]
fn property_cli_rejects_non_property_success() {
    use wallpaperengine_app::daemon::{Clock, Execution, Server};
    use wallpaperengine_runtime::{Dispatch, Ledger, StateHub};
    struct Wrong {
        work: Vec<Dispatch>,
    }
    impl Execution for Wrong {
        fn supports(&self, _: &wire::Operation) -> bool {
            true
        }
        fn admission(&self, _: &wire::Operation) -> Result<(), ErrorCode> {
            Ok(())
        }
        fn state_error(&self) -> Option<ProtocolError> {
            None
        }
        fn admitted(&mut self, _: RequestKey, _: wire::Operation) {}
        fn start(&mut self, d: Dispatch) {
            self.work.push(d);
        }
        fn tick(
            &mut self,
            ledger: &mut Ledger<Clock>,
            _: &mut StateHub,
        ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
            Ok(self
                .work
                .drain(..)
                .filter_map(|d| {
                    ledger.complete(
                        &d.token,
                        TerminalOutcome::Success {
                            result: SuccessResult::DetailsOmitted {},
                        },
                    )
                })
                .collect())
        }
    }
    let mut fixture = Fixture::new();
    fixture.daemon.kill().unwrap();
    fixture.daemon.wait().unwrap();
    let mut server = Server::with_execution(&fixture.endpoint, Wrong { work: vec![] }).unwrap();
    let mut child = Fixture::command_at(&fixture.root)
        .args(["./wallpaper", "--list-properties"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        server.tick().unwrap();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("complete property list"));
}
#[test]
fn sigint_after_acceptance_does_not_cancel_daemon_query() {
    use std::sync::{Arc, Mutex, atomic::AtomicBool};
    use wallpaperengine_app::daemon::{Clock, Execution, Server};
    use wallpaperengine_runtime::{Dispatch, Ledger, StateHub};
    struct Delayed {
        work: Vec<Dispatch>,
        key: Arc<Mutex<Option<RequestKey>>>,
        release: Arc<AtomicBool>,
    }
    impl Execution for Delayed {
        fn supports(&self, operation: &wire::Operation) -> bool {
            matches!(operation, wire::Operation::ListProperties { .. })
        }
        fn admission(&self, _: &wire::Operation) -> Result<(), ErrorCode> {
            Ok(())
        }
        fn state_error(&self) -> Option<ProtocolError> {
            None
        }
        fn admitted(&mut self, _: RequestKey, _: wire::Operation) {}
        fn start(&mut self, dispatch: Dispatch) {
            *self.key.lock().unwrap() = Some(dispatch.key.clone());
            self.work.push(dispatch);
        }
        fn tick(
            &mut self,
            ledger: &mut Ledger<Clock>,
            _: &mut StateHub,
        ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
            if !self.release.load(Ordering::Relaxed) {
                return Ok(vec![]);
            }
            Ok(self
                .work
                .drain(..)
                .filter_map(|d| {
                    ledger.complete(
                        &d.token,
                        TerminalOutcome::Success {
                            result: SuccessResult::Properties { properties: vec![] },
                        },
                    )
                })
                .collect())
        }
    }
    let mut fixture = Fixture::new();
    fixture.daemon.kill().unwrap();
    fixture.daemon.wait().unwrap();
    let key = Arc::new(Mutex::new(None));
    let release = Arc::new(AtomicBool::new(false));
    let mut server = Server::with_execution(
        &fixture.endpoint,
        Delayed {
            work: vec![],
            key: key.clone(),
            release: release.clone(),
        },
    )
    .unwrap();
    let mut child = Fixture::command_at(&fixture.root)
        .args(["./wallpaper", "--list-properties"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while key.lock().unwrap().is_none() {
        server.tick().unwrap();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    // Signal only this fixture child; its accepted work belongs to Server.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    assert!(!child.wait().unwrap().success());
    release.store(true, Ordering::Relaxed);
    server.tick().unwrap();
    let target = key.lock().unwrap().clone().unwrap();
    let mut client = fixture.client();
    client
        .send(
            RequestId::new("result").unwrap(),
            None,
            wire::Operation::Result { target },
        )
        .unwrap();
    server.tick().unwrap();
    assert!(matches!(
        client.receive().unwrap(),
        Message::Reply {
            result: QueryResult::Result {
                result: ResultState::Terminal {
                    outcome: TerminalOutcome::Success {
                        result: SuccessResult::Properties { .. }
                    }
                },
                ..
            },
            ..
        }
    ));
}
#[test]
fn direct_project_and_common_asset_packages_are_valid_mounts() {
    let fixture = Fixture::new();
    fs::write(
        fixture.root.join("direct.pkg"),
        package_with_project(PROJECT),
    )
    .unwrap();
    std::os::unix::fs::symlink(fixture.root.join("direct.pkg"), fixture.root.join("alias"))
        .unwrap();
    assert!(
        Fixture::command_at(&fixture.root)
            .args(["./alias", "--list-properties"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let output = Fixture::command_at(&fixture.root)
        .args(["./direct.pkg", "--list-properties"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("enabled - boolean"));
    let output = Fixture::command_at(&fixture.root)
        .args([
            "./wallpaper",
            "--assets-dir",
            "./direct.pkg",
            "--list-properties",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("enabled - boolean"));
    fs::write(
        fixture.root.join("direct.pkg"),
        [4u32.to_le_bytes().as_slice(), b"NOPE"].concat(),
    )
    .unwrap();
    assert!(
        !Fixture::command_at(&fixture.root)
            .args(["./direct.pkg", "--list-properties"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn real_cli_dump_structure_returns_native_printer_output() {
    let fixture = Fixture::new();
    fixture.project(r#"{"type":"web","title":"fixture","file":"index.html","general":{"properties":{"enabled":{"type":"bool","value":false,"text":"Enabled"}}}}"#);
    let output = Fixture::command_at(&fixture.root)
        .args(["./wallpaper", "--dump-structure", "--list-properties"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let printed = String::from_utf8(output.stdout).unwrap();
    assert!(
        printed.starts_with("Web wallpaper: index.html\n"),
        "{printed}"
    );
    assert!(printed.contains("enabled"), "{printed}");
}
