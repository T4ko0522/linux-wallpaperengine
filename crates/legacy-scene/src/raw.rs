//! Direct declarations of `include/wallpaperengine/scene.h`.
//!
//! Every call is unsafe: pointers must be valid for the entire call, handles
//! must be live. Scene calls require their creating thread and original GL
//! context current. CPU plans/conversions/program sets permit concurrent reads;
//! attach/destroy require exclusive access after reads have finished. All live sessions share that context. Strings must satisfy
//! the header's bounds; callbacks must not unwind or reenter. Prefer `Scene`.
//! The `layout` integration test checks every field against the C header.
use std::ffi::{c_char, c_void};

pub const ABI_VERSION: u32 = 1;
pub const OK: i32 = 0;
pub const INVALID_ARGUMENT: i32 = 1;
pub const UNSUPPORTED_VERSION: i32 = 2;
pub const WRONG_THREAD: i32 = 3;
pub const STOPPED: i32 = 4;
pub const FAILED: i32 = 5;
pub const STALE_GENERATION: i32 = 6;

#[repr(C)]
pub struct Scene {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct StringSlice {
    pub data: *const c_char,
    pub size: usize,
}

pub type GetProcAddress = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;

#[repr(C)]
pub struct Options {
    pub struct_size: u32,
    pub abi_version: u32,
    pub generation: u64,
    pub project_directory: StringSlice,
    pub assets_directory: StringSlice,
    pub width: u32,
    pub height: u32,
    pub audio_enabled: u32,
    pub volume: u32,
    pub initial_time: f32,
    pub initial_daytime: f32,
    pub unix_time_ms: i64,
    pub gl_userdata: *mut c_void,
    pub get_proc_address: Option<GetProcAddress>,
}

#[repr(C)]
pub struct Update {
    pub struct_size: u32,
    pub generation: u64,
    pub time: f32,
    pub delta_time: f32,
    pub daytime: f32,
    pub unix_time_ms: i64,
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub mouse_buttons: u32,
    pub media_available: u32,
    pub playback_state: u32,
    pub title: StringSlice,
    pub artist: StringSlice,
    pub album: StringSlice,
    pub artwork_url: StringSlice,
    pub duration: f64,
    pub position: f64,
    pub audio16: [f32; 16],
    pub audio32: [f32; 32],
    pub audio64: [f32; 64],
}

#[repr(C)]
pub struct Target {
    pub struct_size: u32,
    pub framebuffer: u32,
    pub flip_y: u32,
}

pub const EVALUATOR_VERSION: u32 = 1;
pub type EvaluateCallback =
    unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut u8, usize, *mut usize) -> i32;
#[repr(C)]
pub struct EvaluatorOptions {
    pub struct_size: u32,
    pub abi_version: u32,
    pub generation: u64,
    pub asset_layout: *const u8,
    pub asset_layout_size: usize,
    pub evaluate: Option<EvaluateCallback>,
    pub userdata: *mut c_void,
}
unsafe extern "C" {
    pub fn lwe_scene_set_evaluator_v1(scene: *mut Scene, evaluator: *const EvaluatorOptions)
    -> i32;
}

unsafe extern "C" {
    pub fn lwe_scene_create(options: *const Options, out_scene: *mut *mut Scene) -> i32;
    pub fn lwe_scene_update_frame(scene: *mut Scene, update: *const Update) -> i32;
    pub fn lwe_scene_render(scene: *mut Scene, target: *const Target) -> i32;
    pub fn lwe_scene_resize(scene: *mut Scene, width: u32, height: u32) -> i32;
    pub fn lwe_scene_set_property(scene: *mut Scene, name: StringSlice, value: StringSlice) -> i32;
    pub fn lwe_scene_set_audio_gain(
        scene: *mut Scene,
        generation: u64,
        gain: f32,
        mute: u32,
    ) -> i32;
    pub fn lwe_scene_stop(scene: *mut Scene) -> i32;
    pub fn lwe_scene_destroy(scene: *mut *mut Scene) -> i32;
    pub fn lwe_scene_error(buffer: *mut c_char, capacity: usize) -> usize;
}

pub const PLAN_VERSION: u32 = 1;
pub const PLAN_MAX_INPUT_BYTES: u32 = 8 * 1024 * 1024;
pub const ATTACH_VERSION: u32 = 1;
pub const BUFFER_TOO_SMALL: i32 = 7;
pub const REPREPARATION_REQUIRED: i32 = 8;

#[repr(C)]
pub struct Plan {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct Conversion {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct ProgramSet {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct PlanProperty {
    pub name: StringSlice,
    pub value: StringSlice,
}
#[repr(C)]
pub struct PlanOptions {
    pub struct_size: u32,
    pub abi_version: u32,
    pub generation: u64,
    pub project_directory: StringSlice,
    pub assets_directory: StringSlice,
    pub properties: *const PlanProperty,
    pub property_count: u32,
}
#[repr(C)]
pub struct CompletedProgram {
    pub struct_size: u32,
    pub program: u32,
    pub generation: u64,
    pub share_group: u64,
    pub pass_id: StringSlice,
    pub variant_id: StringSlice,
    pub conversion_json: StringSlice,
    pub program_reflection_json: StringSlice,
}
#[repr(C)]
pub struct AttachOptions {
    pub struct_size: u32,
    pub abi_version: u32,
    pub scene: Options,
    pub share_group: u64,
    pub program_set: *const ProgramSet,
}
unsafe extern "C" {
    pub fn lwe_scene_plan_create(options: *const PlanOptions, out: *mut *mut Plan) -> i32;
    pub fn lwe_scene_plan_create_with_meshes_v1(
        options: *const PlanOptions,
        packet: *const u8,
        packet_size: usize,
        out: *mut *mut Plan,
    ) -> i32;
    pub fn lwe_scene_plan_count(plan: *const Plan, count: *mut u32) -> i32;
    pub fn lwe_scene_plan_copy_variant(
        plan: *const Plan,
        index: u32,
        buffer: *mut c_char,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    pub fn lwe_scene_plan_destroy(plan: *mut *mut Plan) -> i32;
    pub fn lwe_scene_plan_convert(plan: *const Plan, index: u32, out: *mut *mut Conversion) -> i32;
    pub fn lwe_shader_conversion_copy(
        conversion: *const Conversion,
        buffer: *mut c_char,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    pub fn lwe_shader_conversion_destroy(conversion: *mut *mut Conversion) -> i32;
    pub fn lwe_shader_compiler_identity(
        buffer: *mut c_char,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    pub fn lwe_scene_program_set_prepare(
        plan: *const Plan,
        share_group: u64,
        programs: *const CompletedProgram,
        program_count: u32,
        out: *mut *mut ProgramSet,
    ) -> i32;
    pub fn lwe_scene_program_set_destroy(programs: *mut *mut ProgramSet) -> i32;
    pub fn lwe_scene_attach(
        plan: *mut *mut Plan,
        options: *const AttachOptions,
        out: *mut *mut Scene,
    ) -> i32;
}

pub const AUDIO_BRIDGE_VERSION: u32 = 1;
pub const AUDIO_F32_NATIVE: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AudioSpec {
    pub struct_size: u32,
    pub format: u32,
    pub sample_rate: u32,
    pub channels: u32,
    pub frames: u32,
}

pub type AudioCallback = unsafe extern "C" fn(*mut c_void, *mut f32, u32);

/// Copied by managed attach; the retained context owns callback/service lifetime.
/// See `Plan::attach_owned_managed_audio` and the C header for the host contract.
#[repr(C)]
pub struct AudioBridge {
    pub struct_size: u32,
    pub abi_version: u32,
    pub context: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub open_paused: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const AudioSpec,
            Option<AudioCallback>,
            *mut c_void,
            *mut *mut c_void,
            *mut AudioSpec,
        ) -> i32,
    >,
    pub start: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32>,
    pub close_and_quiesce: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32>,
}

unsafe extern "C" {
    pub fn lwe_scene_attach_managed_audio_v1(
        plan: *mut *mut Plan,
        options: *const AttachOptions,
        audio: *const AudioBridge,
        out: *mut *mut Scene,
    ) -> i32;
}
