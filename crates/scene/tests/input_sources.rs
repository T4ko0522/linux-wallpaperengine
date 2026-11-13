use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use wallpaperengine_scene::input::{
    AssetName, AssetSource, ErrorKind, InputLimits, ReadBudget, SceneAssetSources,
};

fn limits() -> InputLimits {
    InputLimits {
        max_entries: 128,
        max_string_bytes: 1024,
        max_table_bytes: 16384,
        max_index_bytes: 32768,
        max_asset_bytes: 4096,
    }
}

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "lwe-sources-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn dir(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir(&path).unwrap();
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn pkg(path: &Path, entries: &[(&str, &str)]) -> u64 {
    let mut bytes = Vec::new();
    let push = |bytes: &mut Vec<u8>, n: usize| {
        bytes.extend_from_slice(&u32::try_from(n).unwrap().to_le_bytes())
    };
    let magic = b"PKGV0001";
    push(&mut bytes, magic.len());
    bytes.extend_from_slice(magic);
    push(&mut bytes, entries.len());
    let mut offset = 0;
    for (name, payload) in entries {
        push(&mut bytes, name.len());
        bytes.extend_from_slice(name.as_bytes());
        push(&mut bytes, offset);
        push(&mut bytes, payload.len());
        offset += payload.len();
    }
    let index_len = bytes.len() as u64;
    for (_, payload) in entries {
        bytes.extend_from_slice(payload.as_bytes());
    }
    fs::write(path, bytes).unwrap();
    index_len
}

#[test]
fn searches_metadata_layers_in_order_and_charges_only_the_winning_payload() {
    let temp = Temp::new();
    let project = temp.dir("project");
    let common = temp.dir("common");
    let caller = temp.dir("caller");
    fs::write(project.join("all.json"), "project").unwrap();
    let scene_table = pkg(
        &project.join("scene.pkg"),
        &[("all.json", "scene"), ("scene.json", "scene")],
    );
    let gif_table = pkg(
        &project.join("gifscene.pkg"),
        &[("scene.json", "gif"), ("gif.json", "gif")],
    );
    fs::write(common.join("gif.json"), "common").unwrap();
    fs::write(common.join("common.json"), "common").unwrap();
    fs::write(caller.join("common.json"), "caller").unwrap();
    fs::write(caller.join("caller.json"), "caller").unwrap();

    let cancel = AtomicBool::new(false);
    let expected = [
        ("all.json", "project", AssetSource::Project),
        ("scene.json", "scene", AssetSource::ScenePackage),
        ("gif.json", "gif", AssetSource::GifScenePackage),
        ("common.json", "common", AssetSource::Common),
        ("caller.json", "caller", AssetSource::Caller),
    ];
    let payload_bytes: u64 = expected
        .iter()
        .map(|(_, value, _)| value.len() as u64)
        .sum();
    let mut budget = ReadBudget::new(scene_table + gif_table + payload_bytes, &cancel);
    let mut sources =
        SceneAssetSources::open(&project, &common, Some(&caller), limits(), &mut budget).unwrap();
    assert_eq!(budget.remaining(), payload_bytes);
    for (name, value, layer) in expected {
        let name = AssetName::new(name).unwrap();
        let result = sources.read(&name, &mut budget).unwrap();
        assert_eq!(result.bytes, value.as_bytes());
        assert_eq!(result.origin.source, layer);
        assert_eq!(result.origin.name, name);
    }
    assert_eq!(budget.remaining(), 0);
}

#[test]
fn only_missing_assets_fall_through_to_lower_layers() {
    let temp = Temp::new();
    let project = temp.dir("project");
    let common = temp.dir("common");
    fs::create_dir(project.join("shadow")).unwrap();
    fs::write(common.join("shadow"), "fallback").unwrap();
    fs::write(project.join("large"), [0; 10]).unwrap();
    fs::write(common.join("large"), "x").unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    let mut sources =
        SceneAssetSources::open(&project, &common, None, limits(), &mut budget).unwrap();
    assert_eq!(
        sources
            .read(&AssetName::new("shadow").unwrap(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::NotRegularFile
    );
    let mut small_budget = ReadBudget::new(1, &cancel);
    assert_eq!(
        sources
            .read(&AssetName::new("large").unwrap(), &mut small_budget)
            .unwrap_err()
            .kind,
        ErrorKind::LimitExceeded
    );
    assert_eq!(small_budget.remaining(), 1);
    assert_eq!(
        sources
            .read(&AssetName::new("absent").unwrap(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
    for path in ["../outside", "./inside", "/absolute", "a//b"] {
        assert_eq!(
            AssetName::new(path).unwrap_err().kind,
            ErrorKind::InvalidName
        );
    }
}

#[test]
fn optional_packages_skip_structural_errors_but_propagate_limits_and_io() {
    let temp = Temp::new();
    let project = temp.dir("project");
    let common = temp.dir("common");
    fs::write(common.join("asset"), "from common").unwrap();
    fs::write(project.join("scene.pkg"), b"\x04\0\0\0NOPE").unwrap();
    fs::write(project.join("gifscene.pkg"), b"\x08\0\0\0PKGV0001").unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    let mut sources =
        SceneAssetSources::open(&project, &common, None, limits(), &mut budget).unwrap();
    assert_eq!(budget.remaining(), 4096 - 8 - 12);
    assert_eq!(
        sources
            .read(&AssetName::new("asset").unwrap(), &mut budget)
            .unwrap()
            .origin
            .source,
        AssetSource::Common
    );

    pkg(&project.join("scene.pkg"), &[("asset", "valid")]);
    let mut short = ReadBudget::new(10, &cancel);
    assert!(matches!(
        SceneAssetSources::open(&project, &common, None, limits(), &mut short),
        Err(error) if error.kind == ErrorKind::LimitExceeded
    ));

    // An escaping symbolic link is an I/O failure from pinned-root lookup.
    fs::remove_file(project.join("scene.pkg")).unwrap();
    let outside = temp.0.join("outside.pkg");
    pkg(&outside, &[]);
    std::os::unix::fs::symlink("../outside.pkg", project.join("scene.pkg")).unwrap();
    assert!(matches!(
        SceneAssetSources::open(&project, &common, None, limits(), &mut budget),
        Err(error) if matches!(error.kind, ErrorKind::Io(_))
    ));
}

#[test]
fn required_roots_optional_caller_and_cancellation_are_distinct() {
    let temp = Temp::new();
    let project = temp.dir("project");
    let common = temp.dir("common");
    let absent = temp.0.join("absent");
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    for (root, common) in [(&project, &absent), (&absent, &common)] {
        assert!(matches!(
            SceneAssetSources::open(root, common, None, limits(), &mut budget),
            Err(error) if error.kind == ErrorKind::NotFound
        ));
    }
    let unsupported = temp.0.join("unsupported");
    fs::write(&unsupported, b"plain file").unwrap();
    assert!(matches!(
        SceneAssetSources::open(&project, &common, Some(&unsupported), limits(), &mut budget),
        Err(error) if error.kind == ErrorKind::NotRegularFile
    ));
    let mut sources =
        SceneAssetSources::open(&project, &common, Some(&absent), limits(), &mut budget).unwrap();
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        sources
            .read(&AssetName::new("absent").unwrap(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    assert!(matches!(
        SceneAssetSources::open(&project, &common, None, limits(), &mut budget),
        Err(error) if error.kind == ErrorKind::Cancelled
    ));
}

fn write_mount(path: &Path, spec: &serde_json::Value) -> PathBuf {
    if let Some(entries) = spec["directory"].as_object() {
        fs::create_dir_all(path).unwrap();
        for (name, value) in entries {
            let target = path.join(name);
            if value.is_null() {
                fs::create_dir_all(target).unwrap();
            } else {
                fs::create_dir_all(target.parent().unwrap()).unwrap();
                fs::write(target, value.as_str().unwrap()).unwrap();
            }
        }
        path.to_owned()
    } else {
        let path = path.with_extension("pkg");
        if spec["bad_magic"] == true {
            fs::write(&path, b"\x08\0\0\0BADMAGIC\0\0\0\0").unwrap();
        } else {
            let entries: Vec<_> = spec["package"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| (v[0].as_str().unwrap(), v[1].as_str().unwrap()))
                .collect();
            pkg(&path, &entries);
        }
        path
    }
}

#[test]
fn real_directory_and_package_precedence_matches_cpp_corpus() {
    use serde_json::{Value, json};
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_sources/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_sources/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    assert!(!cases.is_empty());
    for (case, expected) in cases.iter().zip(expected) {
        let temp = Temp::new();
        let project = write_mount(&temp.0.join("project"), &case["project"]);
        let common = write_mount(&temp.0.join("common"), &case["common"]);
        for (key, filename) in [("scene_pkg", "scene.pkg"), ("gifscene_pkg", "gifscene.pkg")] {
            if let Some(spec) = case.get(key) {
                write_mount(&project.join(filename), spec);
            }
        }
        let caller = case
            .get("caller")
            .map(|spec| write_mount(&temp.0.join("caller"), &json!({"directory":spec})));
        let cancel = AtomicBool::new(false);
        let mut budget = ReadBudget::new(16384, &cancel);
        let mut sources =
            SceneAssetSources::open(&project, &common, caller.as_deref(), limits(), &mut budget)
                .unwrap();
        let output: Vec<Option<String>> = case["queries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|query| {
                let name = AssetName::new(query.as_str().unwrap()).unwrap();
                match sources.read(&name, &mut budget) {
                    Ok(asset) => Some(String::from_utf8(asset.bytes).unwrap()),
                    Err(error) if error.kind == ErrorKind::NotFound => None,
                    Err(error) => panic!("{}: {name:?}: {error}", case["name"]),
                }
            })
            .collect();
        assert_eq!(json!(output), expected, "{}", case["name"]);
    }
}

#[test]
fn pinned_optional_directory_survives_path_replacement() {
    let temp = Temp::new();
    let project = temp.dir("project");
    let common = temp.dir("common");
    let pkg = project.join("scene.pkg");
    fs::create_dir(&pkg).unwrap();
    fs::write(pkg.join("asset"), "pinned").unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    let mut sources =
        SceneAssetSources::open(&project, &common, None, limits(), &mut budget).unwrap();
    fs::rename(&pkg, project.join("moved")).unwrap();
    fs::create_dir(&pkg).unwrap();
    fs::write(pkg.join("asset"), "replacement").unwrap();
    let loaded = sources
        .read(&AssetName::new("asset").unwrap(), &mut budget)
        .unwrap();
    assert_eq!(loaded.bytes, b"pinned");
    assert_eq!(loaded.origin.source, AssetSource::ScenePackage);
}

#[test]
fn optional_directory_has_no_automatic_cwd_fallback() {
    let temp = Temp::new();
    let project = temp.dir("project");
    let common = temp.dir("common");
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    let mut sources =
        SceneAssetSources::open(&project, &common, None, limits(), &mut budget).unwrap();
    assert_eq!(
        sources
            .read(&AssetName::new("Cargo.toml").unwrap(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
}

#[test]
fn per_read_limit_checks_winning_entry_before_reading_even_when_mount_limits_allow_it() {
    let temp = Temp::new();
    let project = temp.dir("project");
    let common = temp.dir("common");
    pkg(
        &project.join("scene.pkg"),
        &[
            ("document.json", "long"),
            ("unrelated.tex", "large binary data"),
        ],
    );
    fs::write(common.join("document.json"), "x").unwrap();
    fs::write(project.join("loose.json"), "long").unwrap();
    fs::write(common.join("loose.json"), "x").unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    let mut sources =
        SceneAssetSources::open(&project, &common, None, limits(), &mut budget).unwrap();
    let before = budget.remaining();
    for path in ["document.json", "loose.json"] {
        let name = AssetName::new(path).unwrap();
        assert_eq!(
            sources
                .read_bounded(&name, 1, &mut budget)
                .unwrap_err()
                .kind,
            ErrorKind::LimitExceeded
        );
        assert_eq!(budget.remaining(), before);
    }
    let asset = sources
        .read_bounded(&AssetName::new("document.json").unwrap(), 4, &mut budget)
        .unwrap();
    assert_eq!(asset.bytes, b"long");
    assert_eq!(asset.origin.source, AssetSource::ScenePackage);
    assert_eq!(budget.remaining(), before - 4);
}
