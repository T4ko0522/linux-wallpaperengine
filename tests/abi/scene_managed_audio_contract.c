#include "wallpaperengine/scene.h"
#include <assert.h>
#include <stddef.h>

_Static_assert (LWE_SCENE_ABI_VERSION == 5, "session ABI includes intermediate buffer limits");
_Static_assert (LWE_SCENE_ATTACH_VERSION == 1, "legacy attach version retained");
_Static_assert (sizeof (lwe_scene_audio_spec) == 20, "fixed-width audio spec");
_Static_assert (offsetof (lwe_scene_audio_bridge, context) == 8, "bridge prefix");
#if UINTPTR_MAX == UINT64_MAX
_Static_assert (sizeof (lwe_scene_options) == 168, "scene options size");
_Static_assert (sizeof (lwe_scene_attach_options) == 192, "scene attach size");
_Static_assert (sizeof (lwe_scene_audio_bridge) == 56, "v1 bridge size");
#endif
static lwe_status (*managed_attach) (
    lwe_scene_plan**, const lwe_scene_attach_options*, const lwe_scene_audio_bridge*, lwe_scene**
) = lwe_scene_attach_managed_audio_v1;
int main (void) {
    lwe_scene* scene = (lwe_scene*)1;
    assert (managed_attach (NULL, NULL, NULL, &scene) == LWE_INVALID_ARGUMENT);
    assert (scene == NULL);
    return 0;
}
