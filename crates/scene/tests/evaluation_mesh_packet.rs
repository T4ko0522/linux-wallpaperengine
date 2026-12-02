use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use wallpaperengine_scene::{
    evaluation::{
        FrameEvaluationLimits, HierarchyLimits, MeshPacketError, PuppetLimits, SceneFrameEvaluator,
        SceneIdentity, prepare_mesh_packet,
    },
    input::{
        AssetName, InputLimits, MdlLimits, ReadBudget, ResolveLimits, SceneAssetGraph,
        SceneAssetSources, load_scene_assets,
    },
};

const CARD: &[u8] =
    include_bytes!("../../../tests/rewrite/fixtures/puppet-effects/models/card.mdl");
const GENERATION: u64 = 0x1122_3344_5566_7788;
const NAME: &str = "models/cárd.mdl";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "lwe-mesh-packet-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        fs::create_dir_all(path.join("models")).unwrap();
        let fixture = Self(path);
        fixture.put(
            "models/card.json",
            json!({"material":"a.json","puppet":NAME}),
        );
        fixture.put("a.json", json!({"passes":[]}));
        fs::write(fixture.0.join(NAME), CARD).unwrap();
        fixture
    }

    fn put(&self, name: &str, document: serde_json::Value) {
        fs::write(self.0.join(name), serde_json::to_vec(&document).unwrap()).unwrap();
    }

    fn graph(&self, objects: serde_json::Value) -> SceneAssetGraph {
        self.put(
            "scene.json",
            json!({
                "camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"}, "general":{},
                "objects": objects,
            }),
        );
        self.load_graph()
    }

    fn load_graph(&self) -> SceneAssetGraph {
        let cancel = AtomicBool::new(false);
        let mut reads = ReadBudget::new(64 << 10, &cancel);
        let input = InputLimits {
            max_entries: 1_000,
            max_string_bytes: 4_096,
            max_asset_bytes: 16 << 10,
            max_table_bytes: 16 << 10,
            max_index_bytes: 64 << 10,
        };
        let mut sources =
            SceneAssetSources::open(&self.0, &self.0, None, input, &mut reads).unwrap();
        load_scene_assets(
            &mut sources,
            AssetName::new("scene.json").unwrap(),
            ResolveLimits {
                input,
                mdl: MdlLimits::default(),
                max_json_bytes: 16 << 20,
                max_mdl_output_bytes: 16 << 20,
                max_documents: 8,
                max_references: 8,
            },
            &mut reads,
        )
        .unwrap()
    }
}

#[test]
fn transports_mirror_events_in_playback_order_without_copying_payloads() {
    let fixture = Fixture::new();
    let events = [
        json!({"frame":5,"name":"end"}),
        json!({"frame":1,"name":"first"}),
        json!({"frame":4,"name":"third"}),
        json!({"frame":1,"name":"second"}),
    ];
    fixture.put(
        "a.json",
        json!({"passes":[{"shader":"fx","constantshadervalues":{
            "gain":{"value":0.5,"animation":{"options":{
                "fps":24,"length":5,"mode":"mirror","name":"event-order","events":events
            }}}
        }}]}),
    );
    let graph = fixture.graph(json!([{"id":1,"image":"models/card.json"}]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let packet = prepare_mesh_packet(&graph, &evaluator, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();

    let mut expected = [24_u32, 5, 18, 11].map(u32::to_le_bytes).concat();
    expected.extend_from_slice(b"event-order");
    expected.extend([0_u32, 0, 4].map(u32::to_le_bytes).concat());
    for index in [1, 3, 2, 0] {
        let event = &events[index];
        let payload = serde_json::to_vec(event).unwrap();
        expected.extend_from_slice(&(event["frame"].as_u64().unwrap() as u32).to_le_bytes());
        expected.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        expected.extend(payload);
    }
    expected.extend([2_u32, 0, 1].map(u32::to_le_bytes).concat());
    assert!(
        packet
            .windows(expected.len())
            .any(|bytes| bytes == expected)
    );
}

#[test]
fn writes_script_property_text_as_a_string_and_numeric_text_as_a_vector() {
    use wallpaperengine_scene::{
        evaluation::prepare_project_asset_packet,
        input::{ProjectKind, ProjectMetadata},
    };

    let fixture = Fixture::new();
    let graph = fixture.graph(json!([{
        "id": 1, "origin": {
            "value": "80 48 0",
            "script": "export function update(value) { return value; }",
            "scriptproperties": {"format": "{day}, {month} {date}", "offset": "1 2 3"}
        }
    }]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let project = ProjectMetadata {
        kind: ProjectKind::Scene,
        title: "Script property types".into(),
        file: "scene.json".into(),
        workshop_id: None,
        supports_audio_processing: false,
        properties: Vec::new(),
    };
    let packet = prepare_project_asset_packet(&graph, &evaluator, &[], &project, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();

    let format = b"{day}, {month} {date}";
    let mut string = [6_u32.to_le_bytes().as_slice(), b"format"].concat();
    string.extend_from_slice(&7_u32.to_le_bytes());
    string.extend_from_slice(&(format.len() as u32).to_le_bytes());
    string.extend_from_slice(format);
    assert!(packet.windows(string.len()).any(|bytes| bytes == string));

    let mut vector = [6_u32.to_le_bytes().as_slice(), b"offset"].concat();
    vector.extend_from_slice(&5_u32.to_le_bytes());
    vector.extend([1.0_f32, 2.0, 3.0].map(f32::to_le_bytes).concat());
    assert!(packet.windows(vector.len()).any(|bytes| bytes == vector));
}

#[test]
fn camera_zoom_timeline_is_available_without_reopening_scene_json() {
    use scene_ffi::{Plan, PlanOptions, Text};
    use wallpaperengine_scene::{
        evaluation::prepare_project_asset_packet,
        input::{ProjectKind, ProjectMetadata},
    };

    let fixture = Fixture::new();
    let graph = fixture.graph(json!([
        {"id":3},
        {"id":3727, "camera":"default", "zoom": {
            "value":4.5,
            "animation":{"options":{"fps":18,"length":90,"mode":"single","name":"camera-zoom-track",
                "children":[{"key":"origin"}]}}
        }}
    ]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let project = ProjectMetadata {
        kind: ProjectKind::Scene,
        title: "Camera clock".into(),
        file: "scene.json".into(),
        workshop_id: None,
        supports_audio_processing: false,
        properties: Vec::new(),
    };
    let packet = prepare_project_asset_packet(&graph, &evaluator, &[], &project, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    assert_eq!(&packet[4..6], &21_u16.to_le_bytes());
    let track = b"camera-zoom-track";
    assert!(packet.windows(track.len()).any(|bytes| bytes == track));
    fs::remove_file(fixture.0.join("scene.json")).unwrap();
    let directory = Text::new(fixture.0.to_str().unwrap()).unwrap();
    let options = PlanOptions {
        generation: GENERATION,
        project_directory: directory,
        assets_directory: directory,
        properties: &[],
        debug: &Default::default(),
    };
    assert_eq!(
        Plan::create_with_meshes(&options, &packet)
            .unwrap()
            .count()
            .unwrap(),
        1
    );
}

#[test]
fn transports_group_parallax_without_reopening_the_scene_file() {
    use scene_ffi::{Plan, PlanOptions, Text};
    use wallpaperengine_scene::{
        evaluation::prepare_project_asset_packet,
        input::{ProjectKind, ProjectMetadata},
    };

    let fixture = Fixture::new();
    let script = "export function update(depth) { return depth; }";
    let graph = fixture.graph(json!([
        {"id": 1, "parallaxDepth": {"value": "0.75 0", "script": script}},
        {"id": 2, "parent": 1}
    ]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let project = ProjectMetadata {
        kind: ProjectKind::Scene,
        title: "Group parallax".into(),
        file: "scene.json".into(),
        workshop_id: None,
        supports_audio_processing: false,
        properties: Vec::new(),
    };
    let packet = prepare_project_asset_packet(&graph, &evaluator, &[], &project, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    assert_eq!(&packet[4..6], &24_u16.to_le_bytes());
    assert!(
        packet
            .windows(script.len())
            .any(|bytes| bytes == script.as_bytes())
    );
    fs::remove_file(fixture.0.join("scene.json")).unwrap();

    let directory = Text::new(fixture.0.to_str().unwrap()).unwrap();
    let options = PlanOptions {
        generation: GENERATION,
        project_directory: directory,
        assets_directory: directory,
        properties: &[],
        debug: &Default::default(),
    };
    assert!(Plan::create_with_meshes(&options, &packet).is_ok());
}

#[test]
fn common_zoom_is_available_without_a_camera_object_or_scene_json() {
    use scene_ffi::{Plan, PlanOptions, Text};
    use wallpaperengine_scene::{
        evaluation::prepare_project_asset_packet,
        input::{ProjectKind, ProjectMetadata, SettingValue},
    };

    let fixture = Fixture::new();
    fixture.put(
        "scene.json",
        json!({
            "camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},
            "general":{"zoom":1.25}, "objects":[{"id":3}]
        }),
    );
    let graph = fixture.load_graph();
    let zoom = graph.input().settings.general.zoom.as_ref().unwrap();
    assert_eq!(zoom.value, SettingValue::Float(1.25));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let project = ProjectMetadata {
        kind: ProjectKind::Scene,
        title: "Common zoom".into(),
        file: "scene.json".into(),
        workshop_id: None,
        supports_audio_processing: false,
        properties: Vec::new(),
    };
    let packet = prepare_project_asset_packet(&graph, &evaluator, &[], &project, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    assert_eq!(&packet[4..6], &22_u16.to_le_bytes());
    fs::remove_file(fixture.0.join("scene.json")).unwrap();
    let directory = Text::new(fixture.0.to_str().unwrap()).unwrap();
    let options = PlanOptions {
        generation: GENERATION,
        project_directory: directory,
        assets_directory: directory,
        properties: &[],
        debug: &Default::default(),
    };
    assert_eq!(
        Plan::create_with_meshes(&options, &packet)
            .unwrap()
            .count()
            .unwrap(),
        1
    );
}

#[test]
fn prepares_builtin_bloom_effect_and_external_materials() {
    let fixture = Fixture::new();
    fixture.put("scene.json", json!({"camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"}, "general":{"bloom": true}, "objects":[]}));
    fs::create_dir_all(fixture.0.join("materials/util")).unwrap();
    fs::write(fixture.0.join("models/wpenginelinux.json"), b"{").unwrap();
    for name in [
        "downsample_quarter_bloom",
        "downsample_eighth_blur_v",
        "blur_h_bloom",
        "combine",
    ] {
        fixture.put(
            &format!("materials/util/{name}.json"),
            json!({"passes":[{"shader": name}]}),
        );
    }
    let graph = fixture.load_graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let packet = prepare_mesh_packet(&graph, &evaluator, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    assert_eq!(u16::from_le_bytes([packet[4], packet[5]]), 23);
    for name in [
        "effects/wpenginelinux/bloomeffect.json",
        "materials/wpenginelinux.json",
        "materials/util/combine.json",
        "bloomimagewpenginelinux",
    ] {
        assert!(
            packet
                .windows(name.len())
                .any(|bytes| bytes == name.as_bytes()),
            "{name}"
        );
    }

    fixture.put(
        "scene.json",
        json!({
            "camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},
            "general":{"bloom":{"user":"bloom","value":false}},
            "objects":[]
        }),
    );
    fs::write(fixture.0.join("materials/util/combine.json"), b"{").unwrap();
    let graph = fixture.load_graph();
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let packet = prepare_mesh_packet(&graph, &evaluator, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    assert_ne!(u16::from_le_bytes([packet[4], packet[5]]), 23);
}

#[test]
fn generated_bloom_image_can_be_planned_after_scene_and_material_inputs_are_removed() {
    use scene_ffi::{Plan, PlanOptions, Text};
    use wallpaperengine_scene::{
        evaluation::prepare_project_asset_packet,
        input::{ProjectKind, ProjectMetadata},
    };

    let fixture = Fixture::new();
    fixture.put(
        "project.json",
        json!({"type":"scene", "file":"scene.json", "title":"Generated bloom"}),
    );
    fixture.put(
        "scene.json",
        json!({
            "camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},
            "general": {
                "bloom": true, "bloomstrength": 0.75, "bloomthreshold": 0.25,
                "orthogonalprojection":{"width":160,"height":96}
            },
            "objects":[{"id":3}]
        }),
    );
    fs::create_dir_all(fixture.0.join("materials/util")).unwrap();
    fs::create_dir_all(fixture.0.join("shaders")).unwrap();
    for shader in [
        "genericimage2",
        "downsample_quarter_bloom",
        "downsample_eighth_blur_v",
        "blur_h_bloom",
        "combine",
    ] {
        if shader != "genericimage2" {
            fixture.put(
                &format!("materials/util/{shader}.json"),
                json!({"passes":[{"shader":shader}]}),
            );
        }
        fs::write(
            fixture.0.join(format!("shaders/{shader}.vert")),
            include_str!("../../../tests/rewrite/fixtures/authored-size/shaders/rectangle.vert"),
        )
        .unwrap();
        fs::write(
            fixture.0.join(format!("shaders/{shader}.frag")),
            "void main() { gl_FragColor = vec4(1.0); }",
        )
        .unwrap();
    }
    let graph = fixture.load_graph();
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let project = ProjectMetadata {
        kind: ProjectKind::Scene,
        title: "Generated bloom".into(),
        file: "scene.json".into(),
        workshop_id: None,
        supports_audio_processing: false,
        properties: Vec::new(),
    };
    let packet = prepare_project_asset_packet(&graph, &evaluator, &[], &project, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    let directory = Text::new(fixture.0.to_str().unwrap()).unwrap();
    let options = PlanOptions {
        generation: GENERATION,
        project_directory: directory,
        assets_directory: directory,
        properties: &[],
        debug: &Default::default(),
    };
    let reference = Plan::create(&options).unwrap();
    fs::remove_file(fixture.0.join("scene.json")).unwrap();
    fs::remove_dir_all(fixture.0.join("materials")).unwrap();
    let plan = Plan::create_with_meshes(&options, &packet).unwrap();
    assert_eq!(plan.count().unwrap(), 6);
    for index in 0..6 {
        let actual: serde_json::Value =
            serde_json::from_str(&plan.variant(index).unwrap()).unwrap();
        let expected: serde_json::Value =
            serde_json::from_str(&reference.variant(index).unwrap()).unwrap();
        assert_eq!(actual, expected);
    }
    let variant: serde_json::Value = serde_json::from_str(&plan.variant(1).unwrap()).unwrap();
    assert_eq!(variant["pass_id"], "object/-1/base/0");
    assert_eq!(variant["shader"], "genericimage2");
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn prepares_generated_image_materials_for_property_controlled_passes() {
    use scene_ffi::{Plan, PlanOptions, Text};

    let fixture = Fixture::new();
    fixture.put(
        "project.json",
        json!({
            "type": "scene", "file": "scene.json", "title": "Generated passes",
            "general": {"properties": {
                "blend": {"type": "slider", "value": 0, "min": 0, "max": 3},
                "tint": {"type": "bool", "value": false}
            }}
        }),
    );
    fixture.put("models/native.json", json!({"material":"a.json"}));
    fixture.put("a.json", json!({"passes":[{"shader":"rectangle"}]}));
    fs::create_dir_all(fixture.0.join("shaders")).unwrap();
    for extension in ["vert", "frag"] {
        fs::write(
            fixture.0.join(format!("shaders/rectangle.{extension}")),
            if extension == "vert" {
                include_str!("../../../tests/rewrite/fixtures/authored-size/shaders/rectangle.vert")
            } else {
                "void main() { gl_FragColor = vec4(1.0); }"
            },
        )
        .unwrap();
    }
    fs::create_dir_all(fixture.0.join("materials/effects")).unwrap();
    fs::create_dir_all(fixture.0.join("materials/util")).unwrap();
    fixture.put("effect.json", json!({"passes":[]}));
    let paths = [
        "materials/effects/tint.json",
        "materials/util/effectpassthrough.json",
    ];
    for path in paths {
        fixture.put(path, json!({"passes":[{"shader":"rectangle"}]}));
    }
    let graph = fixture.graph(json!([{
        "id": 1,
        "image": "models/native.json",
        "colorBlendMode": {"value": 0, "user": "blend"},
        "effects": [{
            "id": 1,
            "file": "effect.json",
            "visible": {"value": false, "user": "tint"},
            "passes": [{
                "id": 0, "combos": {"COMPOSITE": 2},
                "constantshadervalues": {"compositecolor": "1 0 1"}
            }]
        }]
    }]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let packet = prepare_mesh_packet(&graph, &evaluator, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    for path in paths {
        assert!(
            packet
                .windows(path.len())
                .any(|bytes| bytes == path.as_bytes()),
            "{path}"
        );
        fs::remove_file(fixture.0.join(path)).unwrap();
    }
    let directory = Text::new(fixture.0.to_str().unwrap()).unwrap();
    for ((name, value), path) in [("tint", "true"), ("blend", "2")].into_iter().zip(paths) {
        let options = PlanOptions {
            generation: GENERATION,
            project_directory: directory,
            assets_directory: directory,
            properties: &[(Text::new(name).unwrap(), Text::new(value).unwrap())],
            debug: &Default::default(),
        };
        let error = Plan::create(&options).unwrap_err();
        assert!(error.to_string().contains(path), "{error}");
        let plan = Plan::create_with_meshes(&options, &packet).unwrap();
        let expected = format!("object/1/compat/{path}");
        assert!(
            (0..plan.count().unwrap()).any(|index| {
                let variant: serde_json::Value =
                    serde_json::from_str(&plan.variant(index).unwrap()).unwrap();
                variant["pass_id"] == expected
            }),
            "{expected}"
        );
    }
}

const IDENTITY: SceneIdentity = SceneIdentity {
    scene_id: 42,
    generation: GENERATION,
};

fn limits() -> FrameEvaluationLimits {
    FrameEvaluationLimits {
        hierarchy: HierarchyLimits {
            max_nodes: 64,
            max_depth: 32,
        },
        puppet: PuppetLimits {
            max_vertices: 128,
            max_indices: 512,
            max_bones: 32,
            max_clips: 32,
            max_frames: 1000,
            max_layers: 16,
            max_frame_work: 1024,
            max_output_bytes: 2048,
        },
        max_pose_vertices: 16,
        max_layers: 8,
        max_mdl_hash_bytes: 16 << 10,
        max_timeline_keys: 1024,
    }
}

#[test]
fn transports_puppet_clip_events_with_timing_and_payload() {
    let fixture = Fixture::new();
    let mut mdl = include_bytes!("fixtures/input_mdl/card-0019.mdl").to_vec();
    let animation = mdl
        .windows(9)
        .position(|word| word == b"MDLA0005\0")
        .unwrap();
    let end = mdl.len() - 1;
    let payload = br#"{"name":"cue","frame":1}"#;
    mdl[end - 4..end].copy_from_slice(&1_u32.to_le_bytes());
    let record = 0.01_f32
        .to_le_bytes()
        .into_iter()
        .chain(payload.iter().copied())
        .chain([0]);
    mdl.splice(end..end, record);
    let end = (mdl.len() - 1) as u32;
    mdl[animation + 9..animation + 13].copy_from_slice(&end.to_le_bytes());
    fs::write(fixture.0.join(NAME), mdl).unwrap();

    let graph = fixture.graph(json!([{"id": 5, "image": "models/card.json"}]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let plan = prepare_mesh_packet(&graph, &evaluator, &cancel).unwrap();
    let packet = plan.encode(&cancel).unwrap();
    assert_eq!(&packet[4..6], &17_u16.to_le_bytes());
    assert_eq!(&packet[6..8], &26_u16.to_le_bytes());
    let expected = [
        1_u32.to_le_bytes(), // One Image with events.
        5_i32.to_le_bytes(),
        2_u32.to_le_bytes(), // Markerless clip and clip with events.
        7_u32.to_le_bytes(),
        0.5_f32.to_le_bytes(),
        1_u32.to_le_bytes(),
        0_u32.to_le_bytes(),
        256_u32.to_le_bytes(),
        0.5_f32.to_le_bytes(),
        1_u32.to_le_bytes(), // Looped.
        1_u32.to_le_bytes(),
        0.01_f32.to_le_bytes(),
        (payload.len() as u32).to_le_bytes(),
    ]
    .concat();
    assert!(packet.ends_with(&[expected.as_slice(), payload].concat()));
}

#[test]
fn encodes_puppet_images_in_authored_order_with_shared_source_and_exact_uvs() {
    let fixture = Fixture::new();
    let graph = fixture.graph(json!([
        {"id": -7, "image": "models/card.json"},
        {"id": 0, "text": "label"},
        {"id": 5, "image": "models/card.json"},
    ]));
    let cancel = AtomicBool::new(false);
    let evaluator =
        SceneFrameEvaluator::compile_owned(&graph, IDENTITY, limits(), &cancel).unwrap();
    let plan = prepare_mesh_packet(&graph, &evaluator, &cancel).unwrap();
    let expected = include_bytes!("fixtures/evaluation_mesh_packet/card.bin");
    let names = ["models/card.json", "a.json", NAME];
    let name_bytes = names.iter().map(|name| name.len()).sum::<usize>();
    let mut material = [1_u32.to_le_bytes(), 6_u32.to_le_bytes()].concat();
    material.extend_from_slice(b"a.json");
    material.extend_from_slice(&0_u32.to_le_bytes());
    let clip_table = [
        2_u32.to_le_bytes(), // Two Image occurrences.
        (-7_i32).to_le_bytes(),
        2_u32.to_le_bytes(),
        7_u32.to_le_bytes(),
        0.5_f32.to_le_bytes(),
        1_u32.to_le_bytes(),
        0_u32.to_le_bytes(),
        256_u32.to_le_bytes(),
        0.5_f32.to_le_bytes(),
        1_u32.to_le_bytes(),
        0_u32.to_le_bytes(),
        5_i32.to_le_bytes(),
        2_u32.to_le_bytes(),
        7_u32.to_le_bytes(),
        0.5_f32.to_le_bytes(),
        1_u32.to_le_bytes(),
        0_u32.to_le_bytes(),
        256_u32.to_le_bytes(),
        0.5_f32.to_le_bytes(),
        1_u32.to_le_bytes(),
        0_u32.to_le_bytes(),
    ]
    .concat();
    assert_eq!(
        plan.encoded_bytes(),
        expected.len() + 4 + 2 * (36 + name_bytes) + material.len() + clip_table.len()
    );
    assert_eq!(
        plan.native_mesh_bytes(),
        3 * 64
            + 2 * (512 + 2 * NAME.len() + 4 * 128 + 6 * 2 + 256 + 2 * name_bytes)
            + 8 * (material.len() + 2 * 2 * 16),
    );
    let mut expected = expected.to_vec();
    expected[4] = 17;
    expected[6] |= 26;
    expected[8..16].copy_from_slice(&(plan.encoded_bytes() as u64).to_le_bytes());
    let mut models = 2_u32.to_le_bytes().to_vec();
    for slot in [0_u32, 2] {
        for word in [
            slot,
            0,
            0,
            0,
            0,
            0,
            names[0].len() as u32,
            names[1].len() as u32,
            names[2].len() as u32,
        ] {
            models.extend_from_slice(&word.to_le_bytes());
        }
        for name in names {
            models.extend_from_slice(name.as_bytes());
        }
    }
    models.extend_from_slice(&material);
    expected.splice(68..68, models);
    expected.extend_from_slice(&clip_table);
    assert_eq!(plan.encode(&cancel).unwrap(), expected);
}

#[test]
fn rejects_foreign_same_shape_mesh_and_observes_cancellation() {
    let fixture = Fixture::new();
    let objects = json!([{"id": 5, "image": "models/card.json"}]);
    let graph = fixture.graph(objects.clone());
    let foreign = fixture.graph(objects);
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    assert!(matches!(
        prepare_mesh_packet(&foreign, &evaluator, &cancel),
        Err(MeshPacketError::WrongLayout { slot: 0 })
    ));
    let plan = prepare_mesh_packet(&graph, &evaluator, &cancel).unwrap();
    cancel.store(true, Ordering::Relaxed);
    assert!(matches!(
        plan.encode(&cancel),
        Err(MeshPacketError::Cancelled)
    ));
    assert!(matches!(
        prepare_mesh_packet(&graph, &evaluator, &cancel),
        Err(MeshPacketError::Cancelled)
    ));
}

#[test]
fn transports_scene_order_even_without_puppet_geometry() {
    let fixture = Fixture::new();
    let graph = fixture.graph(json!([
        {"id": 5, "text": "label", "dependencies": [7], "parent": 6},
        {"id": 6},
        {"id": 7},
    ]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let plan = prepare_mesh_packet(&graph, &evaluator, &cancel).unwrap();
    let packet = plan.encode(&cancel).unwrap();
    assert_eq!(&packet[..8], b"LWMP\x02\x00\x00\x00");
    assert_eq!(u32::from_le_bytes(packet[24..28].try_into().unwrap()), 0);
    assert_eq!(u32::from_le_bytes(packet[28..32].try_into().unwrap()), 3);
    let words: Vec<_> = packet[32..]
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    // Authored IDs, creation slots, then each object's dependency count and slots.
    assert_eq!(words, [5, 6, 7, 2, 1, 0, 1, 2, 0, 0]);
}

#[test]
fn transports_separate_render_ranks_when_the_parent_depends_on_its_child() {
    let fixture = Fixture::new();
    let graph = fixture.graph(json!([
        {"id":1111,"dependencies":[411]},
        {"id":411,"parent":1111}
    ]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let packet = prepare_mesh_packet(&graph, &evaluator, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    assert_eq!(&packet[..8], b"LWMP\x02\x00\x00\x10");
    let words: Vec<_> = packet[32..]
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    assert_eq!(words, [1111, 411, 0, 1, 1, 0, 1, 1, 0]);
}

#[test]
fn transports_particle_sheet_by_authored_slot() {
    use wallpaperengine_scene::{
        evaluation::{MeshPacketError, prepare_scene_asset_packet},
        input::{ParticleSheet, TexSpritesheet},
    };

    let fixture = Fixture::new();
    fixture.put("child.json", json!({}));
    let graph = fixture.graph(json!([
        {"id": 5},
        {"id": 7, "particle": {"children": [
            {"type": "event", "name": "child.json"},
            {"type": "eventdeath", "name": "child.json"}
        ]}},
    ]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let grid = TexSpritesheet {
        cols: 2,
        rows: 3,
        frames: 6,
        duration: 1.25,
    };
    let mut sheets = [
        ParticleSheet {
            slot: 1,
            children: vec![],
            grid,
            format: None,
        },
        ParticleSheet {
            slot: 1,
            children: vec![1],
            grid,
            format: None,
        },
    ];
    let packet = prepare_scene_asset_packet(&graph, &evaluator, &sheets, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    assert_eq!(&packet[4..8], [2, 0, 5, 0]);
    let words: Vec<_> = packet[56..]
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    assert_eq!(
        words,
        [
            1,
            1,
            2,
            3,
            6,
            1.25_f32.to_bits(),
            1,
            1,
            1,
            1,
            2,
            3,
            6,
            1.25_f32.to_bits()
        ]
    );
    sheets[1].children[0] = 0;
    assert!(matches!(
        prepare_scene_asset_packet(&graph, &evaluator, &sheets, &cancel),
        Err(MeshPacketError::InvalidParticleSheet { slot: 1 })
    ));
}

#[test]
fn transports_effect_once_with_ordered_fbos_passes_and_binds() {
    let fixture = Fixture::new();
    fixture.put("model.json", json!({"material": "a.json"}));
    fixture.put(
        "effect.json",
        json!({
            "name": "capture",
            "dependencies": ["other"],
            "fbos": [{"name": "history", "scale": 0.5, "unique": true}],
            "passes": [
                {"material": "a.json", "target": "history", "bind": [
                    {"index": -1, "name": "previous"}, {"index": 2, "name": "input"}
                ]},
                {"command": "copy", "source": "history", "target": ""},
                {"command": "swap", "source": "left", "target": "right"},
            ]
        }),
    );
    let graph = fixture.graph(json!([
        {"id": 1, "image": "model.json", "effects": [{"file": "effect.json"}]},
        {"id": 2, "image": "model.json", "effects": [{"file": "effect.json"}]},
    ]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let packet = prepare_mesh_packet(&graph, &evaluator, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    assert_eq!(packet[6], 8 | 16 | 32);

    let mut expected = Vec::new();
    for bytes in [
        &1_u32.to_le_bytes()[..],
        &11_u32.to_le_bytes(),
        b"effect.json",
        &7_u32.to_le_bytes(),
        b"capture",
        &[0; 12],
        &1_u32.to_le_bytes(),
        &5_u32.to_le_bytes(),
        b"other",
        &1_u32.to_le_bytes(),
        &7_u32.to_le_bytes(),
        b"history",
        &8_u32.to_le_bytes(),
        b"rgba8888",
        &0.5_f32.to_le_bytes(),
        &1_u32.to_le_bytes(),
        &3_u32.to_le_bytes(),
        &20_u32.to_le_bytes(),
        &6_u32.to_le_bytes(),
        b"a.json",
        &7_u32.to_le_bytes(),
        b"history",
        &2_u32.to_le_bytes(),
        &(-1_i32).to_le_bytes(),
        &8_u32.to_le_bytes(),
        b"previous",
        &2_u32.to_le_bytes(),
        &5_u32.to_le_bytes(),
        b"input",
        &25_u32.to_le_bytes(),
        &7_u32.to_le_bytes(),
        b"history",
        &[0; 8],
        &26_u32.to_le_bytes(),
        &4_u32.to_le_bytes(),
        b"left",
        &5_u32.to_le_bytes(),
        b"right",
        &[0; 4],
    ] {
        expected.extend_from_slice(bytes);
    }
    assert!(packet.ends_with(&expected));
}

#[test]
fn transports_alpha_to_coverage_in_particle_material() {
    let fixture = Fixture::new();
    fixture.put(
        "a.json",
        json!({"passes": [{"shader": "test", "blending": "alphatocoverage"}]}),
    );
    let graph = fixture.graph(json!([{"id": 1, "particle": {"material": "a.json"}}]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let packet = prepare_mesh_packet(&graph, &evaluator, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    let mut expected = Vec::new();
    for bytes in [
        &1_u32.to_le_bytes()[..],
        &6_u32.to_le_bytes(),
        b"a.json",
        &1_u32.to_le_bytes(),
        &3_u32.to_le_bytes(),
        &4_u32.to_le_bytes(),
        b"test",
        &[0; 16],
    ] {
        expected.extend_from_slice(bytes);
    }
    assert!(packet.ends_with(&expected), "material mode must be 3");
}

#[test]
fn transports_material_constants_as_typed_settings() {
    let fixture = Fixture::new();
    fixture.put("model.json", json!({"material": "a.json"}));
    fixture.put(
        "a.json",
        json!({"passes": [{
            "shader": "test", "constantshadervalues": {
                "factor": {"value": "0.5", "user": "amount", "animation": {"options": {
                    "fps": 24, "length": 10, "mode": "loop", "name": "pulse"
                }}}
            }
        }]}),
    );
    let graph = fixture.graph(json!([{"id": 1, "image": "model.json"}]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let packet = prepare_mesh_packet(&graph, &evaluator, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    let mut constants = Vec::new();
    for bytes in [
        &1_u32.to_le_bytes()[..],
        &6_u32.to_le_bytes(),
        b"factor",
        &147_u32.to_le_bytes(),
        &0.5_f32.to_le_bytes(),
        &6_u32.to_le_bytes(),
        b"amount",
        &24_u32.to_le_bytes(),
        &10_u32.to_le_bytes(),
        &1_u32.to_le_bytes(),
        &5_u32.to_le_bytes(),
        b"pulse",
        &[0; 12],
    ] {
        constants.extend_from_slice(bytes);
    }
    assert_eq!(&packet[4..6], &4_u16.to_le_bytes());
    assert!(packet.ends_with(&constants));
}

#[test]
fn transports_scene_effect_overrides_as_typed_settings() {
    use wallpaperengine_scene::{
        evaluation::prepare_project_asset_packet,
        input::{ProjectKind, ProjectMetadata},
    };
    let fixture = Fixture::new();
    fixture.put("model.json", json!({"material": "a.json"}));
    fixture.put("effect.json", json!({"passes":[{"material":"a.json"}]}));
    let graph = fixture.graph(json!([{
        "id": 1, "image": "model.json",
        "animationlayers": [{"id": 42, "animation": 13, "additive": true}],
        "instance": {"textures": [null, "instance-texture"]},
        "effects": [{
            "file":"effect.json", "passes":[{"id": 0, "constantshadervalues": {
                "factor": {"value": 0.5, "animation": {"options": {
                    "fps": 24, "length": 10, "mode": "loop", "name": "pulse"
                }}}
            }}]
        }]
    }, {
        "id": 2, "sound": ["first.wav", "second.wav"],
        "playbackmode": "single", "startsilent": true
    }, {
        "id": 3, "particle": {
            "emitter":[{"name":"boxrandom","id":47,"rate":9}],
            "renderer":[{"name":"ropetrail", "uvsmoothing":false,"fadealpha":true}],
            "initializer":[{"name":"lifetimerandom","min":0.5}],
            "operator":[{"name":"movement","drag":0.25}],
            "controlpoint":[{"id":37,"flags":8,"offset":"5 6 7","locktopointer":true}],
            "children":[{"type":"eventspawn","name":"missing.json","maxcount":5}]
        },
        "instanceoverride": {"alpha": 0.5},
        "parallaxDepth": "1 2"
    }]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let project = ProjectMetadata {
        kind: ProjectKind::Scene,
        title: "Scene".into(),
        file: "scene.json".into(),
        workshop_id: None,
        supports_audio_processing: false,
        properties: Vec::new(),
    };
    let packet = prepare_project_asset_packet(&graph, &evaluator, &[], &project, &cancel)
        .unwrap()
        .encode(&cancel)
        .unwrap();
    assert_eq!(&packet[4..6], &14_u16.to_le_bytes());
    assert!(!packet.windows(10).any(|bytes| bytes == b"\"particle\""));
    assert!(!packet.windows(10).any(|bytes| bytes == b"\"children\""));
    for key in [b"\"initializer\"".as_slice(), b"\"operator\"".as_slice()] {
        assert!(!packet.windows(key.len()).any(|bytes| bytes == key));
    }
    assert!(!packet.windows(10).any(|bytes| bytes == b"\"renderer\""));
    assert!(!packet.windows(14).any(|bytes| bytes == b"\"controlpoint\""));
    let point = [
        37_u32,
        8,
        5.0_f32.to_bits(),
        6.0_f32.to_bits(),
        7.0_f32.to_bits(),
        1,
        0,
    ]
    .map(u32::to_le_bytes)
    .concat();
    assert!(packet.windows(point.len()).any(|bytes| bytes == point));
    assert!(!packet.windows(9).any(|bytes| bytes == b"\"emitter\""));
    assert!(
        packet
            .windows(17)
            .any(|bytes| bytes == b"\x2f\0\0\0\x09\0\0\0boxrandom")
    );
    assert!(
        !packet
            .windows(18)
            .any(|bytes| bytes == b"\"instanceoverride\"")
    );
    assert!(
        !packet
            .windows(17)
            .any(|bytes| bytes == b"\"animationlayers\"")
    );
    assert!(!packet.windows(10).any(|bytes| bytes == b"\"instance\""));
    assert!(!packet.windows(7).any(|bytes| bytes == b"\"sound\""));
    let mut sound = Vec::new();
    for bytes in [
        &1_u32.to_le_bytes()[..],
        &3_u32.to_le_bytes(),
        &6_u32.to_le_bytes(),
        b"single",
        &2_u32.to_le_bytes(),
        &9_u32.to_le_bytes(),
        b"first.wav",
        &10_u32.to_le_bytes(),
        b"second.wav",
    ] {
        sound.extend_from_slice(bytes);
    }
    assert!(packet.windows(sound.len()).any(|bytes| bytes == sound));
    assert!(
        !packet
            .windows(20)
            .any(|bytes| bytes == b"constantshadervalues")
    );
    let mut constant = 6_u32.to_le_bytes().to_vec();
    constant.extend_from_slice(b"factor");
    for value in [131, 0.5_f32.to_bits(), 24, 10, 1, 5] {
        constant.extend_from_slice(&value.to_le_bytes());
    }
    constant.extend_from_slice(b"pulse");
    assert!(
        packet
            .windows(constant.len())
            .any(|bytes| bytes == constant)
    );
}

#[test]
fn transports_project_defaults_without_reopening_the_metadata() {
    use wallpaperengine_scene::{
        evaluation::prepare_project_asset_packet,
        input::{
            ComboOption, ComboValue, ProjectKind, ProjectMetadata, PropertyDefinition, PropertyKind,
        },
    };
    let fixture = Fixture::new();
    let graph = fixture.graph(json!([{
        "id": 1, "name": "group", "origin": {
            "value": "1 2 3",
            "animation": {"options": {
                "fps": 24, "length": 5, "mode": "mirror", "startpaused": true,
                "events": [{"frame": 1, "name": "cue", "payload": {"number": 42}}]
            }}
        }, "visible": true,
        "solid": true, "extension": {"unknown": 7}
    }, {
        "id": 2, "text": "YYYY MM DD", "font": "fonts/example.ttf",
        "pointsize": 16, "alpha": {"value": 1, "user": "combo"}
    }]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let mut project = ProjectMetadata {
        kind: ProjectKind::Scene,
        title: "Scene".into(),
        file: "scene.json".into(),
        workshop_id: Some("".into()),
        supports_audio_processing: true,
        properties: vec![PropertyDefinition {
            name: "combo".into(),
            text: "".into(),
            kind: PropertyKind::Combo {
                options: vec![ComboOption {
                    value: ComboValue::Unsigned(1),
                    key: "1".into(),
                    label: "number".into(),
                }],
                initial: ComboValue::String("1".into()),
                selected: Some(0),
            },
        }],
    };
    let plan = prepare_project_asset_packet(&graph, &evaluator, &[], &project, &cancel).unwrap();
    let packet = plan.encode(&cancel).unwrap();
    assert_eq!(&packet[4..6], &14_u16.to_le_bytes());
    assert_eq!(&packet[6..8], &(64_u16 | 128 | 512 | 1024).to_le_bytes());
    let mut expected = Vec::new();
    for bytes in [
        &3_u32.to_le_bytes()[..],
        &5_u32.to_le_bytes(),
        b"Scene",
        &10_u32.to_le_bytes(),
        b"scene.json",
        &0_u32.to_le_bytes(),
        &1_u32.to_le_bytes(),
        &5_u32.to_le_bytes(),
        b"combo",
        &0_u32.to_le_bytes(),
        &3_u32.to_le_bytes(),
        &1_u32.to_le_bytes(),
        b"1",
        &0_u32.to_le_bytes(),
        &1_u32.to_le_bytes(),
        b"1",
        &1_u32.to_le_bytes(),
        &1_u32.to_le_bytes(),
        b"1",
        &2_u32.to_le_bytes(),
        &1_u64.to_le_bytes(),
        &6_u32.to_le_bytes(),
        b"number",
    ] {
        expected.extend_from_slice(bytes);
    }
    assert_eq!(&packet[56..56 + expected.len()], expected);
    let settings = &packet[56 + expected.len()..];
    let word = |offset| u32::from_le_bytes(settings[offset..offset + 4].try_into().unwrap());
    assert_eq!(word(20), 1.0_f32.to_bits()); // Camera eye.z.
    assert_eq!(word(36), 2); // Auto projection.
    assert_eq!(word(80), 5); // Clear defaults to a vec3.
    assert_eq!(word(84), 1.0_f32.to_bits());
    let event = br#"{"frame":1,"name":"cue","payload":{"number":42}}"#;
    let mut timeline = [24_u32, 5, 22, 0, 0, 0, 1, 1, event.len() as u32]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    timeline.extend_from_slice(event);
    timeline.extend_from_slice(&0_u32.to_le_bytes());
    assert!(
        packet
            .windows(timeline.len())
            .any(|bytes| bytes == timeline)
    );
    assert!(!packet.windows(9).any(|bytes| bytes == b"\"options\""));
    let authored = br#"{"extension":{"unknown":7},"solid":true,"visible":true}"#;
    assert!(
        !packet
            .windows(authored.len())
            .any(|bytes| bytes == authored)
    );
    let mut text_record = Vec::new();
    text_record.extend_from_slice(&7_u32.to_le_bytes());
    text_record.extend_from_slice(&10_u32.to_le_bytes());
    text_record.extend_from_slice(b"YYYY MM DD");
    assert!(
        packet
            .windows(text_record.len())
            .any(|bytes| bytes == text_record)
    );
    assert!(!packet.windows(6).any(|bytes| bytes == b"\"text\""));
    assert_eq!(&packet[packet.len() - 4..], &[0; 4]);
    // A texture table can exceed the 32 MiB limit of a metadata-only packet.
    use wallpaperengine_scene::input::{
        Tex, TexContainer, TexEmbeddedFormat, TexMipmap, TextureFormat,
    };
    let textures = std::collections::BTreeMap::from([(
        "large".into(),
        Tex {
            format: TextureFormat::Argb8888,
            flags: 0,
            container: TexContainer::B1,
            embedded_format: TexEmbeddedFormat::Unknown,
            video_flag: false,
            deferred_image_decode: false,
            texture_width: 4096,
            texture_height: 2049,
            width: 4096,
            height: 2049,
            images: vec![vec![
                TexMipmap {
                    width: 4096,
                    height: 2049,
                    data: vec![0; 4096 * 2049 * 4],
                    decoded_size: None,
                    json: String::new(),
                },
                TexMipmap {
                    width: 1,
                    height: 1,
                    data: vec![1, 2, 3, 4],
                    decoded_size: None,
                    json: String::new(),
                },
            ]],
            animation: None,
        },
    )]);
    let formats = std::collections::BTreeMap::from([("file".into(), TextureFormat::Unknown)]);
    let plan = prepare_project_asset_packet(&graph, &evaluator, &[], &project, &cancel)
        .unwrap()
        .with_native_upload_formats(&formats, &cancel)
        .unwrap()
        .with_image_textures(&textures, &cancel)
        .unwrap();
    let large_packet = plan.encode(&cancel).unwrap();
    assert_eq!(
        u16::from_le_bytes(large_packet[6..8].try_into().unwrap()),
        64 | 128 | 256 | 512 | 1024 | 2048
    );
    assert!(large_packet.len() > 32 << 20);
    assert!(large_packet.ends_with(&[
        1, 2, 3, 4, // final staged mip
        1, 0, 0, 0, // format row count
        4, 0, 0, 0, b'f', b'i', b'l', b'e', // name
        255, 255, 255, 255, // Unknown
    ]));
    project.file = "unrelated.json".into();
    assert!(matches!(
        prepare_project_asset_packet(&graph, &evaluator, &[], &project, &cancel),
        Err(MeshPacketError::InvalidProject)
    ));
}
