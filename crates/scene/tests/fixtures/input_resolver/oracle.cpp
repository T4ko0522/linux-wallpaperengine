#include "WallpaperEngine/Assets/SceneAssets.h"
#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Parsers/ProjectParser.h"
#include "WallpaperEngine/Data/Parsers/TextureParser.h"
#include "WallpaperEngine/Media/MediaSource.h"

#include <iostream>

using namespace WallpaperEngine::Data::Model;
using namespace WallpaperEngine::Data::Parsers;

#include "oracle-texture-map.inc"

namespace {
class SnapshotMedia final : public WallpaperEngine::Media::MediaSource {
public:
    void update () override {}
};

JSON material (const Material& value) {
    JSON shaders = JSON::array ();
    for (const auto& pass : value.passes) {
        shaders.push_back (pass->shader);
    }
    return { { "reference", value.filename }, { "shaders", shaders } };
}

JSON textures (const TextureMap& values) {
    JSON result = JSON::object ();
    for (const auto& [index, name] : values) {
        result[std::to_string (index)] = name;
    }
    return result;
}

JSON instanceTextureObservation (const Material& value) {
    JSON passes = JSON::array ();
    for (const auto& pass : value.passes) {
        passes.push_back ({
            { "textures", textures (pass->textures) },
            { "usertextures", textures (pass->usertextures) },
        });
    }
    return passes;
}

JSON objectGraph (const Scene& scene, const JSON& authored) {
    JSON objects = JSON::array ();
    JSON imageTextureObservations = JSON::array ();
    std::size_t index = 0;
    for (const auto& object : scene.objects) {
        JSON image = nullptr;
        JSON particle = nullptr;
        const char* kind = "base";
        if (const auto* value = dynamic_cast<const Image*> (object.get ())) {
            kind = "image";
            JSON effects = JSON::array ();
            const auto sourceEffects = authored.at ("objects").at (index).optional ("effects");
            std::size_t effectIndex = 0;
            for (const auto& effect : value->effects) {
                JSON materials = JSON::array ();
                for (const auto& pass : effect->effect->passes) {
                    materials.push_back (pass->material ? material (**pass->material) : JSON (nullptr));
                }
                // Effect does not store its source filename. Pair the native
                // effects, in parse order, with the authored file references.
                effects.push_back ({
                    { "reference", sourceEffects->at (effectIndex++).at ("file") },
                    { "name", effect->effect->name },
                    { "materials", materials },
                });
            }
            image = {
                { "model_reference", value->model->filename },
                { "material", material (*value->model->material) },
                { "initial_size", { value->size.x, value->size.y } },
                { "effects", effects },
            };
            imageTextureObservations.push_back ({
                { "object", index }, { "passes", instanceTextureObservation (*value->model->material) },
            });
        } else if (const auto* value = dynamic_cast<const Particle*> (object.get ())) {
            kind = "particle";
            particle = {
                { "definition_reference", value->particleFile.empty () ? JSON (nullptr) : JSON (value->particleFile) },
                { "max_count", value->maxCount },
                { "material", value->material ? material (*value->material->material) : JSON (nullptr) },
            };
        } else if (dynamic_cast<const Text*> (object.get ())) {
            kind = "text";
        } else if (dynamic_cast<const Sound*> (object.get ())) {
            kind = "sound";
        }
        objects.push_back ({
            { "kind", kind }, { "id", object->id }, { "name", object->name },
            { "image", image }, { "particle", particle },
        });
        ++index;
    }
    return {
        { "graph", { { "objects", objects } } },
        { "image_material_textures", imageTextureObservations },
    };
}
} // namespace

int main (int argc, char** argv) {
    if (argc != 4) {
        return 2;
    }
    sLog.addError (&std::cerr);
    SnapshotMedia media;
    ProjectUniquePtr project;
    JSON authored;
    try {
        auto assets = WallpaperEngine::Assets::createSceneAssets (argv[1], argv[2], media);
        // The Rust API receives a scene name. Supply that same argument to
        // ProjectParser, whose real WallpaperParser reads the scene again.
        authored = JSON::parse (assets->readString (argv[3]));
        project = ProjectParser::parse (
            JSON { { "type", "scene" }, { "file", argv[3] }, { "title", "fixture" } },
            std::move (assets)
        );
    } catch (const std::exception& error) {
        std::cerr << error.what () << '\n';
        std::cout << R"("rejected")";
        return 0;
    }
    std::cout << objectGraph (*project->wallpaper->as<Scene> (), authored).dump ();
}
