#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Parsers/ObjectParser.h"
#include "WallpaperEngine/Data/Parsers/ModelParser.h"
#include "WallpaperEngine/Data/Parsers/WallpaperParser.h"
#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"

#include <iostream>
#include <iterator>
#include <string_view>

using namespace WallpaperEngine::Data::Model;
using namespace WallpaperEngine::Data::Parsers;

namespace {
std::string sceneSource;
std::vector<std::string_view> objectKinds;
}

#include "oracle-parser.inc"

ImageUniquePtr ObjectParser::importImage (
    ImportedImage&, ObjectData, const ImportedImageModel&, const Project&, std::vector<ImportedImageEffect>&
) {
    throw std::runtime_error ("typed Image is outside the authored Scene oracle");
}

ParticleUniquePtr ObjectParser::importParticle (const JSON&, const Project&, ObjectData, ImportedParticleSettings&) {
    throw std::runtime_error ("typed Particle is outside the authored Scene oracle");
}

namespace {
// Explicit instantiation may name private members. Invoke the real Scene
// branch directly without linking unrelated video and web parser branches.
struct SceneParserAccess {
    using Signature = SceneUniquePtr (*) (const JSON&, Project&, std::optional<std::span<const ImportedImageModel>>);
    friend Signature sceneParser (SceneParserAccess);
};
template <SceneParserAccess::Signature parse> struct ExposeSceneParser {
    friend SceneParserAccess::Signature sceneParser (SceneParserAccess) { return parse; }
};
template struct ExposeSceneParser<&WallpaperParser::parseScene>;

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

JSON settings (const Scene& scene) {
    const auto& c = scene.camera;
    return {
        { "center", { c.configuration.center.x, c.configuration.center.y, c.configuration.center.z } },
        { "eye", { c.configuration.eye.x, c.configuration.eye.y, c.configuration.eye.z } },
        { "up", { c.configuration.up.x, c.configuration.up.y, c.configuration.up.z } },
        { "projection", { c.projection.width, c.projection.height, c.projection.isAuto } },
        { "camerapreview", c.preview },
        { "ambientcolor", setting (*scene.colors.ambient) },
        { "skylightcolor", setting (*scene.colors.skylight) },
        { "clearcolor", setting (*scene.colors.clear) },
        { "camerafade", setting (*c.fade) },
        { "bloom", setting (*c.bloom.enabled) },
        { "bloomstrength", setting (*c.bloom.strength) },
        { "bloomthreshold", setting (*c.bloom.threshold) },
        { "cameraparallax", setting (*c.parallax.enabled) },
        { "cameraparallaxamount", setting (*c.parallax.amount) },
        { "cameraparallaxdelay", setting (*c.parallax.delay) },
        { "cameraparallaxmouseinfluence", setting (*c.parallax.mouseInfluence) },
        { "camerashake", setting (*c.shake.enabled) },
        { "camerashakeamplitude", setting (*c.shake.amplitude) },
        { "camerashakeroughness", setting (*c.shake.roughness) },
        { "camerashakespeed", setting (*c.shake.speed) },
        { "nearz", setting (*c.projection.nearz) },
        { "farz", setting (*c.projection.farz) },
        { "fov", setting (*c.projection.fov) },
    };
}

JSON objects (const Scene& scene) {
    if (scene.objects.size () != objectKinds.size ()) {
        throw std::logic_error ("Object kind trace disagrees with parseObjects result size");
    }
    JSON result = JSON::array ();
    for (std::size_t index = 0; index < scene.objects.size (); ++index) {
        const auto& object = scene.objects[index];
        JSON common = {
            { "id", object->id }, { "name", object->name }, { "dependencies", object->dependencies },
            { "parent", object->parent ? JSON (*object->parent) : JSON (nullptr) },
            { "origin", setting (*object->origin) }, { "scale", setting (*object->groupScale) },
            { "angles", setting (*object->groupAngles) }, { "visible", setting (*object->groupVisible) },
        };
        JSON sound = nullptr;
        if (const auto* typed = dynamic_cast<const Sound*> (object.get ())) {
            sound = {
                { "sounds", typed->sounds },
                { "playbackmode", typed->playbackmode ? JSON (*typed->playbackmode) : JSON (nullptr) },
            };
        }
        result.push_back ({ { "kind", objectKinds[index] }, { "common", common }, { "sound", sound } });
    }
    return result;
}
} // namespace

WallpaperEngine::Assets::AssetLocator::AssetLocator (ContainerUniquePtr filesystem) :
    m_filesystem (std::move (filesystem)) {}

std::string WallpaperEngine::Assets::AssetLocator::readString (const std::filesystem::path& filename) const {
    if (filename != "fixture-scene.json") {
        throw std::logic_error ("Unexpected asset lookup");
    }
    return sceneSource;
}

int main () {
    sLog.addError (&std::cerr);
    sceneSource.assign (std::istreambuf_iterator<char> (std::cin), std::istreambuf_iterator<char> ());
    Project project {};
    project.assetLocator = std::make_shared<WallpaperEngine::Assets::AssetLocator> (nullptr);
    SceneUniquePtr scene;
    try {
        scene = sceneParser (SceneParserAccess {}) (JSON ("fixture-scene.json"), project, std::nullopt);
    } catch (const std::exception& error) {
        std::cerr << error.what () << '\n';
        std::cout << R"("rejected")";
        return 0;
    }
    std::cout << JSON { { "settings", settings (*scene) }, { "objects", objects (*scene) } }.dump ();
}
