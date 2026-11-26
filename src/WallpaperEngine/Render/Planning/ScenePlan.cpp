#include "ScenePlan.h"
#include "BloomPlan.h"
#include "FixedShaders.h"
#include "PassInputs.h"
#include "TextPlan.h"
#include "TextureAsset.h"
#include "WallpaperEngine/Data/Parsers/ObjectParser.h"
#include "WallpaperEngine/Render/Shaders/Shader.h"
#include <set>
#include <stdexcept>
namespace WallpaperEngine::Render::Planning {
namespace {
    struct TextureInfo {
	Data::Assets::TextureFormat format = Data::Assets::TextureFormat_ARGB8888;
	bool spritesheet = false;
    };

    const std::string* primaryTexture (const Material& material) {
	if (material.passes.empty ()) {
	    throw std::runtime_error ("material has no passes");
	}
	const auto& textures = material.passes.front ()->textures;
	return textures.empty () ? nullptr : &textures.begin ()->second;
    }

    bool mediaTexture (const std::string& name) {
	return name == "$mediaThumbnail" || name == "$mediaPreviousThumbnail";
    }

    bool framebufferTexture (const std::string& name) {
	return name.starts_with ("_rt_") || name.starts_with ("_alias_");
    }

    Data::Assets::TextureFormat imageTextureFormat (
	const Material& material, const Assets::AssetLocator& locator,
	std::map<std::string, Data::Assets::TextureFormat>& formats
    ) {
	const auto* name = primaryTexture (material);
	if (!name || mediaTexture (*name) || framebufferTexture (*name)) {
	    return Data::Assets::TextureFormat_ARGB8888;
	}
	if (const auto found = formats.find (*name); found != formats.end ()) {
	    return found->second;
	}
	const auto format = Data::Parsers::TextureParser::readFormat (Data::Utils::BinaryReader (locator.texture (*name)));
	formats.emplace (*name, format);
	return format;
    }

    TextureInfo particleTextureInfo (
	const Material& material, const Assets::AssetLocator& locator,
	const Evaluation::ImportedParticleSheet* sheet,
	const std::map<std::string, Data::Assets::TextureUniquePtr>& imported
    ) {
	const auto* name = primaryTexture (material);
	if (!name || framebufferTexture (*name)) {
	    return {};
	}
	if (mediaTexture (*name)) {
	    return { Data::Assets::TextureFormat_ARGB8888, true };
	}
	if (sheet && sheet->format) {
	    return { *sheet->format, sheet->frames > 0 };
	}
	if (const auto found = imported.find (*name); found != imported.end ()) {
	    const auto& texture = *found->second;
	    if (sheet) {
		return { texture.format, sheet->frames > 0 };
	    }
	    Data::Assets::Texture metadata;
	    metadata.width = texture.width;
	    metadata.height = texture.height;
	    metadata.frames = texture.frames;
	    Data::Parsers::TextureParser::loadSpritesheet (metadata, *name, [&locator] (const std::string& sidecar) {
		return locator.readString (std::filesystem::path ("materials") / sidecar);
	    });
	    return { texture.format, metadata.spritesheetFrames > 0 };
	}
	if (sheet) {
	    auto stream = Data::Utils::BinaryReader (locator.texture (*name));
	    return { Data::Parsers::TextureParser::readFormat (stream), sheet->frames > 0 };
	}
	auto texture = loadTextureAsset (locator, *name);
	return { texture->format, texture->spritesheetFrames > 0 };
    }

    void validateImportedPuppets (const Data::Model::Scene& scene, const std::vector<Evaluation::ImportedPuppetMesh>& meshes) {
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

    void validateObjectOrder (const Data::Model::Scene& scene, const Evaluation::ImportedObjectOrder& order) {
	const size_t count = scene.objects.size ();
	if (order.ids.size () != count) {
	    throw std::runtime_error ("imported scene object count differs from authored scene");
	}
	std::map<int32_t, uint32_t> slots;
	std::vector<uint32_t> ranks (count);
	for (uint32_t slot = 0; slot < count; ++slot) {
	    if (order.ids[slot] != scene.objects[slot]->id || !slots.emplace (order.ids[slot], slot).second) {
		throw std::runtime_error ("imported scene IDs differ from authored scene");
	    }
	    ranks[order.creation[slot]] = slot;
	}
	for (uint32_t slot = 0; slot < count; ++slot) {
	    const auto& object = *scene.objects[slot];
	    if (object.parent) {
		const auto parent = slots.find (*object.parent);
		if (parent == slots.end () || ranks[parent->second] >= ranks[slot]) {
		    throw std::runtime_error ("invalid imported scene parent order");
		}
	    }
	    size_t edge = 0;
	    const auto& imported = order.dependencies[slot];
	    for (const auto id : object.dependencies) {
		const auto dependency = slots.find (id);
		if (id == object.id || dependency == slots.end ()) {
		    continue;
		}
		if (edge == imported.size () || imported[edge++] != dependency->second) {
		    throw std::runtime_error ("imported scene dependencies differ from authored scene");
		}
	    }
	    if (edge != imported.size ()) {
		throw std::runtime_error ("extra imported scene dependencies");
	    }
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
	return { std::move (geometry), mesh.sourceDigest, true, std::move (mesh.eventTracks) };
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
ScenePlan::ScenePlan (
    const Data::Model::Scene& scene, Evaluation::ImportedSceneAssets* imported,
    std::map<std::string, Data::Assets::TextureUniquePtr> textures, RenderSettings settings
) : textures (std::move (textures)), settings (std::move (settings)) {
    if (imported) {
	validateImportedPuppets (scene, imported->meshes);
	if (imported->order) {
	    validateObjectOrder (scene, *imported->order);
	    order = std::move (imported->order);
	    for (const auto& row : imported->particleSheets) {
		const auto& object = *scene.objects.at (row.slot);
		if (!object.is<Particle> ()) {
		    throw std::runtime_error ("imported particle sheet references a non-Particle");
		}
		auto prefix = "object/" + std::to_string (object.id);
		const auto* particle = object.as<Particle> ();
		for (const auto child : row.children) {
		    if (child >= particle->children.size () || !particle->children[child].definition) {
			throw std::runtime_error ("imported particle sheet references a missing child");
		    }
		    particle = particle->children[child].definition.get ();
		    prefix += "/child/" + std::to_string (child);
		}
		particleSheets.emplace (std::move (prefix), row.sheet);
	    }
	}
    }
    append ({ "wallpaper/blit", "blit", blitVertex, blitFragment, false });
    trackSelector (*scene.camera.bloom.enabled);
    std::set<int> ids;
    auto imageTextureFormats = imported ? std::move (imported->nativeUploadFormats)
					: std::map<std::string, Data::Assets::TextureFormat> {};
    for (const auto& [name, texture] : this->textures) {
	imageTextureFormats.emplace (name, texture->format);
    }
    size_t puppetRow = 0;
    for (const auto& object : scene.objects) {
	if (!ids.insert (object->id).second || (object->id == -1 && scene.camera.bloom.enabled->value->getBool ())) {
	    throw std::runtime_error ("duplicate or bloom-reserved object ID in shader plan");
	}
	LoadedImagePuppet puppet;
	if (object->is<Image> () && object->as<Image> ()->model->puppet) {
	    const auto& image = *object->as<Image> ();
	    puppet = imported ? importPuppet (imported->meshes[puppetRow++])
				    : loadImagePuppet (image, scene.project);
	}
	addObject (*object, scene.project, imageTextureFormats, std::move (puppet));
    }
    if (scene.camera.bloom.enabled->value->getBool ()) {
	if (imported && imported->bloomImage) {
	    auto& definition = *imported->bloomImage;
	    const glm::vec2 extent { scene.camera.projection.width, scene.camera.projection.height };
	    bloomRelativeSize = definition.image.data.size;
	    bloomRelativeOrigin = definition.common.origin->value->getVec3 ();
	    definition.image.data.size = bloomRelativeSize * extent;
	    definition.common.origin->value = std::make_unique<DynamicValue> (
		glm::vec3 (bloomRelativeOrigin.x * extent.x, bloomRelativeOrigin.y * extent.y, bloomRelativeOrigin.z)
	    );
	    bloom = Data::Parsers::ObjectParser::importImage (
		definition.image, std::move (definition.common), *imported->bloomModel, scene.project, definition.effects
	    );
	} else {
	    bloom = bloomObject (
		scene, scene.camera.projection.width, scene.camera.projection.height,
		imported && imported->bloomModel ? &*imported->bloomModel : nullptr
	    );
	}
	// The generated passes own their UserSettings but use the live scene values.
	for (const auto& effect : bloom->as<Image> ()->effects) {
	    for (const auto& pass : effect->passOverrides) {
		pass->constants.at ("bloomstrength")->value->connect (scene.camera.bloom.strength->value.get ());
		pass->constants.at ("bloomthreshold")->value->connect (scene.camera.bloom.threshold->value.get ());
	    }
	}
	addObject (*bloom, scene.project, imageTextureFormats);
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
const Evaluation::ImportedObjectOrder* ScenePlan::objectOrder () const { return order ? &*order : nullptr; }
const Evaluation::ImportedParticleSheet* ScenePlan::particleSpriteSheet (const std::string& prefix) const {
    const auto found = particleSheets.find (prefix);
    return found == particleSheets.end () ? nullptr : &found->second;
}
ImagePlan ScenePlan::takeImage (int id) { return std::move (images.at (id)); }
std::unique_ptr<TextFont> ScenePlan::takeTextFont (int id) { return std::move (fonts.at (id)); }
std::map<std::string, Data::Assets::TextureUniquePtr> ScenePlan::takeTextures () { return std::move (textures); }
void ScenePlan::addTextures (std::map<std::string, Data::Assets::TextureUniquePtr> additions) {
    for (const auto& [name, texture] : additions) {
	if (textures.contains (name)) {
	    throw std::runtime_error ("duplicate imported TEX: " + name);
	}
    }
    textures.merge (additions);
}
Shaders::Shader& ScenePlan::shader (const std::string& passId) const { return *shaders.at (passId); }
std::set<std::string> ScenePlan::defaultTextureFiles (const std::string& passId) const {
    std::set<std::string> files;
    const auto found = shaders.find (passId);
    if (found == shaders.end ()) {
	return files;
    }
    const auto& shader = *found->second;
    for (const auto* unit : { &shader.getVertex (), &shader.getFragment () }) {
	for (const auto& [slot, name] : unit->getTextures ()) {
	    if (!name.empty () && !name.starts_with ("_rt_") && !name.starts_with ("_alias_")
		&& name != "$mediaThumbnail" && name != "$mediaPreviousThumbnail" && !textures.contains (name)) {
		files.insert (name);
	    }
	}
    }
    return files;
}
const ImageEffectPassOverride& ScenePlan::particleOverride (const std::string& passId) const { return particleOverrides.at (passId); }
Object* ScenePlan::bloomForSize (uint32_t width, uint32_t height) const {
    if (bloom) {
	auto* image = bloom->as<Image> ();
	image->size = bloomRelativeSize * glm::vec2 (width, height);
	image->origin->value->update (
	    glm::vec3 (bloomRelativeOrigin.x * width, bloomRelativeOrigin.y * height, bloomRelativeOrigin.z),
	    DynamicValue::Initialization
	);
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
void ScenePlan::addObject (
    const Object& object, const Project& project,
    std::map<std::string, Data::Assets::TextureFormat>& imageTextureFormats, LoadedImagePuppet puppet
) {
    const auto prefix = "object/" + std::to_string (object.id);
    if (object.is<Image> ()) {
	const auto& image = *object.as<Image> ();
	trackSelector (*image.colorBlendMode);
	for (const auto& effect : image.effects) {
	    if (settings.debug.baseOnly
		|| std::ranges::find (settings.debug.skipEffects, effect->id) != settings.debug.skipEffects.end ()) {
		continue;
	    }
	    if (usesCompositeTint (*effect)) {
		trackSelector (*effect->visible);
	    }
	    for (const auto& values : effect->passOverrides) {
		const auto combo = values->combos.find ("COMPOSITE");
		const auto color = values->constants.find ("compositecolor");
		if (combo != values->combos.end () && combo->second == 2 && color != values->constants.end ()
		    && color->second) {
		    trackSelector (*color->second);
		}
	    }
	}
	const auto format = imageTextureFormat (*image.model->material, *project.assetLocator, imageTextureFormats);
	const auto& imagePlan
	    = images.emplace (object.id, planImage (image, project, settings, std::move (puppet)))
		  .first->second;
	for (const auto& group : imagePlan.passPlan.groups) {
	    for (const auto& pass : group.passes) {
		addPass (prefix + "/" + pass.id, *pass.material, pass.override, format, *project.assetLocator);
	    }
	}
    } else if (object.is<Particle> ()) {
	addParticle (*object.as<Particle> (), project, prefix);
    } else if (object.is<Text> ()) {
	const auto& text = *object.as<Text> ();
	auto font = prepareTextFont (text, *project.assetLocator);
	if (font) {
	    append ({ prefix + "/text", "text", textVertex, textFragment, false });
	} else if (!needsTextFont (text)) {
	    trackSelector (*text.text);
	}
	fonts.emplace (object.id, std::move (font));
    }
}
void ScenePlan::addParticle (
    const Particle& particle, const Project& project, const std::string& prefix, bool reusable
) {
    if (!particle.material || !particle.material->material) {
	return;
    }
    const auto& material = *particle.material->material;
    const auto texture = particleTextureInfo (material, *project.assetLocator, particleSpriteSheet (prefix), textures);
    const auto id = prefix + "/particle";
    if (reusable) {
	reusableParticles.insert (id);
    }
    const auto& values = particleOverrides.emplace (id, Planning::particleOverride (particle, texture.spritesheet))
			     .first->second;
    addPass (id, *material.passes.front (), &values, texture.format, *project.assetLocator);
    for (size_t i = 0; i < particle.children.size (); ++i) {
	const auto& child = particle.children[i];
	if (child.definition) {
	    addParticle (
		*child.definition, project, prefix + "/child/" + std::to_string (i),
		reusable || child.type != "static"
	    );
	}
    }
}
}
