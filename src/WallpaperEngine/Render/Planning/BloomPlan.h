#pragma once
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Parsers/ObjectParser.h"
namespace WallpaperEngine::Render::Planning {
inline auto bloomObject (const Data::Model::Scene& scene, float sceneWidth, float sceneHeight) {
    using JSON = Data::JSON::JSON;
    using Data::Parsers::ObjectParser;
    const auto bloomOrigin = glm::vec3 { sceneWidth / 2, sceneHeight / 2, 0.0f };
    const auto bloomSize = glm::vec2 { sceneWidth, sceneHeight };

    const JSON bloom
	= { { "image", "models/wpenginelinux.json" },
	    { "name", "bloomimagewpenginelinux" },
	    { "visible", true },
	    { "scale", "1.0 1.0 1.0" },
	    { "angles", "0.0 0.0 0.0" },
	    { "origin",
	      std::to_string (bloomOrigin.x) + " " + std::to_string (bloomOrigin.y) + " "
		  + std::to_string (bloomOrigin.z) },
	    { "size", std::to_string (bloomSize.x) + " " + std::to_string (bloomSize.y) },
	    { "id", -1 },
	    { "effects",
	      JSON::array (
		  { { { "file", "effects/wpenginelinux/bloomeffect.json" },
		      { "id", 15242000 },
		      { "name", "" },
		      { "passes",
			JSON::array (
			    { { { "constantshadervalues",
				  { { "bloomstrength", scene.camera.bloom.strength->value->getFloat () },
				    { "bloomthreshold", scene.camera.bloom.threshold->value->getFloat () } } } },
			      { { "constantshadervalues",
				  { { "bloomstrength", scene.camera.bloom.strength->value->getFloat () },
				    { "bloomthreshold", scene.camera.bloom.threshold->value->getFloat () } } } },
			      { { "constantshadervalues",
				  { { "bloomstrength", scene.camera.bloom.strength->value->getFloat () },
				    { "bloomthreshold", scene.camera.bloom.threshold->value->getFloat () } } } } }
			) } } }
	      ) } };

    return ObjectParser::parse (bloom, scene.project);
}
}
