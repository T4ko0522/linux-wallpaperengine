#include "WallpaperEngine/Render/Planning/BlendVideoInputs.h"
#include <cassert>
#include <limits>

using WallpaperEngine::Render::Planning::blendVideoInputUnused;
int main () {
    assert (blendVideoInputUnused (true, 1, 0.0f));
    assert (blendVideoInputUnused (true, 6, -0.0f));
    assert (!blendVideoInputUnused (true, 1, 0.000001f));
    assert (!blendVideoInputUnused (true, 1, 1.0f));
    assert (!blendVideoInputUnused (true, 1, std::numeric_limits<float>::quiet_NaN ()));
    assert (!blendVideoInputUnused (false, 1, 0.0f));
    assert (!blendVideoInputUnused (true, 0, 0.0f));
    assert (!blendVideoInputUnused (true, 7, 0.0f));
}
