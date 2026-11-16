#pragma once

#include <nlohmann/json.hpp>
#include <optional>
#include <span>

#include "WallpaperEngine/Assets/AssetLocator.h"
#include "WallpaperEngine/Data/JSON.h"
#include "WallpaperEngine/Data/Model/Project.h"

namespace WallpaperEngine::Data::Parsers {
using JSON = WallpaperEngine::Data::JSON::JSON;

using namespace WallpaperEngine::Assets;
using namespace WallpaperEngine::Data::Model;
struct ImportedImageModel;
struct ImportedSceneSettings;
struct ImportedProject {
    std::string title;
    std::string file;
    std::optional<std::string> workshopId;
    bool supportsAudioProcessing;
    Properties properties;
};

/**
 * Parses a project file and returns an object representing it
 */
class ProjectParser {
public:
    static ProjectUniquePtr parse (
	const JSON& data, AssetLocatorUniquePtr container,
	std::optional<std::span<const ImportedImageModel>> models = std::nullopt, ImportedMaterials materials = {},
	ImportedEffects effects = {}
    );
    static ProjectUniquePtr import (
	ImportedProject metadata, AssetLocatorUniquePtr container,
	std::optional<std::span<const ImportedImageModel>> models, ImportedMaterials materials, ImportedEffects effects,
	ImportedSceneSettings* settings = nullptr, std::optional<ImportedParticleDefinitions> particles = std::nullopt
    );

private:
    static Project::Type parseType (const std::string& type);
    static Properties parseProperties (const std::optional<JSON>& data);
};
} // namespace WallpaperEngine::Data::Parsers
