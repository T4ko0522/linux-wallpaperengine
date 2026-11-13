#include "wallpaperengine/scene.h"
#include <assert.h>
#include <stddef.h>

int main (void) {
    lwe_scene_evaluator_v1 options = { 0 };
    options.struct_size = sizeof (options);
    options.abi_version = LWE_SCENE_EVALUATOR_VERSION;
    assert (offsetof (lwe_scene_evaluator_v1, generation) == 8);
    assert (lwe_scene_set_evaluator_v1 (NULL, &options) == LWE_INVALID_ARGUMENT);
    assert (lwe_scene_set_evaluator_v1 (NULL, NULL) == LWE_INVALID_ARGUMENT);
    lwe_scene_plan* plan = NULL;
    assert (lwe_scene_plan_create_with_meshes_v1 (NULL, NULL, 0, &plan) == LWE_INVALID_ARGUMENT);
    assert (plan == NULL);
    return 0;
}
