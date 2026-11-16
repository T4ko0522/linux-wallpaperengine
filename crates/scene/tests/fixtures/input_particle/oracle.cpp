#include "WallpaperEngine/Data/Builders/ColorBuilder.h"
#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Parsers/MaterialParser.h"
#include "WallpaperEngine/Data/Parsers/ObjectParser.h"
#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"

#include "WallpaperEngine/Data/Utils/ScopeGuard.h"

#include <algorithm>
#include <glm/gtc/constants.hpp>
#include <iostream>
#include <sstream>

using namespace WallpaperEngine::Data::Model;
using namespace WallpaperEngine::Data::Parsers;

namespace WallpaperEngine::Render::Evaluation {
ImportedParticleBehaviors decodeParticleBehaviors (std::string_view, const Data::Model::Properties&) {
    throw std::runtime_error ("typed behaviors are outside the authored Particle oracle");
}
}

#include "oracle-parser.inc"

namespace {
// Expose the private parser to the harness via explicit instantiation.
struct ParticleParserAccess {
    using Signature = ParticleUniquePtr (*) (const JSON&, const Project&, ObjectData,
        std::vector<std::string>&, size_t&, ImportedParticleSettings*);
    friend Signature particleParser (ParticleParserAccess);
};
template <ParticleParserAccess::Signature parse> struct ExposeParticleParser {
    friend ParticleParserAccess::Signature particleParser (ParticleParserAccess) { return parse; }
};
template struct ExposeParticleParser<&ObjectParser::parseParticle>;

JSON referenceDefinition = JSON::object ();
bool failReference;
std::vector<std::string> particleReads;
std::vector<std::string> materialLoads;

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

JSON wrapperMetadata (const Particle& particle) {
    const auto& instance = particle.instanceOverride;
    return {
        { "particle_file", particle.particleFile },
        { "scale", setting (*particle.scale) },
        { "angles", setting (*particle.angles) },
        { "visible", setting (*particle.visible) },
        { "parallaxDepth", setting (*particle.parallaxDepth) },
        { "instanceoverride", {
            { "enabled", setting (*instance.enabled) },
            { "alpha", setting (*instance.alpha) },
            { "size", setting (*instance.size) },
            { "lifetime", setting (*instance.lifetime) },
            { "rate", setting (*instance.rate) },
            { "speed", setting (*instance.speed) },
            { "count", setting (*instance.count) },
            { "color", setting (*instance.color) },
            { "colorn", setting (*instance.colorn) },
        } },
    };
}
} // namespace

WallpaperEngine::Assets::AssetLocator::AssetLocator (ContainerUniquePtr filesystem) :
    m_filesystem (std::move (filesystem)) {}

std::string WallpaperEngine::Assets::AssetLocator::readString (const std::filesystem::path& filename) const {
    particleReads.push_back (filename.string ());
    if (failReference) {
        throw std::runtime_error ("fixture particle read failure");
    }
    return referenceDefinition.dump ();
}

MaterialUniquePtr MaterialParser::load (const Project&, const std::string& filename) {
    materialLoads.push_back (filename);
    return std::make_unique<Material> (Material { .filename = filename, .passes = {} });
}

int main () {
    sLog.addError (&std::cerr);
    JSON request;
    std::cin >> request;
    referenceDefinition = request.at ("reference_definition");
    failReference = request.at ("fail_reference").get<bool> ();
    const auto& input = request.at ("input");
    Project project {};
    project.assetLocator = std::make_shared<WallpaperEngine::Assets::AssetLocator> (nullptr);
    ParticleUniquePtr particle;
    try {
        std::vector<std::string> ancestors;
        size_t children = 0;
        ObjectData base {};
        base.groupScale = WallpaperEngine::Data::Builders::UserSettingBuilder::fromValue (glm::vec3 (1.0f));
        base.groupAngles = WallpaperEngine::Data::Builders::UserSettingBuilder::fromValue (glm::vec3 (0.0f));
        particle = particleParser (ParticleParserAccess {}) (
            input, project, std::move (base), ancestors, children, nullptr
        );
    } catch (const std::exception& error) {
        std::cerr << error.what () << '\n';
        std::cout << R"("rejected")";
        return 0;
    }
    std::cout << JSON {
        { "metadata", wrapperMetadata (*particle) },
        { "particle_reads", particleReads },
        { "material_loads", materialLoads },
    }.dump ();
}
