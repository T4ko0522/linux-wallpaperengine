use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use wallpaperengine_scene::input::{
    AssetDocument, AssetName, ErrorKind, InputLimits, MaterialMetadata, MdlLimits,
    ObjectAssetLinks, ObjectKind, ParticleSource, ReadBudget, ResolveLimits, ResolveLocation,
    SceneAssetGraph, SceneAssetSources, SceneResolveError, TextureStaging, load_scene_assets,
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "lwe-resolver-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        fs::create_dir(p.join("project")).unwrap();
        fs::create_dir(p.join("common")).unwrap();
        Self(p)
    }
    fn put(&self, name: &str, value: serde_json::Value) -> usize {
        let p = self.0.join("project").join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let bytes = serde_json::to_vec(&value).unwrap();
        fs::write(p, &bytes).unwrap();
        bytes.len()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn limits() -> InputLimits {
    InputLimits {
        max_entries: 10000,
        max_string_bytes: 16384,
        max_table_bytes: 262144,
        max_index_bytes: 2097152,
        max_asset_bytes: 262144,
    }
}
fn scene(objects: serde_json::Value) -> serde_json::Value {
    json!({"camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},"general":{},"objects":objects})
}

fn texture_reservation() -> wallpaperengine_scene::Reservation {
    wallpaperengine_scene::Budget::default().reserve(0).unwrap()
}

#[test]
fn resolves_shared_authored_camera_paths() {
    let f = Fixture::new();
    let path = "camera/move.json";
    let bytes = f.put(
        "scene.json",
        scene(json!([
            {"id":1,"camera":"default","path":path},
            {"id":2,"camera":"default","path":path},
            {"id":3,"path":path},
        ])),
    ) + f.put(
        path,
        json!({"paths": [
            {"options":{"fps":0,"length":24}},
            {
                "options":{"fps":23.5,"length":47,"mode":"mirror","random":true,"startpaused":true,"wraploop":true},
                "center":{"c0":false,"c1":[{"frame":0,"value":8}]},
                "eye":{"c2":[{"frame":0,"value":15}]},
                "up":{"c1":[{"frame":0,"value":1}]},
                "zoom":[{"frame":0,"value":"invalid"},{"frame":47,"value":2}],
                "fov":[{"frame":47,"value":55}]
            }
        ]}),
    );
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(bytes as u64, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let first = graph.objects()[0].camera_paths().unwrap();
    let second = graph.objects()[1].camera_paths().unwrap();
    assert!(Arc::ptr_eq(first, second));
    assert!(graph.objects()[2].camera_paths().is_none());
    assert_eq!(first.origin.name.as_bytes(), path.as_bytes());
    assert_eq!(first.input.len(), 1);
    let path = &first.input[0];
    assert_eq!((path.fps, path.length), (23.5, 47));
    assert_eq!(
        path.mode,
        wallpaperengine_scene::input::CameraPathMode::Mirror
    );
    assert!(path.random && path.start_paused && path.wrap_loop);
    assert!(path.center[0].is_none());
    assert_eq!(path.center[1].as_ref().unwrap()[0].value, 8.0);
    assert_eq!(path.eye[2].as_ref().unwrap()[0].value, 15.0);
    assert_eq!(path.up[1].as_ref().unwrap()[0].value, 1.0);
    assert_eq!((path.zoom[0].frame, path.zoom[0].value), (47, 2.0));
    assert_eq!(path.fov[0].value, 55.0);
    assert_eq!(budget.remaining(), 0);
}

#[test]
fn keeps_camera_layers_when_their_path_document_cannot_be_decoded() {
    let f = Fixture::new();
    f.put(
        "scene.json",
        scene(json!([{"id":1,"camera":"default","path":"broken.json","zoom":2}])),
    );
    fs::write(f.0.join("project/broken.json"), b"{ invalid json").unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1 << 20, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    assert!(graph.objects()[0].camera_paths().is_none());
    assert!(graph.input().objects[0].camera_zoom().is_some());
}

#[test]
fn aggregate_payload_limits_charge_unique_documents_and_mdl_decoding() {
    let f = Fixture::new();
    f.put(
        "scene.json",
        scene(json!([{"image":"a.json"},{"image":"b.json"}])),
    );
    f.put("a.json", json!({"material":"m.json","puppet":"a.mdl"}));
    f.put("b.json", json!({"material":"m.json","puppet":"b.mdl"}));
    f.put("m.json", json!({"passes":[]}));
    for name in ["a.mdl", "b.mdl"] {
        fs::write(
            f.0.join("project").join(name),
            include_bytes!("fixtures/evaluation_puppet/mesh-only.mdl"),
        )
        .unwrap();
    }
    let cancel = AtomicBool::new(false);
    let mut reads = ReadBudget::new(1 << 20, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut reads,
    )
    .unwrap();
    // Three vertices and a single triangle without a rig.
    let mesh = 3 * size_of::<wallpaperengine_scene::input::MdlVertex>() as u64
        + 3 * size_of::<u16>() as u64;
    let mut load = |json_bytes, mdl_output_bytes| {
        load_scene_assets(
            &mut sources,
            AssetName::new("scene.json").unwrap(),
            ResolveLimits {
                max_json_bytes: json_bytes,
                max_mdl_output_bytes: mdl_output_bytes,
                ..resolver_limits()
            },
            &mut reads,
        )
    };
    assert_eq!(load(1 << 20, mesh).unwrap_err().reference, b"b.mdl");
    assert!(load(1 << 20, 2 * mesh).is_ok());
    f.put("b.json", json!({"material":"m.json","puppet":"a.mdl"}));
    assert!(load(1 << 20, mesh).is_ok());
    let error = load(128, mesh).unwrap_err();
    assert_eq!(error.location, ResolveLocation::Scene);
    assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);
}
#[test]
fn aggregate_json_budget_charges_source_bytes_and_lexical_tokens_once_per_document() {
    let f = Fixture::new();
    let particle = "particles/p.json";
    let scene_bytes = f.put(
        "scene.json",
        scene(json!([{"particle":particle},{"particle":particle}])),
    ) as u64;
    let particle_bytes = f.put(particle, json!({"extension":"x".repeat(4096)})) as u64;
    let source_bytes = scene_bytes + particle_bytes;
    // Scene: six object/array starts, eight keys and five scalar values.
    // Particle: one root, one key and one string regardless of its contents.
    let scene_payload = scene_bytes + 19 * 128;
    let particle_payload = particle_bytes + 3 * 128;
    let cancel = AtomicBool::new(false);
    let mut reads = ReadBudget::new(0, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut reads,
    )
    .unwrap();
    let name = AssetName::new("scene.json").unwrap();

    let mut reads = ReadBudget::new(source_bytes, &cancel);
    let exact = ResolveLimits {
        max_json_bytes: scene_payload + particle_payload,
        ..resolver_limits()
    };
    load_scene_assets(&mut sources, name.clone(), exact, &mut reads).unwrap();
    assert_eq!(reads.remaining(), 0);

    let mut reads = ReadBudget::new(source_bytes, &cancel);
    let error = load_scene_assets(
        &mut sources,
        name,
        ResolveLimits {
            max_json_bytes: exact.max_json_bytes - 1,
            ..exact
        },
        &mut reads,
    )
    .unwrap_err();
    assert_eq!(
        error.location,
        ResolveLocation::ParticleDefinition { object: 0 }
    );
    assert_eq!(error.reference, particle.as_bytes());
    assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);
}

#[test]
fn loads_scene_model_and_root_relative_material_with_one_read_charge() {
    let f = Fixture::new();
    let count = f.put(
        "scene.json",
        scene(json!([{"image":"models/m.json","size":{"value":"64 32","script":"author()"}}])),
    ) + f.put(
        "models/m.json",
        json!({"material":"materials/m.json","width":8,"height":4}),
    ) + f.put(
        "materials/m.json",
        json!({"passes":[{"shader":"root-shader"}]}),
    );
    f.put(
        "models/materials/m.json",
        json!({"passes":[{"shader":"wrong-relative"}]}),
    );
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(count as u64, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new(b"scene.json".to_vec()).unwrap(),
        ResolveLimits {
            input: limits(),
            mdl: MdlLimits::default(),
            max_json_bytes: 16 << 20,
            max_mdl_output_bytes: 16 << 20,
            max_documents: 3,
            max_references: 2,
        },
        &mut budget,
    )
    .unwrap();
    assert_eq!(budget.remaining(), 0);
    assert_eq!(
        graph.input().objects[0]
            .image()
            .unwrap()
            .size
            .script
            .as_deref(),
        Some("author()")
    );
    let wallpaperengine_scene::input::ObjectAssetLinks::Image { model, .. } = &graph.objects()[0]
    else {
        panic!("image links")
    };
    assert_eq!(model.material().input.passes[0].shader, "root-shader");
    assert_eq!(model.document().input.width, Some(8));
}
#[test]
fn selected_image_effect_references_are_required_documents() {
    let f = Fixture::new();
    f.put(
        "scene.json",
        scene(json!([{"image":"m.json","effects":[{"file":"missing.json"}]}])),
    );
    f.put("m.json", json!({"material":"a.json"}));
    f.put("a.json", json!({"passes":[]}));
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    assert!(
        load_scene_assets(
            &mut sources,
            AssetName::new("scene.json").unwrap(),
            ResolveLimits {
                input: limits(),
                mdl: MdlLimits::default(),
                max_json_bytes: 16 << 20,
                max_mdl_output_bytes: 16 << 20,
                max_documents: 10,
                max_references: 10
            },
            &mut budget
        )
        .is_err()
    );
}
#[test]
fn verification_rejects_unavailable_particle_documents_without_fabricating_defaults() {
    let f = Fixture::new();
    f.put("scene.json", scene(json!([{"particle":"missing.json"}])));
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    assert!(
        load_scene_assets(
            &mut sources,
            AssetName::new("scene.json").unwrap(),
            ResolveLimits {
                input: limits(),
                mdl: MdlLimits::default(),
                max_json_bytes: 16 << 20,
                max_mdl_output_bytes: 16 << 20,
                max_documents: 10,
                max_references: 10
            },
            &mut budget
        )
        .is_err()
    );
}

fn file_bytes(value: &Value) -> Vec<u8> {
    if let Some(path) = value["fixture_bytes"].as_str() {
        fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(path),
        )
        .unwrap()
    } else if let Some(hex) = value["bytes_hex"].as_str() {
        let mut pairs = hex.as_bytes().chunks_exact(2);
        let bytes = pairs
            .by_ref()
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();
        assert!(pairs.remainder().is_empty(), "incomplete hex byte");
        bytes
    } else if let Some(text) = value.as_str() {
        text.as_bytes().to_vec()
    } else {
        serde_json::to_vec(value).unwrap()
    }
}

fn write_directory(path: &Path, files: &Value) {
    fs::create_dir_all(path).unwrap();
    for (name, value) in files.as_object().unwrap() {
        let target = path.join(name);
        if value.is_null() {
            fs::create_dir_all(target).unwrap();
        } else {
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(target, file_bytes(value)).unwrap();
        }
    }
}

fn write_package(path: &Path, entries: &[(String, Vec<u8>)]) -> u64 {
    fn u32_bytes(n: usize) -> [u8; 4] {
        u32::try_from(n).unwrap().to_le_bytes()
    }

    let magic = b"PKGV0001";
    let mut bytes = Vec::new();
    bytes.extend(u32_bytes(magic.len()));
    bytes.extend(magic);
    bytes.extend(u32_bytes(entries.len()));
    let mut offset = 0;
    for (name, payload) in entries {
        bytes.extend(u32_bytes(name.len()));
        bytes.extend(name.as_bytes());
        bytes.extend(u32_bytes(offset));
        bytes.extend(u32_bytes(payload.len()));
        offset += payload.len();
    }
    let table_bytes = bytes.len() as u64;
    for (_, payload) in entries {
        bytes.extend(payload);
    }
    fs::write(path, bytes).unwrap();
    table_bytes
}

fn write_mount(path: &Path, spec: &Value) -> PathBuf {
    if let Some(files) = spec.get("directory") {
        write_directory(path, files);
        path.to_owned()
    } else {
        let entries: Vec<_> = spec["package"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| (entry[0].as_str().unwrap().to_owned(), file_bytes(&entry[1])))
            .collect();
        let path = path.with_extension("pkg");
        write_package(&path, &entries);
        path
    }
}

fn run_cpp_case(case: &Value) -> Result<SceneAssetGraph, SceneResolveError> {
    let f = Fixture::new();
    if let Some(original) = case["source"].as_str() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(original);
        for (relative, expected) in case["project"]["directory"].as_object().unwrap() {
            let original = fs::read(root.join(relative)).unwrap();
            if expected.get("fixture_bytes").is_some() || expected.get("bytes_hex").is_some() {
                assert_eq!(original, file_bytes(expected), "{relative}");
            } else {
                let original: Value = serde_json::from_slice(&original).unwrap();
                assert_eq!(&original, expected, "{relative}");
            }
        }
    }
    let project = write_mount(&f.0.join("project"), &case["project"]);
    let common = write_mount(&f.0.join("common"), &case["common"]);
    for (field, name) in [("scene_pkg", "scene.pkg"), ("gifscene_pkg", "gifscene.pkg")] {
        if let Some(spec) = case.get(field) {
            write_mount(&project.join(name), spec);
        }
    }
    let caller = case.get("caller").map(|files| {
        let path = f.0.join("caller");
        write_directory(&path, files);
        path
    });
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources =
        SceneAssetSources::open(&project, &common, caller.as_deref(), limits(), &mut budget)
            .unwrap();
    load_scene_assets(
        &mut sources,
        AssetName::new(case["scene_name"].as_str().unwrap()).unwrap(),
        resolver_limits(),
        &mut budget,
    )
}

fn material_json(document: &AssetDocument<MaterialMetadata>) -> Value {
    json!({
        "reference": std::str::from_utf8(document.origin.name.as_bytes()).unwrap(),
        "shaders": document.input.passes.iter().map(|pass| &pass.shader).collect::<Vec<_>>(),
    })
}

fn graph_json(graph: &SceneAssetGraph) -> Value {
    assert_eq!(graph.input().objects.len(), graph.objects().len());
    let objects: Vec<_> = graph.input().objects.iter().zip(graph.objects()).map(|(object, links)| {
        let kind = match object.kind() {
            ObjectKind::Image => "image",
            ObjectKind::Sound => "sound",
            ObjectKind::Particle => "particle",
            ObjectKind::Text => "text",
            ObjectKind::Light | ObjectKind::Shape | ObjectKind::Base => "base",
        };
        let (image, particle) = match links {
            ObjectAssetLinks::Image { model, effects } => {
                let input = object.image().unwrap();
                let effects: Vec<_> = effects.iter().map(|effect| {
                    json!({
                        "reference": std::str::from_utf8(effect.document().origin.name.as_bytes()).unwrap(),
                        "name": effect.document().input.name,
                        "materials": effect.pass_materials().iter().map(|document| {
                            document.as_deref().map(material_json)
                        }).collect::<Vec<_>>(),
                    })
                }).collect();
                (json!({
                    "model_reference": std::str::from_utf8(model.document().origin.name.as_bytes()).unwrap(),
                    "material": material_json(model.material()),
                    "initial_size": input.unbound_initial_size().to_array(),
                    "effects": effects,
                }), Value::Null)
            }
            ObjectAssetLinks::ParticleInline { material, .. } => {
                let ParticleSource::Inline(definition) = &object.particle().unwrap().source else {
                    panic!("expected inline particle input");
                };
                (Value::Null, json!({
                    "definition_reference": null,
                    "max_count": definition.max_count,
                    "material": material.as_deref().map(material_json),
                }))
            }
            ObjectAssetLinks::ParticleExternal { definition } => (Value::Null, json!({
                "definition_reference": std::str::from_utf8(definition.document().origin.name.as_bytes()).unwrap(),
                "max_count": definition.document().input.max_count,
                "material": definition.material().map(|document| material_json(document)),
            })),
            ObjectAssetLinks::CameraPath(_) | ObjectAssetLinks::None => (Value::Null, Value::Null),
        };
        json!({
            "kind": kind,
            "id": object.common.id,
            "name": object.common.name,
            "image": image,
            "particle": particle,
        })
    }).collect();
    json!({"objects": objects})
}

fn resolver_limits() -> ResolveLimits {
    ResolveLimits {
        input: limits(),
        mdl: MdlLimits::default(),
        max_json_bytes: 16 << 20,
        max_mdl_output_bytes: 16 << 20,
        max_documents: 32,
        max_references: 64,
    }
}

#[test]
fn resolves_direct_mesh_material_and_shares_the_puppet_asset() {
    let f = Fixture::new();
    f.put(
        "scene.json",
        scene(json!([
            {"model":"ring.mdl"},
            {"model":"ring.mdl"},
            {"image":"model.json"}
        ])),
    );
    f.put(
        "model.json",
        json!({"material":"material.json","puppet":"ring.mdl"}),
    );
    f.put("material.json", json!({"passes":[{"shader":"generic4"}]}));
    let mut bytes = b"MDLV0023\0".to_vec();
    for value in [15_u32, 1, 1] {
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(b"material.json\0");
    bytes.extend([0; 28]);
    bytes.extend(15_u32.to_le_bytes());
    bytes.extend(144_u32.to_le_bytes());
    bytes.extend([0; 144]);
    bytes.extend(6_u32.to_le_bytes());
    bytes.extend([0, 0, 1, 0, 2, 0]);
    bytes.extend([0; 7]);
    fs::write(f.0.join("project/ring.mdl"), bytes).unwrap();

    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1 << 20, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let ObjectAssetLinks::Image { model: first, .. } = &graph.objects()[0] else {
        panic!("image")
    };
    let ObjectAssetLinks::Image { model: second, .. } = &graph.objects()[1] else {
        panic!("image")
    };
    let ObjectAssetLinks::Image { model: normal, .. } = &graph.objects()[2] else {
        panic!("image")
    };
    assert!(Arc::ptr_eq(first, second));
    assert!(Arc::ptr_eq(
        first.puppet().unwrap(),
        normal.puppet().unwrap()
    ));
    assert!(first.document().input.direct_mesh);
    assert!(!normal.document().input.direct_mesh);
    assert_eq!(first.document().origin.name.as_bytes(), b"ring.mdl");
    assert_eq!(first.document().input.puppet.as_deref(), Some("ring.mdl"));
    assert_eq!(first.material().input.passes[0].shader, "generic4");
    assert_eq!(first.puppet().unwrap().input.vertices.len(), 3);
}

#[test]
fn native_scene_document_graph_matches_real_directory_and_package_sources() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_resolver/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_resolver/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    assert!(!cases.is_empty());
    for (case, expected) in cases.iter().zip(expected) {
        let result = run_cpp_case(case);
        if expected == "rejected" {
            let error = result.unwrap_err();
            let kind = if case["name"].as_str().unwrap().starts_with("bad-json") {
                ErrorKind::InvalidHeader
            } else {
                ErrorKind::NotFound
            };
            assert_eq!(error.cause.kind, kind, "{}: {error}", case["name"]);
        } else {
            let graph = result.unwrap_or_else(|error| panic!("{}: {error}", case["name"]));
            assert_eq!(graph_json(&graph), expected, "{}", case["name"]);
        }
    }
}

#[test]
fn native_particle_fallbacks_fail_with_the_missing_reference_in_rust() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_resolver/differences.json")).unwrap();
    assert_eq!(cases.len(), 3);
    for case in cases {
        assert_eq!(case["rust"], "rejected");
        let error = run_cpp_case(&case).unwrap_err();
        let (location, reference) = match case["name"].as_str().unwrap() {
            "missing-particle-definition" => (
                ResolveLocation::ParticleDefinition { object: 0 },
                "particles/external.json",
            ),
            "missing-external-particle-material" => (
                ResolveLocation::ParticleMaterial {
                    object: 0,
                    definition: Some(AssetName::new("particles/external.json").unwrap()),
                },
                "materials/missing.json",
            ),
            "missing-inline-particle-material" => (
                ResolveLocation::ParticleMaterial {
                    object: 0,
                    definition: None,
                },
                "materials/missing.json",
            ),
            name => panic!("unknown fallback {name}"),
        };
        assert_eq!(error.cause.kind, ErrorKind::NotFound, "{error}");
        assert_eq!(error.location, location);
        assert_eq!(error.reference, reference.as_bytes());
    }
}

#[test]
fn resolver_checks_root_name_limit_before_charging_the_payload() {
    let f = Fixture::new();
    let name = "scene-long-name.json";
    let bytes = f.put(name, scene(json!([]))) as u64;
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(bytes, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let mut bounds = resolver_limits();
    bounds.input.max_string_bytes = 16;
    let error = load_scene_assets(
        &mut sources,
        AssetName::new(name).unwrap(),
        bounds,
        &mut budget,
    )
    .unwrap_err();
    assert_eq!(error.location, ResolveLocation::Scene);
    assert_eq!(error.reference, name.as_bytes());
    assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);
    assert_eq!(budget.remaining(), bytes);
}

#[test]
fn caches_typed_documents_without_applying_instance_texture_candidates() {
    let f = Fixture::new();
    let bytes = f.put(
        "scene.json",
        scene(json!([
            {
                "id": 7, "image":"m.json",
                "effects":[{"file":"e.json"},{"file":"e.json"}],
                "instance":{"textures":["replace", null, "candidate"],"usertextures":[null,"user"]}
            },
            {"id":7,"image":"m.json"},
            {"id":7,"particle":"p.json"},
            {"id":7,"particle":"p.json"}
        ])),
    ) + f.put("m.json", json!({"material":"a.json"}))
        + f.put("e.json", json!({"passes":[{"material":"a.json"}, {"command":"copy","source":"a","target":"b"}]}))
        + f.put("p.json", json!({"material":"a.json","children":[{"type":"event","particle":"p.json"},{"type":"event","particle":"not-read.json"}]}))
        + f.put("a.json", json!({"passes":[
            {"shader":"one","textures":["base"],"usertextures":["base-user"]},
            {"shader":"two","textures":["second"]}
        ]}));
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(bytes as u64, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        ResolveLimits {
            max_documents: 5,
            max_references: 9,
            ..resolver_limits()
        },
        &mut budget,
    )
    .unwrap();
    assert_eq!(budget.remaining(), 0);

    let [
        ObjectAssetLinks::Image { model, effects },
        ObjectAssetLinks::Image { model: second, .. },
        ObjectAssetLinks::ParticleExternal { definition },
        ObjectAssetLinks::ParticleExternal {
            definition: second_definition,
        },
    ] = graph.objects()
    else {
        panic!("unexpected object links");
    };
    assert!(Arc::ptr_eq(model, second));
    assert!(Arc::ptr_eq(&effects[0], &effects[1]));
    assert!(Arc::ptr_eq(definition, second_definition));
    let material = model.material();
    assert!(Arc::ptr_eq(
        material,
        effects[0].pass_materials()[0].as_ref().unwrap(),
    ));
    assert!(effects[0].pass_materials()[1].is_none());
    assert!(Arc::ptr_eq(material, definition.material().unwrap()));
    assert_eq!(
        material.input.passes[0].textures,
        [(0, "base".into())].into()
    );
    assert_eq!(
        material.input.passes[0].user_textures,
        [(0, "base-user".into())].into()
    );
    assert_eq!(
        material.input.passes[1].textures,
        [(0, "second".into())].into()
    );

    let image = graph.input().objects[0].image().unwrap();
    let patch = image.instance_texture_patch.as_ref().unwrap();
    assert_eq!(
        patch.textures,
        [(0, "replace".into()), (2, "candidate".into())].into()
    );
    assert_eq!(patch.user_textures, [(1, "user".into())].into());
    assert!(
        graph.input().objects[1]
            .image()
            .unwrap()
            .instance_texture_patch
            .is_none()
    );
    assert_eq!(
        definition.document().input.children[0]
            .particle_reference
            .as_deref(),
        Some("p.json")
    );
    assert_eq!(
        definition.document().input.children[1]
            .particle_reference
            .as_deref(),
        Some("not-read.json")
    );
}

#[test]
fn document_reference_and_byte_limits_apply_before_the_next_read() {
    let f = Fixture::new();
    let scene_bytes = f.put(
        "scene.json",
        scene(json!([{"image":"m.json"},{"image":"m.json"}])),
    ) as u64;
    let model_bytes = f.put("m.json", json!({"material":"a.json"})) as u64;
    let material_bytes = f.put("a.json", json!({"passes":[{"shader":"s"}]})) as u64;
    let total = scene_bytes + model_bytes + material_bytes;
    let cancel = AtomicBool::new(false);
    let mut mount_budget = ReadBudget::new(0, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut mount_budget,
    )
    .unwrap();
    let exact = ResolveLimits {
        max_documents: 3,
        max_references: 3,
        ..resolver_limits()
    };
    let name = AssetName::new("scene.json").unwrap();
    let mut budget = ReadBudget::new(total, &cancel);
    load_scene_assets(&mut sources, name.clone(), exact, &mut budget).unwrap();
    assert_eq!(budget.remaining(), 0);

    for (bounds, bytes, expected_location, expected_remaining) in [
        (
            ResolveLimits {
                max_documents: 2,
                ..exact
            },
            total,
            ResolveLocation::ModelMaterial {
                model: AssetName::new("m.json").unwrap(),
            },
            material_bytes,
        ),
        (
            ResolveLimits {
                max_references: 2,
                ..exact
            },
            total,
            ResolveLocation::ImageModel { object: 1 },
            0,
        ),
        (
            exact,
            total - 1,
            ResolveLocation::ModelMaterial {
                model: AssetName::new("m.json").unwrap(),
            },
            material_bytes - 1,
        ),
    ] {
        let mut budget = ReadBudget::new(bytes, &cancel);
        let error = load_scene_assets(&mut sources, name.clone(), bounds, &mut budget).unwrap_err();
        assert_eq!(error.location, expected_location);
        assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);
        assert_eq!(budget.remaining(), expected_remaining);
    }
}

#[test]
fn resolver_rejects_oversized_document_before_charging_its_bytes() {
    let f = Fixture::new();
    let name = AssetName::new("scene.json").unwrap();
    let scene_bytes = f.put("scene.json", scene(json!([{"image":"m.json"}]))) as u64;
    let model_bytes = f.put("m.json", json!({"material":"a.json"})) as u64;
    let material_bytes = f.put(
        "a.json",
        json!({"passes":[{"shader":"s"}],"extension":"x".repeat(512)}),
    ) as u64;
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(scene_bytes + model_bytes + material_bytes, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let mut bounds = resolver_limits();
    bounds.input.max_table_bytes = scene_bytes.max(model_bytes);
    let error = load_scene_assets(&mut sources, name, bounds, &mut budget).unwrap_err();
    assert_eq!(
        error.location,
        ResolveLocation::ModelMaterial {
            model: AssetName::new("m.json").unwrap()
        }
    );
    assert_eq!(error.reference, b"a.json");
    assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);
    assert_eq!(budget.remaining(), material_bytes);
}

#[test]
fn resolver_observes_cancellation_before_reading_the_scene() {
    let f = Fixture::new();
    let bytes = f.put("scene.json", scene(json!([]))) as u64;
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(bytes, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    cancel.store(true, Ordering::Relaxed);
    let error = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap_err();
    assert_eq!(error.location, ResolveLocation::Scene);
    assert_eq!(error.cause.kind, ErrorKind::Cancelled);
    assert_eq!(budget.remaining(), bytes);
}

#[test]
fn selected_model_with_missing_puppet_requires_the_mdl_asset() {
    let fixture = Fixture::new();
    fixture.put("scene.json", scene(json!([{"image":"models/m.json"}])));
    fixture.put(
        "models/m.json",
        json!({"material":"materials/m.json","puppet":"models/missing.mdl"}),
    );
    fixture.put("materials/m.json", json!({"passes":[]}));
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let error = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap_err();
    assert_eq!(error.reference, b"models/missing.mdl");
    assert_eq!(error.cause.kind, ErrorKind::NotFound);
}

const CARD_MDL: &[u8] =
    include_bytes!("../../../tests/rewrite/fixtures/puppet-effects/models/card.mdl");

fn model_link(
    graph: &SceneAssetGraph,
    index: usize,
) -> &wallpaperengine_scene::input::ResolvedModel {
    let ObjectAssetLinks::Image { model, .. } = &graph.objects()[index] else {
        panic!("expected resolved image");
    };
    model
}

#[test]
fn shares_puppet_from_preferred_package_across_distinct_models_and_preserves_layers() {
    use wallpaperengine_scene::input::{AssetSource, MdlVersion, SettingValue};
    let f = Fixture::new();
    let scene_bytes = f.put("scene.json", scene(json!([
        {"image":"models/a.json","animationlayers":[{"id":7,"animation":{"value":2,"user":"clip"}}]},
        {"image":"models/b.json","animationlayers":[{"id":8,"animation":9}]}
    ])));
    let a_bytes = f.put(
        "models/a.json",
        json!({"material":"materials/m.json","puppet":"models/card.mdl","width":8}),
    );
    let b_bytes = f.put(
        "models/b.json",
        json!({"material":"materials/m.json","puppet":"models/card.mdl","width":9}),
    );
    let material_bytes = f.put("materials/m.json", json!({"passes":[]}));
    fs::create_dir(f.0.join("common/models")).unwrap();
    fs::write(f.0.join("common/models/card.mdl"), b"lower layer bytes").unwrap();
    let package_table = write_package(
        &f.0.join("project/scene.pkg"),
        &[("models/card.mdl".into(), CARD_MDL.into())],
    );
    let total =
        package_table + (scene_bytes + a_bytes + b_bytes + material_bytes + CARD_MDL.len()) as u64;
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(total, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let mut bounds = ResolveLimits {
        max_documents: 5,
        max_references: 6,
        mdl: MdlLimits {
            max_input_bytes: CARD_MDL.len() as u64,
            ..MdlLimits::default()
        },
        ..resolver_limits()
    };
    bounds.input.max_table_bytes = scene_bytes as u64;
    assert!(bounds.input.max_table_bytes < CARD_MDL.len() as u64);
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        bounds,
        &mut budget,
    )
    .unwrap();
    assert_eq!(budget.remaining(), 0);
    let a = model_link(&graph, 0);
    let b = model_link(&graph, 1);
    assert_eq!(a.document().input.width, Some(8));
    assert_eq!(b.document().input.width, Some(9));
    assert!(Arc::ptr_eq(a.material(), b.material()));
    let puppet = a.puppet().unwrap();
    assert!(Arc::ptr_eq(puppet, b.puppet().unwrap()));
    assert_eq!(puppet.origin.source, AssetSource::ScenePackage);
    assert_eq!(puppet.origin.name.as_bytes(), b"models/card.mdl");
    assert_eq!(puppet.input.source().bytes(), CARD_MDL);
    assert_eq!(puppet.input.source().offset(), 0);
    assert_eq!(puppet.input.version, MdlVersion::V21);
    assert!(puppet.input.rig_diagnostic.is_none());
    assert!(!puppet.input.bones.is_empty());
    assert!(!puppet.input.clips.is_empty());

    let layers = &graph.input().objects[0].image().unwrap().animation_layers;
    assert_eq!(layers[0].id, 7);
    assert_eq!(layers[0].animation.value, SettingValue::Int(2));
    assert_eq!(layers[0].animation.reference.as_ref().unwrap().name, "clip");
    assert_eq!(
        graph.input().objects[1].image().unwrap().animation_layers[0].id,
        8
    );

    let payload_bytes = total - package_table;
    let mut budget = ReadBudget::new(payload_bytes, &cancel);
    let error = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        ResolveLimits {
            max_references: 5,
            ..bounds
        },
        &mut budget,
    )
    .unwrap_err();
    // The final outgoing edge is counted even though both target documents are cached.
    assert_eq!(
        error.location,
        ResolveLocation::ModelPuppet {
            model: AssetName::new("models/b.json").unwrap()
        }
    );
    assert_eq!(error.reference, b"models/card.mdl");
    assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);
    assert_eq!(budget.remaining(), 0);
}

#[test]
fn puppet_limits_and_cancellation_propagate_without_replacing_a_failed_mesh() {
    let f = Fixture::new();
    let json_bytes = (f.put("scene.json", scene(json!([{"image":"m.json"}])))
        + f.put("m.json", json!({"material":"a.json","puppet":"card.mdl"}))
        + f.put("a.json", json!({"passes":[]}))) as u64;
    fs::write(f.0.join("project/card.mdl"), CARD_MDL).unwrap();
    let cancel = AtomicBool::new(false);
    let mut mount_budget = ReadBudget::new(0, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut mount_budget,
    )
    .unwrap();
    let mdl_bytes = CARD_MDL.len() as u64;
    let bounds = ResolveLimits {
        max_documents: 4,
        max_references: 3,
        ..resolver_limits()
    };
    let lower_input = InputLimits {
        max_asset_bytes: mdl_bytes - 1,
        ..bounds.input
    };
    for (bounds, available, remaining) in [
        (
            ResolveLimits {
                max_documents: 3,
                ..bounds
            },
            json_bytes + mdl_bytes,
            mdl_bytes,
        ),
        (
            ResolveLimits {
                max_references: 2,
                ..bounds
            },
            json_bytes + mdl_bytes,
            mdl_bytes,
        ),
        (
            ResolveLimits {
                input: lower_input,
                ..bounds
            },
            json_bytes + mdl_bytes,
            mdl_bytes,
        ),
        (
            ResolveLimits {
                mdl: MdlLimits {
                    max_input_bytes: mdl_bytes - 1,
                    ..bounds.mdl
                },
                ..bounds
            },
            json_bytes + mdl_bytes,
            mdl_bytes,
        ),
        (
            ResolveLimits {
                mdl: MdlLimits {
                    max_vertices: 0,
                    ..bounds.mdl
                },
                ..bounds
            },
            json_bytes + mdl_bytes,
            0,
        ),
        (bounds, json_bytes + mdl_bytes - 1, mdl_bytes - 1),
    ] {
        let mut budget = ReadBudget::new(available, &cancel);
        let error = load_scene_assets(
            &mut sources,
            AssetName::new("scene.json").unwrap(),
            bounds,
            &mut budget,
        )
        .unwrap_err();
        assert_eq!(
            error.location,
            ResolveLocation::ModelPuppet {
                model: AssetName::new("m.json").unwrap()
            }
        );
        assert_eq!(error.reference, b"card.mdl");
        assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);
        assert_eq!(budget.remaining(), remaining);
    }
    cancel.store(true, Ordering::Relaxed);
    let mut budget = ReadBudget::new(json_bytes + mdl_bytes, &cancel);
    let error = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        bounds,
        &mut budget,
    )
    .unwrap_err();
    assert_eq!(error.cause.kind, ErrorKind::Cancelled);
    assert_eq!(budget.remaining(), json_bytes + mdl_bytes);
}

#[test]
fn preserves_mesh_with_optional_rig_diagnostic() {
    let f = Fixture::new();
    f.put("scene.json", scene(json!([{"image":"m.json"}])));
    f.put("m.json", json!({"material":"a.json","puppet":"mesh.mdl"}));
    f.put("a.json", json!({"passes":[]}));
    let mut bytes = include_bytes!("fixtures/input_mdl/0013-0001-0001.mdl").to_vec();
    let child = bytes
        .windows(6)
        .position(|name| name == b"child\0")
        .unwrap();
    // Native MDLS1 child parent field. Referencing itself invalidates the optional rig.
    bytes[child + 10..child + 14].copy_from_slice(&1u32.to_le_bytes());
    fs::write(f.0.join("project/mesh.mdl"), &bytes).unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let puppet = &model_link(&graph, 0).puppet().unwrap().input;
    assert_eq!(puppet.vertices.len(), 3);
    assert_eq!(puppet.indices.len(), 3);
    assert!(puppet.bones.is_empty());
    assert!(puppet.clips.is_empty());
    assert_eq!(
        puppet.rig_diagnostic.as_ref().unwrap().kind,
        ErrorKind::InvalidHeader
    );
}

#[test]
fn absent_or_null_puppet_needs_no_document_and_unsupported_version_is_an_error() {
    let f = Fixture::new();
    f.put(
        "scene.json",
        scene(json!([{"image":"m.json"},{"image":"n.json"}])),
    );
    f.put("m.json", json!({"material":"a.json"}));
    f.put("n.json", json!({"material":"a.json","puppet":null}));
    f.put("a.json", json!({"passes":[]}));
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources = SceneAssetSources::open(
        &f.0.join("project"),
        &f.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let name = AssetName::new("scene.json").unwrap();
    let graph = load_scene_assets(
        &mut sources,
        name.clone(),
        ResolveLimits {
            max_documents: 4,
            max_references: 4,
            ..resolver_limits()
        },
        &mut budget,
    )
    .unwrap();
    assert!(model_link(&graph, 0).puppet().is_none());
    assert!(model_link(&graph, 1).puppet().is_none());

    f.put("n.json", json!({"material":"a.json","puppet":"legacy.mdl"}));
    let mut unsupported = CARD_MDL.to_vec();
    unsupported[..8].copy_from_slice(b"MDLV0017");
    fs::write(f.0.join("project/legacy.mdl"), unsupported).unwrap();
    let error = load_scene_assets(&mut sources, name, resolver_limits(), &mut budget).unwrap_err();
    assert_eq!(
        error.location,
        ResolveLocation::ModelPuppet {
            model: AssetName::new("n.json").unwrap()
        }
    );
    assert_eq!(error.reference, b"legacy.mdl");
    assert_eq!(error.cause.kind, ErrorKind::InvalidHeader);
}

fn mesh_json(mesh: &wallpaperengine_scene::input::Mdl) -> Value {
    let vertices: Vec<_> = mesh
        .vertices
        .iter()
        .map(|vertex| {
            json!({
                "position": vertex.position, "uv": vertex.uv,
                "bones": vertex.bones, "weights": vertex.weights,
            })
        })
        .collect();
    let bones: Vec<_> = mesh.bones.iter().map(|bone| json!({
        "parent": bone.parent, "bind_local": bone.bind_local, "inverse_bind_world": bone.inverse_bind_world,
    })).collect();
    let clips: Vec<_> = mesh
        .clips
        .iter()
        .map(|clip| {
            let tracks: Vec<_> = clip
                .tracks
                .iter()
                .map(|track| {
                    track.iter().map(|frame| json!({
                "position": frame.position, "rotation": frame.rotation, "scale": frame.scale,
            })).collect::<Vec<_>>()
                })
                .collect();
            json!({"id": clip.id, "fps": clip.fps, "loop": clip.looped, "tracks": tracks})
        })
        .collect();
    json!({"vertices": vertices, "indices": mesh.indices, "bones": bones, "clips": clips})
}

fn puppet_graph_json(graph: &SceneAssetGraph) -> Value {
    let models: Vec<_> = graph
        .objects()
        .iter()
        .filter_map(|links| {
            let ObjectAssetLinks::Image { model, .. } = links else {
                return None;
            };
            let document = model.document();
            Some(json!({
                "model_reference": std::str::from_utf8(document.origin.name.as_bytes()).unwrap(),
                "puppet_reference": document.input.puppet,
                "mesh": model.puppet().map(|puppet| mesh_json(&puppet.input)),
            }))
        })
        .collect();
    json!({"models": models})
}

fn compare_puppet_projection(actual: &Value, expected: &Value, path: &str) {
    match (actual, expected) {
        (Value::Number(actual), Value::Number(expected))
            if actual.is_f64() || expected.is_f64() =>
        {
            assert!(
                actual.is_f64() && expected.is_f64(),
                "{path}: number type mismatch"
            );
            let actual = actual.as_f64().unwrap();
            let expected = expected.as_f64().unwrap();
            assert!(
                (actual - expected).abs() <= 1e-5 * (1.0 + expected.abs()),
                "{path}: {actual} != {expected}"
            );
        }
        (Value::Array(actual), Value::Array(expected)) => {
            assert_eq!(actual.len(), expected.len(), "{path}");
            for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                compare_puppet_projection(actual, expected, &format!("{path}[{index}]"));
            }
        }
        (Value::Object(actual), Value::Object(expected)) => {
            assert_eq!(actual.len(), expected.len(), "{path}");
            for (key, value) in actual {
                let expected = expected
                    .get(key)
                    .unwrap_or_else(|| panic!("{path}.{key}: unexpected key"));
                compare_puppet_projection(value, expected, &format!("{path}.{key}"));
            }
        }
        _ => assert_eq!(actual, expected, "{path}"),
    }
}

#[test]
fn native_puppet_read_and_mesh_projection_matches_real_sources() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_puppet_assets/cases.json")).unwrap();
    let expected: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/input_puppet_assets/expected.json")).unwrap();
    assert_eq!(cases.len(), expected.len());
    assert!(!cases.is_empty());
    for (case, expected) in cases.iter().zip(expected) {
        let graph = run_cpp_case(case).unwrap_or_else(|error| panic!("{}: {error}", case["name"]));
        compare_puppet_projection(
            &puppet_graph_json(&graph),
            &expected,
            case["name"].as_str().unwrap(),
        );
    }
}

#[test]
fn invalid_puppet_assets_have_explicit_strict_rust_errors() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "fixtures/input_puppet_assets/differences.json"
    ))
    .unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        assert_eq!(case["rust"], "rejected");
        let error = run_cpp_case(&case).unwrap_err();
        let expected = match case["rust_kind"].as_str().unwrap() {
            "InvalidName" => ErrorKind::InvalidName,
            "NotFound" => ErrorKind::NotFound,
            "InvalidHeader" => ErrorKind::InvalidHeader,
            "OutOfBounds" => ErrorKind::OutOfBounds,
            kind => panic!("unexpected error kind {kind}"),
        };
        assert_eq!(error.cause.kind, expected, "{}: {error}", case["name"]);
        assert_eq!(
            error.location,
            ResolveLocation::ModelPuppet {
                model: AssetName::new("models/a.json").unwrap()
            },
            "{}: {error}",
            case["name"]
        );
    }
}

#[test]
fn resolves_creation_and_render_slots_in_authored_dependency_order() {
    let fixture = Fixture::new();
    fixture.put(
        "scene.json",
        scene(json!([
            {"id": 10, "dependencies": [10, 999, 30, 30], "parent": 40},
            {"id": 20},
            {"id": 30, "dependencies": [50]},
            {"id": 40},
            {"id": 50},
        ])),
    );
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let order = graph.object_order(&cancel).unwrap();
    assert_eq!(order.creation(), &[4, 2, 3, 0, 1]);
    assert_eq!(order.render(), &[4, 2, 0, 1, 3]);
}

#[test]
fn orders_parent_construction_and_child_drawing_independently() {
    use wallpaperengine_scene::input::ObjectOrderError;

    let fixture = Fixture::new();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    fixture.put(
        "scene.json",
        scene(json!([
            {"id": 10, "dependencies": [20]},
            {"id": 20, "parent": 30},
            {"id": 30, "dependencies": [10]},
        ])),
    );
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let order = graph.object_order(&cancel).unwrap();
    assert_eq!(order.creation(), &[2, 1, 0]);
    assert_eq!(order.render(), &[1, 0, 2]);
    assert_eq!(order.dependencies(), &[vec![1], vec![], vec![0]]);

    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        graph.object_order(&cancel).unwrap_err(),
        ObjectOrderError::Cancelled
    );
}

#[test]
fn rejects_cycles_within_a_single_object_order() {
    use wallpaperengine_scene::input::ObjectOrderError;

    for objects in [
        json!([{"id": 10, "parent": 20}, {"id": 20, "parent": 10}]),
        json!([{"id": 10, "dependencies": [20]}, {"id": 20, "dependencies": [10]}]),
    ] {
        let fixture = Fixture::new();
        fixture.put("scene.json", scene(objects));
        let cancel = AtomicBool::new(false);
        let mut budget = ReadBudget::new(262144, &cancel);
        let mut sources = SceneAssetSources::open(
            &fixture.0.join("project"),
            &fixture.0.join("common"),
            None,
            limits(),
            &mut budget,
        )
        .unwrap();
        let graph = load_scene_assets(
            &mut sources,
            AssetName::new("scene.json").unwrap(),
            resolver_limits(),
            &mut budget,
        )
        .unwrap();
        assert_eq!(
            graph.object_order(&cancel).unwrap_err(),
            ObjectOrderError::Cycle { id: 10 }
        );
    }
}

#[test]
fn prepares_pic_texture_eagerly_and_retains_dimensions_when_deferred() {
    use wallpaperengine_scene::input::TexLimits;

    let fixture = Fixture::new();
    fixture.put(
        "scene.json",
        scene(json!([{"id": 1, "image": "models/pic.json"}])),
    );
    fixture.put("models/pic.json", json!({"material": "materials/pic.json"}));
    fixture.put(
        "materials/pic.json",
        json!({"passes": [{"shader": "passthrough", "textures": ["pic"]}]}),
    );

    let mut pic = vec![0u8; 108];
    pic[..4].copy_from_slice(b"\x53\x80\xf6\x34");
    pic[88..92].copy_from_slice(b"PICT");
    pic[93] = 8;
    pic[95] = 8;
    pic[105] = 8;
    pic[106] = 1;
    pic[107] = 0xe0;
    for _ in 0..8 {
        pic.extend_from_slice(&[8, 12, 34, 56]);
    }
    let mut tex = b"TEXV0005\0TEXI0001\0".to_vec();
    for word in [9u32, 0, 8, 8, 8, 8, 0] {
        tex.extend_from_slice(&word.to_le_bytes());
    }
    tex.extend_from_slice(b"TEXB0003\0");
    for word in [1u32, 13, 1, 8, 8, 0, pic.len() as u32, pic.len() as u32] {
        tex.extend_from_slice(&word.to_le_bytes());
    }
    tex.extend_from_slice(&pic);
    fs::write(fixture.0.join("project/materials/pic.tex"), tex).unwrap();

    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1 << 20, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let mut eager_reservation = texture_reservation();
    let eager = graph
        .load_image_textures(
            &mut sources,
            TexLimits::default(),
            TextureStaging::new(256, usize::MAX),
            &mut budget,
            &mut eager_reservation,
        )
        .unwrap();
    let eager = &eager.textures["pic"];
    assert!(!eager.deferred_image_decode);
    assert_eq!(eager.images[0][0].decoded_size, Some([8, 8]));
    assert_eq!(eager.images[0][0].data, [12, 34, 56, 255].repeat(64));
    assert_eq!(eager_reservation.bytes(), 256);

    let deferred = graph
        .load_image_textures(
            &mut sources,
            TexLimits::default(),
            TextureStaging::new(pic.len() as u64, usize::MAX),
            &mut budget,
            &mut texture_reservation(),
        )
        .unwrap();
    let deferred = &deferred.textures["pic"];
    assert!(deferred.deferred_image_decode);
    assert_eq!(deferred.images[0][0].decoded_size, Some([8, 8]));
    assert_eq!(deferred.images[0][0].data, pic);
}

#[test]
fn image_texture_reservation_keeps_retained_payload_and_rolls_back_on_failure() {
    use wallpaperengine_scene::{Budget, input::TexLimits};

    let fixture = Fixture::new();
    fixture.put(
        "scene.json",
        scene(json!([{"id": 1, "image": "models/raw.json"}])),
    );
    fixture.put("models/raw.json", json!({"material": "materials/raw.json"}));
    fixture.put(
        "materials/raw.json",
        json!({"passes": [{"shader": "passthrough", "textures": ["raw", "extra"]}]}),
    );
    let raw = include_bytes!("fixtures/input_tex/b1-raw.tex");
    for name in ["raw", "extra"] {
        fs::write(fixture.0.join(format!("project/materials/{name}.tex")), raw).unwrap();
    }
    let cancel = AtomicBool::new(false);
    let mut reads = ReadBudget::new(1 << 20, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut reads,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut reads,
    )
    .unwrap();
    let budget = Budget::new(70).unwrap();
    let mut working = budget.reserve(7).unwrap();
    let error = graph
        .load_image_textures(
            &mut sources,
            TexLimits::default(),
            TextureStaging::new(0, usize::MAX),
            &mut reads,
            &mut working,
        )
        .unwrap_err();
    assert_eq!(error.cause.kind, ErrorKind::Allocation);
    assert_eq!(budget.used(), 7);

    budget.set_limit(71).unwrap();
    let textures = graph
        .load_image_textures(
            &mut sources,
            TexLimits::default(),
            TextureStaging::new(0, usize::MAX),
            &mut reads,
            &mut working,
        )
        .unwrap();
    assert_eq!(textures.textures.len(), 2);
    assert_eq!(budget.used(), 71);
    drop(textures);
    drop(working);
    assert_eq!(budget.used(), 0);
}

#[test]
fn resolves_primary_image_tex_once_with_overlay_precedence_and_decode_budget() {
    use wallpaperengine_scene::input::{TexLimits, TextureFormat};

    let fixture = Fixture::new();
    fixture.put(
        "scene.json",
        scene(json!([
            {"id": 1, "image": "models/raw.json", "instance":{"textures":["absent", "extra"]}},
            {"id": 2, "image": "models/raw.json", "effects":[{
                "id": 1, "file": "effects/tint.json",
                "passes": [{"id": 1, "textures": ["override"]}]
            }]},
            {"id": 3, "image": "models/png.json"},
        ])),
    );
    for name in ["raw", "png"] {
        fixture.put(
            &format!("models/{name}.json"),
            json!({"material":format!("materials/{name}.json")}),
        );
        fixture.put(
            &format!("materials/{name}.json"),
            json!({"passes":[{"shader":"passthrough","textures":[name]}]}),
        );
    }
    fixture.put(
        "materials/raw.json",
        json!({"passes":[{"shader":"passthrough","textures":["raw"],"usertextures":["absent_optional"]}]}),
    );
    fixture.put(
        "effects/tint.json",
        json!({"passes": [{"material": "materials/tint.json"}]}),
    );
    fixture.put(
        "materials/tint.json",
        json!({"passes": [{"shader": "passthrough", "textures": ["extra"]}]}),
    );
    let raw = include_bytes!("fixtures/input_tex/b1-raw.tex");
    fs::write(fixture.0.join("project/materials/raw.tex"), raw).unwrap();
    fs::write(fixture.0.join("project/materials/extra.tex"), raw).unwrap();
    fs::write(fixture.0.join("project/materials/override.tex"), raw).unwrap();
    fs::write(
        fixture.0.join("project/materials/png.tex"),
        include_bytes!("fixtures/input_tex/b3-png.tex"),
    )
    .unwrap();
    fs::create_dir(fixture.0.join("common/materials")).unwrap();
    fs::write(
        fixture.0.join("common/materials/raw.tex"),
        b"unused common TEX",
    )
    .unwrap();

    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1 << 20, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let native_limits = TexLimits {
        max_expanded_bytes: 96,
        ..TexLimits::default()
    };
    let textures = graph
        .load_image_textures(
            &mut sources,
            native_limits,
            TextureStaging::new(16, usize::MAX),
            &mut budget,
            &mut texture_reservation(),
        )
        .unwrap()
        .textures;
    assert_eq!(textures.len(), 4);
    assert_eq!(
        textures["extra"].images[0][0].data,
        textures["raw"].images[0][0].data
    );
    let mip = &textures["png"].images[0][0];
    assert_eq!(mip.decoded_size, Some([2, 2]));
    assert_eq!(&mip.data[..8], &[21, 21, 21, 255, 224, 224, 224, 255]);
    let tex = &textures["raw"];
    assert_eq!(tex.format, TextureFormat::R8);
    assert_eq!(
        tex.images[0][0].data,
        (0..8).cycle().take(32).collect::<Vec<u8>>()
    );
    let textures = graph
        .load_image_textures(
            &mut sources,
            TexLimits {
                max_expanded_bytes: 31,
                ..native_limits
            },
            TextureStaging::new(16, usize::MAX),
            &mut budget,
            &mut texture_reservation(),
        )
        .unwrap();
    assert_eq!(textures.deferred_textures.get("raw"), Some(&true));
    assert_eq!(
        textures.native_upload_formats.get("raw"),
        Some(&TextureFormat::R8)
    );
    let textures = graph
        .load_image_textures(
            &mut sources,
            native_limits,
            TextureStaging::new(15, usize::MAX),
            &mut budget,
            &mut texture_reservation(),
        )
        .unwrap();
    assert_eq!(
        textures.native_upload_formats.get("png"),
        Some(&TextureFormat::Unknown)
    );
    let textures = textures.textures;
    assert_eq!(
        textures.keys().map(String::as_str).collect::<Vec<_>>(),
        ["extra", "override", "raw"]
    );
    // Exactly enough space for both primaries. The optional textures can be
    // staged individually later.
    let textures = graph
        .load_image_textures(
            &mut sources,
            native_limits,
            TextureStaging::new(16, 158),
            &mut budget,
            &mut texture_reservation(),
        )
        .unwrap();
    assert_eq!(
        textures
            .textures
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["png", "raw"]
    );
    assert_eq!(
        textures
            .deferred_textures
            .iter()
            .map(|(name, &primary)| (name.as_str(), primary))
            .collect::<Vec<_>>(),
        [("extra", false), ("override", false)]
    );

    // 8 × 4 RGB888 pixels use 96 bytes.
    let mut rgb = raw[..75].to_vec();
    rgb[18..22].copy_from_slice(&(TextureFormat::Rgb888 as u32).to_le_bytes());
    rgb[71..75].copy_from_slice(&96u32.to_le_bytes());
    let pixels = [224, 80, 32].repeat(32);
    rgb.extend_from_slice(&pixels);
    fs::write(fixture.0.join("project/materials/raw.tex"), &rgb).unwrap();
    let prepared = graph
        .load_image_textures(
            &mut sources,
            native_limits,
            TextureStaging::new(16, usize::MAX),
            &mut budget,
            &mut texture_reservation(),
        )
        .unwrap();
    assert_eq!(prepared.textures["raw"].images[0][0].data, pixels);
    let error = graph
        .load_image_textures(
            &mut sources,
            TexLimits {
                max_input_bytes: rgb.len() as u64 - 1,
                ..native_limits
            },
            TextureStaging::new(16, usize::MAX),
            &mut budget,
            &mut texture_reservation(),
        )
        .unwrap_err();
    assert_eq!(error.location, ResolveLocation::ImageTexture { object: 0 });
    assert_eq!(error.reference, b"materials/raw.tex");
    assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);

    for (format, pixels) in [
        (TextureFormat::Bc7, vec![0x40; 32]),
        (TextureFormat::Rgba1010102, vec![0; 128]),
    ] {
        let mut encoded = raw[..75].to_vec();
        encoded[18..22].copy_from_slice(&(format as u32).to_le_bytes());
        encoded[71..75].copy_from_slice(&(pixels.len() as u32).to_le_bytes());
        encoded.extend_from_slice(&pixels);
        fs::write(fixture.0.join("project/materials/raw.tex"), encoded).unwrap();
        let prepared = graph
            .load_image_textures(
                &mut sources,
                TexLimits::default(),
                TextureStaging::new(16, usize::MAX),
                &mut budget,
                &mut texture_reservation(),
            )
            .unwrap();
        let texture = &prepared.textures["raw"];
        assert_eq!(texture.format, format);
        assert_eq!(texture.images[0][0].data, pixels);
    }
}

#[test]
fn deferring_two_videos_on_one_image_only_registers_the_primary_format() {
    let fixture = Fixture::new();
    fixture.put(
        "scene.json",
        scene(json!([{"id": 1, "image": "models/video.json"}])),
    );
    fixture.put(
        "models/video.json",
        json!({"material":"materials/video.json"}),
    );
    fixture.put(
        "materials/video.json",
        json!({"passes":[{"shader":"passthrough","textures":["base", "overlay"]}]}),
    );
    for name in ["base", "overlay"] {
        fs::write(
            fixture.0.join(format!("project/materials/{name}.tex")),
            include_bytes!("fixtures/input_tex/b4-mp4.tex"),
        )
        .unwrap();
    }
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1 << 20, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let textures = graph
        .load_image_textures(
            &mut sources,
            Default::default(),
            TextureStaging {
                embedded_bytes: 0,
                wire_bytes: usize::MAX,
                defer_video: true,
            },
            &mut budget,
            &mut texture_reservation(),
        )
        .unwrap();
    assert!(textures.textures.is_empty());
    assert_eq!(textures.native_upload_formats.len(), 1);
    assert!(textures.native_upload_formats.contains_key("base"));
    assert_eq!(textures.deferred_textures.get("base"), Some(&true));
    assert_eq!(textures.deferred_textures.get("overlay"), Some(&false));
}

#[test]
fn stages_the_encoded_video_tex_payload_without_decoding_it_as_pixels() {
    use wallpaperengine_scene::input::{TexEmbeddedFormat, TexLimits};

    let fixture = Fixture::new();
    fixture.put(
        "scene.json",
        scene(json!([{"id": 1, "image": "models/video.json"}])),
    );
    fixture.put(
        "models/video.json",
        json!({"material":"materials/video.json"}),
    );
    fixture.put(
        "materials/video.json",
        json!({"passes":[{"shader":"passthrough","textures":["video"]}]}),
    );
    let mut video = include_bytes!("fixtures/input_tex/b4-mp4.tex").to_vec();
    const MIP_COUNT: usize = 67;
    assert_eq!(&video[MIP_COUNT..MIP_COUNT + 4], &1u32.to_le_bytes());
    video[MIP_COUNT..MIP_COUNT + 4].copy_from_slice(&2u32.to_le_bytes());
    let first_image_end = video.len();
    video.extend_from_within(MIP_COUNT + 4..);
    const IMAGE_COUNT: usize = 55;
    assert_eq!(&video[IMAGE_COUNT..IMAGE_COUNT + 4], &1u32.to_le_bytes());
    video[IMAGE_COUNT..IMAGE_COUNT + 4].copy_from_slice(&2u32.to_le_bytes());
    video.extend(1u32.to_le_bytes());
    video.extend_from_within(MIP_COUNT + 4..first_image_end);
    fs::write(fixture.0.join("project/materials/video.tex"), video).unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1 << 20, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let textures = graph
        .load_image_textures(
            &mut sources,
            TexLimits {
                max_expanded_bytes: 16,
                ..TexLimits::default()
            },
            TextureStaging::new(0, usize::MAX),
            &mut budget,
            &mut texture_reservation(),
        )
        .unwrap()
        .textures;
    let video = &textures["video"];
    assert_eq!(video.embedded_format, TexEmbeddedFormat::Mp4);
    assert_eq!(video.images.len(), 1);
    assert_eq!(video.images[0].len(), 1);
    assert_eq!(&video.images[0][0].data, b"\0\0\0\x10ftypmp42\0\0\0\0");
    assert_eq!(video.images[0][0].decoded_size, None);
    for (limits, wire_bytes) in [
        (
            TexLimits {
                max_expanded_bytes: 15,
                ..TexLimits::default()
            },
            usize::MAX,
        ),
        (TexLimits::default(), 17),
    ] {
        let textures = graph
            .load_image_textures(
                &mut sources,
                limits,
                TextureStaging::new(0, wire_bytes),
                &mut budget,
                &mut texture_reservation(),
            )
            .unwrap();
        assert_eq!(
            textures.native_upload_formats.get("video"),
            Some(&video.format)
        );
        assert_eq!(textures.deferred_textures.get("video"), Some(&true));
        let textures = textures.textures;
        assert!(
            textures.is_empty(),
            "video outside the first packet is staged later"
        );
    }
}

#[test]
fn stages_particle_pass_textures_from_root_and_child_materials() {
    use wallpaperengine_scene::input::TexLimits;

    let fixture = Fixture::new();
    fixture.put(
        "scene.json",
        scene(json!([{"id": 1, "particle": {
            "material": "materials/root.json",
            "children": [{"type": "eventspawn", "name": "child.json"}]
        }}])),
    );
    fixture.put("child.json", json!({"material": "materials/child.json"}));
    for name in ["root", "child"] {
        fixture.put(
            &format!("materials/{name}.json"),
            json!({"passes": [
                {"shader": "particle",
                 "textures": ["shared", format!("{name}-extra")],
                 "usertextures": [format!("{name}-user"), "missing"]},
                {"shader": "unused", "textures": ["unused"]}
            ]}),
        );
    }
    for name in [
        "shared",
        "root-extra",
        "root-user",
        "child-extra",
        "child-user",
        "unused",
    ] {
        fs::write(
            fixture.0.join(format!("project/materials/{name}.tex")),
            include_bytes!("fixtures/input_tex/s1.tex"),
        )
        .unwrap();
    }
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1 << 20, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let textures = graph
        .load_image_textures(
            &mut sources,
            TexLimits::default(),
            TextureStaging::new(0, usize::MAX),
            &mut budget,
            &mut texture_reservation(),
        )
        .unwrap()
        .textures;
    assert_eq!(
        textures.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "child-extra",
            "child-user",
            "root-extra",
            "root-user",
            "shared"
        ]
    );
}

#[test]
fn compiled_texs_supplies_the_entire_particle_sheet_before_sidecar_sequence_zero() {
    use wallpaperengine_scene::input::{TexLimits, TexSpritesheet, TextureResolveLimits};

    let fixture = Fixture::new();
    fixture.put(
        "scene.json",
        scene(json!([{"id": 1, "particle": {"material": "materials/p.json"}}])),
    );
    fixture.put(
        "materials/p.json",
        json!({"passes":[{"shader":"particle","textures":["sheet"]}]}),
    );
    let tex = include_bytes!("fixtures/input_tex/original-compiler-two-sequences.tex");
    fs::write(fixture.0.join("project/materials/sheet.tex"), tex).unwrap();
    fixture.put(
        "materials/sheet.tex-json",
        json!({"spritesheetsequences":[
            {"frames":1,"width":8,"height":8,"duration":1},
            {"frames":2,"width":8,"height":8,"duration":4}
        ]}),
    );
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let expected = TexSpritesheet {
        cols: 2,
        rows: 2,
        frames: 3,
        duration: 5.0,
    };
    let sheets = graph
        .load_particle_sheets(&mut sources, limits(), &mut budget)
        .unwrap();
    assert_eq!(sheets[0].grid, expected);
    let sidecar = fs::File::create(fixture.0.join("project/materials/sheet.tex-json")).unwrap();
    sidecar.set_len(limits().max_table_bytes + 1).unwrap();
    let sheets = graph
        .load_particle_sheets(&mut sources, limits(), &mut budget)
        .unwrap();
    assert_eq!(sheets[0].grid, expected);
    let textures = graph
        .load_image_textures(
            &mut sources,
            TexLimits::default(),
            TextureStaging::new(0, usize::MAX),
            &mut budget,
            &mut texture_reservation(),
        )
        .unwrap()
        .textures;
    let sheets = graph
        .resolve_particle_sheets(&mut sources, limits(), &textures, &mut budget)
        .unwrap();
    assert_eq!(sheets[0].grid, expected);
    drop(sidecar);
    fs::remove_file(fixture.0.join("project/materials/sheet.tex-json")).unwrap();
    let textures = graph
        .load_particle_textures(
            &mut sources,
            TextureResolveLimits {
                input: limits(),
                tex: TexLimits::default(),
                max_decoded_bytes: 4096,
            },
            &mut budget,
        )
        .unwrap();
    assert_eq!(textures[0].as_ref().unwrap().spritesheet(), Some(&expected));
}

#[test]
fn resolves_the_first_particle_material_texture_and_uses_its_overlay_sidecar() {
    use wallpaperengine_scene::input::{AssetSource, TexLimits, TextureResolveLimits};

    let fixture = Fixture::new();
    let material_path = "materials/p.json";
    fixture.put(
        "scene.json",
        scene(json!([
            {"id": 1, "particle": {"material": material_path}},
            {"id": 2, "particle": "particles/p.json"},
        ])),
    );
    fixture.put("particles/p.json", json!({"material": material_path}));
    fixture.put(
        material_path,
        json!({"passes":[{"shader":"particle","textures":[null,null,"sheet",null,null,"unused"]}]}),
    );
    fs::create_dir_all(fixture.0.join("common/materials")).unwrap();
    let tex =
        include_bytes!("../../../tests/rewrite/fixtures/authored-size/materials/rectangle.tex");
    fs::write(fixture.0.join("common/materials/sheet.tex"), tex).unwrap();
    fixture.put(
        "materials/sheet.tex-json",
        json!({"spritesheetsequences":[
            {"frames":2,"width":4,"height":4,"duration":1},
            {"frames":1,"width":8,"height":4,"duration":2}
        ]}),
    );
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let before_headers = budget.remaining();
    let error = graph
        .load_particle_sheets(
            &mut sources,
            InputLimits {
                max_asset_bytes: tex.len() as u64 - 1,
                ..limits()
            },
            &mut budget,
        )
        .unwrap_err();
    assert_eq!(error.reference, b"materials/sheet.tex");
    assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);
    assert_eq!(before_headers, budget.remaining());
    let sheets = graph
        .load_particle_sheets(&mut sources, limits(), &mut budget)
        .unwrap();
    assert_eq!(sheets.len(), 2);
    assert_eq!(sheets[0].grid, sheets[1].grid);
    let sheet = sheets[0].grid;
    assert_eq!((sheet.cols, sheet.rows, sheet.frames), (2, 1, 2));
    let sidecar_size = fs::metadata(fixture.0.join("project/materials/sheet.tex-json"))
        .unwrap()
        .len();
    assert_eq!(before_headers - budget.remaining(), sidecar_size + 42);
    fs::remove_file(fixture.0.join("project/materials/sheet.tex-json")).unwrap();
    let static_sheets = graph
        .load_particle_sheets(&mut sources, limits(), &mut budget)
        .unwrap();
    assert_eq!(
        static_sheets.len(),
        2,
        "the upload receives a validated no-grid result"
    );
    assert!(
        static_sheets
            .iter()
            .all(|row| row.grid == Default::default())
    );
    fixture.put(
        "materials/sheet.tex-json",
        json!({"spritesheetsequences":[{"frames":2,"width":4,"height":4,"duration":1}]}),
    );
    let textures = graph
        .load_particle_textures(
            &mut sources,
            TextureResolveLimits {
                input: limits(),
                tex: TexLimits::default(),
                max_decoded_bytes: 128,
            },
            &mut budget,
        )
        .unwrap();
    let sheet = textures[0].as_ref().unwrap();
    assert!(Arc::ptr_eq(sheet, textures[1].as_ref().unwrap()));
    assert_eq!(sheet.texture().origin.source, AssetSource::Common);
    assert_eq!(sheet.sidecar().unwrap().origin.source, AssetSource::Project);
    assert_eq!(sheet.texture().input.width, 8);
    assert_eq!(sheet.texture().input.height, 4);
    let grid = sheet.spritesheet().unwrap();
    assert_eq!((grid.cols, grid.rows, grid.frames), (2, 1, 2));
    let sample = grid.sample_loop(0.125, 2.0).unwrap();
    assert_eq!((sample.frame, sample.next_frame, sample.blend), (0, 1, 0.5));
    let last = grid.sample_loop(0.375, 2.0).unwrap();
    assert_eq!((last.frame, last.next_frame, last.blend), (1, 1, 0.5));

    // Prefix reads are bounded to the selected package entry, even when the
    // next entry contains enough bytes to make the read appear valid.
    write_package(
        &fixture.0.join("project/scene.pkg"),
        &[
            ("materials/sheet.tex".into(), tex[..41].into()),
            ("materials/adjacent.tex".into(), tex.to_vec()),
        ],
    );
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let error = graph
        .load_particle_sheets(&mut sources, limits(), &mut budget)
        .unwrap_err();
    assert_eq!(
        error.location,
        ResolveLocation::ParticleTexture { object: 0 }
    );
    assert_eq!(error.cause.kind, ErrorKind::OutOfBounds);
}

#[test]
fn resolves_nested_particle_assets_for_static_and_event_children() {
    let fixture = Fixture::new();
    fixture.put(
        "scene.json",
        scene(json!([
            {"id": 1, "particle": "particles/root.json"},
            {"id": 2, "particle": {"children": [{"particle": "particles/child.json"}]}},
        ])),
    );
    fixture.put(
        "particles/root.json",
        json!({"children": [
            {"particle": "particles/child.json"},
            {"type": "event", "particle": "particles/dynamic.json"},
            {"particle": "particles/child.json"},
            {"particle": "particles/absent-static.json"},
            {"type": "eventspawn", "particle": "particles/child.json"},
            {"type": "eventfollow", "particle": "particles/child.json"},
            {"type": "eventdeath", "particle": "particles/child.json"}
        ]}),
    );
    fixture.put(
        "particles/child.json",
        json!({"material": "materials/particle.json","children": [{"particle": "particles/leaf.json"}]}),
    );
    fixture.put(
        "particles/leaf.json",
        json!({"material": "materials/particle.json"}),
    );
    fixture.put(
        "materials/particle.json",
        json!({"passes":[{"shader":"particle","textures":["sheet"]}]}),
    );
    fs::write(
        fixture.0.join("project/materials/sheet.tex"),
        include_bytes!("fixtures/input_tex/s1.tex"),
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let name = AssetName::new("scene.json").unwrap();
    let graph =
        load_scene_assets(&mut sources, name.clone(), resolver_limits(), &mut budget).unwrap();
    let ObjectAssetLinks::ParticleExternal { definition: root } = &graph.objects()[0] else {
        panic!("expected external root");
    };
    let child = root.children()[0].as_ref().unwrap();
    assert!(root.children()[1].is_none());
    assert!(root.children()[3].is_none());
    assert!(Arc::ptr_eq(child, root.children()[2].as_ref().unwrap()));
    for resolved in &root.children()[4..] {
        assert!(Arc::ptr_eq(child, resolved.as_ref().unwrap()));
    }
    assert!(Arc::ptr_eq(
        child,
        graph.objects()[1].particle_children()[0].as_ref().unwrap()
    ));
    assert_eq!(
        child.material().unwrap().origin.name.as_bytes(),
        b"materials/particle.json"
    );
    assert_eq!(
        child.children()[0]
            .as_ref()
            .unwrap()
            .document()
            .origin
            .name
            .as_bytes(),
        b"particles/leaf.json"
    );
    let sheets = graph
        .load_particle_sheets(&mut sources, limits(), &mut budget)
        .unwrap();
    let paths: Vec<_> = sheets
        .iter()
        .map(|row| (row.slot, row.children.as_slice()))
        .collect();
    assert_eq!(
        paths,
        [
            (0, &[0][..]),
            (0, &[0, 0]),
            (0, &[2]),
            (0, &[2, 0]),
            (0, &[4]),
            (0, &[4, 0]),
            (0, &[5]),
            (0, &[5, 0]),
            (0, &[6]),
            (0, &[6, 0]),
            (1, &[0]),
            (1, &[0, 0]),
        ]
    );
    assert!(sheets.iter().all(|row| row.grid == sheets[0].grid));

    fixture.put(
        "particles/leaf.json",
        json!({"children": [{"particle": "particles/root.json"}]}),
    );
    let error = load_scene_assets(&mut sources, name, resolver_limits(), &mut budget).unwrap_err();
    assert_eq!(error.cause.kind, ErrorKind::InvalidHeader);
    assert_eq!(error.reference, b"particles/root.json");
    assert!(matches!(
        error.location,
        ResolveLocation::ParticleChild {
            object: 0,
            child: 0,
            ..
        }
    ));
}

#[test]
fn static_particle_reuse_cannot_bypass_expanded_count_or_depth_limits() {
    let fixture = Fixture::new();
    let root = "scene.json";
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    for level in 0..16 {
        let definition = if level == 15 {
            json!({})
        } else {
            json!({"children": [{"particle": format!("p{}.json", level + 1)}]})
        };
        fixture.put(&format!("p{level}.json"), definition);
    }
    fixture.put(
        root,
        scene(json!([
            {"id": 1, "particle": "p0.json"},
            {"id": 2, "particle": {"children": [{"particle": "p0.json"}]}}
        ])),
    );
    let name = AssetName::new(root).unwrap();
    let error =
        load_scene_assets(&mut sources, name.clone(), resolver_limits(), &mut budget).unwrap_err();
    assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);
    assert_eq!(
        error.location,
        ResolveLocation::ParticleChild {
            object: 1,
            definition: None,
            child: 0
        }
    );

    fixture.put(
        "p1.json",
        json!({"children": vec![json!({"particle": "p15.json"}); 128]}),
    );
    fixture.put(
        root,
        scene(json!([{"id": 1, "particle": {"children": [
            {"particle": "p1.json"}, {"particle": "p1.json"}
        ]}}])),
    );
    let error = load_scene_assets(
        &mut sources,
        name,
        ResolveLimits {
            max_references: 512,
            ..resolver_limits()
        },
        &mut budget,
    )
    .unwrap_err();
    assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);
    assert_eq!(
        error.location,
        ResolveLocation::ParticleChild {
            object: 0,
            definition: None,
            child: 1
        }
    );
}

#[test]
fn reads_embedded_particle_animation_from_the_winning_package_without_loading_pixels() {
    use wallpaperengine_scene::input::TexLimits;

    let fixture = Fixture::new();
    fixture.put(
        "scene.json",
        scene(json!([
            {"id": 1, "particle": {"material":"materials/p.json"}},
            {"id": 2, "particle": {"material":"materials/p.json"}},
        ])),
    );
    fixture.put(
        "materials/p.json",
        json!({"passes":[{"shader":"particle","textures":["sheet"]}]}),
    );
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(262144, &cancel);
    for (tex, expected) in [
        (
            &include_bytes!("fixtures/input_tex/s1.tex")[..],
            (2, 2, 2, 0.375),
        ),
        (
            &include_bytes!("fixtures/input_tex/s2.tex")[..],
            (2, 2, 2, 0.625),
        ),
        // Two separately uploaded images are not an atlas.
        (
            &include_bytes!("fixtures/input_tex/s3.tex")[..],
            (0, 0, 0, 0.0),
        ),
    ] {
        write_package(
            &fixture.0.join("project/scene.pkg"),
            &[("materials/sheet.tex".into(), tex.to_vec())],
        );
        let mut sources = SceneAssetSources::open(
            &fixture.0.join("project"),
            &fixture.0.join("common"),
            None,
            limits(),
            &mut budget,
        )
        .unwrap();
        let graph = load_scene_assets(
            &mut sources,
            AssetName::new("scene.json").unwrap(),
            resolver_limits(),
            &mut budget,
        )
        .unwrap();
        // The frame table and headers, without the two image payloads.
        let mut metadata = ReadBudget::new(tex.len() as u64 - 64, &cancel);
        let sheets = graph
            .load_particle_sheets(&mut sources, limits(), &mut metadata)
            .unwrap();
        assert_eq!(metadata.remaining(), 0);
        assert_eq!(sheets[0].grid, sheets[1].grid);
        let sheet = sheets[0].grid;
        assert_eq!(
            (sheet.cols, sheet.rows, sheet.frames, sheet.duration),
            expected
        );
        let textures = graph
            .load_image_textures(
                &mut sources,
                TexLimits::default(),
                TextureStaging::new(0, usize::MAX),
                &mut budget,
                &mut texture_reservation(),
            )
            .unwrap()
            .textures;
        assert!(textures.contains_key("sheet"));
        let mut no_payload = ReadBudget::new(0, &cancel);
        let reused = graph
            .resolve_particle_sheets(&mut sources, limits(), &textures, &mut no_payload)
            .unwrap();
        assert_eq!(reused.len(), 2);
        assert!(reused.iter().all(|entry| entry.grid == sheet));
        assert!(
            reused
                .iter()
                .all(|entry| entry.format == Some(textures["sheet"].format))
        );
    }

    let tex = include_bytes!("fixtures/input_tex/s1.tex");
    write_package(
        &fixture.0.join("project/scene.pkg"),
        &[("materials/sheet.tex".into(), tex.to_vec())],
    );
    let sidecar = fixture.0.join("project/materials/sheet.tex-json");
    fs::create_dir_all(&sidecar).unwrap();
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let sheets = graph
        .load_particle_sheets(&mut sources, limits(), &mut budget)
        .unwrap();
    assert_eq!(sheets.len(), 2);
    assert!(sheets.iter().all(|sheet| sheet.grid.frames == 2));

    fs::remove_dir(&sidecar).unwrap();
    let oversized = fs::File::create(&sidecar).unwrap();
    oversized.set_len(limits().max_table_bytes + 1).unwrap();
    let sheets = graph
        .load_particle_sheets(&mut sources, limits(), &mut budget)
        .unwrap();
    assert!(sheets.iter().all(|sheet| sheet.grid.frames == 2));

    let static_tex = include_bytes!("fixtures/input_tex/b1-raw.tex");
    write_package(
        &fixture.0.join("project/scene.pkg"),
        &[("materials/sheet.tex".into(), static_tex.to_vec())],
    );
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let error = graph
        .load_particle_sheets(&mut sources, limits(), &mut budget)
        .unwrap_err();
    assert_eq!(
        error.location,
        ResolveLocation::ParticleTextureSidecar { object: 0 }
    );
    assert_eq!(error.cause.kind, ErrorKind::LimitExceeded);
    fs::remove_file(sidecar).unwrap();

    write_package(
        &fixture.0.join("project/scene.pkg"),
        &[
            ("materials/sheet.tex".into(), tex[..tex.len() - 1].to_vec()),
            ("materials/adjacent.tex".into(), tex.to_vec()),
        ],
    );
    let mut sources = SceneAssetSources::open(
        &fixture.0.join("project"),
        &fixture.0.join("common"),
        None,
        limits(),
        &mut budget,
    )
    .unwrap();
    let graph = load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        resolver_limits(),
        &mut budget,
    )
    .unwrap();
    let error = graph
        .load_particle_sheets(&mut sources, limits(), &mut budget)
        .unwrap_err();
    assert_eq!(
        error.location,
        ResolveLocation::ParticleTexture { object: 0 }
    );
    assert_eq!(error.cause.kind, ErrorKind::OutOfBounds);
}
