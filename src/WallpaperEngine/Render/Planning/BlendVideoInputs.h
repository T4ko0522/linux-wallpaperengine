#pragma once
namespace WallpaperEngine::Render::Planning {
// Only recognized source code with RGB-only normal blending can discard an input.
inline bool blendVideoInputUnused (bool recognized, int index, float multiply) {
    return recognized && index >= 1 && index <= 6 && multiply == 0.0f;
}
}
