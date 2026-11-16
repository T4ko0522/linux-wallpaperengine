#pragma once

#include "WallpaperEngine/Data/Model/Material.h"
#include "WallpaperEngine/Data/Model/Model.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Parsers/EffectParser.h"
#include "WallpaperEngine/Data/Parsers/ModelParser.h"

namespace WallpaperEngine::Render::Planning {
inline Data::Model::ImageUniquePtr bloomObject (
    const Data::Model::Scene& scene, float sceneWidth, float sceneHeight,
    const Data::Parsers::ImportedImageModel* model = nullptr
) {
    using namespace Data::Model;

    const auto setting = [] (const auto& value) {
	return std::make_unique<UserSetting> (UserSetting { .value = std::make_unique<DynamicValue> (value) });
    };
    auto effect = std::make_unique<ImageEffect> (ImageEffect {
	.id = 15242000,
	.name = "",
	.visible = setting (true),
	.passOverrides = {},
	.effect = Data::Parsers::EffectParser::load (scene.project, "effects/wpenginelinux/bloomeffect.json"),
    });
    for (int pass = 0; pass < 3; ++pass) {
	auto override = std::make_unique<ImageEffectPassOverride> ();
	override->id = -1;
	override->constants.emplace ("bloomstrength", setting (scene.camera.bloom.strength->value->getFloat ()));
	override->constants.emplace ("bloomthreshold", setting (scene.camera.bloom.threshold->value->getFloat ()));
	effect->passOverrides.push_back (std::move (override));
    }
    std::vector<ImageEffectUniquePtr> effects;
    effects.push_back (std::move (effect));

    return std::make_unique<Image> (
	ObjectData {
	    .id = -1,
	    .name = "bloomimagewpenginelinux",
	    .origin = setting (glm::vec3 (sceneWidth / 2.0f, sceneHeight / 2.0f, 0.0f)),
	    .groupScale = setting (glm::vec3 (1.0f)),
	    .groupAngles = setting (glm::vec3 (0.0f)),
	    .groupVisible = setting (true),
	},
	ImageData {
	    .scale = setting (glm::vec3 (1.0f)),
	    .angles = setting (glm::vec3 (0.0f)),
	    .visible = setting (true),
	    .alpha = setting (1.0f),
	    .color = setting (Color (1.0f, 1.0f, 1.0f, 1.0f)),
	    .alignment = "center",
	    .size = { sceneWidth, sceneHeight },
	    .parallaxDepth = setting (glm::vec2 (0.0f)),
	    .colorBlendMode = setting (0),
	    .brightness = setting (1.0f),
	    .model = model ? Data::Parsers::ModelParser::import (*model, scene.project, "models/wpenginelinux.json")
			   : Data::Parsers::ModelParser::load (scene.project, "models/wpenginelinux.json"),
	    .effects = std::move (effects),
	}
    );
}
}
