#pragma once

#include <memory>
#include <vector>

#include "WallpaperEngine/Render/CObject.h"

using namespace WallpaperEngine;

namespace WallpaperEngine::Audio {
class AudioStream;
}

namespace WallpaperEngine::Render::Wallpapers {
class CScene;
}

namespace WallpaperEngine::Render::Objects {
using namespace WallpaperEngine::Data::Model;

class CSound final : public CObject {
public:
    CSound (Wallpapers::CScene& scene, const Sound& sound);
    ~CSound () override;

    void render () override;

private:
    std::vector<std::unique_ptr<Audio::AudioStream>> m_audioStreams;
};
} // namespace WallpaperEngine::Render::Objects
