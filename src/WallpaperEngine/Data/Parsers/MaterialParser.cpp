#include "MaterialParser.h"

#include "TextureParser.h"
#include "WallpaperEngine/Data/Model/Material.h"
#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Parsers/ShaderConstantParser.h"
#include "WallpaperEngine/FileSystem/Container.h"
#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"

using namespace WallpaperEngine::Data::Parsers;
using namespace WallpaperEngine::Data::Model;

MaterialUniquePtr MaterialParser::load (const Project& project, const std::string& filename) {
    if (const auto found = project.importedMaterials.find (filename); found != project.importedMaterials.end ()) {
	const auto limitConstantDepth = [] (int depth, JSON::parse_event_t, JSON&) {
	    if (depth > 64) {
		throw std::runtime_error ("imported Material constant nesting exceeds limit");
	    }
	    return true;
	};
	auto material = std::make_unique<Material> ();
	material->filename = filename;
	material->passes.reserve (found->second.size ());
	for (const auto& pass : found->second) {
	    constexpr BlendingMode blending[] { BlendingMode_Normal, BlendingMode_Translucent, BlendingMode_Additive,
						BlendingMode_AlphaToCoverage };
	    material->passes.push_back (
		std::make_unique<MaterialPass> (MaterialPass {
		    .blending = blending[pass.modes & 3],
		    .cullmode = (pass.modes & 4) ? CullingMode_Normal : CullingMode_Disable,
		    .depthtest = (pass.modes & 8) ? DepthtestMode_Enabled : DepthtestMode_Disabled,
		    .depthwrite = (pass.modes & 16) ? DepthwriteMode_Enabled : DepthwriteMode_Disabled,
		    .shader = pass.shader,
		    .textures = pass.textures,
		    .usertextures = pass.usertextures,
		    .combos = pass.combos,
		    .constants = pass.constants.empty () ? ShaderConstantMap {}
			: pass.typedConstants
			? Render::Evaluation::decodeMaterialConstants (pass.constants, project.properties)
			: ShaderConstantParser::parse (JSON::parse (pass.constants, limitConstantDepth), project),
		})
	    );
	}
	return material;
    }
    const auto materialJson = JSON::parse (project.assetLocator->readString (filename));

    return parse (materialJson, filename, project);
}

MaterialUniquePtr MaterialParser::parse (const JSON& it, const std::string& filename, const Project& project) {
    return std::make_unique<Material> (Material {
	.filename = filename,
	.passes = parsePasses (it.require ("passes", "Material must have passes to render"), project),
    });
}

std::vector<MaterialPassUniquePtr> MaterialParser::parsePasses (const JSON& it, const Project& project) {
    std::vector<MaterialPassUniquePtr> result = {};

    if (!it.is_array ()) {
	return result;
    }

    for (const auto& cur : it) {
	result.push_back (parsePass (cur, project));
    }

    return result;
}

MaterialPassUniquePtr MaterialParser::parsePass (const JSON& it, const Project& project) {
    const auto textures = it.optional ("textures");
    const auto usertextures = it.optional ("usertextures");
    const auto combos = it.optional ("combos");
    const auto constants = it.optional ("constantshadervalues");

    return std::make_unique<MaterialPass> (MaterialPass {
	// TODO: REMOVE THIS UGLY STD::STRING CREATION
	.blending = parseBlendMode (it.optional ("blending", std::string ("normal"))),
	.cullmode = parseCullMode (it.optional ("cullmode", std::string ("nocull"))),
	.depthtest = parseDepthtestMode (it.optional ("depthtest", std::string ("disabled"))),
	.depthwrite = parseDepthwriteMode (it.optional ("depthwrite", std::string ("disabled"))),
	.shader = it.require<std::string> ("shader", "Material pass must have a shader"),
	.textures = textures.has_value () ? TextureParser::parseTextureMap (*textures) : TextureMap {},
	.usertextures = usertextures.has_value () ? TextureParser::parseTextureMap (*usertextures) : TextureMap {},
	.combos = combos.has_value () ? parseCombos (*combos) : ComboMap {},
	.constants = constants.has_value () ? ShaderConstantParser::parse (*constants, project) : ShaderConstantMap {},
    });
}

std::map<std::string, int> MaterialParser::parseCombos (const JSON& it) {
    std::map<std::string, int> result = {};

    if (!it.is_object ()) {
	return result;
    }

    for (const auto& cur : it.items ()) {
	result.emplace (cur.key (), cur.value ());
    }

    return result;
}

BlendingMode MaterialParser::parseBlendMode (const std::string& mode) {
    if (mode == "normal") {
	return BlendingMode_Normal;
    }

    if (mode == "additive") {
	return BlendingMode_Additive;
    }

    if (mode == "translucent") {
	return BlendingMode_Translucent;
    }

    if (mode == "alphatocoverage") {
	return BlendingMode_AlphaToCoverage;
    }

    sLog.error ("Unknown blending mode: ", mode, " defaulting to normal");
    return BlendingMode_Normal;
}

CullingMode MaterialParser::parseCullMode (const std::string& mode) {
    if (mode == "nocull") {
	return CullingMode_Disable;
    }

    if (mode == "normal") {
	return CullingMode_Normal;
    }

    sLog.error ("Unknown culling mode: ", mode, " defaulting to nocull");
    return CullingMode_Disable;
}

DepthtestMode MaterialParser::parseDepthtestMode (const std::string& mode) {
    if (mode == "disabled") {
	return DepthtestMode_Disabled;
    }

    if (mode == "enabled") {
	return DepthtestMode_Enabled;
    }

    sLog.error ("Unknown depthtest mode: ", mode, " defaulting to disabled");
    return DepthtestMode_Disabled;
}

DepthwriteMode MaterialParser::parseDepthwriteMode (const std::string& mode) {
    if (mode == "disabled") {
	return DepthwriteMode_Disabled;
    }

    if (mode == "enabled") {
	return DepthwriteMode_Enabled;
    }

    sLog.error ("Unknown depthwrite mode: ", mode, " defaulting to disabled");
    return DepthwriteMode_Disabled;
}
