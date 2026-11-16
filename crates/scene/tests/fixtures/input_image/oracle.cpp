#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Parsers/EffectParser.h"
#include "WallpaperEngine/Data/Parsers/ModelParser.h"
#include "WallpaperEngine/Data/Parsers/ObjectParser.h"
#include "WallpaperEngine/Data/Parsers/ShaderConstantParser.h"
#include "WallpaperEngine/Data/Parsers/TextureParser.h"
#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"

#include <iostream>

using namespace WallpaperEngine::Data::Model;
using namespace WallpaperEngine::Data::Parsers;

#include "oracle-parser.inc"

namespace {
int stubPassCount;

// Explicit instantiation may name a private member. Expose only parseImage
// to this runner without changing any production declaration or parser body.
struct ImageParserAccess {
    using Signature = ImageUniquePtr (*) (const JSON&, const Project&, ObjectData, const std::string&, const ImportedImageModel*,
        std::vector<ImportedImageEffect>*);
    friend Signature imageParser (ImageParserAccess);
};
template <ImageParserAccess::Signature parse> struct ExposeImageParser {
    friend ImageParserAccess::Signature imageParser (ImageParserAccess) { return parse; }
};
template struct ExposeImageParser<&ObjectParser::parseImage>;

JSON setting (const UserSetting& s) {
    auto& value = *s.value;
    JSON data;
    switch (value.getType ()) {
    case DynamicValue::Null: data = nullptr; break;
    case DynamicValue::Boolean: data = value.getBool (); break;
    case DynamicValue::Int: data = value.getInt (); break;
    case DynamicValue::Float: data = value.getFloat (); break;
    case DynamicValue::String: data = value.getString (); break;
    case DynamicValue::Vec2: {
        auto v = value.getVec2 ();
        data = { v.x, v.y };
        break;
    }
    case DynamicValue::Vec3: {
        auto v = value.getVec3 ();
        data = { v.x, v.y, v.z };
        break;
    }
    case DynamicValue::Vec4: {
        auto v = value.getVec4 ();
        data = { v.x, v.y, v.z, v.w };
        break;
    }
    }

    JSON properties = JSON::object ();
    for (const auto& [key, property] : value.getProperties ()) {
        properties[key] = setting (*property);
    }
    return {
        { "type", value.getType () },
        { "value", data },
        { "script", value.getScriptSource () ? JSON (*value.getScriptSource ()) : JSON (nullptr) },
        { "properties", properties },
        { "condition", s.condition ? JSON { { "name", s.condition->name }, { "condition", s.condition->condition } }
                                   : JSON (nullptr) },
    };
}

JSON textures (const TextureMap& map) {
    JSON result = JSON::object ();
    for (const auto& [index, name] : map) {
        result[std::to_string (index)] = name;
    }
    return result;
}

JSON instanceCandidate (const JSON& it) {
    const auto instance = it.optional ("instance");
    if (!instance || !instance->is_object ()) {
        return nullptr;
    }
    // Parse the candidate independently of material pass availability. The
    // actual insert behavior is observed separately on the stub model below.
    const auto map = [&] (const char* key) {
        const auto entries = instance->optional (key);
        return entries ? textures (TextureParser::parseTextureMap (*entries)) : JSON::object ();
    };
    return { { "textures", map ("textures") }, { "usertextures", map ("usertextures") } };
}

JSON imageMetadata (const Image& image, const JSON& input) {
    JSON effects = JSON::array ();
    for (const auto& effect : image.effects) {
        JSON passes = JSON::array ();
        for (const auto& pass : effect->passOverrides) {
            JSON constants = JSON::object ();
            for (const auto& [key, constant] : pass->constants) {
                constants[key] = setting (*constant);
            }
            if (pass->shaderOverride) {
                throw std::logic_error ("Image pass now parses a shader override");
            }
            passes.push_back ({
                { "id", pass->id }, { "combos", pass->combos }, { "constantshadervalues", constants },
                { "textures", textures (pass->textures) }, { "usertextures", textures (pass->usertextures) },
            });
        }
        effects.push_back ({
            { "id", effect->id }, { "name", effect->name }, { "visible", setting (*effect->visible) },
            { "file", effect->effect->name }, { "passes", passes },
        });
    }

    JSON layers = JSON::array ();
    for (const auto& layer : image.animationLayers) {
        layers.push_back ({
            { "id", layer->id }, { "additive", layer->additive }, { "rate", setting (*layer->rate) },
            { "visible", setting (*layer->visible) }, { "blend", setting (*layer->blend) },
            { "animation", setting (*layer->animation) },
        });
    }

    return {
        { "model_reference", image.model->filename },
        { "scale", setting (*image.scale) },
        { "angles", setting (*image.angles) },
        { "visible", setting (*image.visible) },
        { "alpha", setting (*image.alpha) },
        { "color", setting (*image.color) },
        { "alignment", image.alignment },
        { "initial_size", { image.size.x, image.size.y } },
        { "parallaxDepth", setting (*image.parallaxDepth) },
        { "colorBlendMode", setting (*image.colorBlendMode) },
        { "brightness", setting (*image.brightness) },
        { "effects", effects },
        { "animationlayers", layers },
        { "instance", instanceCandidate (input) },
    };
}

JSON materialTextureMaps (const Material& material) {
    JSON result = JSON::array ();
    for (const auto& pass : material.passes) {
        result.push_back ({ { "textures", textures (pass->textures) },
                            { "usertextures", textures (pass->usertextures) } });
    }
    return result;
}
} // namespace

ModelUniquePtr ModelParser::load (const Project&, const std::string& filename) {
    auto model = std::make_unique<ModelStruct> ();
    model->filename = filename;
    model->material = std::make_unique<Material> ();
    if (stubPassCount == 2) {
        auto first = std::make_unique<MaterialPass> ();
        first->textures.emplace (0, "first-existing");
        first->usertextures.emplace (1, "first-user-existing");
        model->material->passes.push_back (std::move (first));
        auto second = std::make_unique<MaterialPass> ();
        second->textures.emplace (0, "second-existing");
        second->usertextures.emplace (1, "second-user-existing");
        model->material->passes.push_back (std::move (second));
    }
    return model;
}

EffectUniquePtr EffectParser::load (const Project&, const std::string& filename) {
    auto effect = std::make_unique<Effect> ();
    // Record the call argument, not an effect definition loaded from disk.
    effect->name = filename;
    return effect;
}

ModelUniquePtr ModelParser::import (const ImportedImageModel&, const Project&, const std::string&) {
    throw std::logic_error ("unexpected imported model in Image metadata oracle");
}

int main () {
    sLog.addError (&std::cerr);
    JSON request;
    std::cin >> request;
    stubPassCount = request.at ("stub_pass_count").get<int> ();
    const auto& input = request.at ("input");
    const Project project {};
    ImageUniquePtr image;
    try {
        image = imageParser (ImageParserAccess {}) (
            input, project, ObjectData {}, input.at ("image").get<std::string> (), nullptr, nullptr
        );
    } catch (const std::exception& error) {
        std::cerr << error.what () << '\n';
        std::cout << R"("rejected")";
        return 0;
    }
    std::cout << JSON {
        { "metadata", imageMetadata (*image, input) },
        { "stub_material_passes", materialTextureMaps (*image->model->material) },
    }.dump ();
}
