#pragma once
#include "ImagePlan.h"
#include "TextPlan.h"
#include "WallpaperEngine/Data/Assets/Texture.h"
#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Render/Shaders/Shader.h"
#include <set>

namespace WallpaperEngine::Render::Planning {
struct PlannedVariant {
    std::string passId;
    std::string name;
    std::string vertex;
    std::string fragment;
    bool roundtrip = true;
};
class ScenePlan {
public:
    // Imported rows cover all authored puppets and, in LWMP v2, the object order.
    // Index and order storage are consumed by the plan.
    explicit ScenePlan (
	const Data::Model::Scene& scene, Evaluation::ImportedSceneAssets* imported = nullptr,
	std::map<std::string, Data::Assets::TextureUniquePtr> textures = {}, RenderSettings settings = {}
    );
    std::vector<PlannedVariant> variants;

    // Attach consumes the movable per-scene resources. Shader metadata and
    // generated particle/bloom data must outlive the renderer that uses them.
    ImagePlan takeImage (int id);
    std::unique_ptr<TextFont> takeTextFont (int id);
    [[nodiscard]] std::map<std::string, Data::Assets::TextureUniquePtr> takeTextures ();
    void addTextures (std::map<std::string, Data::Assets::TextureUniquePtr> additions);
    [[nodiscard]] Shaders::Shader& shader (const std::string& passId) const;
    [[nodiscard]] std::set<std::string> defaultTextureFiles (const std::string& passId) const;
    [[nodiscard]] const std::set<std::string>& reusableParticlePasses () const { return reusableParticles; }
    [[nodiscard]] const Data::Model::ImageEffectPassOverride& particleOverride (const std::string& passId) const;
    [[nodiscard]] Data::Model::Object* bloomForSize (uint32_t width, uint32_t height) const;
    [[nodiscard]] bool requiresReprepare (const Data::Model::Property& property) const;
    void checkScriptCompatibility () const;
    [[nodiscard]] const Evaluation::ImportedObjectOrder* objectOrder () const;
    [[nodiscard]] const Evaluation::ImportedParticleSheet* particleSpriteSheet (const std::string& prefix) const;

private:
    void addObject (
	const Data::Model::Object& object, const Data::Model::Project& project,
	std::map<std::string, Data::Assets::TextureFormat>& imageTextureFormats, LoadedImagePuppet puppet = {}
    );
    void addParticle (
	const Data::Model::Particle& particle, const Data::Model::Project& project, const std::string& prefix,
	bool reusable = false
    );
    void addPass (
	const std::string& id, const Data::Model::MaterialPass& pass,
	const Data::Model::ImageEffectPassOverride* override, Data::Assets::TextureFormat format,
	const Assets::AssetLocator& locator
    );
    void append (PlannedVariant variant);
    void trackSelector (const Data::Model::UserSetting& setting);
    std::optional<Evaluation::ImportedObjectOrder> order;
    std::map<std::string, Evaluation::ImportedParticleSheet> particleSheets;
    std::map<std::string, Data::Assets::TextureUniquePtr> textures;
    std::map<int, ImagePlan> images;
    std::map<int, std::unique_ptr<TextFont>> fonts;
    std::map<std::string, std::unique_ptr<Shaders::Shader>> shaders;
    std::map<std::string, Data::Model::ImageEffectPassOverride> particleOverrides;
    std::set<std::string> reusableParticles;
    std::set<const Data::Model::Property*> reprepareProperties;
    Data::Model::ObjectUniquePtr bloom;
    glm::vec2 bloomRelativeSize { 1.0f };
    glm::vec3 bloomRelativeOrigin { 0.5f, 0.5f, 0.0f };
    size_t sourceBytes = 0;
    bool scriptedSelector = false;
    RenderSettings settings;
};
}
