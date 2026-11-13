#ifndef WALLPAPERENGINE_SCENE_H
#define WALLPAPERENGINE_SCENE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define LWE_SCENE_ABI_VERSION 1u

typedef struct lwe_scene lwe_scene;
typedef int32_t lwe_status;
#define LWE_OK 0
#define LWE_INVALID_ARGUMENT 1
#define LWE_UNSUPPORTED_VERSION 2
#define LWE_WRONG_THREAD 3
#define LWE_STOPPED 4
#define LWE_FAILED 5
#define LWE_STALE_GENERATION 6

typedef struct lwe_string {
    const char* data;
    size_t size;
} lwe_string;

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
    float initial_time; /* Initial timeline seconds, including script initialization. */
    float initial_daytime; /* Initial local day fraction, 0..1. */
    int64_t unix_time_ms; /* Unix epoch milliseconds, including script initialization. */
    void* gl_userdata;
    void* (*get_proc_address) (void* userdata, const char* name);
} lwe_scene_options;

typedef struct lwe_scene_update {
    uint32_t struct_size;
    uint64_t generation;
    float time;
    float delta_time;
    float daytime;
    int64_t unix_time_ms;
    float mouse_x;
    float mouse_y;
    uint32_t mouse_buttons; /* bit 0: left, bit 1: right */
    uint32_t media_available;
    uint32_t playback_state; /* 0: stopped, 1: playing, 2: paused */
    lwe_string title;
    lwe_string artist;
    lwe_string album;
    lwe_string artwork_url;
    double duration;
    double position;
    float audio16[16];
    float audio32[32];
    float audio64[64];
} lwe_scene_update;

typedef struct lwe_scene_target {
    uint32_t struct_size;
    uint32_t framebuffer;
    uint32_t flip_y;
} lwe_scene_target;

/* CPU-only stage. No RenderContext, GL current, audio or live Scene is used.
 * Independent plans may be created concurrently. A plan is immutable; read calls
 * may overlap, but attach/destroy must run exclusively after all read/convert/program-set-prepare
 * calls and any other attach/destroy call on that plan finish.
 * Strings are copied. Properties are applied to the parsed snapshot before
 * enumeration. No shader syntax validation happens until roundtrip conversion.
 * Existing synchronous session ABI remains version 1, unchanged. */
#define LWE_SCENE_PLAN_VERSION 1u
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
} lwe_scene_plan_options;
lwe_status lwe_scene_plan_create (const lwe_scene_plan_options* options, lwe_scene_plan** out_plan);
/* CPU-only preparation with the mandatory LWMP v1 mesh packet. The packet is
 * borrowed for the call. The host must derive each mesh and its source digest
 * from the same verified MDL. Native checks structure and authored references,
 * without opening the MDL. Imported meshes need external frame evaluation
 * before rendering. */
lwe_status lwe_scene_plan_create_with_meshes_v1 (
    const lwe_scene_plan_options* options, const uint8_t* packet, size_t packet_size, lwe_scene_plan** out_plan
);
lwe_status lwe_scene_plan_count (const lwe_scene_plan* plan, uint32_t* count);
/* One UTF-8 JSON object including generation, pass_id, variant_id, shader,
 * vertex, fragment, transform_version, roundtrip_required, output and declared
 * connections. Pass IDs use authored indices, unaffected by visibility changes.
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
/* Synchronous, owner-thread CPU evaluation. Input is LWET v1 kind 3;
 * output must be an exact LWET v1 kind 2 packet for that input frame.
 * Buffers belong to native and are valid only during the callback. No callback
 * may retain buffers, throw/unwind, or reenter any API on the same session. */
#define LWE_SCENE_EVALUATOR_VERSION 1u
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
/* Install once, before the first render. Copies and validates the LWET v1 asset
 * layout against the parsed scene. Callback/userdata must remain valid until
 * stop/destroy. Initial resource setup is unchanged; subsequent Image/Text
 * frames consume external transforms/poses without legacy per-frame evaluation.
 * Text script writes trigger a new evaluation revision before consumption.
 * Callback failure makes that frame non-retryable; a new update may recover.
 * There is no fallback to legacy evaluation after installation. */
lwe_status lwe_scene_set_evaluator_v1 (lwe_scene* scene, const lwe_scene_evaluator_v1* evaluator);

lwe_status lwe_scene_update_frame (lwe_scene* scene, const lwe_scene_update* update);
lwe_status lwe_scene_render (lwe_scene* scene, const lwe_scene_target* target);
lwe_status lwe_scene_resize (lwe_scene* scene, uint32_t width, uint32_t height);
lwe_status lwe_scene_set_property (lwe_scene* scene, lwe_string name, lwe_string value);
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
