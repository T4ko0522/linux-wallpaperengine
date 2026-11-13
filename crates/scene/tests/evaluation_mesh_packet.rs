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

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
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
        max_mdl_hash_bytes: CARD.len(),
    }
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
    assert_eq!(plan.encoded_bytes(), expected.len());
    assert_eq!(
        plan.native_mesh_bytes(),
        2 * (512 + 2 * NAME.len() + 4 * 128 + 6 * 2),
    );
    assert_eq!(plan.encode(&cancel).unwrap().as_slice(), expected);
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
fn writes_only_the_canonical_header_without_puppet_geometry() {
    let fixture = Fixture::new();
    let graph = fixture.graph(json!([{"id": 5, "text": "label"}]));
    let cancel = AtomicBool::new(false);
    let evaluator = SceneFrameEvaluator::compile(&graph, IDENTITY, limits(), &cancel).unwrap();
    let plan = prepare_mesh_packet(&graph, &evaluator, &cancel).unwrap();
    assert_eq!(plan.encoded_bytes(), 32);
    assert_eq!(plan.native_mesh_bytes(), 0);
    assert_eq!(
        plan.encode(&cancel).unwrap(),
        b"LWMP\x01\x00\x00\x00\x20\x00\x00\x00\x00\x00\x00\x00\x88\x77\x66\x55\x44\x33\x22\x11\x00\x00\x00\x00\x00\x00\x00\x00",
    );
}
