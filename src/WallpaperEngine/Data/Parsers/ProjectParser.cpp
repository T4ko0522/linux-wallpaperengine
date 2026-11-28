#include <algorithm>
#include <atomic>
#include <cstdint>

#include "ModelParser.h"
#include "ProjectParser.h"
#include "WallpaperEngine/Logging/Log.h"

#include "WallpaperParser.h"

#include "PropertyParser.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/FileSystem/Container.h"

using namespace WallpaperEngine::Data::Parsers;

static std::atomic<std::uint64_t> nextBackgroundId { 1 };

ProjectUniquePtr ProjectParser::import (
    ImportedProject metadata, AssetLocatorUniquePtr container,
    std::optional<std::span<const ImportedImageModel>> models, ImportedMaterials materials, ImportedEffects effects,
    ImportedSceneSettings* settings, std::optional<ImportedParticleDefinitions> particles
) {
    auto id = "-" + std::to_string (nextBackgroundId.fetch_add (1, std::memory_order_relaxed));
    if (metadata.workshopId) {
	id = std::move (*metadata.workshopId);
    }
    auto result = std::make_unique<Project> (Project {
	.title = std::move (metadata.title),
	.type = Project::Type_Scene,
	.workshopId = std::move (id),
	.supportsAudioProcessing = metadata.supportsAudioProcessing,
	.properties = std::move (metadata.properties),
	.assetLocator = std::move (container),
	.importedMaterials = std::move (materials),
	.importedEffects = std::move (effects),
	.importedParticles = std::move (particles),
    });
    result->wallpaper = settings ? WallpaperParser::importScene (metadata.file, *result, models, *settings)
				 : WallpaperParser::parse (metadata.file, *result, models);
    return result;
}

ProjectUniquePtr ProjectParser::parse (
    const JSON& data, AssetLocatorUniquePtr container, std::optional<std::span<const ImportedImageModel>> models,
    ImportedMaterials materials, ImportedEffects effects
) {
    const auto general = data.optional ("general");
    const auto workshopId = data.optional ("workshopid");
    auto actualWorkshopId = "-" + std::to_string (nextBackgroundId.fetch_add (1, std::memory_order_relaxed));
    auto type = data.require<std::string> ("type", "Project type missing");

    if (workshopId.has_value ()) {
	if (workshopId->is_number ()) {
	    actualWorkshopId = std::to_string (workshopId->get<int> ());
	} else if (workshopId->is_string ()) {
	    actualWorkshopId = workshopId->get<std::string> ();
	} else {
	    sLog.error ("Invalid workshop id: ", workshopId->dump ());
	}
    }

    // lowercase for consistency
    std::ranges::transform (type, type.begin (), tolower);

    auto result = std::make_unique<Project> (Project {
	.title = data.require<std::string> ("title", "Project title missing"),
	.type = parseType (type),
	.workshopId = actualWorkshopId,
	.supportsAudioProcessing = general.has_value () && general.value ().optional ("supportsaudioprocessing", false),
	.properties = parseProperties (general),
	.assetLocator = std::move (container),
	.importedMaterials = std::move (materials),
	.importedEffects = std::move (effects),
    });

    result->wallpaper = WallpaperParser::parse (data.require ("file", "Project's main file missing"), *result, models);

    return result;
}

Project::Type ProjectParser::parseType (const std::string& type) {
    if (type == "scene") {
	return Project::Type_Scene;
    }

    if (type == "video") {
	return Project::Type_Video;
    }

    if (type == "web") {
	return Project::Type_Web;
    }

    sLog.exception ("Unsupported project type ", type);
}

Properties ProjectParser::parseProperties (const std::optional<JSON>& data) {
    if (!data.has_value ()) {
	return {};
    }

    const auto properties = data.value ().optional ("properties");

    if (!properties.has_value ()) {
	return {};
    }

    Properties result = {};

    for (const auto& cur : properties.value ().items ()) {
	const auto& property = PropertyParser::parse (cur.value (), cur.key ());

	// ignore properties that failed, these are generally groups
	if (property == nullptr) {
	    continue;
	}

	result.emplace (cur.key (), property);
    }

    return result;
}
