#ifndef WALLPAPERENGINE_SCENE_H
#define WALLPAPERENGINE_SCENE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define LWE_SCENE_ABI_VERSION 5u

typedef struct lwe_scene lwe_scene;
typedef int32_t lwe_status;
#define LWE_OK 0
#define LWE_INVALID_ARGUMENT 1
#define LWE_UNSUPPORTED_VERSION 2
#define LWE_WRONG_THREAD 3
#define LWE_STOPPED 4
#define LWE_FAILED 5
#define LWE_STALE_GENERATION 6
#define LWE_HWDEC_AUTO 0u
#define LWE_HWDEC_NVDEC_COPY 1u
#define LWE_HWDEC_NO 2u
#define LWE_SCALING_STRETCH 0u
#define LWE_SCALING_DEFAULT 1u
#define LWE_SCALING_FIT 2u
#define LWE_SCALING_FILL 3u
#define LWE_CLAMP_REPEAT 0u
#define LWE_CLAMP_EDGE 1u
#define LWE_CLAMP_BORDER 2u

typedef struct lwe_string {
    const char* data;
    size_t size;
} lwe_string;

typedef struct lwe_byte_slice {
    const uint8_t* data;
    size_t size;
} lwe_byte_slice;

#define LWE_DEBUG_BASE_ONLY 1u
#define LWE_DEBUG_NO_SOLID_FINAL 2u
#define LWE_DEBUG_PASS_LOG 4u
#define LWE_DEBUG_OBJECT_FILTER 8u
#define LWE_DEBUG_DUMP_STRUCTURE 16u
typedef struct lwe_scene_debug_options {
    uint32_t flags;
    int32_t object_id;
    const int32_t* skip_objects;
    uint32_t skip_object_count;
    const int32_t* skip_effects;
    uint32_t skip_effect_count;
} lwe_scene_debug_options;

typedef struct lwe_scene_options {
    uint32_t struct_size;
    uint32_t abi_version;
    uint64_t generation;
    lwe_string project_directory;
    lwe_string assets_directory;
    uint32_t width;
    uint32_t height;
    uint32_t audio_enabled;
    uint32_t volume; /* 0..128, SDL mixer scale */
    uint32_t disable_particles; /* Boolean, preserves scripts on other objects. */
    uint32_t disable_mouse_trails; /* Boolean. */
    uint32_t disable_parallax; /* Boolean. */
    uint32_t limit_scene_buffers; /* Boolean. */
    uint32_t hardware_decoder; /* LWE_HWDEC_* for embedded video. */
    uint32_t scaling; /* LWE_SCALING_* for the final scene blit. */
    uint32_t clamp; /* LWE_CLAMP_* for the scene framebuffer. */
    float initial_time; /* Initial timeline seconds, including script initialization. */
    float initial_daytime; /* Initial local day fraction, 0..1. */
    int64_t unix_time_ms; /* Unix epoch milliseconds, including script initialization. */
    void* gl_userdata;
    void* (*get_proc_address) (void* userdata, const char* name);
    lwe_scene_debug_options debug;
} lwe_scene_options;

typedef struct lwe_scene_audio_spectrum {
    float audio16[16];
    float audio32[32];
    float audio64[64];
} lwe_scene_audio_spectrum;

typedef struct lwe_scene_audio_bands {
    lwe_scene_audio_spectrum left;
    lwe_scene_audio_spectrum right;
} lwe_scene_audio_bands;

typedef struct lwe_scene_update {
    uint32_t struct_size;
    uint64_t generation;
    float time;
    float delta_time;
    float daytime;
    int64_t unix_time_ms;
    /* Output pixel coordinates. Two negative values indicate no pointer for parallax. */
    float mouse_x;
    float mouse_y;
    uint32_t mouse_buttons; /* bit 0: left, bit 1: right */
    uint32_t media_available;
    uint32_t playback_state; /* 0: stopped, 1: playing, 2: paused */
    lwe_string title;
    lwe_string artist;
    lwe_string album;
    lwe_string artwork_url;
    lwe_string track_id;
    double duration;
    double position;
    lwe_scene_audio_bands bands;
} lwe_scene_update;

typedef struct lwe_scene_target {
    uint32_t struct_size;
    uint32_t framebuffer;
    uint32_t flip_y;
} lwe_scene_target;

typedef struct lwe_scene_audio_monitor lwe_scene_audio_monitor;

/* One owner thread for create, poll, and destroy. No GL context is required.
 * Poll drives the default PulseAudio sink monitor without waiting for a
 * connection or samples. An unavailable server is retried on later polls. */
lwe_status lwe_scene_audio_monitor_create (lwe_scene_audio_monitor** out);
lwe_status lwe_scene_audio_monitor_poll_stereo (lwe_scene_audio_monitor* monitor, lwe_scene_audio_bands* out);
void lwe_scene_audio_monitor_destroy (lwe_scene_audio_monitor* monitor);

/* CPU-only stage. No RenderContext, GL current, audio or live Scene is used.
 * Independent plans may be created concurrently. A plan is immutable; read calls
 * may overlap, but attach/destroy must run exclusively after all read/convert/program-set-prepare
 * calls and any other attach/destroy call on that plan finish.
 * Strings are copied. Properties are applied to the parsed snapshot before
 * enumeration. No shader syntax validation happens until roundtrip conversion.
 * Attach uses the current session ABI version in its scene options. */
#define LWE_SCENE_PLAN_VERSION 2u
#define LWE_SCENE_PLAN_MAX_INPUT_BYTES (8u * 1024u * 1024u)
#define LWE_BUFFER_TOO_SMALL 7
typedef struct lwe_scene_plan lwe_scene_plan;
typedef struct lwe_plan_property {
    lwe_string name;
    lwe_string value;
} lwe_plan_property;
typedef struct lwe_scene_plan_options {
    uint32_t struct_size;
    uint32_t abi_version;
    uint64_t generation;
    lwe_string project_directory;
    lwe_string assets_directory;
    const lwe_plan_property* properties;
    uint32_t property_count; /* max 4096, each string max 1 MiB; all input strings total <=8 MiB */
    lwe_scene_debug_options debug;
} lwe_scene_plan_options;
lwe_status lwe_scene_plan_create (const lwe_scene_plan_options* options, lwe_scene_plan** out_plan);
/* CPU-only project dump, without shader/font planning or renderer creation. */
lwe_status lwe_project_structure_create (const lwe_scene_plan_options* options, lwe_scene_plan** out_plan);
lwe_status lwe_scene_plan_copy_structure (
    const lwe_scene_plan* plan, char* buffer, size_t capacity, size_t* required
);
/* CPU-only preparation with a mandatory LWMP v1 through v23 asset packet. The
 * packet is borrowed for the call. The host must derive each mesh and its
 * source digest from the same verified MDL. Native checks structure and
 * authored references without opening the MDL. Imported meshes need external
 * frame evaluation before rendering. LWMP v2 also supplies the authored
 * object roster, construction and dependency slots, and optional Particle
 * spritesheet grids. The child grids use object slots and authored child
 * indices, independent of runtime instances. Optional imported Image models
 * and authored Material passes and Effects supply validated planning metadata.
 * An imported Scene Project supplies its scene filename, property defaults and types.
 * Imported Scene object rows carry typed common data and authored fields used by
 * native object-specific construction, without reopening the Scene document.
 * External Particle definitions carry typed header data and authored behavior
 * fields, in a table shared by all instances of each logical file. LWMP v3
 * sends typed timeline playback and event frames for imported Scene settings.
 * Each event payload is opaque UTF-8. The host must supply a JSON object
 * with the same frame number as its event row and a string name. LWMP v4
 * uses the same typed settings for imported Material constants. LWMP v5
 * carries the authored Image effects and pass overrides in Scene object rows.
 * LWMP v6 adds typed Text data, v7 adds typed Image data, and v8 adds typed Sound data.
 * LWMP v9 adds typed settings for root Particle objects. LWMP v10 carries
 * typed emitters for inline and external Particle definitions. LWMP v11 adds
 * Particle renderer settings and control points. LWMP v12 adds typed
 * Particle initializers and operators. LWMP v13 carries complete typed inline
 * and external Particle definitions, including child descriptors. LWMP v14
 * supplies typed external Particle references and omits object JSON. */
lwe_status lwe_scene_plan_create_with_meshes_v1 (
    const lwe_scene_plan_options* options, const uint8_t* packet, size_t packet_size, lwe_scene_plan** out_plan
);

#define LWE_SCENE_PACKAGE_PROJECT 0u
#define LWE_SCENE_PACKAGE_SCENE 1u
#define LWE_SCENE_PACKAGE_GIFSCENE 2u
#define LWE_SCENE_PACKAGE_COMMON 3u
/* Return codes for package lookup callbacks. */
#define LWE_SCENE_PACKAGE_FOUND 0
#define LWE_SCENE_PACKAGE_MISSING 1
#define LWE_SCENE_PACKAGE_LOOKUP_FAILED 2
typedef struct lwe_scene_package_entry {
    int32_t fd;
    uint32_t reserved; /* Must be zero. */
    uint64_t offset; /* Absolute offset within fd. */
    uint64_t length;
} lwe_scene_package_entry;
typedef lwe_status (*lwe_scene_package_lookup) (
    void* userdata, uint32_t mount, lwe_string name, lwe_scene_package_entry* out_entry
);
typedef struct lwe_scene_package_source {
    uint32_t struct_size;
    uint32_t mount_mask; /* One bit per LWE_SCENE_PACKAGE_* mount ID. */
    lwe_scene_package_lookup lookup;
    void* userdata;
} lwe_scene_package_source;
/* Like the meshes entry point, with PKG lookups from the host. The source
 * descriptor is copied. Provide a lookup callable on preparation and render
 * threads, and keep userdata and returned file descriptors alive until the plan
 * or, after attachment, the scene is destroyed. Native neither closes these
 * descriptors nor changes their file position. Names are borrowed root-relative
 * bytes for the callback duration. For FOUND, write one entry backed by a
 * readable regular file. Absent package bits select directory-only mounts.
 * The scene.pkg and gifscene.pkg paths are optional. */
lwe_status lwe_scene_plan_create_with_packages_v1 (
    const lwe_scene_plan_options* options, const uint8_t* packet, size_t packet_size,
    const lwe_scene_package_source* packages, lwe_scene_plan** out_plan
);
lwe_status lwe_scene_plan_count (const lwe_scene_plan* plan, uint32_t* count);
/* One UTF-8 JSON object including generation, pass_id, variant_id, shader,
 * vertex, fragment, transform_version, roundtrip_required, output and declared
 * connections. default_texture_files is the sorted list of distinct file names
 * from sampler defaults in both stages, after native shader preprocessing.
 * TEX rows already imported into the plan are omitted.
 * Names omit the materials/ prefix and .tex suffix. Pass IDs use authored
 * indices, unaffected by visibility changes.
 * variant_id is SHA-256 over length-prefixed source pairs and transform/output
 * conditions, independent of generation and object order. A cache must additionally
 * key the selected compiler/toolchain version.
 * Duplicate object IDs and bloom-reserved ID -1 are rejected.
 * Connections are source declarations, not post-link active reflection.
 * Limits: 4096 variants, 4 MiB/stage, 64 MiB total source; expanded source lines
 * <=4096 bytes, whitespace runs and identifiers <=1024 bytes. JSON escapes may expand
 * the result (256 MiB total serialized limit; 16384 declarations/variant,
 * 1024 bytes/token). required includes NUL. NULL/0 queries size. Too-small copies return
 * LWE_BUFFER_TOO_SMALL without modifying buffer. No library buffer is exposed.
 * Failed calls use lwe_scene_error, all exceptions are caught at the C boundary. */
lwe_status lwe_scene_plan_copy_variant (
    const lwe_scene_plan* plan, uint32_t index, char* buffer, size_t capacity, size_t* required
);
/* Before attachment, add TEX rows from a LWMP v2, v15 or v19 packet with only flag 256
 * and zero object and mesh counts. The generation must match the plan.
 * Each call takes exclusive access. Rows are copied, and duplicate names
 * already present in the plan reject the entire packet. */
lwe_status lwe_scene_plan_add_textures_v1 (lwe_scene_plan* plan, const uint8_t* packet, size_t packet_size);
/* Same TEX-only LWMP packet with one texture. Omit the inline mip bytes, set the
 * header length to the metadata packet size, and pass one slice per mip in wire
 * order, including empty mips. The sizes must agree with the metadata. The
 * metadata packet is limited to 128 MiB, and the 1..16384 slices total at most
 * 1 GiB. The plan takes exclusive access and copies the borrowed slices on
 * success. Rejected calls leave the plan unchanged. */
lwe_status lwe_scene_plan_add_texture_segments_v1 (
    lwe_scene_plan* plan, const uint8_t* packet, size_t packet_size, const lwe_byte_slice* segments, size_t segment_count
);
/* NULL handle is accepted, pointer is nulled; no GL context required. */
lwe_status lwe_scene_plan_destroy (lwe_scene_plan** plan);

/* CPU conversion is independent of GPU preparation. Each call converts one source
 * pair; cache hits reuse the copied JSON and skip this call. No GL context needed.
 * Cache key: (variant_id, compiler_identity). Result JSON fields: version (1),
 * variant_id/compiler_identity/vertex/fragment/source_id/connection_id (strings),
 * connections (array of compiler-reflected objects), output ({language:"GLSL",
 * version:330, profile:"core"}). Compile vertex and fragment together; preserve
 * the complete JSON for conversion_json. Each connection has storage/name
 * strings, gl_type/array_size/location integers and array_dimensions integer array.
 * Copy/identity calls use NULL/0 to query required bytes INCLUDING NUL. Short
 * buffers return LWE_BUFFER_TOO_SMALL unchanged. Pass JSON to lwe_string with
 * size EXCLUDING NUL. Destroy the conversion handle after copying (NULL accepted).
 * Conversion JSON is limited to 32 MiB; no library-owned buffer is exposed. */
#define LWE_SCENE_ATTACH_VERSION 1u
/* set_property returns this before validating/applying a shader-selector value.
 * The old value remains unchanged. Prepare a new plan with the requested value
 * in its property snapshot, then let the host replace the scene asynchronously. */
#define LWE_REPREPARATION_REQUIRED 8
typedef struct lwe_shader_conversion lwe_shader_conversion;
lwe_status lwe_scene_plan_convert (const lwe_scene_plan* plan, uint32_t index, lwe_shader_conversion** out);
/* Preprocess and convert a self-contained Wallpaper Engine shader pair without
 * a Scene or Plan. Inputs are NUL-free and limited to 1 MiB per stage.
 * The preprocessor has no asset mounts and rejects #include and #require. */
lwe_status lwe_shader_convert_standalone_v1 (lwe_string vertex, lwe_string fragment, lwe_shader_conversion** out);
lwe_status
lwe_shader_conversion_copy (const lwe_shader_conversion* conversion, char* buffer, size_t capacity, size_t* required);
lwe_status lwe_shader_conversion_destroy (lwe_shader_conversion** conversion);
/* Query identity before cache lookup. Includes transform and compiler source identity. */
lwe_status lwe_shader_compiler_identity (char* buffer, size_t capacity, size_t* required);

typedef struct lwe_completed_program {
    uint32_t struct_size; /* Must equal sizeof(lwe_completed_program); array stride is fixed. */
    uint32_t program;
    uint64_t generation;
    uint64_t share_group;
    lwe_string pass_id;
    lwe_string variant_id;
    lwe_string conversion_json;
    /* GPU worker records every active uniform/attribute after link, before publish.
     * JSON array of {storage:"uniform"|"attribute", name, gl_type, array_size, location}.
     * Names use the driver's exact spelling (including [0]); entries may be unordered.
     * Attach compares both directions, including absence, against current GL state. */
    lwe_string program_reflection_json;
} lwe_completed_program;
/* CPU-only manifest validation. No GL calls. Retains compact immutable connection
 * records bound to this exact plan; does not borrow input buffers. Each JSON is
 * <=32 MiB; total JSON input is <=256 MiB (validated before parsing). Run after GPU
 * preparation records reflection, before scheduling render-thread attach.
 * Reuse CPU conversion artifacts; JSON parsing/hashing never occurs in attach.
 * Independent sets may be prepared concurrently. Keep the set alive during attach;
 * destroy must be exclusive with every use. The set never owns/deletes GL programs. */
typedef struct lwe_scene_program_set lwe_scene_program_set;
lwe_status lwe_scene_program_set_prepare (
    const lwe_scene_plan* plan, uint64_t share_group, const lwe_completed_program* programs, uint32_t program_count,
    lwe_scene_program_set** out
);
lwe_status lwe_scene_program_set_destroy (lwe_scene_program_set** programs);

typedef struct lwe_scene_attach_options {
    uint32_t struct_size; /* At least sizeof(lwe_scene_attach_options). */
    uint32_t abi_version;
    lwe_scene_options scene; /* scene.struct_size must equal sizeof(lwe_scene_options). */
    uint64_t share_group; /* Host-issued nonzero identity; never recycled. */
    const lwe_scene_program_set* program_set; /* Validated for this exact plan. Destroy after attach returns. */
} lwe_scene_attach_options;
/* Consumes *plan once validation succeeds and construction starts (also on subsequent
 * failure). Before consumption, failure leaves it intact; *out is always NULL on failure.
 * Host retains every program until stop/destroy finishes, including failed attach cleanup.
 * Programs must be linked, immutable (no relink), from the declared share group, with
 * worker fence/flush/client-wait completed BEFORE this call. No waits occur here.
 * GL name/link/reflection are checked; numeric names cannot prove share-group or source
 * provenance. Host must attest that conversion_json produced this exact program in the
 * declared group. Conversion metadata is trusted cache data, not an untrusted manifest.
 * scene paths are ignored: parsed plan assets/model are consumed. Generation must match.
 * All calls after attach use the original render context; borrowed programs are never deleted. */
lwe_status lwe_scene_attach (lwe_scene_plan** plan, const lwe_scene_attach_options* options, lwe_scene** out);

#define LWE_SCENE_AUDIO_BRIDGE_VERSION 1u
#define LWE_SCENE_AUDIO_F32_NATIVE 1u
typedef struct lwe_scene_audio_spec {
    uint32_t struct_size; /* exact size */
    uint32_t format; /* F32 native endian, interleaved */
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t frames;
} lwe_scene_audio_spec;
typedef void (*lwe_scene_audio_callback) (void* userdata, float* interleaved, uint32_t frames);
typedef struct lwe_scene_audio_bridge {
    uint32_t struct_size; /* exact size */
    uint32_t abi_version;
    void* context;
    void (*retain) (void* context);
    void (*release) (void* context);
    lwe_status (*open_paused) (
	void* context, const lwe_scene_audio_spec* requested, lwe_scene_audio_callback callback, void* userdata,
	void** device, lwe_scene_audio_spec* obtained
    );
    lwe_status (*start) (void* context, void* device);
    lwe_status (*close_and_quiesce) (void* context, void* device);
} lwe_scene_audio_bridge;
lwe_status lwe_scene_attach_managed_audio_v1 (
    lwe_scene_plan** plan, const lwe_scene_attach_options* options, const lwe_scene_audio_bridge* audio, lwe_scene** out
);
/* Bridge copied; all function pointers and nonnull context required even if audio disabled.
 * Every vtable function must not throw, panic or reenter Scene.
 * retain/release run on render owner and cannot fail.
 * Do not mix this service with audio-enabled legacy create/attach/CLI calls while
 * it is alive: they directly operate SDL. Product sessions use this managed entry.
 * open/start/close run synchronously on render owner, proxy to process main service.
 * Service reserves close capacity before opening; must pump while owner waits;
 * main must not join/wait render owner before all devices are closed.
 * open defaults outputs to null/zero. On any return, nonnull device is an owned
 * close obligation (including error/unknown start). Error with null device must
 * guarantee no callbacks or future open completion. Uncertain outcomes abort.
 * No callbacks until start. The host synchronizes start with the callback thread
 * so all writes preceding start are visible to callbacks.
 * Start may invoke callback before returning, including
 * failed start. close OK guarantees all callbacks finished and never recur.
 * close failure causes native abort before userdata/streams/context are released.
 * Requested spec 48000/F32/stereo/512. Obtained must match (bridge performs sink
 * conversion); frames callback <= obtained.frames and buffer covers frames*2.
 * Callback never invokes GL or device control. Native list mutex uses try_lock;
 * atomic effective gain includes mute. Existing stream PCM consumption semantics
 * are retained (including reclamation of consumed decode buffers).
 * Open paused -> renderer built -> start; initial gain 0. Stop closes/quiesces
 * before destroying renderer/streams. Context released after device close.
 */

/* UTF-8 slices are copied during the call. No terminating NUL is required.
 * All session calls are serialized on the creating thread, with the original
 * OpenGL 3.3 context current. All simultaneously live sessions must use the
 * same GL context. Do not reinitialize GLEW with another context while sessions
 * are live. The host owns context, FBO and presentation.
 * GL state is clobbered; see docs/SCENE_ABI.md for the complete contract. */
lwe_status lwe_scene_create (const lwe_scene_options* options, lwe_scene** out_scene);
/* Synchronous, owner-thread CPU evaluation. Input is LWET v7 kind 3;
 * output must be an exact LWET v7 kind 2 packet for that input frame.
 * Buffers belong to native and are valid only during the callback. No callback
 * may retain buffers, throw/unwind, or reenter any API on the same session. */
#define LWE_SCENE_EVALUATOR_VERSION 7u
typedef lwe_status (*lwe_scene_evaluate_callback) (
    void* userdata, const uint8_t* input, size_t input_size, uint8_t* output, size_t output_capacity,
    size_t* output_size
);
typedef struct lwe_scene_evaluator_v1 {
    uint32_t struct_size;
    uint32_t abi_version;
    uint64_t generation;
    const uint8_t* asset_layout;
    size_t asset_layout_size;
    lwe_scene_evaluate_callback evaluate;
    void* userdata;
} lwe_scene_evaluator_v1;
/* Install once, before the first render. Copies and validates the LWET v2 asset
 * layout against the parsed scene. Callback/userdata must remain valid until
 * stop/destroy. Initial resource setup is unchanged; subsequent Image/Text
 * frames consume external transforms/poses without legacy per-frame evaluation.
 * Evaluation runs once at revision zero after SceneScript updates.
 * Callback failure makes that frame non-retryable; a new update may recover.
 * There is no fallback to legacy evaluation after installation. */
lwe_status lwe_scene_set_evaluator_v1 (lwe_scene* scene, const lwe_scene_evaluator_v1* evaluator);

/* Synchronous numeric uniform evaluation. Set present to zero for a static
 * binding, or to one and fill the four components of values. */
typedef lwe_status (*lwe_scene_uniform_callback) (
    void* userdata, int32_t object_id, lwe_string pass, lwe_string name, float time,
    float* values, uint8_t* present
);
lwe_status lwe_scene_set_uniform_evaluator_v1 (
    lwe_scene* scene, uint64_t generation, lwe_scene_uniform_callback evaluate, void* userdata
);

/* Synchronous visibility sampling at time seconds on the started timeline.
 * effect_index is the authored index within image_id. current is the live
 * setting before evaluation, either zero or one. Set present to zero to keep
 * current, or one and fill value with zero or one. Script-written settings
 * keep their current value without invoking the callback. Install once before
 * the first render. Do not retain output pointers, unwind, or reenter the
 * session. Keep the callback and userdata valid until stop/destroy. */
typedef lwe_status (*lwe_scene_effect_visibility_callback) (
    void* userdata, int32_t image_id, uint32_t effect_index, float time, uint32_t current,
    uint32_t* value, uint32_t* present
);
lwe_status lwe_scene_set_effect_visibility_evaluator_v1 (
    lwe_scene* scene, uint64_t generation, lwe_scene_effect_visibility_callback evaluate, void* userdata
);

/* Select the current frame from two duration tables in seconds. The cycle
 * table belongs to the main texture and the frame table to the texture being
 * drawn. Return a zero-based frame index or UINT32_MAX for no selection.
 * Install once before the first render. Pointers passed to the callback are
 * valid only during the call. Do not unwind or reenter the session. Keep the
 * callback and userdata valid until stop/destroy. */
typedef lwe_status (*lwe_scene_texture_animation_callback) (
    void* userdata, double time, const float* cycle_durations, uint32_t cycle_count,
    const float* frame_durations, uint32_t frame_count, uint32_t* frame_index
);
lwe_status lwe_scene_set_texture_animation_evaluator_v1 (
    lwe_scene* scene, uint64_t generation, lwe_scene_texture_animation_callback evaluate, void* userdata
);

typedef struct lwe_scene_timeline_event_cursor {
    double cycle;
    size_t next;
} lwe_scene_timeline_event_cursor;
typedef struct lwe_scene_timeline_event_range {
    double cycle;
    size_t first;
    size_t count;
} lwe_scene_timeline_event_range;
/* Select elapsed events from sorted due frames. Mode is single (0), loop (1),
 * or mirror (2). Return contiguous ranges in delivery order. The callback is
 * synchronous and may not retain pointers, unwind, or reenter the session. */
typedef lwe_status (*lwe_scene_timeline_event_selector) (
    uint32_t mode, uint32_t fps, uint32_t length, float elapsed,
    const uint64_t* due_frames, size_t event_count, lwe_scene_timeline_event_cursor* cursor,
    lwe_scene_timeline_event_range* ranges, size_t capacity, size_t* written
);
lwe_status lwe_scene_set_timeline_event_selector_v1 (
    lwe_scene* scene, uint64_t generation, lwe_scene_timeline_event_selector select_events
);

/* Synchronous owner-thread Particle evaluation for one emitter or operator.
 * A caller sets rate to 0 for audio-only evaluation. Mode 0 ignores the bands.
 * Carry is the previous fractional emission and capacity limits this step.
 * The callback must fill the output and may not retain pointers, unwind, or
 * reenter the session. Install once before the first render. The callback and
 * userdata must remain valid until stop/destroy. */
#define LWE_SCENE_PARTICLE_EVALUATOR_VERSION 11u
typedef struct lwe_scene_particle_input {
    double carry;
    double rate;
    float delta_time;
    uint32_t available;
    int32_t audio_mode;
    int32_t first_band;
    int32_t last_band;
    float lower_bound;
    float upper_bound;
    float exponent;
    float bands[16];
} lwe_scene_particle_input;
typedef struct lwe_scene_particle_output {
    double carry;
    float response;
    uint32_t emit_count;
} lwe_scene_particle_output;
typedef lwe_status (*lwe_scene_particle_callback) (
    void* userdata, const lwe_scene_particle_input* input, lwe_scene_particle_output* output
);
/* Age sets age and expired before operators run. Move and Rotate run in authored
 * order, including a slot on its expiry frame. For Rotate, position and velocity
 * carry the Euler angles in radians and angular velocity, and gravity carries
 * angular force in the same axes. The renderer compacts expired slots after
 * the operators and child events. */
#define LWE_PARTICLE_AGE 1u
#define LWE_PARTICLE_MOVE 2u
#define LWE_PARTICLE_ROTATE 3u
#define LWE_PARTICLE_ATTRACT 4u
#define LWE_PARTICLE_VORTEX 5u
#define LWE_PARTICLE_TURBULENCE 6u
/* A force field updates linear velocity. The renderer resolves the control
 * point position and the authored offsets before calling the evaluator. */
typedef struct lwe_scene_particle_force {
    float center[3];
    float axis[3];
    float mask[3];
    uint32_t flags;
    float response;
    float strength;
    float threshold;
    float distance_inner;
    float distance_outer;
    float speed_inner;
    float speed_outer;
    float center_force;
    float ring_radius;
    float ring_width;
    float ring_pull_distance;
    float ring_pull_force;
    float noise_scale;
    /* Turbulence starts its phase at noise_offset and adds sample * noise_phase_delta.
     * Its strength starts at strength and adds sample * noise_speed_delta. */
    float noise_offset;
    float noise_phase_delta;
    float noise_speed_delta;
} lwe_scene_particle_force;
typedef struct lwe_scene_particle_step {
    uint32_t operation;
    float delta_time;
    float gravity[3];
    float drag;
    float speed;
    lwe_scene_particle_force force;
} lwe_scene_particle_step;
typedef struct lwe_scene_particle_row {
    float position[3];
    float velocity[3];
    float age;
    float lifetime;
    uint32_t alive;
    uint32_t expired;
    float turbulence_sample; /* One sample in [0, 1) per birth. */
} lwe_scene_particle_row;
typedef lwe_status (*lwe_scene_particle_step_callback) (
    void* userdata, const lwe_scene_particle_step* input, lwe_scene_particle_row* rows, uint32_t count
);
/* Sample the lifetime curve from each active particle's initial value. Linear
 * interpolates the three multiplier lanes. Fade uses only the time bounds for
 * its fade-in and fade-out. Scalar properties use the first lane. */
#define LWE_PARTICLE_CURVE_LINEAR 1u
#define LWE_PARTICLE_CURVE_FADE 2u
typedef struct lwe_scene_particle_curve {
    uint32_t kind;
    float start_time;
    float end_time;
    float start[3];
    float end[3];
} lwe_scene_particle_curve;
typedef struct lwe_scene_particle_curve_row {
    float age;
    float lifetime;
    float initial[3];
    float value[3];
} lwe_scene_particle_curve_row;
typedef lwe_status (*lwe_scene_particle_curve_callback) (
    void* userdata, const lwe_scene_particle_curve* input, lwe_scene_particle_curve_row* rows, uint32_t count
);
/* The renderer supplies the seeded oscillator state. Scalar uses lane 0 as
 * the base value and returns the sampled value. Position uses all three
 * amplitudes and returns the per-frame displacement in each axis. */
#define LWE_PARTICLE_OSCILLATE_SCALAR 1u
#define LWE_PARTICLE_OSCILLATE_POSITION 2u
typedef struct lwe_scene_particle_oscillation {
    uint32_t kind;
    float scale_min;
    float scale_max;
    float delta_time;
    float mask[3];
    float speed;
} lwe_scene_particle_oscillation;
typedef struct lwe_scene_particle_oscillation_row {
    float age;
    float frequency[3];
    float phase[3];
    float amplitude[3];
    float value[3];
} lwe_scene_particle_oscillation_row;
typedef lwe_status (*lwe_scene_particle_oscillation_callback) (
    void* userdata, const lwe_scene_particle_oscillation* input, lwe_scene_particle_oscillation_row* rows, uint32_t count
);
#define LWE_PARTICLE_CHILD_SKIP 0u
#define LWE_PARTICLE_CHILD_SPAWN 1u
#define LWE_PARTICLE_CHILD_FOLLOW 2u
typedef struct lwe_scene_particle_event_row {
    uint64_t active;
    uint64_t capacity;
    float probability;
    uint32_t death;
    uint32_t follow;
    uint32_t action;
} lwe_scene_particle_event_row;
typedef float (*lwe_scene_particle_draw_random) (void* random_context);
/* Process authored descriptors in order for one birth/death. Births use each
 * row's capacity. Deaths share capacity and draw once per visited death row. */
typedef lwe_status (*lwe_scene_particle_events_callback) (
    void* userdata, uint32_t death, lwe_scene_particle_event_row* rows, uint32_t count,
    lwe_scene_particle_draw_random draw, void* random_context
);
typedef struct lwe_scene_particle_follow_source {
    uint64_t id;
    float position[3];
    uint32_t alive;
} lwe_scene_particle_follow_source;
typedef struct lwe_scene_particle_follow_row {
    uint64_t id;
    float position[3];
    uint32_t attached;
} lwe_scene_particle_follow_row;
/* Sources are sorted by ID and keep their post-operator position through
 * expiry. Keep the previous position when a followed ID is absent. */
typedef lwe_status (*lwe_scene_particle_follow_callback) (
    void* userdata, const lwe_scene_particle_follow_source* sources, uint32_t source_count,
    lwe_scene_particle_follow_row* rows, uint32_t count
);
/* The renderer supplies samples in authored order from its existing RNG.
 * Return the initialized attribute, velocity contribution, or emitter-relative
 * spawn position in value. */
/* PRODUCT, VELOCITY and SEQUENCE sample per-axis min/max from unit draws. */
#define LWE_PARTICLE_INIT_PRODUCT 1u
#define LWE_PARTICLE_INIT_VELOCITY 2u
#define LWE_PARTICLE_INIT_SIZE 3u
#define LWE_PARTICLE_INIT_ANGULAR 4u
#define LWE_PARTICLE_INIT_SEQUENCE 5u
/* TURBULENT samples speed and phase from min/max on axes 0 and 1. */
#define LWE_PARTICLE_INIT_TURBULENT 6u
/* BOX_POSITION uses unit samples, per-axis min/max distances, direction in
 * multiplier, and unit sign draws in forward (< 0.5 selects negative). */
#define LWE_PARTICLE_INIT_BOX_POSITION 7u
/* DISK_POSITION uses unit angle/radius/depth samples, min[0]/max[0]
 * radii, direction in multiplier and authored axis signs in right. */
#define LWE_PARTICLE_INIT_DISK_POSITION 8u
/* SPHERE_POSITION uses unit angle/cosine/radius samples and the same
 * radius, direction and sign fields as DISK_POSITION. */
#define LWE_PARTICLE_INIT_SPHERE_POSITION 9u
/* RADIAL_VELOCITY uses the scaled spawn offset in position and the speed
 * sampled from min[0]/max[0]. The origin uses the positive Y direction. */
#define LWE_PARTICLE_INIT_RADIAL_VELOCITY 10u
typedef struct lwe_scene_particle_initializer {
    uint32_t kind;
    float sample[3];
    float min[3];
    float max[3];
    float multiplier[3];
    float position[3];
    float forward[3];
    float right[3];
    float exponent;
    float time_offset;
    float scale;
    float angle;
    uint32_t flags;
    uint32_t sequence_index;
    uint32_t sequence_count;
} lwe_scene_particle_initializer;
typedef lwe_status (*lwe_scene_particle_initializer_callback) (
    void* userdata, const lwe_scene_particle_initializer* input, float (*value)[3]
);
typedef struct lwe_scene_particle_evaluator_v1 {
    uint32_t struct_size;
    uint32_t abi_version;
    uint64_t generation;
    lwe_scene_particle_callback evaluate;
    lwe_scene_particle_step_callback step;
    lwe_scene_particle_curve_callback curve;
    lwe_scene_particle_oscillation_callback oscillate;
    lwe_scene_particle_events_callback events;
    lwe_scene_particle_follow_callback follow;
    lwe_scene_particle_initializer_callback initialize;
    void* userdata;
} lwe_scene_particle_evaluator_v1;
lwe_status lwe_scene_set_particle_evaluator_v1 (lwe_scene* scene, const lwe_scene_particle_evaluator_v1* evaluator);

/* Sample sprite-sheet frame coordinates (including the blend fraction) from
 * particle age and lifetime. Each active row is passed before expiry
 * compaction, so age can reach or exceed lifetime. Set frame in [0, frames)
 * for every row. Install once before the first render. The callback and
 * userdata must remain valid until stop/destroy. Do not retain pointers,
 * unwind, or reenter the scene from the callback. */
#define LWE_PARTICLE_ANIMATION_SEQUENCE 1u
typedef struct lwe_scene_particle_animation {
    uint32_t frames;
    uint32_t mode;
    float speed;
} lwe_scene_particle_animation;
typedef struct lwe_scene_particle_animation_row {
    float age;
    float lifetime;
    float frame;
} lwe_scene_particle_animation_row;
typedef lwe_status (*lwe_scene_particle_animation_callback) (
    void* userdata, const lwe_scene_particle_animation* input, lwe_scene_particle_animation_row* rows, uint32_t count
);
lwe_status lwe_scene_set_particle_animation_evaluator_v1 (
    lwe_scene* scene, uint64_t generation, lwe_scene_particle_animation_callback evaluate, void* userdata
);

lwe_status lwe_scene_update_frame (lwe_scene* scene, const lwe_scene_update* update);

typedef struct lwe_scene_pointer_sample {
    float x;
    float y;
    uint32_t buttons;
} lwe_scene_pointer_sample;

/* Up to 256 ordered pointer samples before the final state in update. Coordinates
 * and button bits match the frame snapshot. The samples are copied. */
lwe_status lwe_scene_update_with_pointer (
    lwe_scene* scene, const lwe_scene_update* update, const lwe_scene_pointer_sample* samples, uint32_t count
);
lwe_status lwe_scene_render (lwe_scene* scene, const lwe_scene_target* target);
lwe_status lwe_scene_resize (lwe_scene* scene, uint32_t width, uint32_t height);
lwe_status lwe_scene_set_property (lwe_scene* scene, lwe_string name, lwe_string value);
lwe_status lwe_scene_set_properties (lwe_scene* scene, const lwe_plan_property* properties, size_t count);
/* Release embedded video decoders and intermediate framebuffers, preserving Scene state.
 * Requires the original GL context. The host must retain its own final image.
 * The next render lazily recreates storage, including transparent history. */
lwe_status lwe_scene_trim_render_targets_v1 (lwe_scene* scene);
lwe_status lwe_scene_set_audio_paused (lwe_scene* scene, uint64_t generation, uint32_t paused);
/* Owner-thread operation; finite gain 0..1, mute 0/1. Generation must match.
 * Applies on the next SDL callback, multiplying the original volume. Muted/zero
 * gain still consumes PCM. Does not alter capture FFT or video-TEX mute.
 * Attach starts at gain 0 before device/stream startup; synchronous create at 1.
 * Returns LWE_FAILED if no playback device is available (including audio disabled).
 * Audio-enabled attach fails with LWE_FAILED if audio initialization fails;
 * synchronous create retains its silent fallback.
 * The host owns fade timing. Options sizes and ABI versions are unchanged. */
lwe_status lwe_scene_set_audio_gain (lwe_scene* scene, uint64_t generation, float gain, uint32_t mute);
lwe_status lwe_scene_stop (lwe_scene* scene);
lwe_status lwe_scene_destroy (lwe_scene** scene);
/* Copies the calling thread's last error (including NUL); returns required size.
 * NULL with capacity 0 queries size. Truncation always leaves a terminating NUL.
 * No library-owned buffer is exposed. Successful operations clear the error. */
size_t lwe_scene_error (char* buffer, size_t capacity);

#ifdef __cplusplus
}
#endif
#endif
