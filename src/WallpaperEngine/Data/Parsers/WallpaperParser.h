#pragma once

#include "WallpaperEngine/Data/JSON.h"
#include "WallpaperEngine/Data/Model/Types.h"
#include <optional>
#include <span>

namespace WallpaperEngine::Data::Parsers {
using JSON = WallpaperEngine::Data::JSON::JSON;
using namespace WallpaperEngine::Data::Model;
struct ImportedImageModel;
struct ImportedSceneSettings;
struct ImportedSceneObject;

class WallpaperParser {
public:
    static WallpaperUniquePtr parse (
	const JSON& file, Project& project, std::optional<std::span<const ImportedImageModel>> models = std::nullopt
    );
    static SceneUniquePtr importScene (
	const std::string& filename, Project& project, std::optional<std::span<const ImportedImageModel>> models,
	ImportedSceneSettings& settings
    );

private:
    static SceneUniquePtr parseScene (
	const JSON& file, Project& project, std::optional<std::span<const ImportedImageModel>> models
    );
    static VideoUniquePtr parseVideo (const JSON& file, Project& project);
    static WebUniquePtr parseWeb (const JSON& file, Project& project);
    static ObjectList parseObjects (
	const JSON& objects, const Project& project, std::optional<std::span<const ImportedImageModel>> models,
	std::optional<std::span<ImportedSceneObject>> imported = std::nullopt
    );
};
} // namespace WallpaperEngine::Data::Parsers
