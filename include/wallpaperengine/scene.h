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

/* UTF-8 slices are copied during the call. No terminating NUL is required.
 * All session calls are serialized on the creating thread, with the original
 * OpenGL 3.3 context current. All simultaneously live sessions must use the
 * same GL context. Do not reinitialize GLEW with another context while sessions
 * are live. The host owns context, FBO and presentation.
 * GL state is clobbered; see docs/SCENE_ABI.md for the complete contract. */
lwe_status lwe_scene_create (const lwe_scene_options* options, lwe_scene** out_scene);
lwe_status lwe_scene_update_frame (lwe_scene* scene, const lwe_scene_update* update);
lwe_status lwe_scene_render (lwe_scene* scene, const lwe_scene_target* target);
lwe_status lwe_scene_resize (lwe_scene* scene, uint32_t width, uint32_t height);
lwe_status lwe_scene_set_property (lwe_scene* scene, lwe_string name, lwe_string value);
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
