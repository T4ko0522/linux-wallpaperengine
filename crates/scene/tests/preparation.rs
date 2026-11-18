use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
use wallpaperengine_scene::{
    Budget, BudgetError, Config, Error, Generation, Preparation, PreparedScene, Request, Ticket,
};

fn authored_size() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/rewrite/fixtures/authored-size")
}

fn budget() -> Budget {
    Budget::default()
}

fn request<'a>(project: &'a Path, generation: &'a Generation) -> Request<'a> {
    let path = project.to_str().unwrap();
    Request {
        project: path,
        assets: path,
        properties: &[],
        generation,
    }
}

fn until<T>(mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "CPU preparation deadline exceeded"
        );
        thread::yield_now();
    }
}

fn submit(
    scheduler: &Preparation,
    project: &Path,
    generation: &Generation,
) -> Result<Ticket, Error> {
    until(|| match scheduler.submit(request(project, generation)) {
        Err(Error::Busy) => None,
        result => Some(result),
    })
}

fn prepared(ticket: &Ticket) -> Result<PreparedScene, Error> {
    until(|| ticket.poll())
}

fn prepare(scheduler: &Preparation, project: &Path, generation: &Generation) -> PreparedScene {
    prepared(&submit(scheduler, project, generation).unwrap()).unwrap()
}

fn conversions(scene: &PreparedScene) -> HashMap<&str, &str> {
    scene
        .shaders()
        .iter()
        .map(|shader| (shader.variant_id.as_str(), &*shader.conversion))
        .collect()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("lwe-preparation-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create temporary directory: {error}"),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn native_cold_then_cpu_hit_retains_identical_conversion() {
    let project = authored_size();
    let scheduler = Preparation::new(Config::default(), budget()).unwrap();
    let generation = Generation::new(1);
    let first = prepare(&scheduler, &project, &generation);
    assert!(!first.shaders().is_empty());
    assert!(first.shaders()[0].conversion.contains("#version 330"));
    let before = scheduler.stats();
    assert_eq!(before.conversions, conversions(&first).len() as u64);

    let next = prepare(&scheduler, &project, &generation);
    let after = scheduler.stats();
    assert_eq!(before.conversions, after.conversions);
    assert_eq!(
        after.cpu_hits - before.cpu_hits,
        next.shaders().len() as u64
    );
    assert_eq!(conversions(&first), conversions(&next));
}

#[test]
fn new_scheduler_reuses_native_conversion_from_disk() {
    let directory = TempDir::new();
    let config = Config {
        disk_directory: Some(directory.0.clone()),
        ..Config::default()
    };
    let project = authored_size();
    let generation = Generation::new(1);
    let first = Preparation::new(config.clone(), budget()).unwrap();
    let original = prepare(&first, &project, &generation);
    let count = first.stats().conversions;
    assert!(count > 0);
    drop(first);

    let second = Preparation::new(config, budget()).unwrap();
    let restored = prepare(&second, &project, &generation);
    assert_eq!(conversions(&original), conversions(&restored));
    let stats = second.stats();
    assert_eq!(stats.conversions, 0);
    assert_eq!(stats.disk_hits, count);
    assert_eq!(stats.disk_failures, 0);
}

fn copy_fixture(source: &Path, destination: &Path) {
    fs::create_dir(destination).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let target = destination.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_fixture(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn retains_shader_textures_beyond_the_initial_transfer_budget() {
    use std::io::Write;

    let directory = TempDir::new();
    let project = directory.0.join("fixture");
    copy_fixture(&authored_size(), &project);
    fs::write(
        project.join("shaders/rectangle.frag"),
        r#"uniform sampler2D g_Texture1; // {"default":"large_a"}
uniform sampler2D g_Texture2; // {"default":"large_b"}
void main() {
    gl_FragColor = (texSample2D(g_Texture1, vec2(0.5)) + texSample2D(g_Texture2, vec2(0.5))) * 0.5;
}
"#,
    )
    .unwrap();
    let original = fs::read(project.join("materials/rectangle.tex")).unwrap();
    let mut header = original[..75].to_vec();
    let side = 1536u32;
    let payload = 4 * side * side;
    for offset in [26, 30, 34, 38, 63, 67] {
        header[offset..offset + 4].copy_from_slice(&side.to_le_bytes());
    }
    header[71..75].copy_from_slice(&payload.to_le_bytes());
    for name in ["large_a", "large_b"] {
        let mut file = fs::File::create(project.join(format!("materials/{name}.tex"))).unwrap();
        file.write_all(&header).unwrap();
        file.set_len(header.len() as u64 + u64::from(payload))
            .unwrap();
    }

    let cpu = budget();
    let generation = Generation::new(1);
    let scheduler = Preparation::new(Config::default(), cpu.clone()).unwrap();
    let prepared = prepare(&scheduler, &project, &generation);
    assert!(
        cpu.used() >= 2 * payload as usize,
        "texture bytes retained: {}",
        cpu.used()
    );
    drop(prepared);
    drop(scheduler);
    assert_eq!(cpu.used(), 0);
}

#[test]
fn deferred_texture_expansion_and_copy_must_fit_the_shared_cpu_budget() {
    use std::io::Write;

    let temp = TempDir::new();
    let project = temp.0.join("budgeted-texture");
    copy_fixture(&authored_size(), &project);
    fs::write(
        project.join("shaders/rectangle.frag"),
        "uniform sampler2D g_Texture1; // {\"default\":\"large\"}\nvoid main(){gl_FragColor=texSample2D(g_Texture1,vec2(0.5));}\n",
    )
    .unwrap();

    let mut header = fs::read(project.join("materials/rectangle.tex")).unwrap();
    header.truncate(71);
    assert_eq!(&header[46..55], b"TEXB0001\0");
    header[53] = b'2';
    for offset in [26, 30, 34, 38, 63, 67] {
        header[offset..offset + 4].copy_from_slice(&4096u32.to_le_bytes());
    }
    let payload = 64u32 << 20;
    let encoded = lz4_flex::block::compress(&vec![0; payload as usize]);
    for word in [1u32, payload, encoded.len() as u32] {
        header.extend(word.to_le_bytes());
    }
    let mut file = fs::File::create(project.join("materials/large.tex")).unwrap();
    file.write_all(&header).unwrap();
    file.write_all(&encoded).unwrap();
    drop(file);

    let cpu = Budget::new(256 << 20).unwrap();
    let scheduler = Preparation::new(Config::default(), cpu.clone()).unwrap();
    let generation = Generation::new(1);

    let competing = cpu.reserve(160 << 20).unwrap();
    let ticket = submit(&scheduler, &project, &generation).unwrap();
    assert!(matches!(
        prepared(&ticket),
        Err(Error::Native(message)) if message.contains("materials/large.tex")
            && message.contains("LimitExceeded")
    ));
    drop(ticket);
    drop(competing);

    let competing = cpu.reserve(96 << 20).unwrap();
    let ticket = submit(&scheduler, &project, &generation).unwrap();
    assert!(matches!(
        prepared(&ticket),
        Err(Error::Budget(BudgetError::Capacity))
    ));
    drop(ticket);
    drop(competing);

    let scene = prepare(&scheduler, &project, &generation);
    assert!(cpu.used() >= payload as usize);
    drop(scene);
    drop(scheduler);
    assert_eq!(cpu.used(), 0);
}

#[test]
fn editing_source_reconverts_only_changed_variants() {
    let directory = TempDir::new();
    let project = directory.0.join("fixture");
    copy_fixture(&authored_size(), &project);
    let scheduler = Preparation::new(
        Config {
            disk_directory: Some(directory.0.join("disk")),
            ..Config::default()
        },
        budget(),
    )
    .unwrap();
    let generation = Generation::new(1);
    let first = prepare(&scheduler, &project, &generation);
    let before = scheduler.stats().conversions;

    let fragment = project.join("shaders/rectangle.frag");
    let original = fs::read_to_string(&fragment).unwrap();
    let changed = original.replace(
        "texSample2D(g_Texture0, v_TexCoord)",
        "texSample2D(g_Texture0, v_TexCoord) * 0.25",
    );
    assert_ne!(original, changed);
    fs::write(fragment, changed).unwrap();
    let second = prepare(&scheduler, &project, &generation);
    let first = conversions(&first);
    let second = conversions(&second);
    let new_variants: Vec<_> = second
        .iter()
        .filter(|(variant, _)| !first.contains_key(*variant))
        .collect();

    assert!(!new_variants.is_empty());
    assert!(new_variants.iter().any(|(_, json)| {
        serde_json::from_str::<serde_json::Value>(json).unwrap()["fragment"]
            .as_str()
            .unwrap()
            .contains("0.25")
    }));
    assert_eq!(
        scheduler.stats().conversions - before,
        new_variants.len() as u64
    );
    for (variant, json) in &second {
        if let Some(old_json) = first.get(variant) {
            assert_eq!(json, old_json);
        }
    }
}

fn disk_record(directory: &Path) -> PathBuf {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "lwe-conversion"))
        .expect("native preparation created disk entries")
}

fn corrupt_payload(path: &Path) {
    let mut bytes = fs::read(path).unwrap();
    let last = bytes.last_mut().unwrap();
    *last ^= 1;
    fs::write(path, bytes).unwrap();
}

fn change_compiler_identity(path: &Path) {
    use sha2::{Digest, Sha256};

    let bytes = fs::read(path).unwrap();
    let (magic, rest) = bytes.split_at(8);
    assert_eq!(magic, b"LWESCN01");
    let mut json: serde_json::Value = serde_json::from_slice(&rest[32..]).unwrap();
    json["compiler_identity"] = "retired-compiler".into();
    let json = serde_json::to_vec(&json).unwrap();
    // Recompute the format checksum for the current cache key. This isolates
    // the compiler identity check from the independent corruption check.
    let mut hash = Sha256::new();
    hash.update(magic);
    hash.update(path.file_stem().unwrap().as_encoded_bytes());
    hash.update(&json);
    fs::write(path, [magic, hash.finalize().as_ref(), &json].concat()).unwrap();
}

fn grow_past_entry_limit(path: &Path) {
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_len((32 << 20) + 4096)
        .unwrap();
}

#[test]
fn invalid_disk_records_are_replaced_with_real_native_conversions() {
    let directory = TempDir::new();
    let config = Config {
        disk_directory: Some(directory.0.clone()),
        ..Config::default()
    };
    let project = authored_size();
    let generation = Generation::new(1);
    let first = Preparation::new(config.clone(), budget()).unwrap();
    let original = prepare(&first, &project, &generation);
    let count = first.stats().conversions;
    assert!(count > 0);
    drop(first);

    let record = disk_record(&directory.0);
    type Corruption = (&'static str, fn(&Path));
    let cases: [Corruption; 3] = [
        ("corrupted JSON", corrupt_payload),
        ("retired compiler", change_compiler_identity),
        ("oversized entry", grow_past_entry_limit),
    ];
    for (case, invalidate) in cases {
        invalidate(&record);
        let reopened = Preparation::new(config.clone(), budget()).unwrap();
        let result = prepare(&reopened, &project, &generation);
        assert_eq!(conversions(&original), conversions(&result), "{case}");
        let stats = reopened.stats();
        assert_eq!(stats.conversions, 1, "{case}");
        assert_eq!(stats.disk_hits, count - 1, "{case}");
    }

    let reopened = Preparation::new(config, budget()).unwrap();
    let result = prepare(&reopened, &project, &generation);
    assert_eq!(conversions(&original), conversions(&result));
    assert_eq!(reopened.stats().disk_hits, count);
    assert_eq!(reopened.stats().conversions, 0);
}

#[test]
fn inaccessible_disk_does_not_hide_successful_native_preparation() {
    let directory = TempDir::new();
    let cache_path = directory.0.join("regular-file");
    fs::write(&cache_path, b"file where directory is expected").unwrap();
    let scheduler = Preparation::new(
        Config {
            disk_directory: Some(cache_path),
            ..Config::default()
        },
        budget(),
    )
    .unwrap();
    let project = authored_size();
    let generation = Generation::new(1);
    let first = prepare(&scheduler, &project, &generation);
    let before = scheduler.stats();
    assert!(before.conversions > 0);
    assert!(before.disk_failures > 0);
    assert_eq!(before.disk_hits, 0);
    let second = prepare(&scheduler, &project, &generation);
    assert_eq!(conversions(&first), conversions(&second));
    assert_eq!(scheduler.stats().conversions, before.conversions);
}

#[test]
fn old_completion_is_rejected_after_generation_advances() {
    let scheduler = Preparation::new(
        Config {
            workers: 1,
            ..Config::default()
        },
        budget(),
    )
    .unwrap();
    let project = authored_size();
    let generation = Generation::new(41);
    let unread = submit(&scheduler, &project, &generation).unwrap();
    // The single worker settles the earlier mailbox before the sentinel.
    assert_eq!(prepare(&scheduler, &project, &generation).generation(), 41);
    generation.advance(42).unwrap();
    assert!(matches!(prepared(&unread), Err(Error::StaleGeneration)));
    assert!(matches!(
        generation.advance(41),
        Err(Error::StaleGeneration)
    ));
    assert_eq!(prepare(&scheduler, &project, &generation).generation(), 42);
}

#[test]
fn unread_completion_and_live_plan_keep_their_capacity_slots() {
    let budget = budget();
    let scheduler = Preparation::new(
        Config {
            workers: 1,
            queue_capacity: 2,
            ..Config::default()
        },
        budget.clone(),
    )
    .unwrap();
    let project = authored_size();
    let generation = Generation::new(1);
    let unread = submit(&scheduler, &project, &generation).unwrap();
    let sentinel = prepare(&scheduler, &project, &generation);
    let stats = scheduler.stats();
    assert_eq!(stats.queued_bytes, 0);
    assert_eq!(stats.outstanding, 2);
    assert!(matches!(
        submit(&scheduler, &project, &generation),
        Err(Error::QueueFull)
    ));
    assert!(budget.used() > 0);

    let received = prepared(&unread).unwrap();
    drop(unread);
    assert!(matches!(
        submit(&scheduler, &project, &generation),
        Err(Error::QueueFull)
    ));
    drop(received);
    until(|| (scheduler.stats().outstanding == 1).then_some(()));
    assert_eq!(prepare(&scheduler, &project, &generation).generation(), 1);
    drop(sentinel);
}

#[test]
fn dropping_unread_completion_releases_active_bytes_and_capacity() {
    let budget = budget();
    let scheduler = Preparation::new(
        Config {
            workers: 1,
            queue_capacity: 2,
            unused_cache_bytes: 0,
            ..Config::default()
        },
        budget.clone(),
    )
    .unwrap();
    let project = authored_size();
    let generation = Generation::new(1);
    let unread = submit(&scheduler, &project, &generation).unwrap();
    drop(prepare(&scheduler, &project, &generation));
    until(|| (scheduler.stats().outstanding == 1).then_some(()));
    assert!(budget.used() > 0);

    drop(unread);
    until(|| (scheduler.stats().outstanding == 0).then_some(()));
    assert_eq!(budget.used(), 0);
    assert_eq!(prepare(&scheduler, &project, &generation).generation(), 1);
}

#[test]
fn oversized_request_consumes_no_queue_slot_or_shared_budget() {
    let budget = budget();
    let scheduler = Preparation::new(
        Config {
            queue_bytes: 1,
            ..Config::default()
        },
        budget.clone(),
    )
    .unwrap();
    let generation = Generation::new(1);
    assert!(matches!(
        submit(&scheduler, &authored_size(), &generation),
        Err(Error::QueueFull)
    ));
    assert_eq!(scheduler.stats().outstanding, 0);
    assert_eq!(scheduler.stats().queued_bytes, 0);
    assert_eq!(budget.used(), 0);
}

#[test]
fn shared_budget_decrease_preserves_conversion_through_shutdown() {
    let budget = budget();
    let scheduler = Preparation::new(Config::default(), budget.clone()).unwrap();
    let project = authored_size();
    let generation = Generation::new(1);
    let scene = prepare(&scheduler, &project, &generation);
    let conversion = scene.shaders()[0].conversion.clone();
    let used = budget.used();
    assert!(used >= conversion.len());
    budget.set_limit(1).unwrap();
    assert_eq!(budget.used(), used);
    assert!(matches!(budget.reserve(1), Err(BudgetError::Capacity)));
    assert!(matches!(
        submit(&scheduler, &project, &generation),
        Err(Error::Budget(BudgetError::Capacity))
    ));
    drop(scheduler);
    drop(scene);
    assert!(conversion.contains("#version 330"));
    assert!(budget.used() >= conversion.len());
    drop(conversion);
    assert_eq!(budget.used(), 0);
}

#[test]
fn stopping_rejects_native_plan_handoff_for_completed_scene() {
    let budget = budget();
    let scheduler = Preparation::new(Config::default(), budget.clone()).unwrap();
    let project = authored_size();
    let generation = Generation::new(1);
    let scene = prepare(&scheduler, &project, &generation);
    scheduler.stop();

    let handoff = until(|| match scheduler.take_plan(&scene) {
        Err(Error::Busy) => None,
        result => Some(result),
    });
    assert!(matches!(handoff, Err(Error::Stopped)));
    assert!(matches!(
        submit(&scheduler, &project, &generation),
        Err(Error::Stopped)
    ));
    drop(scheduler);
    assert!(scene.shaders()[0].conversion.contains("#version 330"));
    drop(scene);
    assert_eq!(budget.used(), 0);
}
