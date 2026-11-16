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
    using Signature
	= ParticleUniquePtr (*) (const JSON&, const Project&, ObjectData, std::vector<std::string>&, size_t&, ImportedParticleSettings*);
    friend Signature particleParser (ParticleParserAccess);
};
template <ParticleParserAccess::Signature parse> struct ExposeParticleParser {
    friend ParticleParserAccess::Signature particleParser (ParticleParserAccess) { return parse; }
};
template struct ExposeParticleParser<&ObjectParser::parseParticle>;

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

template <glm::length_t length, typename T, glm::qualifier qualifier>
JSON vector (const glm::vec<length, T, qualifier>& value) {
    JSON result = JSON::array ();
    for (glm::length_t index = 0; index < length; ++index) {
        result.push_back (value[index]);
    }
    return result;
}

JSON field (const UserSettingUniquePtr& value) { return setting (*value); }
JSON field (int value) { return value; }

JSON emitter (const ParticleEmitter& value) {
    return {
        { "id", value.id }, { "name", value.name }, { "directions", vector (value.directions) },
        { "distance_min", vector (value.distanceMin) }, { "distance_max", vector (value.distanceMax) },
        { "origin", vector (value.origin) }, { "sign", vector (value.sign) },
        { "instantaneous", value.instantaneous }, { "speed_min", value.speedMin }, { "speed_max", value.speedMax },
        { "rate", value.rate }, { "control_point", value.controlPoint }, { "flags", value.flags },
        { "cone", value.cone }, { "delay", value.delay }, { "duration", value.duration },
        { "audio_processing_bounds", vector (value.audioProcessingBounds) },
        { "audio_processing_exponent", value.audioProcessingExponent },
        { "audio_processing_frequency_start", value.audioProcessingFrequencyStart },
        { "audio_processing_frequency_end", value.audioProcessingFrequencyEnd },
        { "audio_processing_mode", value.audioProcessingMode },
        { "min_periodic_delay", value.minPeriodicDelay }, { "max_periodic_delay", value.maxPeriodicDelay },
        { "min_periodic_duration", value.minPeriodicDuration }, { "max_periodic_duration", value.maxPeriodicDuration },
    };
}

JSON renderer (const ParticleRenderer& value) {
    return {
        { "name", value.name }, { "length", value.length }, { "max_length", value.maxLength },
        { "min_length", value.minLength }, { "subdivision", value.subdivision }, { "segments", value.segments },
        { "uv_scale", value.uvScale }, { "uv_scrolling", value.uvScrolling }, { "uv_smoothing", value.uvSmoothing },
        { "fade_alpha", value.fadeAlpha }, { "fade_size", value.fadeSize },
    };
}

JSON controlPoint (const ParticleControlPoint& value) {
    return {
        { "id", value.id }, { "flags", value.flags }, { "offset", vector (value.offset) },
        { "lock_to_pointer", value.lockToPointer }, { "parent_control_point", value.parentControlPoint },
    };
}

JSON child (const ParticleChild& value) {
    return {
        { "kind", value.type }, { "name", value.name }, { "max_count", value.maxCount },
        { "control_point_start_index", value.controlPointStartIndex }, { "set_control_points", value.setControlPoints },
	{ "probability", value.probability },
        { "angles", vector (value.angles) }, { "origin", vector (value.origin) }, { "scale", vector (value.scale) },
        { "particle_reference", value.particleFile },
    };
}

// Only serialize values already produced by the native parser. The switch
// here identifies real native types and fails if the parser adds a new one.
#define FIELD(key, member) { key, field (value->member) }
#define CASE(type, name, ...) \
    if (const auto* value = dynamic_cast<const type*> (&input)) { \
        return { { "kind", name }, __VA_ARGS__ }; \
    }
#define MIN_MAX FIELD ("min", min), FIELD ("max", max)
#define EXTRAPOLATION_FIELDS \
    FIELD ("start_time", startTime), FIELD ("end_time", endTime), \
    FIELD ("start_value", startValue), FIELD ("end_value", endValue)
#define OSCILLATION_FIELDS \
    FIELD ("frequency_min", frequencyMin), FIELD ("frequency_max", frequencyMax), \
    FIELD ("scale_min", scaleMin), FIELD ("scale_max", scaleMax), \
    FIELD ("phase_min", phaseMin), FIELD ("phase_max", phaseMax)
#define AUDIO_PROCESSING_FIELDS \
    FIELD ("audio_processing_mode", audioProcessingMode), FIELD ("audio_processing_bounds", audioProcessingBounds)

JSON initializer (const ParticleInitializerBase& input) {
    CASE (ColorRandomInitializer, "colorrandom", MIN_MAX)
    CASE (SizeRandomInitializer, "sizerandom", MIN_MAX, FIELD ("exponent", exponent))
    CASE (AlphaRandomInitializer, "alpharandom", MIN_MAX)
    CASE (LifetimeRandomInitializer, "lifetimerandom", MIN_MAX)
    CASE (VelocityRandomInitializer, "velocityrandom", MIN_MAX)
    CASE (RotationRandomInitializer, "rotationrandom", MIN_MAX)
    CASE (AngularVelocityRandomInitializer, "angularvelocityrandom", MIN_MAX, FIELD ("exponent", exponent))
    CASE (TurbulentVelocityRandomInitializer, "turbulentvelocityrandom",
        FIELD ("speed_min", speedMin), FIELD ("speed_max", speedMax), FIELD ("scale", scale),
        FIELD ("offset", offset), FIELD ("forward", forward), FIELD ("time_scale", timeScale),
        FIELD ("phase_min", phaseMin), FIELD ("phase_max", phaseMax), FIELD ("right", right))
    CASE (MapSequenceAroundControlPointInitializer, "mapsequencearoundcontrolpoint",
        FIELD ("control_point", controlPoint), FIELD ("count", count),
        FIELD ("speed_min", speedMin), FIELD ("speed_max", speedMax))
    throw std::logic_error ("Unexpected native particle initializer type");
}

JSON operation (const ParticleOperatorBase& input) {
    CASE (MovementOperator, "movement", FIELD ("drag", drag), FIELD ("gravity", gravity))
    CASE (AngularMovementOperator, "angularmovement", FIELD ("drag", drag), FIELD ("force", force))
    CASE (AlphaFadeOperator, "alphafade", FIELD ("fade_in_time", fadeInTime), FIELD ("fade_out_time", fadeOutTime))
    CASE (SizeChangeOperator, "sizechange", EXTRAPOLATION_FIELDS)
    CASE (AlphaChangeOperator, "alphachange", EXTRAPOLATION_FIELDS)
    CASE (ColorChangeOperator, "colorchange", EXTRAPOLATION_FIELDS)
    CASE (TurbulenceOperator, "turbulence",
        FIELD ("scale", scale), FIELD ("speed_min", speedMin), FIELD ("speed_max", speedMax),
        FIELD ("time_scale", timeScale), FIELD ("mask", mask),
        FIELD ("phase_min", phaseMin), FIELD ("phase_max", phaseMax),
        AUDIO_PROCESSING_FIELDS, FIELD ("audio_processing_exponent", audioProcessingExponent),
        FIELD ("audio_processing_frequency_start", audioProcessingFrequencyStart),
        FIELD ("audio_processing_frequency_end", audioProcessingFrequencyEnd))
    CASE (VortexOperator, "vortex",
        FIELD ("control_point", controlPoint), FIELD ("flags", flags),
        FIELD ("axis", axis), FIELD ("offset", offset), FIELD ("distance_inner", distanceInner),
        FIELD ("distance_outer", distanceOuter), FIELD ("speed_inner", speedInner), FIELD ("speed_outer", speedOuter),
        FIELD ("center_force", centerForce), FIELD ("ring_radius", ringRadius), FIELD ("ring_width", ringWidth),
        FIELD ("ring_pull_distance", ringPullDistance), FIELD ("ring_pull_force", ringPullForce), AUDIO_PROCESSING_FIELDS,
	FIELD ("audio_processing_exponent", audioProcessingExponent),
	FIELD ("audio_processing_frequency_start", audioProcessingFrequencyStart),
	FIELD ("audio_processing_frequency_end", audioProcessingFrequencyEnd))
    CASE (ControlPointAttractOperator, "controlpointattract",
        FIELD ("control_point", controlPoint), FIELD ("origin", origin), FIELD ("scale", scale),
        FIELD ("threshold", threshold))
    CASE (OscillateAlphaOperator, "oscillatealpha", OSCILLATION_FIELDS)
    CASE (OscillateSizeOperator, "oscillatesize", OSCILLATION_FIELDS)
    CASE (OscillatePositionOperator, "oscillateposition", OSCILLATION_FIELDS, FIELD ("mask", mask))
    throw std::logic_error ("Unexpected native particle operator type");
}
#undef FIELD
#undef CASE
#undef MIN_MAX
#undef EXTRAPOLATION_FIELDS
#undef OSCILLATION_FIELDS
#undef AUDIO_PROCESSING_FIELDS

template <typename Collection, typename Serialize>
JSON array (const Collection& collection, Serialize serialize) {
    JSON result = JSON::array ();
    for (const auto& value : collection) {
        result.push_back (serialize (value));
    }
    return result;
}

JSON definition (const Particle& particle) {
    return {
        { "material_reference", particle.material ? JSON (particle.material->filename) : JSON (nullptr) },
        { "animation_mode", particle.animationMode },
        { "sequence_multiplier", particle.sequenceMultiplier },
        { "max_count", particle.maxCount },
        { "start_time", particle.startTime },
        { "flags", particle.flags },
        { "emitters", array (particle.emitters, emitter) },
        { "initializers", array (particle.initializers, [] (const auto& value) { return initializer (*value); }) },
        { "operators", array (particle.operators, [] (const auto& value) { return operation (*value); }) },
        { "renderers", array (particle.renderers, renderer) },
        { "control_points", array (particle.controlPoints, controlPoint) },
        { "children", array (particle.children, child) },
    };
}
} // namespace

WallpaperEngine::Assets::AssetLocator::AssetLocator (ContainerUniquePtr filesystem) :
    m_filesystem (std::move (filesystem)) {}

std::string WallpaperEngine::Assets::AssetLocator::readString (const std::filesystem::path&) const {
    throw std::logic_error ("Unexpected particle definition lookup");
}

MaterialUniquePtr MaterialParser::load (const Project&, const std::string& filename) {
    // Preserve the authored reference for observation without resolving it.
    return std::make_unique<Material> (Material { .filename = filename, .passes = {} });
}

int main () {
    sLog.addError (&std::cerr);
    JSON input;
    std::cin >> input;
    Project project {};
    project.assetLocator = std::make_shared<WallpaperEngine::Assets::AssetLocator> (nullptr);
    ParticleUniquePtr particle;
    try {
        std::vector<std::string> ancestors;
        size_t staticChildren = 0;
        ObjectData base {
            .groupScale = WallpaperEngine::Data::Builders::UserSettingBuilder::fromValue (glm::vec3 (1.0f)),
            .groupAngles = WallpaperEngine::Data::Builders::UserSettingBuilder::fromValue (glm::vec3 (0.0f)),
        };
        particle = particleParser (ParticleParserAccess {}) (
            JSON { { "particle", input } }, project, std::move (base), ancestors, staticChildren, nullptr
        );
    } catch (const std::exception& error) {
        std::cerr << error.what () << '\n';
        std::cout << R"("rejected")";
        return 0;
    }
    std::cout << definition (*particle).dump ();
}
