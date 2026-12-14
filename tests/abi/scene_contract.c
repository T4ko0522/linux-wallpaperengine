#include "wallpaperengine/scene.h"
#include <assert.h>
#include <math.h>
#include <string.h>

static void* no_gl (void* userdata, const char* name) {
    (void)userdata;
    (void)name;
    return NULL;
}

int main (void) {
    lwe_scene* scene = NULL;
    lwe_scene_options options = { 0 };
    options.struct_size = sizeof (options);
    options.abi_version = LWE_SCENE_ABI_VERSION + 1;
    assert (lwe_scene_create (&options, &scene) == LWE_UNSUPPORTED_VERSION);
    assert (scene == NULL);
    char error[256];
    assert (lwe_scene_error (error, sizeof (error)) > 1);
    assert (strstr (error, "version") != NULL);
    const size_t required = lwe_scene_error (NULL, 0);
    char short_error[2] = { 'x', 'x' };
    assert (lwe_scene_error (short_error, sizeof (short_error)) == required);
    assert (short_error[0] != 0 && short_error[1] == 0);
    assert (lwe_scene_create (NULL, &scene) == LWE_INVALID_ARGUMENT);
    assert (scene == NULL);
    options.abi_version = 1;
    assert (lwe_scene_create (&options, &scene) == LWE_UNSUPPORTED_VERSION);
    assert (scene == NULL);
    options.abi_version = LWE_SCENE_ABI_VERSION;
    options.struct_size = 1;
    assert (lwe_scene_create (&options, &scene) == LWE_INVALID_ARGUMENT);
    options.struct_size = sizeof (options);
    options.initial_time = NAN;
    assert (lwe_scene_create (&options, &scene) == LWE_INVALID_ARGUMENT);
    lwe_scene_error (error, sizeof (error));
    assert (strstr (error, "clock") != NULL);
    options.initial_time = 0;
    options.unix_time_ms = 8640000000000001LL;
    assert (lwe_scene_create (&options, &scene) == LWE_INVALID_ARGUMENT);
    lwe_scene_error (error, sizeof (error));
    assert (strstr (error, "clock") != NULL);
    options.unix_time_ms = 0;
    options.width = 160;
    options.height = 96;
    options.get_proc_address = no_gl;
    options.disable_particles = 2;
    assert (lwe_scene_create (&options, &scene) == LWE_INVALID_ARGUMENT);
    lwe_scene_error (error, sizeof (error));
    assert (strstr (error, "render settings") != NULL);
    options.disable_particles = 0;
    options.disable_mouse_trails = 2;
    assert (lwe_scene_create (&options, &scene) == LWE_INVALID_ARGUMENT);
    lwe_scene_error (error, sizeof (error));
    assert (strstr (error, "render settings") != NULL);
    options.disable_mouse_trails = 0;
    options.disable_parallax = 2;
    assert (lwe_scene_create (&options, &scene) == LWE_INVALID_ARGUMENT);
    lwe_scene_error (error, sizeof (error));
    assert (strstr (error, "render settings") != NULL);
    options.disable_parallax = 0;
    options.hardware_decoder = 3;
    assert (lwe_scene_create (&options, &scene) == LWE_INVALID_ARGUMENT);
    lwe_scene_error (error, sizeof (error));
    assert (strstr (error, "hardware decoder") != NULL);
    options.hardware_decoder = LWE_HWDEC_AUTO;
    options.scaling = 4;
    assert (lwe_scene_create (&options, &scene) == LWE_INVALID_ARGUMENT);
    lwe_scene_error (error, sizeof (error));
    assert (strstr (error, "presentation") != NULL);
    options.scaling = LWE_SCALING_STRETCH;
    options.debug.flags = 32;
    assert (lwe_scene_create (&options, &scene) == LWE_INVALID_ARGUMENT);
    lwe_scene_error (error, sizeof (error));
    assert (strstr (error, "debug flags") != NULL);
    options.debug.flags = 0;
    options.debug.skip_effect_count = 1;
    assert (lwe_scene_create (&options, &scene) == LWE_INVALID_ARGUMENT);
    lwe_scene_error (error, sizeof (error));
    assert (strstr (error, "debug filters") != NULL);
    assert (lwe_scene_destroy (&scene) == LWE_OK);
    assert (lwe_scene_stop (NULL) == LWE_INVALID_ARGUMENT);
    return 0;
}
