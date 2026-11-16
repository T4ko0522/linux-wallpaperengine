use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use wallpaperengine_scene::{
    image_plan::{ImagePassKind, plan_image_passes, prepare_image_shader_timelines},
    input::{
        AssetName, InputLimits, MdlLimits, ReadBudget, ResolveLimits, SceneAssetGraph,
        SceneAssetSources, load_scene_assets,
    },
};

struct TemporaryProject(PathBuf);

impl TemporaryProject {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "lwe-image-plan-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

#[test]
fn linked_shader_constants_resolve_in_the_effective_pass_only() {
    let fixture = TemporaryProject::new();
    let files = [
        (
            "scene.json",
            r#"{"camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},"general":{},
          "objects":[{"id":7,"image":"model.json","effects":[{"file":"effect.json","passes":[
            {"constantshadervalues":{"clock":0.5}}]}]}]}"#,
        ),
        ("model.json", r#"{"material":"material.json"}"#),
        (
            "effect.json",
            r#"{"passes":[{"material":"material.json"}]}"#,
        ),
        (
            "material.json",
            r#"{"passes":[{"shader":"fx","constantshadervalues":{
          "clock":{"value":0.5,"animation":{"options":{"fps":10,"length":10,
            "mode":"single","children":[{"key":"tint"}]}}},
          "tint":{"value":0.2,"animation":{"c0":[{"frame":0,"value":0.2},{"frame":10,"value":0.8}],
            "options":{"fps":10,"length":10,"mode":"single","parent":{"key":"clock"}}}
          }
        }}]}"#,
        ),
    ];
    for (name, contents) in files {
        fs::write(fixture.0.join(name), contents).unwrap();
    }
    let graph = resolve(&fixture.0);
    let cancel = AtomicBool::new(false);
    let plan = plan_image_passes(&graph, 0, &[true], 4, &cancel).unwrap();
    let budget = ReadBudget::new(0, &cancel);
    let tracks = prepare_image_shader_timelines(&plan, 2, &budget).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].pass.to_string(), "base/0");
    assert!(!tracks[0].starts_paused());
    assert_eq!(tracks[0].sample(0.5).unwrap(), [0.5, 0.2, 0.2, 0.2]);
}

#[test]
fn shader_loop_restarts_at_the_rounded_event_boundary() {
    let fixture = TemporaryProject::new();
    for (name, content) in [
        (
            "scene.json",
            r#"{"camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},"general":{},"objects":[{"id":7,"image":"model.json"}]}"#,
        ),
        ("model.json", r#"{"material":"base.json"}"#),
        (
            "base.json",
            r#"{"passes":[{"shader":"base","constantshadervalues":{"gain":{"value":0.25,"animation":{
            "c0":[{"frame":0,"value":0.25},{"frame":17,"value":0.75}],
            "options":{"fps":30,"length":17,"mode":"loop","events":[{"frame":0,"name":"restart"}]}
        }}}}]}"#,
        ),
    ] {
        fs::write(fixture.0.join(name), content).unwrap();
    }
    let graph = resolve(&fixture.0);
    let cancel = AtomicBool::new(false);
    let plan = plan_image_passes(&graph, 0, &[], 4, &cancel).unwrap();
    let tracks = prepare_image_shader_timelines(&plan, 2, &ReadBudget::new(0, &cancel)).unwrap();
    let cue = (17.0_f64 / 30.0) as f32;
    assert!(tracks[0].sample(f32::from_bits(cue.to_bits() - 1)).unwrap()[0] > 0.74);
    assert_eq!(tracks[0].sample(cue).unwrap()[0], 0.25);
}

#[test]
fn shader_timelines_use_the_winning_pass_constant_and_preserve_sparse_channels() {
    let fixture = TemporaryProject::new();
    let files = [
        (
            "scene.json",
            r#"{"camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},"general":{},
          "objects":[
            {"id":7,"image":"model.json","effects":[{"file":"fx.json","passes":[
              {"id":0,"constantshadervalues":{"tint":"1 1 1"}}]}]},
            {"id":8,"image":"model.json","effects":[{"file":"fx.json"}]}]}"#,
        ),
        ("model.json", r#"{"material":"base.json"}"#),
        ("base.json", r#"{"passes":[{"shader":"base"}]}"#),
        ("fx.json", r#"{"passes":[{"material":"fx-material.json"}]}"#),
        (
            "fx-material.json",
            r#"{"passes":[{"shader":"fx","constantshadervalues":{
          "tint":{"value":"0.1 0.2 0.3","animation":{"c1":[{"frame":0,"value":0.4},
          {"frame":10,"value":0.8}],"options":{"fps":10,"length":10,"mode":"single"}}}
        }}]}"#,
        ),
    ];
    for (name, contents) in files {
        fs::write(fixture.0.join(name), contents).unwrap();
    }
    let graph = resolve(&fixture.0);
    let cancel = AtomicBool::new(false);
    let static_override = plan_image_passes(&graph, 0, &[true], 4, &cancel).unwrap();
    let animated = plan_image_passes(&graph, 1, &[true], 4, &cancel).unwrap();
    let budget = ReadBudget::new(0, &cancel);
    assert!(
        prepare_image_shader_timelines(&static_override, 0, &budget)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        prepare_image_shader_timelines(&animated, 1, &budget).unwrap_err(),
        wallpaperengine_scene::evaluation::TimelineError::LimitExceeded
    );
    let bindings = prepare_image_shader_timelines(&animated, 4, &budget).unwrap();
    assert_eq!(bindings.len(), 1);
    let binding = &bindings[0];
    assert_eq!(binding.pass.to_string(), "effect/0/0/material/0");
    assert_eq!(binding.name, "tint");
    for (time, expected) in [(0.0, 0.4_f32), (0.5, 0.6), (1.0, 0.8)] {
        assert_eq!(binding.sample(time).unwrap(), [0.1, expected, 0.3, 0.0]);
    }
}

impl Drop for TemporaryProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn resolve(path: &Path) -> SceneAssetGraph {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1 << 20, &cancel);
    let input = InputLimits {
        max_entries: 10_000,
        max_string_bytes: 4096,
        max_table_bytes: 1 << 20,
        max_index_bytes: 1 << 20,
        max_asset_bytes: 1 << 20,
    };
    let mut sources = SceneAssetSources::open(path, path, None, input, &mut budget).unwrap();
    load_scene_assets(
        &mut sources,
        AssetName::new("scene.json").unwrap(),
        ResolveLimits {
            input,
            mdl: MdlLimits::default(),
            max_json_bytes: 1 << 20,
            max_mdl_output_bytes: 1 << 20,
            max_documents: 32,
            max_references: 64,
        },
        &mut budget,
    )
    .unwrap()
}

#[test]
fn puppet_effect_fixture_keeps_material_passes_in_native_order() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/rewrite/fixtures/puppet-effects");
    let graph = resolve(&fixture);
    let cancel = AtomicBool::new(false);
    let plan = plan_image_passes(&graph, 0, &[true], 16, &cancel).unwrap();
    assert_eq!(plan.object_id, 1);
    assert_eq!(
        plan.passes
            .iter()
            .map(|pass| pass.id.to_string())
            .collect::<Vec<_>>(),
        ["base/0", "effect/0/0/material/0"],
    );
    let ImagePassKind::Material { material: base, .. } = plan.passes[0].kind else {
        panic!("the first pass must draw the image's material");
    };
    let ImagePassKind::Material {
        material: effect, ..
    } = plan.passes[1].kind
    else {
        panic!("the second pass must draw the mirror effect's material");
    };
    assert_eq!(base.textures.get(&0).map(String::as_str), Some("stripes"));
    assert_eq!(effect.combos.get("MIRROR"), Some(&1));
}

#[test]
fn copy_and_material_passes_preserve_effect_slots_routes_and_overrides() {
    let fixture = TemporaryProject::new();
    let files = [
        (
            "scene.json",
            r#"{
            "camera":{"center":"0 0 0","eye":"0 0 1","up":"0 1 0"},
            "general":{},
            "objects":[
                {"id":9,"image":"model.json","instance":{"textures":["candidate","extra"]},
                 "effects":[{"file":"effect.json"},{"file":"empty.json"},
                             {"file":"effect.json","passes":[{"id":41},{"id":42}]}]},
                {"id":10,"image":"model.json"}
            ]}"#,
        ),
        (
            "model.json",
            r#"{"material":"base.json","passthrough":true}"#,
        ),
        (
            "base.json",
            r#"{"passes":[{"shader":"base","textures":["asset"]}]}"#,
        ),
        ("fx.json", r#"{"passes":[{"shader":"a"},{"shader":"b"}]}"#),
        ("empty.json", r#"{"passes":[],"fbos":[{"name":"empty"}]}"#),
        (
            "effect.json",
            r#"{
            "fbos":[{"name":"local","scale":0.5}],
            "passes":[{"command":"copy","source":"previous","target":"local"},
                {"material":"fx.json","target":"local","bind":[{"index":1,"name":"local"}]},
                {"command":"swap","source":"previous","target":"local"},
                {"material":"base.json"}]
        }"#,
        ),
    ];
    for (name, data) in files {
        fs::write(fixture.0.join(name), data).unwrap();
    }
    let graph = resolve(&fixture.0);
    let cancel = AtomicBool::new(false);
    let plan = plan_image_passes(&graph, 0, &[false, true, true], 5, &cancel).unwrap();
    let with_middle_effect = plan_image_passes(&graph, 0, &[true, true, true], 9, &cancel).unwrap();
    assert_eq!(with_middle_effect.effect_groups[0].pass_range, 1..5);
    assert_eq!(with_middle_effect.effect_groups[2].pass_range, 5..9);
    assert_eq!(with_middle_effect.passes[1].target, Some("local"));
    assert_eq!(with_middle_effect.passes[5].target, Some("local"));
    assert_eq!(with_middle_effect.passes[8].target, None);
    assert_eq!(plan.passes[4].target, None);
    assert!(plan.renderable);
    assert_eq!(
        plan.passes
            .iter()
            .map(|pass| pass.id.to_string())
            .collect::<Vec<_>>(),
        [
            "base/0",
            "effect/2/0/copy",
            "effect/2/1/material/0",
            "effect/2/1/material/1",
            "effect/2/3/material/0"
        ]
    );
    assert_eq!(
        plan.passes[0].kind.material_texture(0, false),
        Some("asset")
    );
    assert_eq!(
        plan.passes[0].kind.material_texture(1, false),
        Some("extra")
    );
    assert_eq!(plan.passes[4].kind.material_texture(1, false), None);
    assert!(matches!(
        plan.passes[1].kind,
        ImagePassKind::Copy { source: "previous" }
    ));
    assert_eq!(plan.passes[1].target, Some("local"));
    assert!(plan.passes[1].binds.is_none());
    for (pass, expected) in plan.passes[2..].iter().zip([41, 41, 42]) {
        let ImagePassKind::Material {
            effect_override: Some(values),
            ..
        } = pass.kind
        else {
            panic!("effect material must borrow its authored override");
        };
        assert_eq!(values.id, expected);
    }
    assert_eq!(plan.passes[2].binds.unwrap()[&1], "local");
    assert_eq!(plan.effect_groups[0].effect_index, 1);
    assert_eq!(plan.effect_groups[0].pass_range, 1..1);
    assert_eq!(plan.effect_groups[0].fbos[0].name, "empty");
    assert_eq!(plan.effect_groups[1].pass_range, 1..5);
    assert_eq!(plan.effect_groups[1].fbos[0].name, "local");
    assert_eq!(plan.effect_groups[1].fbos[0].scale, 0.5);

    use wallpaperengine_scene::image_plan::ImagePlanError;
    assert_eq!(
        plan_image_passes(&graph, 0, &[false, true, true], 4, &cancel).unwrap_err(),
        ImagePlanError::LimitExceeded,
    );
    assert_eq!(
        plan_image_passes(&graph, 0, &[false], 5, &cancel).unwrap_err(),
        ImagePlanError::EffectVisibilityCount,
    );
    let passthrough = plan_image_passes(&graph, 1, &[], 0, &cancel).unwrap();
    assert!(!passthrough.renderable);
    assert!(passthrough.passes.is_empty());
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        plan_image_passes(&graph, 0, &[false, true, true], 5, &cancel).unwrap_err(),
        ImagePlanError::Cancelled,
    );
}
