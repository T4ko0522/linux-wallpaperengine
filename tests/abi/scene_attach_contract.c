#include "wallpaperengine/scene.h"
#include <assert.h>
int main (void) {
    lwe_scene* scene = (lwe_scene*)1;
    assert (lwe_scene_attach (0, 0, &scene) == LWE_INVALID_ARGUMENT);
    assert (scene == 0);
    lwe_shader_conversion* conversion = (lwe_shader_conversion*)1;
    assert (lwe_scene_plan_convert (0, 0, &conversion) == LWE_INVALID_ARGUMENT);
    assert (conversion == 0);
    assert (lwe_shader_conversion_destroy (&conversion) == LWE_OK);
    assert (LWE_REPREPARATION_REQUIRED != LWE_FAILED);
}
