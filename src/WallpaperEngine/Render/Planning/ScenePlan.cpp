#include "ScenePlan.h"
#include "BloomPlan.h"
#include "FixedShaders.h"
#include "PassInputs.h"
#include "TextPlan.h"
#include "TextureAsset.h"
#include "WallpaperEngine/Render/Shaders/Shader.h"
#include <set>
#include <stdexcept>
namespace WallpaperEngine::Render::Planning {
namespace {
    struct TextureInfo {
	Data::Assets::TextureFormat format = Data::Assets::TextureFormat_ARGB8888;
	bool spritesheet = false;
    };
    TextureInfo textureInfo (const Material& material, const Assets::AssetLocator& locator) {
	if (material.passes.empty ()) {
	    throw std::runtime_error ("material has no passes");
	}
	const auto& textures = material.passes.front ()->textures;
	if (textures.empty ()) {
	    return {};
	}
	const auto& name = textures.begin ()->second;
	if (name == "$mediaThumbnail" || name == "$mediaPreviousThumbnail") {
	    return { Data::Assets::TextureFormat_ARGB8888, true };
	}
	if (name.starts_with ("_rt_") || name.starts_with ("_alias_")) {
	    return {};
	}
	auto texture = loadTextureAsset (locator, name);
	return { texture->format, texture->spritesheetFrames > 0 };
    }

    void validateImportedPuppets (const Data::Model::Scene& scene, const Evaluation::ImportedPuppetMeshes& meshes) {
	size_t row = 0;
	for (const auto& object : scene.objects) {
	    if (!object->is<Image> ()) {
		continue;
	    }
	    const auto& name = object->as<Image> ()->model->puppet;
	    if (!name) {
		continue;
	    }
	    if (row == meshes.size () || meshes[row].id != object->id || meshes[row].name != *name) {
		throw std::runtime_error ("imported puppet mesh does not match the authored Image");
	    }
	    ++row;
	}
	if (row != meshes.size ()) {
	    throw std::runtime_error ("extra imported puppet mesh rows");
	}
    }

    LoadedImagePuppet importPuppet (Evaluation::ImportedPuppetMesh& mesh) {
	static_assert (sizeof (PuppetVertex) + 2 * sizeof (glm::vec2) <= 128);
	PuppetModel geometry;
	geometry.vertices.reserve (mesh.texcoords.size ());
	for (const auto& uv : mesh.texcoords) {
	    geometry.vertices.push_back ({ glm::vec3 (0), uv, glm::uvec4 (0), glm::vec4 (0) });
	}
	geometry.indices = std::move (mesh.indices);
	return { std::move (geometry), mesh.sourceDigest, true };
    }
}
void ScenePlan::append (PlannedVariant variant) {
    constexpr size_t limit = 64 * 1024 * 1024;
    const size_t bytes = variant.vertex.size () + variant.fragment.size ();
    if (variants.size () >= 4096 || bytes > limit - sourceBytes) {
	throw std::runtime_error ("scene shader plan exceeds source/variant limit");
    }
    sourceBytes += bytes;
    variants.push_back (std::move (variant));
}
ScenePlan::ScenePlan (const Data::Model::Scene& scene, Evaluation::ImportedPuppetMeshes* importedMeshes) {
    if (importedMeshes) {
	validateImportedPuppets (scene, *importedMeshes);
    }
    append ({ "wallpaper/blit", "blit", blitVertex, blitFragment, false });
    trackSelector (*scene.camera.bloom.enabled);
    std::set<int> ids;
    size_t puppetRow = 0;
    for (const auto& object : scene.objects) {
	if (!ids.insert (object->id).second || (object->id == -1 && scene.camera.bloom.enabled->value->getBool ())) {
	    throw std::runtime_error ("duplicate or bloom-reserved object ID in shader plan");
	}
	LoadedImagePuppet puppet;
	if (object->is<Image> () && object->as<Image> ()->model->puppet) {
	    const auto& image = *object->as<Image> ();
	    puppet = importedMeshes ? importPuppet ((*importedMeshes)[puppetRow++])
				    : loadImagePuppet (image, scene.project);
	}
	addObject (*object, scene.project, std::move (puppet));
    }
    if (scene.camera.bloom.enabled->value->getBool ()) {
	bloom = bloomObject (scene, scene.camera.projection.width, scene.camera.projection.height);
	// The generated passes own their UserSettings but use the live scene values.
	for (const auto& effect : bloom->as<Image> ()->effects) {
	    for (const auto& pass : effect->passOverrides) {
		pass->constants.at ("bloomstrength")->value->connect (scene.camera.bloom.strength->value.get ());
		pass->constants.at ("bloomthreshold")->value->connect (scene.camera.bloom.threshold->value.get ());
	    }
	}
	addObject (*bloom, scene.project);
    }
}
void ScenePlan::trackSelector (const UserSetting& setting) {
    if (setting.property) {
	reprepareProperties.insert (setting.property.get ());
    }
    scriptedSelector |= setting.value->getScriptSource ().has_value ();
}
bool ScenePlan::requiresReprepare (const Property& property) const { return reprepareProperties.contains (&property); }
void ScenePlan::checkScriptCompatibility () const {
    if (scriptedSelector) {
	throw std::runtime_error ("shader variant selection driven by SceneScript requires asynchronous preparation");
    }
}
ImagePlan ScenePlan::takeImage (int id) { return std::move (images.at (id)); }
std::unique_ptr<TextFont> ScenePlan::takeTextFont (int id) { return std::move (fonts.at (id)); }
Shaders::Shader& ScenePlan::shader (const std::string& passId) const { return *shaders.at (passId); }
const ImageEffectPassOverride& ScenePlan::particleOverride (int id) const { return particleOverrides.at (id); }
Object* ScenePlan::bloomForSize (uint32_t width, uint32_t height) const {
    if (bloom) {
	auto* image = bloom->as<Image> ();
	image->size = glm::vec2 (width, height);
	image->origin->value->update (glm::vec3 (width / 2.0f, height / 2.0f, 0.0f), DynamicValue::Initialization);
    }
    return bloom.get ();
}
void ScenePlan::addPass (
    const std::string& id, const MaterialPass& pass, const ImageEffectPassOverride* override,
    Data::Assets::TextureFormat format, const Assets::AssetLocator& locator
) {
    const ImageEffectPassOverride empty {};
    const auto& values = override ? *override : empty;
    auto combos = passCombos (pass, format);
    auto textures = passTextures (pass);
    const auto& name = values.shaderOverride ? *values.shaderOverride : pass.shader;
    auto shader = std::make_unique<Shaders::Shader> (
	locator, name, combos, values.combos, textures, overrideTextures (values), values.constants
    );
    auto sources = shader->takeSources ();
    append ({ id, name, std::move (sources.vertex), std::move (sources.fragment), true });
    shaders.emplace (id, std::move (shader));
}
void ScenePlan::addObject (const Object& object, const Project& project, LoadedImagePuppet puppet) {
    const auto prefix = "object/" + std::to_string (object.id);
    if (object.is<Image> ()) {
	const auto& image = *object.as<Image> ();
	trackSelector (*image.colorBlendMode);
	for (const auto& effect : image.effects) {
	    trackSelector (*effect->visible);
	    for (const auto& values : effect->passOverrides) {
		const auto combo = values->combos.find ("COMPOSITE");
		const auto color = values->constants.find ("compositecolor");
		if (combo != values->combos.end () && combo->second == 2 && color != values->constants.end ()
		    && color->second) {
		    trackSelector (*color->second);
		}
	    }
	}
	const auto texture = textureInfo (*image.model->material, *project.assetLocator);
	const auto& imagePlan
	    = images.emplace (object.id, planImage (image, project, RenderSettings {}, std::move (puppet)))
		  .first->second;
	for (const auto& group : imagePlan.passPlan.groups) {
	    for (const auto& pass : group.passes) {
		addPass (prefix + "/" + pass.id, *pass.material, pass.override, texture.format, *project.assetLocator);
	    }
	}
    } else if (object.is<Particle> ()) {
	const auto& particle = *object.as<Particle> ();
	if (!particle.material || !particle.material->material) {
	    return;
	}
	const auto& material = *particle.material->material;
	const auto texture = textureInfo (material, *project.assetLocator);
	const auto& values
	    = particleOverrides.emplace (object.id, Planning::particleOverride (particle, texture.spritesheet))
		  .first->second;
	addPass (prefix + "/particle", *material.passes.front (), &values, texture.format, *project.assetLocator);
    } else if (object.is<Text> ()) {
	const auto& text = *object.as<Text> ();
	auto font = prepareTextFont (text, *project.assetLocator);
	if (font) {
	    append ({ prefix + "/text", "text", textVertex, textFragment, false });
	} else if (text.text->value->getString ().empty () && !text.text->value->getScriptSource ()) {
	    trackSelector (*text.text);
	}
	fonts.emplace (object.id, std::move (font));
    }
}
}
