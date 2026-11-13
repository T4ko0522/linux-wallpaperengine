#include "WallpaperEngine/Assets/SceneAssets.h"
#include "WallpaperEngine/Media/MediaSource.h"

#include <iostream>
#include <nlohmann/json.hpp>

namespace {
class SnapshotMedia final : public WallpaperEngine::Media::MediaSource {
public:
    void update () override {}
};
} // namespace

int main (int argc, char** argv) {
    if (argc != 3) {
        return 2;
    }
    SnapshotMedia media;
    WallpaperEngine::Assets::AssetLocatorUniquePtr assets;
    try {
        assets = WallpaperEngine::Assets::createSceneAssets (argv[1], argv[2], media);
    } catch (const std::runtime_error& error) {
        std::cout << nlohmann::json { { "mount_error", error.what () } }.dump ();
        return 0;
    }

    nlohmann::json queries;
    std::cin >> queries;
    auto results = nlohmann::json::array ();
    for (const auto& path : queries) {
        try {
            results.push_back (assets->readString (path.get<std::string> ()));
        } catch (const std::runtime_error& error) {
            results.push_back ({ { "read_error", error.what () } });
        }
    }
    std::cout << results.dump ();
}
