#pragma once
#include "WallpaperEngine/Data/Assets/Texture.h"
#include "WallpaperEngine/Data/Model/Material.h"
#include "WallpaperEngine/Data/Model/Object.h"
namespace WallpaperEngine::Render::Planning {
using namespace Data::Model;
inline ComboMap passCombos (const MaterialPass& pass, Data::Assets::TextureFormat format) {
    auto combos = pass.combos;
    if (format == Data::Assets::TextureFormat_RG88 || format == Data::Assets::TextureFormat_R8) {
	combos.insert_or_assign ("TEX0FORMAT", static_cast<int> (format));
    }
    return combos;
}
inline TextureMap passTextures (const MaterialPass& pass) {
    auto textures = pass.textures;
    for (const auto& [index, texture] : pass.usertextures) {
	textures.insert_or_assign (index, texture);
    }
    return textures;
}
// Preserve the synchronous preprocessor contract: override usertextures affect
// runtime binding only; unlike material usertextures they do not select COMBOs.
inline const TextureMap& overrideTextures (const ImageEffectPassOverride& values) { return values.textures; }
inline ImageEffectPassOverride particleOverride (const Particle& particle, bool spritesheet) {
    ImageEffectPassOverride result;
    result.combos["THICKFORMAT"] = 1;
    if (!particle.renderers.empty ()) {
	const auto& name = particle.renderers.front ().name;
	if (name == "rope" || name == "ropetrail") {
	    result.shaderOverride = "genericropeparticle";
	}
	if (name == "ropetrail" || name == "spritetrail") {
	    result.combos["TRAILRENDERER"] = 1;
	}
    }
    if (spritesheet) {
	result.combos["SPRITESHEET"] = 1;
    }
    return result;
}
}
