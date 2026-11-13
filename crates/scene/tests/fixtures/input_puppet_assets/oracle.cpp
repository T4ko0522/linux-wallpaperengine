#include "WallpaperEngine/Assets/SceneAssets.h"
#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Parsers/ProjectParser.h"
#include "WallpaperEngine/Data/Parsers/TextureParser.h"
#include "WallpaperEngine/Media/MediaSource.h"
#include "WallpaperEngine/Render/Planning/ImagePlan.h"

#include <iostream>

using namespace WallpaperEngine::Data::Model;
using namespace WallpaperEngine::Data::Parsers;

#include "oracle-texture-map.inc"

namespace {
class SnapshotMedia final : public WallpaperEngine::Media::MediaSource {
public:
    void update () override {}
};

JSON matrix (const glm::mat4& value) {
    auto result = JSON::array ();
    for (int column = 0; column < 4; ++column) {
        for (int row = 0; row < 4; ++row) {
            result.push_back (value[column][row]);
        }
    }
    return result;
}

JSON vec3 (const glm::vec3& value) { return { value.x, value.y, value.z }; }

std::string hex (const WallpaperEngine::Render::Evaluation::Sha256Digest& digest) {
    std::string result;
    for (const auto byte : digest) {
        result.push_back ("0123456789abcdef"[byte >> 4]);
        result.push_back ("0123456789abcdef"[byte & 15]);
    }
    return result;
}

JSON mesh (const PuppetModel& model) {
    if (model.vertices.empty ()) {
        return nullptr;
    }

    auto result = JSON {
        { "vertices", JSON::array () }, { "indices", model.indices },
        { "bones", JSON::array () }, { "clips", JSON::array () },
    };
    for (const auto& value : model.vertices) {
        result["vertices"].push_back ({
            { "position", vec3 (value.position) }, { "uv", { value.uv.x, value.uv.y } },
            { "bones", { value.bones.x, value.bones.y, value.bones.z, value.bones.w } },
            { "weights", { value.weights.x, value.weights.y, value.weights.z, value.weights.w } },
        });
    }
    for (const auto& bone : model.bones) {
        result["bones"].push_back ({
            { "parent", bone.parent }, { "bind_local", matrix (bone.bindLocal) },
            { "inverse_bind_world", matrix (bone.inverseBindWorld) },
        });
    }
    for (const auto& clip : model.clips) {
        auto tracks = JSON::array ();
        for (const auto& track : clip.tracks) {
            auto frames = JSON::array ();
            for (const auto& frame : track) {
                frames.push_back ({
                    { "position", vec3 (frame.position) }, { "rotation", vec3 (frame.rotation) },
                    { "scale", vec3 (frame.scale) },
                });
            }
            tracks.push_back (std::move (frames));
        }
        result["clips"].push_back ({
            { "id", clip.id }, { "fps", clip.fps }, { "loop", clip.loop }, { "tracks", std::move (tracks) },
        });
    }
    return result;
}
} // namespace

int main (int argc, char** argv) {
    if (argc != 4) {
        return 2;
    }
    sLog.addError (&std::cerr);
    SnapshotMedia media;
    try {
        auto assets = WallpaperEngine::Assets::createSceneAssets (argv[1], argv[2], media);
        const auto project = ProjectParser::parse (
            JSON { { "type", "scene" }, { "file", argv[3] }, { "title", "puppet oracle" } },
            std::move (assets)
        );
        auto models = JSON::array ();
        for (const auto& object : project->wallpaper->as<Scene> ()->objects) {
            if (const auto* image = dynamic_cast<const Image*> (object.get ())) {
                const auto& reference = image->model->puppet;
                const auto puppet = WallpaperEngine::Render::Planning::loadImagePuppet (*image, *project);
                models.push_back ({
                    { "model_reference", image->model->filename },
                    { "puppet_reference", reference ? JSON (*reference) : JSON (nullptr) },
                    { "mesh", mesh (puppet.mesh) },
                    { "source_digest", puppet.sourceDigest ? JSON (hex (*puppet.sourceDigest)) : JSON (nullptr) },
                });
            }
        }
        std::cout << JSON { { "models", models } }.dump ();
    } catch (const std::exception& error) {
        std::cerr << error.what () << '\n';
        return 1;
    }
}
