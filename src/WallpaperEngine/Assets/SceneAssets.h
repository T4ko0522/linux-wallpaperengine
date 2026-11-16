#pragma once
#include "AssetLocator.h"
#include "wallpaperengine/scene.h"
namespace WallpaperEngine::Media {
class MediaSource;
}
namespace WallpaperEngine::Assets {
AssetLocatorUniquePtr createSceneAssets (
    const std::filesystem::path& path, const std::filesystem::path& assetsPath, Media::MediaSource& mediaSource,
    const lwe_scene_package_source* packages = nullptr
);
}
