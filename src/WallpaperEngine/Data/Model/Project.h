#pragma once

#include <memory>
#include <map>
#include <string>

#include "Types.h"
#include "Effect.h"
#include "Object.h"
#include "WallpaperEngine/Assets/AssetLocator.h"

namespace WallpaperEngine::Data::Model {
using namespace WallpaperEngine::Assets;
struct ImportedMaterialPass {
    uint32_t modes;
    std::string shader;
    TextureMap textures;
    TextureMap usertextures;
    ComboMap combos;
    std::string constants;
    bool typedConstants = false;
};
using ImportedMaterials = std::map<std::string, std::vector<ImportedMaterialPass>, std::less<>>;
struct ImportedEffectPass {
    std::optional<std::string> material;
    TextureMap binds;
    std::optional<PassCommandType> command;
    std::optional<std::string> source;
    std::optional<std::string> target;
};
struct ImportedEffect {
    std::string name;
    std::string description;
    std::string group;
    std::string preview;
    std::vector<std::string> dependencies;
    std::vector<ImportedEffectPass> passes;
    std::vector<FBO> fbos;
};
using ImportedEffects = std::map<std::string, ImportedEffect, std::less<>>;
struct ImportedParticleRendering {
    std::vector<ParticleRenderer> renderers;
    std::vector<ParticleControlPoint> controlPoints;
};
struct ImportedParticleDefinition {
    std::optional<std::string> material;
    std::string animationMode;
    float sequenceMultiplier;
    uint32_t maxCount;
    uint32_t startTime;
    uint32_t flags;
    std::string authored;
    std::optional<std::vector<ParticleEmitter>> emitters;
    std::optional<ImportedParticleRendering> rendering;
    std::string behaviors;
    std::optional<std::vector<ParticleChild>> children;
};
using ImportedParticleDefinitions = std::map<std::string, ImportedParticleDefinition, std::less<>>;
/**
 * Represents a wallpaper engine project
 */
struct Project {
    enum Type { Type_Scene = 0, Type_Web = 1, Type_Video = 2, Type_Unknown = 3 };

    /** Wallpapers title */
    std::string title;
    /** Wallpaper's type */
    Type type;
    /** Workshop ID of the background or a negative id if not present */
    std::string workshopId;
    /** Indicates if the background uses audio processing or not */
    bool supportsAudioProcessing;
    /** All the available properties that the project defines for the user to change */
    Properties properties;
    /** The wallpaper this project defines */
    WallpaperUniquePtr wallpaper;
    /** Abstraction over asset loading to provide access to them */
    std::shared_ptr<const AssetLocator> assetLocator;
    ImportedMaterials importedMaterials;
    ImportedEffects importedEffects;
    std::optional<ImportedParticleDefinitions> importedParticles;
};
};
