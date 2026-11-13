use legacy_scene::raw;
use std::{
    collections::BTreeMap,
    mem::{align_of, offset_of, size_of, size_of_val},
    path::PathBuf,
    process::Command,
};
#[test]
fn rust_layout_matches_the_c_header() {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let executable = std::env::temp_dir().join(format!("lwe-layout-{}", std::process::id()));
    let compiler = std::env::var_os("CC").unwrap_or_else(|| "cc".into());
    let output = Command::new(compiler)
        .arg("-std=c11")
        .arg("-Werror")
        .arg("-I")
        .arg(directory.join("../../include"))
        .arg(directory.join("tests/layout.c"))
        .arg("-o")
        .arg(&executable)
        .output()
        .expect("C compiler required for the ABI layout test");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = Command::new(&executable)
        .output()
        .expect("run C layout oracle");
    std::fs::remove_file(&executable).unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let mut expected = BTreeMap::new();
    for line in text.lines() {
        let words: Vec<_> = line.split_whitespace().collect();
        for pair in words[1..].chunks_exact(2) {
            expected.insert(
                format!("{} {}", words[0], pair[0]),
                pair[1].parse::<usize>().unwrap(),
            );
        }
    }
    let mut actual = BTreeMap::new();
    macro_rules! layout {
    ($rust:ident, $c:literal, {$($field:ident: $kind:ty),* $(,)?}) => {{
        actual.insert(concat!($c, " size").to_owned(), size_of::<raw::$rust>());
        actual.insert(concat!($c, " align").to_owned(), align_of::<raw::$rust>());
        // All these ABI fields are integers/floats, raw pointers or nullable
        // function pointers; zero is valid and is never passed to native code.
        let value: raw::$rust = unsafe { std::mem::zeroed() };
        $(
            let _: &$kind = &value.$field;
            actual.insert(concat!($c, ".", stringify!($field), " offset").to_owned(), offset_of!(raw::$rust, $field));
            actual.insert(concat!($c, ".", stringify!($field), " size").to_owned(), size_of_val(&value.$field));
        )*
    }};
}
    layout!(EvaluatorOptions, "lwe_scene_evaluator_v1", {
        struct_size: u32, abi_version: u32, generation: u64,
        asset_layout: *const u8, asset_layout_size: usize,
        evaluate: Option<raw::EvaluateCallback>, userdata: *mut std::ffi::c_void,
    });
    actual.insert(
        "LWE_SCENE_EVALUATOR_VERSION value".to_owned(),
        raw::EVALUATOR_VERSION as usize,
    );
    let _: unsafe extern "C" fn(*mut raw::Scene, *const raw::EvaluatorOptions) -> i32 =
        raw::lwe_scene_set_evaluator_v1;
    layout!(AudioSpec, "lwe_scene_audio_spec", {
        struct_size: u32, format: u32, sample_rate: u32, channels: u32, frames: u32,
    });
    layout!(AudioBridge, "lwe_scene_audio_bridge", {
        struct_size: u32, abi_version: u32, context: *mut std::ffi::c_void,
        retain: Option<unsafe extern "C" fn(*mut std::ffi::c_void)>,
        release: Option<unsafe extern "C" fn(*mut std::ffi::c_void)>,
        open_paused: Option<unsafe extern "C" fn(*mut std::ffi::c_void, *const raw::AudioSpec, Option<raw::AudioCallback>, *mut std::ffi::c_void, *mut *mut std::ffi::c_void, *mut raw::AudioSpec) -> i32>,
        start: Option<unsafe extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) -> i32>,
        close_and_quiesce: Option<unsafe extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) -> i32>,
    });
    actual.insert(
        "LWE_SCENE_AUDIO_BRIDGE_VERSION value".to_owned(),
        raw::AUDIO_BRIDGE_VERSION as usize,
    );
    actual.insert(
        "LWE_SCENE_AUDIO_F32_NATIVE value".to_owned(),
        raw::AUDIO_F32_NATIVE as usize,
    );
    layout!(StringSlice, "lwe_string", {
    data: *const std::ffi::c_char,
    size: usize,
    });
    layout!(Options, "lwe_scene_options", {
    struct_size: u32,
    abi_version: u32,
    generation: u64,
    project_directory: raw::StringSlice,
    assets_directory: raw::StringSlice,
    width: u32,
    height: u32,
    audio_enabled: u32,
    volume: u32,
    initial_time: f32,
    initial_daytime: f32,
    unix_time_ms: i64,
    gl_userdata: *mut std::ffi::c_void,
    get_proc_address: Option<raw::GetProcAddress>,
    });
    layout!(Update, "lwe_scene_update", {
    struct_size: u32,
    generation: u64,
    time: f32,
    delta_time: f32,
    daytime: f32,
    unix_time_ms: i64,
    mouse_x: f32,
    mouse_y: f32,
    mouse_buttons: u32,
    media_available: u32,
    playback_state: u32,
    title: raw::StringSlice,
    artist: raw::StringSlice,
    album: raw::StringSlice,
    artwork_url: raw::StringSlice,
    duration: f64,
    position: f64,
    audio16: [f32; 16],
    audio32: [f32; 32],
    audio64: [f32; 64],
    });
    layout!(Target, "lwe_scene_target", {
    struct_size: u32,
    framebuffer: u32,
    flip_y: u32,
    });
    actual.insert(
        "LWE_SCENE_ABI_VERSION value".to_owned(),
        raw::ABI_VERSION as usize,
    );
    actual.insert("LWE_OK value".to_owned(), raw::OK as usize);
    actual.insert(
        "LWE_INVALID_ARGUMENT value".to_owned(),
        raw::INVALID_ARGUMENT as usize,
    );
    actual.insert(
        "LWE_UNSUPPORTED_VERSION value".to_owned(),
        raw::UNSUPPORTED_VERSION as usize,
    );
    actual.insert(
        "LWE_WRONG_THREAD value".to_owned(),
        raw::WRONG_THREAD as usize,
    );
    actual.insert("LWE_STOPPED value".to_owned(), raw::STOPPED as usize);
    actual.insert("LWE_FAILED value".to_owned(), raw::FAILED as usize);
    actual.insert(
        "LWE_STALE_GENERATION value".to_owned(),
        raw::STALE_GENERATION as usize,
    );
    layout!(PlanProperty, "lwe_plan_property", {
    name: raw::StringSlice,
    value: raw::StringSlice,
        });
    layout!(PlanOptions, "lwe_scene_plan_options", {
    struct_size: u32,
    abi_version: u32,
    generation: u64,
    project_directory: raw::StringSlice,
    assets_directory: raw::StringSlice,
    properties: *const raw::PlanProperty,
    property_count: u32,
        });
    layout!(CompletedProgram, "lwe_completed_program", {
    struct_size: u32,
    program: u32,
    generation: u64,
    share_group: u64,
    pass_id: raw::StringSlice,
    variant_id: raw::StringSlice,
    conversion_json: raw::StringSlice,
    program_reflection_json: raw::StringSlice,
        });
    layout!(AttachOptions, "lwe_scene_attach_options", {
    struct_size: u32,
    abi_version: u32,
    scene: raw::Options,
    share_group: u64,
    program_set: *const raw::ProgramSet,
        });
    actual.insert(
        "LWE_SCENE_PLAN_VERSION value".to_owned(),
        raw::PLAN_VERSION as usize,
    );
    actual.insert(
        "LWE_SCENE_ATTACH_VERSION value".to_owned(),
        raw::ATTACH_VERSION as usize,
    );
    actual.insert(
        "LWE_BUFFER_TOO_SMALL value".to_owned(),
        raw::BUFFER_TOO_SMALL as usize,
    );
    actual.insert(
        "LWE_REPREPARATION_REQUIRED value".to_owned(),
        raw::REPREPARATION_REQUIRED as usize,
    );
    actual.insert(
        "LWE_SCENE_PLAN_MAX_INPUT_BYTES value".to_owned(),
        raw::PLAN_MAX_INPUT_BYTES as usize,
    );
    assert_eq!(actual, expected);
}

#[test]
fn rust_function_signatures_match_the_c_oracle() {
    use std::ffi::{c_char, c_void};
    let _: Option<unsafe extern "C" fn(*mut c_void, *mut f32, u32)> = None::<raw::AudioCallback>;
    let _: unsafe extern "C" fn(
        *mut *mut raw::Plan,
        *const raw::AttachOptions,
        *const raw::AudioBridge,
        *mut *mut raw::Scene,
    ) -> i32 = raw::lwe_scene_attach_managed_audio_v1;
    let _: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void> =
        None::<raw::GetProcAddress>;
    let _: unsafe extern "C" fn(*const raw::Options, *mut *mut raw::Scene) -> i32 =
        raw::lwe_scene_create;
    let _: unsafe extern "C" fn(*mut raw::Scene, *const raw::Update) -> i32 =
        raw::lwe_scene_update_frame;
    let _: unsafe extern "C" fn(*mut raw::Scene, *const raw::Target) -> i32 = raw::lwe_scene_render;
    let _: unsafe extern "C" fn(*mut raw::Scene, u32, u32) -> i32 = raw::lwe_scene_resize;
    let _: unsafe extern "C" fn(*mut raw::Scene, raw::StringSlice, raw::StringSlice) -> i32 =
        raw::lwe_scene_set_property;
    let _: unsafe extern "C" fn(*mut raw::Scene) -> i32 = raw::lwe_scene_stop;
    let _: unsafe extern "C" fn(*mut *mut raw::Scene) -> i32 = raw::lwe_scene_destroy;
    let _: unsafe extern "C" fn(*mut c_char, usize) -> usize = raw::lwe_scene_error;
    let _: unsafe extern "C" fn(*const raw::PlanOptions, *mut *mut raw::Plan) -> i32 =
        raw::lwe_scene_plan_create;
    let _: unsafe extern "C" fn(
        *const raw::PlanOptions,
        *const u8,
        usize,
        *mut *mut raw::Plan,
    ) -> i32 = raw::lwe_scene_plan_create_with_meshes_v1;
    let _: unsafe extern "C" fn(*const raw::Plan, *mut u32) -> i32 = raw::lwe_scene_plan_count;
    let _: unsafe extern "C" fn(*const raw::Plan, u32, *mut c_char, usize, *mut usize) -> i32 =
        raw::lwe_scene_plan_copy_variant;
    let _: unsafe extern "C" fn(*mut *mut raw::Plan) -> i32 = raw::lwe_scene_plan_destroy;
    let _: unsafe extern "C" fn(*const raw::Plan, u32, *mut *mut raw::Conversion) -> i32 =
        raw::lwe_scene_plan_convert;
    let _: unsafe extern "C" fn(*const raw::Conversion, *mut c_char, usize, *mut usize) -> i32 =
        raw::lwe_shader_conversion_copy;
    let _: unsafe extern "C" fn(*mut *mut raw::Conversion) -> i32 =
        raw::lwe_shader_conversion_destroy;
    let _: unsafe extern "C" fn(*mut c_char, usize, *mut usize) -> i32 =
        raw::lwe_shader_compiler_identity;
    let _: unsafe extern "C" fn(
        *const raw::Plan,
        u64,
        *const raw::CompletedProgram,
        u32,
        *mut *mut raw::ProgramSet,
    ) -> i32 = raw::lwe_scene_program_set_prepare;
    let _: unsafe extern "C" fn(*mut *mut raw::ProgramSet) -> i32 =
        raw::lwe_scene_program_set_destroy;
    let _: unsafe extern "C" fn(
        *mut *mut raw::Plan,
        *const raw::AttachOptions,
        *mut *mut raw::Scene,
    ) -> i32 = raw::lwe_scene_attach;
}
