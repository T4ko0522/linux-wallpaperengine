#include "ImagePlan.h"

#include <algorithm>
#include <iterator>
#include <utility>

#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Parsers/MaterialParser.h"
#include "WallpaperEngine/Data/Parsers/PuppetParser.h"
#include "WallpaperEngine/Logging/Log.h"

using namespace WallpaperEngine::Data::Model;
using namespace WallpaperEngine::Data::Parsers;
using WallpaperEngine::Data::Builders::UserSettingBuilder;

namespace WallpaperEngine::Render::Planning {
namespace {
    bool effectEnabled (const ImageEffect& effect, const RenderSettings& settings) {
	return effect.visible->value->getBool ()
	    && std::ranges::find (settings.debug.skipEffects, effect.id) == settings.debug.skipEffects.end ();
    }

    std::optional<glm::vec3> findMagentaCompositeTint (const Image& image, const RenderSettings& settings) {
	for (const auto& effect : image.effects) {
	    if (!effectEnabled (*effect, settings)) {
		continue;
	    }

	    for (const auto& passOverride : effect->passOverrides) {
		const auto compositeCombo = passOverride->combos.find ("COMPOSITE");
		if (compositeCombo == passOverride->combos.end () || compositeCombo->second != 2) {
		    continue;
		}

		const auto compositeColor = passOverride->constants.find ("compositecolor");
		if (compositeColor == passOverride->constants.end () || compositeColor->second == nullptr
		    || compositeColor->second->value == nullptr) {
		    continue;
		}

		const auto tint = compositeColor->second->value->getVec3 ();
		if (tint.r > 0.55f && tint.g < 0.25f && tint.b > 0.45f) {
		    return tint;
		}
	    }
	}

	return std::nullopt;
    }

    MaterialPassUniquePtr generatedPass (std::string shader, TextureMap textures, ComboMap combos) {
	return std::make_unique<MaterialPass> (MaterialPass {
	    .blending = BlendingMode_Normal,
	    .cullmode = CullingMode_Disable,
	    .depthtest = DepthtestMode_Disabled,
	    .depthwrite = DepthwriteMode_Disabled,
	    .shader = std::move (shader),
	    .textures = std::move (textures),
	    .usertextures = {},
	    .combos = std::move (combos),
	    .constants = {},
	});
    }

    ImagePassGroup planEffect (const ImageEffect& effect, ImagePassPlan& plan, size_t effectIndex) {
	ImagePassGroup group { .effect = effect.effect.get (), .effectIndex = effectIndex, .passes = {} };
	auto override = effect.passOverrides.begin ();
	size_t effectPassIndex = 0;
	for (const auto& pass : effect.effect->passes) {
	    const auto id = "effect/" + std::to_string (effectIndex) + "/" + std::to_string (effectPassIndex++);
	    if (pass->material) {
		const auto* passOverride = override == effect.passOverrides.end () ? nullptr : (override++)->get ();
		size_t materialIndex = 0;
		for (const auto& materialPass : (*pass->material)->passes) {
		    group.passes.push_back (
			{ materialPass.get (), passOverride, &pass->binds, pass->target,
			  id + "/material/" + std::to_string (materialIndex++) }
		    );
		}
		continue;
	    }

	    if (!pass->command) {
		sLog.error ("Pass without material and command not supported");
	    } else if (!pass->source) {
		sLog.error ("Pass without material and source not supported");
	    } else if (!pass->target) {
		sLog.error ("Pass without material and target not supported");
	    } else if (*pass->command != Command_Copy) {
		sLog.error ("Only copy command is supported for pass without material");
	    } else {
		const auto& config
		    = plan.generatedPasses.emplace_back (generatedPass ("commands/copy", { { 0, *pass->source } }, {}));
		group.passes.push_back ({ config.get (), nullptr, nullptr, pass->target, id + "/copy" });
	    }
	}
	return group;
    }

    void addCompatibilityPass (
	ImagePassPlan& plan, ImagePassGroup& group, const Project& project, const std::string& materialPath,
	int blendMode, ShaderConstantMap constants = {}
    ) {
	const auto& material = plan.generatedMaterials.emplace_back (MaterialParser::load (project, materialPath));
	if (material->passes.empty ()) {
	    sLog.exception ("No passes in compatibility material ", materialPath);
	}
	const auto& override = plan.generatedOverrides.emplace_back (
	    std::make_unique<ImageEffectPassOverride> (ImageEffectPassOverride {
		.id = -1,
		.combos = { { "BLENDMODE", blendMode } },
		.constants = std::move (constants),
		.textures = {},
		.usertextures = {},
		.shaderOverride = std::nullopt,
	    })
	);
	group.passes.push_back (
	    { material->passes.front ().get (), override.get (), nullptr, std::nullopt, "compat/" + materialPath }
	);
    }
}

bool usesCompositeTint (const ImageEffect& effect) {
    return std::ranges::any_of (effect.passOverrides, [] (const auto& values) {
	const auto combo = values->combos.find ("COMPOSITE");
	const auto color = values->constants.find ("compositecolor");
	return combo != values->combos.end () && combo->second == 2 && color != values->constants.end ()
	    && color->second;
    });
}

LoadedImagePuppet loadImagePuppet (const Image& image, const Project& project) {
    const auto& filename = image.model->puppet;
    if (!filename) {
	return {};
    }

    try {
	const auto stream = project.assetLocator->read (*filename);
	const std::string bytes { std::istreambuf_iterator<char> (*stream), std::istreambuf_iterator<char> () };
	auto mesh = parsePuppet (bytes);
	if (mesh.vertices.empty ()) {
	    return { std::move (mesh), std::nullopt };
	}
	const auto digest = Evaluation::sha256 ({ reinterpret_cast<const uint8_t*> (bytes.data ()), bytes.size () });
	return { std::move (mesh), digest };
    } catch (const std::exception& error) {
	sLog.error ("Could not load puppet mesh ", *filename, ": ", error.what ());
	return {};
    }
}

ImagePassPlan
planImagePasses (const Image& image, const Project& project, const RenderSettings& settings, bool hasPuppetGeometry) {
    ImagePassPlan plan;
    const auto mayBeVisible = [] (const auto& effect) {
	const auto& visibility = *effect->visible;
	return visibility.value->getBool ()
	    || (!usesCompositeTint (*effect)
		&& (visibility.property || visibility.value->getScriptSource ()
		    || (visibility.timelineEvents && visibility.timelineEvents->hasVisibilityKeys)));
    };
    if (image.model->passthrough && std::ranges::none_of (image.effects, mayBeVisible)) {
	return plan;
    }

    plan.renderable = true;
    auto& base = plan.groups.emplace_back ();
    size_t baseIndex = 0;
    for (const auto& pass : image.model->material->passes) {
	base.passes.push_back ({ pass.get (), nullptr, nullptr, std::nullopt, "base/" + std::to_string (baseIndex++) });
    }

    if (image.model->directMesh) {
	return plan;
    }

    ImagePassGroup final;
    if (!settings.debug.baseOnly) {
	size_t effectIndex = 0;
	for (const auto& effect : image.effects) {
	    const auto index = effectIndex++;
	    if (mayBeVisible (effect)
		&& std::ranges::find (settings.debug.skipEffects, effect->id) == settings.debug.skipEffects.end ()) {
		plan.groups.push_back (planEffect (*effect, plan, index));
	    }
	}

	if (const auto tint = findMagentaCompositeTint (image, settings)) {
	    ShaderConstantMap constants;
	    constants.emplace ("color", UserSettingBuilder::fromValue (*tint));
	    constants.emplace ("alpha", UserSettingBuilder::fromValue (1.0f));
	    addCompatibilityPass (plan, final, project, "materials/effects/tint.json", 30, std::move (constants));
	}

	if (const int blendMode = image.colorBlendMode->value->getInt (); blendMode > 0) {
	    addCompatibilityPass (plan, final, project, "materials/util/effectpassthrough.json", blendMode);
	}
    }

    if (hasPuppetGeometry) {
	// The mesh consumes the already composited material and effects.
	const auto& pass
	    = plan.generatedPasses.emplace_back (generatedPass ("passthrough", {}, { { "TRANSFORM", 1 } }));
	final.passes.push_back ({ pass.get (), nullptr, nullptr, std::nullopt, "puppet" });
    }

    if (!final.passes.empty ()) {
	plan.groups.push_back (std::move (final));
    }
    return plan;
}

ImagePlan
planImage (const Image& image, const Project& project, const RenderSettings& settings, LoadedImagePuppet puppet) {
    auto passes = planImagePasses (image, project, settings, !puppet.mesh.vertices.empty ());
    return { std::move (puppet), std::move (passes) };
}
}
