//! Direct declarations of `include/wallpaperengine/scene.h`.
//!
//! Every call is unsafe: pointers must be valid for the entire call, handles
//! must be live. Scene calls require their creating thread and original GL
//! context current. CPU plans/conversions/program sets permit concurrent reads;
//! attach/destroy require exclusive access after reads have finished. All live sessions share that context. Strings must satisfy
//! the header's bounds; callbacks must not unwind or reenter. Prefer `Scene`.
//! The `layout` integration test checks every field against the C header.
use std::ffi::{c_char, c_void};

pub const ABI_VERSION: u32 = 5;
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
pub struct RawAudioMonitor {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AudioSpectrum {
    pub audio16: [f32; 16],
    pub audio32: [f32; 32],
    pub audio64: [f32; 64],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AudioBands {
    pub left: AudioSpectrum,
    pub right: AudioSpectrum,
}

unsafe extern "C" {
    pub fn lwe_scene_audio_monitor_create(out: *mut *mut RawAudioMonitor) -> i32;
    pub fn lwe_scene_audio_monitor_poll_stereo(
        monitor: *mut RawAudioMonitor,
        out: *mut AudioBands,
    ) -> i32;
    pub fn lwe_scene_audio_monitor_destroy(monitor: *mut RawAudioMonitor);
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct StringSlice {
    pub data: *const c_char,
    pub size: usize,
}

#[repr(C)]
pub struct ByteSlice {
    pub data: *const u8,
    pub size: usize,
}

pub type UniformCallback =
    unsafe extern "C" fn(*mut c_void, i32, StringSlice, StringSlice, f32, *mut f32, *mut u8) -> i32;
pub type EffectVisibilityCallback =
    unsafe extern "C" fn(*mut c_void, i32, u32, f32, u32, *mut u32, *mut u32) -> i32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TimelineEventCursor {
    pub cycle: f64,
    pub next: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TimelineEventRange {
    pub cycle: f64,
    pub first: usize,
    pub count: usize,
}

pub type TimelineEventSelector = unsafe extern "C" fn(
    u32,
    u32,
    u32,
    f32,
    *const u64,
    usize,
    *mut TimelineEventCursor,
    *mut TimelineEventRange,
    usize,
    *mut usize,
) -> i32;

pub type TextureAnimationCallback =
    unsafe extern "C" fn(*mut c_void, f64, *const f32, u32, *const f32, u32, *mut u32) -> i32;

unsafe extern "C" {
    pub fn lwe_scene_set_timeline_event_selector_v1(
        scene: *mut Scene,
        generation: u64,
        select_events: TimelineEventSelector,
    ) -> i32;
    pub fn lwe_scene_set_uniform_evaluator_v1(
        scene: *mut Scene,
        generation: u64,
        evaluate: UniformCallback,
        userdata: *mut c_void,
    ) -> i32;
    pub fn lwe_scene_set_effect_visibility_evaluator_v1(
        scene: *mut Scene,
        generation: u64,
        evaluate: EffectVisibilityCallback,
        userdata: *mut c_void,
    ) -> i32;
    pub fn lwe_scene_set_particle_animation_evaluator_v1(
        scene: *mut Scene,
        generation: u64,
        evaluate: ParticleAnimationCallback,
        userdata: *mut c_void,
    ) -> i32;
    pub fn lwe_scene_set_texture_animation_evaluator_v1(
        scene: *mut Scene,
        generation: u64,
        evaluate: TextureAnimationCallback,
        userdata: *mut c_void,
    ) -> i32;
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
    pub disable_particles: u32,
    pub disable_mouse_trails: u32,
    pub disable_parallax: u32,
    pub limit_scene_buffers: u32,
    pub hardware_decoder: u32,
    pub scaling: u32,
    pub clamp: u32,
    pub initial_time: f32,
    pub initial_daytime: f32,
    pub unix_time_ms: i64,
    pub gl_userdata: *mut c_void,
    pub get_proc_address: Option<GetProcAddress>,
    pub debug: DebugOptions,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DebugOptions {
    pub flags: u32,
    pub object_id: i32,
    pub skip_objects: *const i32,
    pub skip_object_count: u32,
    pub skip_effects: *const i32,
    pub skip_effect_count: u32,
}
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PointerSample {
    pub x: f32,
    pub y: f32,
    pub buttons: u32,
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
    pub track_id: StringSlice,
    pub duration: f64,
    pub position: f64,
    pub bands: AudioBands,
}

#[repr(C)]
pub struct Target {
    pub struct_size: u32,
    pub framebuffer: u32,
    pub flip_y: u32,
}

pub const EVALUATOR_VERSION: u32 = 7;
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

pub const PARTICLE_EVALUATOR_VERSION: u32 = 11;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleEvaluationInput {
    pub carry: f64,
    pub rate: f64,
    pub delta_time: f32,
    pub available: u32,
    pub audio_mode: i32,
    pub first_band: i32,
    pub last_band: i32,
    pub lower_bound: f32,
    pub upper_bound: f32,
    pub exponent: f32,
    pub bands: [f32; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ParticleEvaluationOutput {
    pub carry: f64,
    pub response: f32,
    pub emit_count: u32,
}

pub type ParticleEvaluationCallback = unsafe extern "C" fn(
    *mut c_void,
    *const ParticleEvaluationInput,
    *mut ParticleEvaluationOutput,
) -> i32;

pub const PARTICLE_AGE: u32 = 1;
pub const PARTICLE_MOVE: u32 = 2;
pub const PARTICLE_ROTATE: u32 = 3;
pub const PARTICLE_ATTRACT: u32 = 4;
pub const PARTICLE_VORTEX: u32 = 5;
pub const PARTICLE_TURBULENCE: u32 = 6;

pub const PARTICLE_INIT_PRODUCT: u32 = 1;
pub const PARTICLE_INIT_VELOCITY: u32 = 2;
pub const PARTICLE_INIT_SIZE: u32 = 3;
pub const PARTICLE_INIT_ANGULAR: u32 = 4;
pub const PARTICLE_INIT_SEQUENCE: u32 = 5;
pub const PARTICLE_INIT_TURBULENT: u32 = 6;
pub const PARTICLE_INIT_BOX_POSITION: u32 = 7;
pub const PARTICLE_INIT_DISK_POSITION: u32 = 8;
pub const PARTICLE_INIT_SPHERE_POSITION: u32 = 9;
pub const PARTICLE_INIT_RADIAL_VELOCITY: u32 = 10;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleInitializerInput {
    pub kind: u32,
    pub sample: [f32; 3],
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub multiplier: [f32; 3],
    pub position: [f32; 3],
    pub forward: [f32; 3],
    pub right: [f32; 3],
    pub exponent: f32,
    pub time_offset: f32,
    pub scale: f32,
    pub angle: f32,
    pub flags: u32,
    pub sequence_index: u32,
    pub sequence_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleForceField {
    pub center: [f32; 3],
    pub axis: [f32; 3],
    pub mask: [f32; 3],
    pub flags: u32,
    pub response: f32,
    pub strength: f32,
    pub threshold: f32,
    pub distance_inner: f32,
    pub distance_outer: f32,
    pub speed_inner: f32,
    pub speed_outer: f32,
    pub center_force: f32,
    pub ring_radius: f32,
    pub ring_width: f32,
    pub ring_pull_distance: f32,
    pub ring_pull_force: f32,
    pub noise_scale: f32,
    pub noise_offset: f32,
    pub noise_phase_delta: f32,
    pub noise_speed_delta: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleStepInput {
    pub operation: u32,
    pub delta_time: f32,
    pub gravity: [f32; 3],
    pub drag: f32,
    pub speed: f32,
    pub force: ParticleForceField,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleStepRow {
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    pub age: f32,
    pub lifetime: f32,
    pub alive: u32,
    pub expired: u32,
    pub turbulence_sample: f32,
}

pub type ParticleStepCallback =
    unsafe extern "C" fn(*mut c_void, *const ParticleStepInput, *mut ParticleStepRow, u32) -> i32;

pub const PARTICLE_CURVE_LINEAR: u32 = 1;
pub const PARTICLE_CURVE_FADE: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleCurve {
    pub kind: u32,
    pub start_time: f32,
    pub end_time: f32,
    pub start: [f32; 3],
    pub end: [f32; 3],
}

pub const PARTICLE_ANIMATION_SEQUENCE: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ParticleAnimation {
    pub frames: u32,
    pub mode: u32,
    pub speed: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ParticleAnimationRow {
    pub age: f32,
    pub lifetime: f32,
    pub frame: f32,
}

pub type ParticleAnimationCallback = unsafe extern "C" fn(
    *mut c_void,
    *const ParticleAnimation,
    *mut ParticleAnimationRow,
    u32,
) -> i32;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleCurveRow {
    pub age: f32,
    pub lifetime: f32,
    pub initial: [f32; 3],
    pub value: [f32; 3],
}

pub type ParticleCurveCallback =
    unsafe extern "C" fn(*mut c_void, *const ParticleCurve, *mut ParticleCurveRow, u32) -> i32;

pub const PARTICLE_OSCILLATE_SCALAR: u32 = 1;
pub const PARTICLE_OSCILLATE_POSITION: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleOscillation {
    pub kind: u32,
    pub scale_min: f32,
    pub scale_max: f32,
    pub delta_time: f32,
    pub mask: [f32; 3],
    pub speed: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleOscillationRow {
    pub age: f32,
    pub frequency: [f32; 3],
    pub phase: [f32; 3],
    pub amplitude: [f32; 3],
    pub value: [f32; 3],
}

pub type ParticleOscillationCallback = unsafe extern "C" fn(
    *mut c_void,
    *const ParticleOscillation,
    *mut ParticleOscillationRow,
    u32,
) -> i32;

pub const PARTICLE_CHILD_SKIP: u32 = 0;
pub const PARTICLE_CHILD_SPAWN: u32 = 1;
pub const PARTICLE_CHILD_FOLLOW: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleEventRow {
    pub active: u64,
    pub capacity: u64,
    pub probability: f32,
    pub death: u32,
    pub follow: u32,
    pub action: u32,
}

pub type ParticleDrawRandom = unsafe extern "C" fn(*mut c_void) -> f32;
pub type ParticleEventsCallback = unsafe extern "C" fn(
    *mut c_void,
    u32,
    *mut ParticleEventRow,
    u32,
    Option<ParticleDrawRandom>,
    *mut c_void,
) -> i32;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleFollowSource {
    pub id: u64,
    pub position: [f32; 3],
    pub alive: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ParticleFollowRow {
    pub id: u64,
    pub position: [f32; 3],
    pub attached: u32,
}

pub type ParticleFollowCallback = unsafe extern "C" fn(
    *mut c_void,
    *const ParticleFollowSource,
    u32,
    *mut ParticleFollowRow,
    u32,
) -> i32;

pub type ParticleInitializerCallback =
    unsafe extern "C" fn(*mut c_void, *const ParticleInitializerInput, *mut [f32; 3]) -> i32;

#[repr(C)]
pub struct ParticleEvaluatorOptions {
    pub struct_size: u32,
    pub abi_version: u32,
    pub generation: u64,
    pub evaluate: Option<ParticleEvaluationCallback>,
    pub step: Option<ParticleStepCallback>,
    pub curve: Option<ParticleCurveCallback>,
    pub oscillate: Option<ParticleOscillationCallback>,
    pub events: Option<ParticleEventsCallback>,
    pub follow: Option<ParticleFollowCallback>,
    pub initialize: Option<ParticleInitializerCallback>,
    pub userdata: *mut c_void,
}

unsafe extern "C" {
    pub fn lwe_scene_set_evaluator_v1(scene: *mut Scene, evaluator: *const EvaluatorOptions)
    -> i32;
    pub fn lwe_scene_set_particle_evaluator_v1(
        scene: *mut Scene,
        evaluator: *const ParticleEvaluatorOptions,
    ) -> i32;
}

unsafe extern "C" {
    pub fn lwe_scene_create(options: *const Options, out_scene: *mut *mut Scene) -> i32;
    pub fn lwe_scene_update_frame(scene: *mut Scene, update: *const Update) -> i32;
    pub fn lwe_scene_update_with_pointer(
        scene: *mut Scene,
        update: *const Update,
        samples: *const PointerSample,
        count: u32,
    ) -> i32;
    pub fn lwe_scene_render(scene: *mut Scene, target: *const Target) -> i32;
    pub fn lwe_scene_resize(scene: *mut Scene, width: u32, height: u32) -> i32;
    pub fn lwe_scene_set_property(scene: *mut Scene, name: StringSlice, value: StringSlice) -> i32;
    pub fn lwe_scene_set_properties(
        scene: *mut Scene,
        properties: *const PlanProperty,
        count: usize,
    ) -> i32;
    pub fn lwe_scene_trim_render_targets_v1(scene: *mut Scene) -> i32;
    pub fn lwe_scene_set_audio_paused(scene: *mut Scene, generation: u64, paused: u32) -> i32;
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

pub const PLAN_VERSION: u32 = 2;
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
    pub debug: DebugOptions,
}
pub const PACKAGE_PROJECT: u32 = 0;
pub const PACKAGE_SCENE: u32 = 1;
pub const PACKAGE_GIFSCENE: u32 = 2;
pub const PACKAGE_COMMON: u32 = 3;
pub const PACKAGE_FOUND: i32 = 0;
pub const PACKAGE_MISSING: i32 = 1;
pub const PACKAGE_LOOKUP_FAILED: i32 = 2;

#[repr(C)]
pub struct PackageEntry {
    pub fd: i32,
    pub reserved: u32,
    pub offset: u64,
    pub length: u64,
}
pub type PackageLookup =
    unsafe extern "C" fn(*mut c_void, u32, StringSlice, *mut PackageEntry) -> i32;
#[repr(C)]
pub struct PackageSource {
    pub struct_size: u32,
    pub mount_mask: u32,
    pub lookup: Option<PackageLookup>,
    pub userdata: *mut c_void,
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
    pub fn lwe_project_structure_create(options: *const PlanOptions, out: *mut *mut Plan) -> i32;
    pub fn lwe_scene_plan_copy_structure(
        plan: *const Plan,
        buffer: *mut c_char,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    pub fn lwe_scene_plan_create_with_meshes_v1(
        options: *const PlanOptions,
        packet: *const u8,
        packet_size: usize,
        out: *mut *mut Plan,
    ) -> i32;
    pub fn lwe_scene_plan_create_with_packages_v1(
        options: *const PlanOptions,
        packet: *const u8,
        packet_size: usize,
        packages: *const PackageSource,
        out: *mut *mut Plan,
    ) -> i32;
    pub fn lwe_scene_plan_count(plan: *const Plan, count: *mut u32) -> i32;
    pub fn lwe_scene_plan_add_textures_v1(
        plan: *mut Plan,
        packet: *const u8,
        packet_size: usize,
    ) -> i32;
    pub fn lwe_scene_plan_add_texture_segments_v1(
        plan: *mut Plan,
        packet: *const u8,
        packet_size: usize,
        segments: *const ByteSlice,
        segment_count: usize,
    ) -> i32;
    pub fn lwe_scene_plan_copy_variant(
        plan: *const Plan,
        index: u32,
        buffer: *mut c_char,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    pub fn lwe_scene_plan_destroy(plan: *mut *mut Plan) -> i32;
    pub fn lwe_scene_plan_convert(plan: *const Plan, index: u32, out: *mut *mut Conversion) -> i32;
    pub fn lwe_shader_convert_standalone_v1(
        vertex: StringSlice,
        fragment: StringSlice,
        out: *mut *mut Conversion,
    ) -> i32;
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
