#pragma once

#include <cstddef>
#include <memory>

#include "WallpaperEngine/Scripting/ScriptableObject.h"

using namespace WallpaperEngine;

namespace WallpaperEngine::Audio {
class AudioStream;
}

namespace WallpaperEngine::Render::Wallpapers {
class CScene;
}

namespace WallpaperEngine::Render::Objects {
using namespace WallpaperEngine::Data::Model;

class CSound final : public Scripting::ScriptableObject {
public:
    CSound (Wallpapers::CScene& scene, const Sound& sound);
    ~CSound () override;

    void render () override;
    void play ();
    void pause ();
    void stop ();
    [[nodiscard]] bool isPlaying () const;

private:
    void startTrack (std::size_t track);

    std::unique_ptr<Audio::AudioStream> m_stream;
    std::size_t m_track = 0;
    bool m_paused = false;
};
} // namespace WallpaperEngine::Render::Objects
