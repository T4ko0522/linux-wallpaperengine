#include "EffectParser.h"
#include "MaterialParser.h"

#include <limits>

#include "WallpaperEngine/Data/Model/DynamicValue.h"
#include "WallpaperEngine/Data/Model/Effect.h"
#include "WallpaperEngine/Data/Model/Material.h"
#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/FileSystem/Container.h"

using namespace WallpaperEngine::Data::Parsers;
using namespace WallpaperEngine::Data::Model;

EffectUniquePtr EffectParser::load (const Project& project, const std::string& filename) {
    if (const auto found = project.importedEffects.find (filename); found != project.importedEffects.end ()) {
	const auto& imported = found->second;
	auto result = std::make_unique<Effect> (Effect {
	    .name = imported.name,
	    .description = imported.description,
	    .group = imported.group,
	    .preview = imported.preview,
	    .dependencies = imported.dependencies,
	    .passes = {},
	    .fbos = {},
	});
	result->fbos.reserve (imported.fbos.size ());
	for (const auto& fbo : imported.fbos) {
	    result->fbos.push_back (std::make_unique<FBO> (fbo));
	}
	result->passes.reserve (imported.passes.size ());
	for (const auto& pass : imported.passes) {
	    result->passes.push_back (
		std::make_unique<EffectPass> (EffectPass {
		    .material = pass.material ? MaterialParser::load (project, *pass.material)
					      : std::optional<MaterialUniquePtr> {},
		    .binds = pass.binds,
		    .command = pass.command,
		    .source = pass.source,
		    .target = pass.target,
		})
	    );
	}
	return result;
    }
    const auto effectJson = JSON::parse (project.assetLocator->readString (filename));

    return parse (effectJson, project);
}

EffectUniquePtr EffectParser::parse (const JSON& it, const Project& project) {
    const auto dependencies = it.optional ("dependencies");
    const auto fbos = it.optional ("fbos");

    return std::make_unique<Effect> (Effect {
	.name = it.optional<std::string> ("name", ""),
	.description = it.optional<std::string> ("description", ""),
	.group = it.optional<std::string> ("group", ""),
	.preview = it.optional<std::string> ("preview", ""),
	.dependencies = dependencies.has_value () ? parseDependencies (*dependencies) : std::vector<std::string> {},
	.passes = parseEffectPasses (it.require ("passes", "Effect file must have passes"), project),
	.fbos = fbos.has_value () ? parseFBOs (*fbos) : std::vector<FBOUniquePtr> {},
    });
}

std::vector<std::string> EffectParser::parseDependencies (const JSON& it) {
    std::vector<std::string> result = {};

    if (!it.is_array ()) {
	return result;
    }

    for (const auto& cur : it) {
	result.push_back (cur);
    }

    return result;
}

std::vector<EffectPassUniquePtr> EffectParser::parseEffectPasses (const JSON& it, const Project& project) {
    std::vector<EffectPassUniquePtr> result = {};

    if (!it.is_array ()) {
	return result;
    }

    for (const auto& cur : it) {
	const auto binds = cur.optional ("bind");
	const auto command = cur.optional ("command");
	const auto material = cur.optional ("material");

	// TODO: CAN TARGET BE SET IF MATERIAL IS SET?

	result.push_back (
	    std::make_unique<EffectPass> (EffectPass {
		.material = material.has_value () ? MaterialParser::load (project, *material)
						  : std::optional<MaterialUniquePtr> {},
		.binds = binds.has_value () ? parseBinds (binds.value ()) : std::map<int, std::string> {},
		.command = command.has_value () ? (command.value () == "copy" ? Command_Copy : Command_Swap)
						: std::optional<PassCommandType> {},
		.source = command.has_value ()
		    ? cur.require<std::string> ("source", "Effect command must have a source")
		    : cur.optional<std::string> ("source"),
		.target = command.has_value ()
		    ? cur.require<std::string> ("target", "Effect command must have a target")
		    : cur.optional<std::string> ("target"),
	    })
	);
    }

    return result;
}

std::map<int, std::string> EffectParser::parseBinds (const JSON& it) {
    std::map<int, std::string> result = {};

    if (!it.is_array ()) {
	return result;
    }

    for (const auto& cur : it) {
	result.emplace (
	    cur.require ("index", "Texture binds must have an index"),
	    cur.require ("name", "Texture bind must name the FBO that should be used")
	);
    }

    return result;
}

std::vector<FBOUniquePtr> EffectParser::parseFBOs (const JSON& it) {
    std::vector<FBOUniquePtr> result = {};

    if (!it.is_array ()) {
	return result;
    }

    for (const auto& cur : it) {
	const auto pixelCount = [] (const JSON& value, const std::string& field) {
	    const auto pixels = value.is_number_integer () ? value.get<uint64_t> () : 0;
	    if (pixels == 0 || pixels > std::numeric_limits<int32_t>::max ()) {
		throw std::runtime_error ("FBO " + field + " must be a positive pixel count");
	    }
	    return static_cast<uint32_t> (pixels);
	};
	const auto width = cur.optional ("width");
	const auto height = cur.optional ("height");
	const auto fit = cur.optional ("fit");
	result.push_back (
	    std::make_unique<FBO> (FBO {
		.name = cur.require<std::string> ("name", "FBO must have a name"),
		.format = cur.optional<std::string> ("format", "rgba8888"),
		.scale = cur.optional ("scale", 1.0f),
		.unique = cur.optional ("unique", false),
		.fit = fit ? std::optional { pixelCount (*fit, "fit") } : std::nullopt,
		.extent = width && height
		    ? std::optional { std::array { pixelCount (*width, "width"), pixelCount (*height, "height") } }
		    : std::nullopt,
	    })
	);
    }

    return result;
}
