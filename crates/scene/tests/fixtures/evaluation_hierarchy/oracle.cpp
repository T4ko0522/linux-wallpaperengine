#include "WallpaperEngine/Data/Builders/UserSettingBuilder.h"
#include "WallpaperEngine/Data/Model/Object.h"
#include "WallpaperEngine/Logging/Log.h"

#include <algorithm>
#include <cmath>
#include <iostream>
#include <nlohmann/json.hpp>

using namespace WallpaperEngine::Data::Model;
using WallpaperEngine::Data::Builders::UserSettingBuilder;
using nlohmann::json;

namespace {
// Stand-in for the render-object registry in legacy transform mode.
class CScene;
class CObject {
public:
    struct ResolvedTransform {
        glm::vec3 origin;
        glm::vec3 scale;
        float angle;
    };

    CObject (const CScene& scene, const Object& object) : scene (scene), object (object) {}
    const CScene& getScene () const { return scene; }
    const Object& getObject () const { return object; }
    static ResolvedTransform localTransform (const Object&);
    ResolvedTransform resolveTransform (const Object&) const;

private:
    const CScene& scene;
    const Object& object;
};

class CScene {
public:
    const CObject::ResolvedTransform* evaluatedObject (const Object&) const { return nullptr; }

    void add (const Object& object) { objects.try_emplace (object.id, *this, object); }

    const CObject* getObject (int id) const {
        const auto found = objects.find (id);
        return found != objects.end () ? &found->second : nullptr;
    }

private:
    std::map<int, CObject> objects;
};
} // namespace

#include "oracle-transform.inc"

namespace {
glm::vec3 vec3 (const json& value) {
    return { value.at (0).get<float> (), value.at (1).get<float> (), value.at (2).get<float> () };
}

json vec3 (const glm::vec3& value) { return { value.x, value.y, value.z }; }

UserSettingUniquePtr vectorSetting (const json& value) { return UserSettingBuilder::fromValue (vec3 (value)); }

UserSettingUniquePtr angleSetting (float value) {
    return UserSettingBuilder::fromValue (glm::vec3 (0.0f, 0.0f, value));
}

UserSettingUniquePtr visibleSetting (bool value) { return UserSettingBuilder::fromValue (value); }

ObjectUniquePtr build (const json& data) {
    const auto scale = data.at ("scale");
    const auto angle = data.at ("angle").get<float> ();
    const auto visible = data.at ("visible").get<bool> ();
    const auto parent = data.at ("parent");
    ObjectData common {
        .id = data.at ("id").get<int> (),
        .name = "",
        .dependencies = {},
        .parent = parent.is_null () ? std::nullopt : std::make_optional (parent.get<int> ()),
        .origin = vectorSetting (data.at ("origin")),
        .groupScale = vectorSetting (data.value ("group_scale", scale)),
        .groupAngles = angleSetting (data.value ("group_angle", angle)),
        .groupVisible = visibleSetting (data.value ("group_visible", visible)),
    };
    const auto kind = data.at ("kind").get<std::string> ();
    if (kind == "image") {
        ImageData typed {};
        typed.scale = vectorSetting (scale);
        typed.angles = angleSetting (angle);
        typed.visible = visibleSetting (visible);
        return std::make_unique<Image> (std::move (common), std::move (typed));
    }
    if (kind == "text") {
        TextData typed {};
        typed.scale = vectorSetting (scale);
        typed.visible = visibleSetting (visible);
        return std::make_unique<Text> (std::move (common), std::move (typed));
    }
    if (kind == "particle") {
        ParticleData typed {};
        typed.scale = vectorSetting (scale);
        typed.angles = angleSetting (angle);
        typed.visible = visibleSetting (visible);
        return std::make_unique<Particle> (std::move (common), std::move (typed));
    }
    if (kind == "sound") {
        return std::make_unique<Sound> (std::move (common), SoundData {});
    }
    return std::make_unique<Object> (std::move (common));
}

bool localVisible (const Object& object) {
    // Mirrors the visible value read by each render method. Generic objects
    // have no draw test; their group setting is exposed for this observation.
    if (const auto* image = dynamic_cast<const Image*> (&object)) {
        return image->visible->value->getBool ();
    }
    if (const auto* text = dynamic_cast<const Text*> (&object)) {
        return text->visible->value->getBool ();
    }
    if (const auto* particle = dynamic_cast<const Particle*> (&object)) {
        return particle->visible->value->getBool ();
    }
    return object.groupVisible->value->getBool ();
}

void update (Object& object, const json& data) {
    if (data.contains ("origin")) {
        object.origin = vectorSetting (data.at ("origin"));
    }
    if (data.contains ("scale")) {
        object.groupScale = vectorSetting (data.at ("scale"));
        if (auto* image = dynamic_cast<Image*> (&object)) {
            image->scale = vectorSetting (data.at ("scale"));
        } else if (auto* text = dynamic_cast<Text*> (&object)) {
            text->scale = vectorSetting (data.at ("scale"));
        }
    }
    if (data.contains ("angle")) {
        const auto angle = data.at ("angle").get<float> ();
        object.groupAngles = angleSetting (angle);
        if (auto* image = dynamic_cast<Image*> (&object)) {
            image->angles = angleSetting (angle);
        }
    }
    if (data.contains ("visible")) {
        const auto visible = data.at ("visible").get<bool> ();
        object.groupVisible = visibleSetting (visible);
        if (auto* image = dynamic_cast<Image*> (&object)) {
            image->visible = visibleSetting (visible);
        } else if (auto* text = dynamic_cast<Text*> (&object)) {
            text->visible = visibleSetting (visible);
        } else if (auto* particle = dynamic_cast<Particle*> (&object)) {
            particle->visible = visibleSetting (visible);
        }
    }
}

json snapshot (const CScene& scene, const ObjectList& objects) {
    auto result = json::array ();
    for (const auto& object : objects) {
        const auto transform = CObject (scene, *object).resolveTransform (*object);
        result.push_back ({
            { "id", object->id }, { "origin", vec3 (transform.origin) }, { "scale", vec3 (transform.scale) },
            { "angle", transform.angle }, { "visible", localVisible (*object) },
        });
    }
    return result;
}
} // namespace

int main () {
    sLog.addError (&std::cerr);
    json input;
    std::cin >> input;
    ObjectList objects;
    CScene scene;
    for (const auto& data : input.at ("objects")) {
        auto object = build (data);
        scene.add (*object);
        objects.push_back (std::move (object));
    }
    auto frames = json::array ({ snapshot (scene, objects) });
    for (const auto& frame : input.value ("snapshots", json::array ())) {
        for (const auto& patch : frame.at ("updates")) {
            const auto slot = patch.at ("slot").get<std::size_t> ();
            update (*objects.at (slot), patch);
        }
        frames.push_back (snapshot (scene, objects));
    }
    std::cout << frames.dump ();
}
