//! Resolves a project and its Workshop preset dependencies.
use crate::discovery::SteamDiscovery;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use wallpaperengine_scene::{
    Budget,
    input::{AssetName, DirectoryAssets, InputLimits, ProjectMetadata, RawProject, ReadBudget},
};

const MAX_DOCUMENT_BYTES: u64 = 1024 * 1024;
const LIMITS: InputLimits = InputLimits {
    max_entries: 16_384,
    max_string_bytes: 262_144,
    max_table_bytes: MAX_DOCUMENT_BYTES,
    max_index_bytes: 4 * MAX_DOCUMENT_BYTES,
    max_asset_bytes: MAX_DOCUMENT_BYTES,
};
const MAX_DEPENDENCIES: usize = 16;

#[derive(Debug)]
pub struct ResolvedProject {
    pub root: PathBuf,
    pub metadata: ProjectMetadata,
    pub document: serde_json::Value,
    /// Source directories for values supplied by a preset, keyed by property name.
    pub property_roots: BTreeMap<String, PathBuf>,
}

/// Resolve a project using the caller's preparation budget.
pub fn resolve(
    root: &Path,
    discovery: Option<&SteamDiscovery>,
    budget: &Budget,
    cancel: &AtomicBool,
) -> io::Result<ResolvedProject> {
    resolve_observed(root, discovery, budget, cancel, &mut |_| {})
}

pub(crate) fn resolve_observed(
    root: &Path,
    discovery: Option<&SteamDiscovery>,
    budget: &Budget,
    cancel: &AtomicBool,
    observe: &mut dyn FnMut(wallpaperengine_protocol::WorkshopId),
) -> io::Result<ResolvedProject> {
    let mut reservations = Vec::new();
    let mut reads = ReadBudget::new(3 * MAX_DOCUMENT_BYTES, cancel);
    let mut visited = BTreeSet::new();
    let mut presets = Vec::new();
    let mut current = root.to_path_buf();
    let (root, mut project) = loop {
        let root = current.canonicalize()?;
        if !visited.insert(root.clone()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("project dependency cycle at {}", root.display()),
            ));
        }
        if visited.len() > MAX_DEPENDENCIES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "project dependency depth exceeded",
            ));
        }
        reservations.push(
            budget
                .reserve((6 * MAX_DOCUMENT_BYTES) as usize)
                .map_err(io::Error::other)?,
        );
        let assets = DirectoryAssets::open(&root, LIMITS).map_err(parse_error)?;
        let name = AssetName::new(b"project.json".to_vec()).map_err(parse_error)?;
        let bytes = assets.read(&name, &mut reads).map_err(parse_error)?;
        let project = RawProject::parse(&bytes, LIMITS, &mut reads).map_err(parse_error)?;
        if visited.len() == 1 {
            let id = &project.as_json()["workshopid"];
            let id = id
                .as_str()
                .map(str::to_owned)
                .or_else(|| id.as_u64().map(|id| id.to_string()));
            if let Some(id) = id
                && id.bytes().all(|byte| byte.is_ascii_digit())
                && id.parse::<std::num::NonZeroU64>().is_ok()
            {
                observe(
                    wallpaperengine_protocol::WorkshopId::new(id)
                        .expect("bounded project metadata"),
                );
            }
        }
        let dependency = project
            .dependency()
            .map_err(parse_error)?
            .map(str::to_owned);
        let Some(id) = dependency else {
            break (root, project);
        };
        let finder = discovery.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("project dependency {id} requires Steam discovery"),
            )
        })?;
        current = finder.workshop_directory(&id).map_err(|error| {
            io::Error::new(error.kind(), format!("project dependency {id}: {error}"))
        })?;
        presets.push((root, project));
    };
    let mut preset_roots = BTreeMap::new();
    for (preset_root, preset) in presets.iter().rev() {
        for name in project.apply_preset(preset).map_err(parse_error)? {
            preset_roots.insert(name, preset_root);
        }
    }
    let document = project.as_json().clone();
    let metadata = project.validate().map_err(parse_error)?;
    let property_roots = preset_roots
        .into_iter()
        .map(|(name, root)| (name, root.clone()))
        .collect();
    Ok(ResolvedProject {
        root,
        metadata,
        document,
        property_roots,
    })
}

/// Resolve metadata for a caller that does not manage playback resources.
pub fn inspect(
    root: &Path,
    discovery: Option<&SteamDiscovery>,
    cancel: &AtomicBool,
) -> io::Result<ResolvedProject> {
    resolve(root, discovery, &Budget::default(), cancel)
}

fn parse_error(error: wallpaperengine_scene::input::ParseError) -> io::Error {
    use wallpaperengine_scene::input::ErrorKind;
    let kind = match error.kind {
        ErrorKind::Cancelled => io::ErrorKind::Interrupted,
        ErrorKind::Io(kind) => kind,
        ErrorKind::NotFound => io::ErrorKind::NotFound,
        _ => io::ErrorKind::InvalidData,
    };
    io::Error::new(kind, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use wallpaperengine_scene::input::ProjectKind;

    #[test]
    fn preset_inherits_the_dependency_and_overrides_its_property_value() {
        let home = std::env::temp_dir().join(format!("lwe-preset-{}", std::process::id()));
        let workshop = home.join(".local/share/Steam/steamapps/workshop/content/431960");
        let preset = workshop.join("200");
        let original = workshop.join("100");
        fs::create_dir_all(&preset).unwrap();
        fs::create_dir_all(&original).unwrap();
        fs::write(original.join("project.json"), r#"{"type":"scene","title":"Original","file":"scene.json","general":{"properties":{"enabled":{"type":"bool","value":false},"image":{"type":"file","value":"base.png"}}}}"#).unwrap();
        fs::write(
            preset.join("project.json"),
            r#"{"title":"Preset","workshopid":"200","dependency":"100","preset":{"enabled":true,"image":"files/preset.png"}}"#,
        )
        .unwrap();
        let discovery = SteamDiscovery::new(&home, home.join("lwe")).unwrap();
        let mut identity = None;
        let result = resolve_observed(
            &preset,
            Some(&discovery),
            &Budget::default(),
            &AtomicBool::new(false),
            &mut |id| identity = Some(id),
        )
        .unwrap();
        assert_eq!(result.root, original.canonicalize().unwrap());
        assert_eq!(result.metadata.kind, ProjectKind::Scene);
        assert_eq!(result.metadata.title, "Preset");
        assert_eq!(result.metadata.file, "scene.json");
        assert_eq!(result.metadata.workshop_id.as_deref(), Some("200"));
        assert_eq!(identity.unwrap().as_str(), "200");
        assert_eq!(
            result.document["general"]["properties"]["enabled"]["value"],
            true
        );
        assert_eq!(
            result.property_roots["enabled"],
            preset.canonicalize().unwrap()
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn missing_dependency_names_the_workshop_id() {
        let root = std::env::temp_dir().join(format!("lwe-preset-missing-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("project.json"),
            r#"{"dependency":"123456","preset":{}}"#,
        )
        .unwrap();
        let error = inspect(&root, None, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("123456"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dependency_cycles_are_reported() {
        let home = std::env::temp_dir().join(format!("lwe-preset-cycle-{}", std::process::id()));
        let workshop = home.join(".local/share/Steam/steamapps/workshop/content/431960");
        let first = workshop.join("1");
        let second = workshop.join("2");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(
            first.join("project.json"),
            r#"{"dependency":"2","preset":{}}"#,
        )
        .unwrap();
        fs::write(
            second.join("project.json"),
            r#"{"dependency":"1","preset":{}}"#,
        )
        .unwrap();
        let discovery = SteamDiscovery::new(&home, home.join("lwe")).unwrap();
        let error = inspect(&first, Some(&discovery), &AtomicBool::new(false)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("cycle"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn nested_presets_apply_in_order_and_keep_each_value_source() {
        let home = std::env::temp_dir().join(format!("lwe-preset-chain-{}", std::process::id()));
        let workshop = home.join(".local/share/Steam/steamapps/workshop/content/431960");
        for id in ["1", "2", "3"] {
            fs::create_dir_all(workshop.join(id)).unwrap();
        }
        fs::write(workshop.join("1/project.json"), r#"{"type":"web","title":"Base","file":"index.html","general":{"properties":{"a":{"type":"file","value":"base-a"},"b":{"type":"file","value":"base-b"}}}}"#).unwrap();
        fs::write(
            workshop.join("2/project.json"),
            r#"{"dependency":"1","title":"Middle","preset":{"a":"middle-a","b":"middle-b"}}"#,
        )
        .unwrap();
        fs::write(
            workshop.join("3/project.json"),
            r#"{"dependency":"2","title":"Top","preset":{"a":"top-a","heading":null}}"#,
        )
        .unwrap();
        let discovery = SteamDiscovery::new(&home, home.join("lwe")).unwrap();
        let result = inspect(
            &workshop.join("3"),
            Some(&discovery),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.metadata.kind, ProjectKind::Web);
        assert_eq!(result.metadata.title, "Top");
        assert_eq!(result.metadata.file, "index.html");
        assert_eq!(
            result.document["general"]["properties"]["a"]["value"],
            "top-a"
        );
        assert_eq!(
            result.document["general"]["properties"]["b"]["value"],
            "middle-b"
        );
        assert_eq!(
            result.property_roots["a"],
            workshop.join("3").canonicalize().unwrap()
        );
        assert_eq!(
            result.property_roots["b"],
            workshop.join("2").canonicalize().unwrap()
        );
        fs::remove_dir_all(home).unwrap();
    }
}
