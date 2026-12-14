use super::*;
use std::{
    fs,
    os::unix::fs::symlink,
    sync::atomic::AtomicUsize,
    time::{Duration, Instant},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new(kind: &str, file: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "lwe-project-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        let metadata = serde_json::json!({"type": kind, "title": "fixture", "file": file});
        fs::write(fixture.0.join("project.json"), metadata.to_string()).unwrap();
        fixture
    }

    fn scene() -> Self {
        let fixture = Self::new("scene", "scene.json");
        fs::write(
            fixture.0.join("scene.json"),
            r#"{"camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},"general":{},"objects":[]}"#,
        )
        .unwrap();
        fixture
    }

    fn submit(&self, service: &mut ProjectPreparer) -> io::Result<ProjectTicket> {
        service.submit(self.0.clone(), self.0.clone(), 3, vec![], true, false)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn small_textured_scene_prepares_with_a_256_mib_budget() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/rewrite/fixtures/authored-size")
        .canonicalize()
        .unwrap();
    let budget = Budget::new(256 << 20).unwrap();
    let mut service = ProjectPreparer::new(budget.clone());
    let mut ticket = service
        .submit(root.clone(), root, 3, vec![], false, false)
        .unwrap();
    let project = wait_for(|| ticket.poll()).unwrap();
    assert!(matches!(project.kind, LoadedKind::Scene { .. }));
    drop(project);
    assert!(service.shutdown());
    assert_eq!(budget.used(), 0);
}

fn wait_for<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(Instant::now() < deadline, "project test deadline");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn failed_project_preparation_retains_the_selected_projects_metadata_identity() {
    for id in [
        serde_json::json!("1234567890"),
        serde_json::json!(1234567890u64),
    ] {
        let fixture = Fixture::new("video", "missing.mp4");
        fs::write(
            fixture.0.join("project.json"),
            serde_json::json!({"type":"video","title":"fixture","file":"missing.mp4","workshopid":id}).to_string(),
        )
        .unwrap();
        let mut service = ProjectPreparer::new(Budget::default());
        let mut ticket = fixture.submit(&mut service).unwrap();
        let result = wait_for(|| ticket.poll());
        let error = result.unwrap_err();
        assert!(error.to_string().contains("missing.mp4"), "{error}");
        assert_eq!(ticket.workshop_id().unwrap().as_str(), "1234567890");
    }
}

#[test]
fn project_preparation_without_metadata_identity_keeps_it_absent() {
    let fixture = Fixture::new("video", "missing.mp4");
    let mut service = ProjectPreparer::new(Budget::default());
    let mut ticket = fixture.submit(&mut service).unwrap();
    assert!(wait_for(|| ticket.poll()).is_err());
    assert!(ticket.workshop_id().is_none());
}

#[test]
fn video_project_requires_the_declared_media_file() {
    let fixture = Fixture::new("video", "test.mp4");
    let mut service = ProjectPreparer::new(Budget::default());
    let mut ticket = fixture.submit(&mut service).unwrap();
    let error = wait_for(|| ticket.poll()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(error.to_string().contains("test.mp4"));
    assert!(ticket.poll().is_none());
}

#[test]
fn video_project_can_open_media_larger_than_the_cpu_budget() {
    let fixture = Fixture::new("video", "movie.mp4");
    let size = PARSE_RESERVATION as u64 + 1;
    fs::File::create(fixture.0.join("movie.mp4"))
        .unwrap()
        .set_len(size)
        .unwrap();
    let budget = Budget::new(PARSE_RESERVATION).unwrap();
    let mut service = ProjectPreparer::new(budget.clone());
    let mut ticket = fixture.submit(&mut service).unwrap();
    let project = wait_for(|| ticket.poll()).unwrap();
    let LoadedKind::Video(asset) = project.kind else {
        panic!("expected Video project");
    };
    assert_eq!(asset.encoded_bytes() as u64, size);
    assert_eq!(budget.used(), 0);
    drop(asset);
    assert_eq!(budget.used(), 0);
}

#[test]
fn submitted_scene_requires_the_declared_scene_document() {
    let fixture = Fixture::new("scene", "declared.json");
    fs::write(fixture.0.join("scene.json"), r#"{"objects":[]}"#).unwrap();
    let mut service = ProjectPreparer::new(Budget::default());
    let mut ticket = fixture.submit(&mut service).unwrap();
    let error = wait_for(|| ticket.poll()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(error.to_string().contains("declared.json"));
}

fn raw_property(name: &str, value: &str) -> RawProperty {
    RawProperty {
        name: wallpaperengine_protocol::PropertyName::new(name).unwrap(),
        value: value.into(),
    }
}

#[test]
fn scene_preparation_forwards_known_raw_properties_to_the_native_plan() {
    let fixture = Fixture::scene();
    fs::write(
        fixture.0.join("project.json"),
        r#"{"type":"scene","title":"fixture","file":"scene.json","general":{"properties":{
            "position":{"type":"slider","value":30,"min":0,"max":160}
        }}}"#,
    )
    .unwrap();
    let override_position = raw_property("position", "+1.25e2");
    let mut service = ProjectPreparer::new(Budget::default());
    let mut ticket = service
        .submit(
            fixture.0.clone(),
            fixture.0.clone(),
            3,
            vec![
                raw_property("missing", "anything"),
                override_position.clone(),
            ],
            true,
            false,
        )
        .unwrap();
    let project = wait_for(|| ticket.poll()).unwrap();
    let LoadedKind::Scene { properties, .. } = project.kind else {
        panic!("expected Scene project");
    };
    assert_eq!(properties, [override_position]);
}

#[test]
fn video_preparation_rejects_raw_property_overrides() {
    let fixture = Fixture::new("video", "unused");
    let mut service = ProjectPreparer::new(Budget::default());
    let mut ticket = service
        .submit(
            fixture.0.clone(),
            fixture.0.clone(),
            3,
            vec![raw_property("position", "100")],
            true,
            false,
        )
        .unwrap();
    let error = wait_for(|| ticket.poll()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert!(error.to_string().contains("unsupported for Video"));
}

#[test]
fn scene_callback_retains_its_budget_and_evaluates_after_worker_and_sources_exit() {
    use wallpaperengine_scene::evaluation::{
        AssetLayout, FrameKey, FrameObjectInput, FrameSnapshot, LocalObjectSnapshot,
        TransportLimits, decode_frame, encode_frame_input,
    };

    let fixture = Fixture::new("scene", "declared.json");
    let common = Fixture::new("scene", "unused.json");
    fs::write(
        common.0.join("declared.json"),
        r#"{
            "camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},"general":{},
            "objects":[{"id":17,"name":"child","parent":4},{"id":4,"name":"parent"}]
        }"#,
    )
    .unwrap();
    let budget = Budget::default();
    let mut service = ProjectPreparer::new(budget.clone());
    let mut ticket = service
        .submit(fixture.0.clone(), common.0.clone(), 73, vec![], true, false)
        .unwrap();
    let result = wait_for(|| ticket.poll()).unwrap();
    let LoadedKind::Scene { evaluation, .. } = result.kind else {
        panic!("expected Scene evaluation");
    };
    drop(ticket);
    assert!(service.shutdown());
    drop(common);
    drop(fixture);

    let before_runtime = budget.used();
    let (layout, runtime, _) = evaluation.into_runtime();
    let held = budget.used();
    assert!(held > 0 && held < super::super::scene_evaluation::PREPARATION_RESERVATION);
    assert!(
        before_runtime > held,
        "unused CPU plan input must release its reservation"
    );
    let callback = move |input: &[u8], output: &mut [u8]| runtime.evaluate(input, output);
    let limits = TransportLimits {
        max_bytes: 4096,
        max_objects: 2,
        max_layers: 0,
        max_pose_vertices: 0,
    };
    let cancel = AtomicBool::new(false);
    let layout = AssetLayout::decode(&layout, limits, &cancel).unwrap();
    assert_eq!(layout.identity().generation, 73);
    assert_eq!(
        layout
            .objects()
            .iter()
            .map(|object| object.id)
            .collect::<Vec<_>>(),
        [17, 4],
    );
    let key = FrameKey {
        scene: layout.identity(),
        frame_id: 9,
        revision: 3,
    };
    let local = |x, visible| FrameObjectInput {
        origin_timeline_time: None,
        script_wrote_origin: false,
        object_tracks: Default::default(),
        local: LocalObjectSnapshot {
            origin: [x, 0.0, 0.0].into(),
            scale: [1.0; 3].into(),
            angles: [0.0; 3].into(),
            visible,
        },
        layers: &[],
    };
    let packet = encode_frame_input(
        FrameSnapshot {
            key,
            time: 1.0,
            objects: &[local(2.0, true), local(10.0, false)],
        },
        &layout,
        key,
        limits,
        &cancel,
    )
    .unwrap();
    let mut too_small = [0xab; 8];
    assert!(callback(&packet, &mut too_small).is_err());
    assert_eq!(too_small, [0xab; 8]);
    let mut output = [0; 4096];
    let len = callback(&packet, &mut output).unwrap();
    let evaluated = decode_frame(&output[..len], &layout, key, limits, &cancel).unwrap();
    let child = evaluated.objects()[0].transform();
    assert_eq!(child.origin.to_array(), [12.0, 0.0, 0.0]);
    assert!(!child.visible);
    assert_eq!(budget.used(), held);
    drop(callback);
    assert_eq!(budget.used(), 0);
}

#[test]
fn scene_worker_hands_project_and_puppet_to_native_after_source_removal() {
    use wallpaperengine_scene::{Config, Generation, Preparation, Request};

    fn copy_tree(source: &Path, target: &Path) {
        fs::create_dir_all(target).unwrap();
        for entry in fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            let destination = target.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &destination);
            } else {
                fs::copy(entry.path(), destination).unwrap();
            }
        }
    }

    let fixture = Fixture::scene();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/rewrite/fixtures/puppet-effects");
    copy_tree(&source, &fixture.0);
    let scene_path = fixture.0.join("scene.json");
    let mut scene: serde_json::Value =
        serde_json::from_slice(&fs::read(&scene_path).unwrap()).unwrap();
    scene["objects"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": 3, "name": "external", "particle": "parent.json"
        }));
    fs::write(&scene_path, scene.to_string()).unwrap();
    fs::write(fixture.0.join("parent.json"), r#"{"material":"materials/mirror.json","children":[{"type":"unknown"},{"type":"eventspawn","particle":"child.json"}]}"#).unwrap();
    fs::write(
        fixture.0.join("child.json"),
        r#"{"material":"materials/mirror.json"}"#,
    )
    .unwrap();
    let budget = Budget::default();
    let mut projects = ProjectPreparer::new(budget.clone());
    let mut ticket = fixture.submit(&mut projects).unwrap();
    let project = wait_for(|| ticket.poll()).unwrap();
    let LoadedKind::Scene { mut evaluation, .. } = project.kind else {
        panic!("expected prepared Scene");
    };
    drop(ticket);
    assert!(projects.shutdown());
    fs::remove_file(fixture.0.join("project.json")).unwrap();
    fs::remove_file(fixture.0.join("scene.json")).unwrap();
    fs::remove_file(fixture.0.join("models/card.mdl")).unwrap();
    fs::remove_file(fixture.0.join("parent.json")).unwrap();
    fs::remove_file(fixture.0.join("child.json")).unwrap();
    let preparation = Preparation::new(
        Config {
            unused_cache_bytes: 0,
            disk_bytes: 0,
            ..Config::default()
        },
        budget.clone(),
    )
    .unwrap();
    let root = fixture.0.to_str().unwrap();
    let generation = Generation::new(3);
    let prepared = preparation
        .submit_with_meshes(
            Request {
                project: root,
                assets: root,
                properties: &[],
                generation: &generation,
            },
            evaluation.take_mesh_plan(),
        )
        .unwrap()
        .wait()
        .unwrap();
    assert!(
        prepared
            .shaders()
            .iter()
            .any(|shader| shader.pass_id == "object/1/puppet")
    );
    assert!(
        prepared
            .shaders()
            .iter()
            .any(|shader| shader.pass_id == "object/2/puppet")
    );
    for pass in ["object/3/particle", "object/3/child/1/particle"] {
        assert!(
            prepared
                .shaders()
                .iter()
                .any(|shader| shader.pass_id == pass),
            "{pass}"
        );
    }
    drop(prepared);
    drop(preparation);
    drop(evaluation);
    assert_eq!(budget.used(), 0);
}

#[test]
fn scene_preparation_releases_reservation_on_failure_or_cancellation() {
    let fixture = Fixture::scene();
    let budget = Budget::new(PARSE_RESERVATION).unwrap();
    let mut service = ProjectPreparer::new(budget.clone());
    let mut ticket = fixture.submit(&mut service).unwrap();
    let error = wait_for(|| ticket.poll()).unwrap_err();
    assert!(error.to_string().contains("CPU budget"));
    assert_eq!(budget.used(), 0);

    let budget = Budget::default();
    let mut service = ProjectPreparer::new(budget.clone());
    let (classified_send, classified_recv) = mpsc::sync_channel(0);
    let (resume_send, resume_recv) = mpsc::sync_channel(0);
    let root = fixture.0.clone();
    let ticket = service
        .submit_job(move |budget, cancel, _| {
            let classified = classify(root.clone(), vec![], budget, cancel)?;
            classified_send.send(()).unwrap();
            resume_recv.recv_timeout(Duration::from_secs(3)).unwrap();
            let error = classified
                .prepare(&root, 1, budget, cancel, true, false)
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
            Err(error)
        })
        .unwrap();
    classified_recv
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
    let receipt = ticket.cancel();
    assert_eq!(receipt.poll(), ProjectCleanup::Pending);
    resume_send.send(()).unwrap();
    assert_eq!(
        wait_for(|| match receipt.poll() {
            ProjectCleanup::Pending => None,
            state => Some(state),
        }),
        ProjectCleanup::Complete,
    );
    assert_eq!(budget.used(), 0);
}

#[test]
fn web_uses_the_declared_nested_entry_and_preserves_literal_url_characters() {
    let fixture = Fixture::new("web", "nested/página + 100% #?.html");
    fs::create_dir(fixture.0.join("nested")).unwrap();
    fs::write(fixture.0.join("nested/página + 100% #?.html"), "entry").unwrap();
    fs::write(fixture.0.join("index.html"), "wrong").unwrap();
    let budget = Budget::new(PARSE_RESERVATION).unwrap();
    let mut service = ProjectPreparer::new(budget.clone());
    let root = fixture.0.clone();
    let mut ticket = service
        .submit_job(move |budget, cancel, _| {
            classify_with_host(root, vec![], budget, cancel, Some("/trusted/web-host"))?.prepare(
                Path::new("/unused/common-assets"),
                3,
                budget,
                cancel,
                true,
                false,
            )
        })
        .unwrap();
    let result = wait_for(|| ticket.poll()).unwrap();
    assert_eq!(result.root, fixture.0.canonicalize().unwrap());
    let LoadedKind::Web { entry, host, .. } = result.kind else {
        panic!("expected a Web project");
    };
    assert_eq!(entry, "nested/p%C3%A1gina%20%2B%20100%25%20%23%3F.html");
    assert_eq!(host, Path::new("/trusted/web-host"));
    assert_eq!(budget.used(), 0);
}

#[test]
fn web_needs_the_absolute_build_time_host_without_affecting_scene() {
    let scene = Fixture::new("scene", "scene.json");
    let web = Fixture::new("web", "page.html");
    fs::write(web.0.join("page.html"), "entry").unwrap();
    let cancel = AtomicBool::new(false);
    let budget = Budget::default();
    let error = classify_with_host(web.0.clone(), vec![], &budget, &cancel, None).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert!(error.to_string().contains("LWE_WEB_HOST"));
    assert!(classify_with_host(web.0.clone(), vec![], &budget, &cancel, Some("web-host")).is_err(),);
    let classified = classify_with_host(scene.0.clone(), vec![], &budget, &cancel, None).unwrap();
    assert!(matches!(
        classified.kind,
        ClassifiedKind::Scene { name, properties, metadata, .. }
            if name.as_bytes() == b"scene.json"
                && properties.is_empty() && metadata.file == "scene.json"
    ));
}

#[test]
fn escaping_symlinks_and_noncanonical_entries_are_rejected() {
    let other = Fixture::new("web", "file.html");
    fs::write(other.0.join("file.html"), "outside").unwrap();
    let budget = Budget::default();
    let cancel = AtomicBool::new(false);
    for file in [
        "file.html",
        "sub//file.html",
        "sub/../file.html",
        "./file.html",
        "/file.html",
        "missing.html",
        "dir",
    ] {
        let fixture = Fixture::new("web", file);
        symlink(other.0.join("file.html"), fixture.0.join("file.html")).unwrap();
        fs::create_dir(fixture.0.join("dir")).unwrap();
        assert!(
            classify_with_host(
                fixture.0.clone(),
                vec![],
                &budget,
                &cancel,
                Some("/trusted/web-host")
            )
            .is_err(),
            "accepted {file:?}",
        );
    }
    let fixture = Fixture::new("scene", "scene.json");
    fs::remove_file(fixture.0.join("project.json")).unwrap();
    symlink(other.0.join("project.json"), fixture.0.join("project.json")).unwrap();
    assert!(classify(fixture.0.clone(), vec![], &budget, &cancel).is_err());
    assert_eq!(budget.used(), 0);
}

#[test]
fn canonical_root_must_be_representable_in_the_native_path_contract() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let fixture = Fixture::new("scene", "scene.json");
    let target = fixture.0.join(OsStr::from_bytes(b"non-utf8-\xff"));
    fs::create_dir(&target).unwrap();
    fs::copy(fixture.0.join("project.json"), target.join("project.json")).unwrap();
    let alias = fixture.0.join("utf8-alias");
    symlink(target, &alias).unwrap();
    let mut service = ProjectPreparer::new(Budget::default());
    let mut ticket = service
        .submit(alias, fixture.0.clone(), 3, vec![], true, false)
        .unwrap();
    assert_eq!(
        wait_for(|| ticket.poll()).unwrap_err().kind(),
        io::ErrorKind::InvalidInput,
    );
}

#[test]
fn metadata_bounds_apply_to_source_bytes_and_token_count() {
    let fixture = Fixture::new("scene", "scene.json");
    let budget = Budget::default();
    let cancel = AtomicBool::new(false);
    let metadata = fixture.0.join("project.json");
    let file = fs::OpenOptions::new().write(true).open(&metadata).unwrap();
    file.set_len(MAX_DOCUMENT_BYTES + 1).unwrap();
    let error = classify(fixture.0.clone(), vec![], &budget, &cancel).unwrap_err();
    assert!(error.to_string().contains("LimitExceeded"));
    let json = serde_json::json!({
        "type": "scene",
        "title": "fixture",
        "file": "scene.json",
        "padding": vec![0; LIMITS.max_entries as usize + 1],
    });
    fs::write(metadata, json.to_string()).unwrap();
    let error = classify(fixture.0.clone(), vec![], &budget, &cancel).unwrap_err();
    assert!(error.to_string().contains("LimitExceeded"));
    assert_eq!(budget.used(), 0);
}

#[test]
fn metadata_reserves_from_the_existing_cpu_budget() {
    let fixture = Fixture::new("scene", "scene.json");
    let budget = Budget::new(PARSE_RESERVATION).unwrap();
    let unrelated = budget.reserve(1).unwrap();
    let cancel = AtomicBool::new(false);
    let error = classify(fixture.0.clone(), vec![], &budget, &cancel).unwrap_err();
    assert!(error.to_string().contains("CPU budget"));
    assert_eq!(budget.used(), 1);
    drop(unrelated);
    assert!(matches!(
        classify(fixture.0.clone(), vec![], &budget, &cancel)
            .unwrap()
            .kind,
        ClassifiedKind::Scene { .. },
    ));
    assert_eq!(budget.used(), 0);
}

#[test]
fn cancellation_waits_for_workers_and_preserves_the_two_job_bound() {
    let budget = Budget::default();
    let _unrelated = budget.reserve(7).unwrap();
    let fixture = Fixture::scene();
    let mut service = ProjectPreparer::new(budget.clone());
    let (entered_tx, entered_rx) = mpsc::sync_channel(2);
    let mut tickets = Vec::new();
    let mut exits = Vec::new();
    for _ in 0..2 {
        let (exit_tx, exit_rx) = mpsc::sync_channel(1);
        let entered = entered_tx.clone();
        let ticket = service
            .submit_job(move |budget, cancel, _| {
                let _reservation = budget.reserve(13).unwrap();
                entered.send(()).unwrap();
                // A dropped sender also releases the worker if the test panics.
                exit_rx.recv().map_err(io::Error::other)?;
                assert!(cancel.load(Ordering::Acquire));
                Err(io::Error::from(io::ErrorKind::Interrupted))
            })
            .unwrap();
        tickets.push(ticket);
        exits.push(exit_tx);
    }
    for _ in 0..2 {
        entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    }
    let receipts = tickets
        .into_iter()
        .map(ProjectTicket::cancel)
        .collect::<Vec<_>>();
    for receipt in &receipts {
        assert_eq!(receipt.poll(), ProjectCleanup::Pending);
    }
    assert_eq!(budget.used(), 33);
    match fixture.submit(&mut service) {
        Err(error) => assert_eq!(error.kind(), io::ErrorKind::WouldBlock),
        Ok(_) => panic!("admitted a third job before cancelled workers exited"),
    }
    for exit in exits {
        exit.send(()).unwrap();
    }
    for receipt in receipts {
        assert_eq!(
            wait_for(|| match receipt.poll() {
                ProjectCleanup::Pending => None,
                terminal => Some(terminal),
            }),
            ProjectCleanup::Complete,
        );
    }
    assert_eq!(budget.used(), 7);
    let mut ticket = fixture.submit(&mut service).unwrap();
    assert!(matches!(
        wait_for(|| ticket.poll()).unwrap().kind,
        LoadedKind::Scene { .. }
    ));
}

#[test]
fn worker_panic_is_unverified_even_when_its_reservation_is_released() {
    let budget = Budget::default();
    let mut service = ProjectPreparer::new(budget.clone());
    let mut ticket = service
        .submit_job(|budget, _, _| {
            let _reservation = budget.reserve(3).unwrap();
            panic!("injected project worker panic");
        })
        .unwrap();
    let error = wait_for(|| ticket.poll()).unwrap_err();
    assert!(error.to_string().contains("exited unexpectedly"));
    assert_eq!(budget.used(), 0);
    let receipt = ticket.cancel();
    assert_eq!(receipt.poll(), ProjectCleanup::Unverified);
    // Admission can reuse a finished slot, including a panicked worker.
    let fixture = Fixture::scene();
    let mut ticket = fixture.submit(&mut service).unwrap();
    assert!(matches!(
        wait_for(|| ticket.poll()).unwrap().kind,
        LoadedKind::Scene { .. }
    ));
    assert!(!service.shutdown());
    assert!(!service.shutdown());
    match fixture.submit(&mut service) {
        Err(error) => assert_eq!(error.kind(), io::ErrorKind::BrokenPipe),
        Ok(_) => panic!("admitted work after shutdown"),
    }
    drop(service);
    assert_eq!(receipt.poll(), ProjectCleanup::Unverified);
}

#[test]
fn web_preparation_transports_defaults_and_typed_overrides() {
    let fixture = Fixture::new("web", "index.html");
    fs::write(fixture.0.join("index.html"), "entry").unwrap();
    fs::write(
        fixture.0.join("project.json"),
        r#"{"type":"web","title":"fixture","file":"index.html","general":{"properties":{
        "enabled":{"type":"bool","value":false},
        "speed":{"type":"slider","value":2,"min":0,"max":10},
        "label":{"type":"textinput","value":"default"}
    }}}"#,
    )
    .unwrap();
    let budget = Budget::default();
    let result = classify_with_host(
        fixture.0.clone(),
        PropertyOverrides {
            raw: vec![raw_property("speed", "4.5")],
            typed: vec![wallpaperengine_protocol::Property {
                name: wallpaperengine_protocol::PropertyName::new("label").unwrap(),
                value: wallpaperengine_protocol::PropertyValue::Text {
                    value: "0012".into(),
                },
            }],
        },
        &budget,
        &AtomicBool::new(false),
        Some("/trusted/web-host"),
    )
    .unwrap()
    .prepare(
        Path::new("/unused"),
        1,
        &budget,
        &AtomicBool::new(false),
        true,
        false,
    )
    .unwrap();
    let LoadedKind::Web { properties, .. } = result.kind else {
        panic!("Web expected")
    };
    assert_eq!(
        properties.initial(),
        serde_json::json!({
            "enabled":{"value":false}, "speed":{"value":4.5}, "label":{"value":"0012"}
        })
    );
}

#[test]
fn disabled_scene_features_use_native_render_settings() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/rewrite/fixtures/authored-size")
        .canonicalize()
        .unwrap();
    let mut service = ProjectPreparer::new(Budget::default());
    let mut ticket = service
        .submit(root.clone(), root, 4, vec![], false, false)
        .unwrap();
    let project = wait_for(|| ticket.poll()).unwrap();
    assert!(matches!(project.kind, LoadedKind::Scene { .. }));
}

#[test]
fn scene_preset_prepares_inherited_properties_and_preserves_explicit_override() {
    let home = Fixture::new("scene", "unused.json");
    let workshop = home
        .0
        .join(".local/share/Steam/steamapps/workshop/content/431960");
    let base = workshop.join("100");
    let preset = workshop.join("200");
    fs::create_dir_all(&base).unwrap();
    fs::create_dir_all(&preset).unwrap();
    fs::write(base.join("project.json"), r#"{"type":"scene","title":"base","file":"scene.json","general":{"properties":{"enabled":{"type":"bool","value":false}}}}"#).unwrap();
    fs::write(
        base.join("scene.json"),
        r#"{"camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},"general":{},"objects":[]}"#,
    )
    .unwrap();
    fs::write(
        preset.join("project.json"),
        r#"{"dependency":"100","title":"preset","preset":{"enabled":true}}"#,
    )
    .unwrap();
    let discovery = crate::discovery::SteamDiscovery::new(&home.0, home.0.join("app")).unwrap();
    let budget = Budget::default();
    let cancel = AtomicBool::new(false);
    let classified = classify_with_discovery(
        preset,
        vec![raw_property("enabled", "false")],
        &budget,
        &cancel,
        None,
        Some(&discovery),
    )
    .unwrap();
    let project = classified
        .prepare(&base, 3, &budget, &cancel, false, false)
        .unwrap();
    assert_eq!(project.root, base.canonicalize().unwrap());
    assert_eq!(
        project.scene_properties[0].kind,
        PropertyKind::Boolean(true)
    );
    let LoadedKind::Scene { properties, .. } = project.kind else {
        panic!("expected Scene project");
    };
    assert_eq!(properties, [raw_property("enabled", "false")]);
}
