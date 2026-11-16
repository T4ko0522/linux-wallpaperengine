#pragma once

#include <optional>
#include <string>
#include <vector>

#include "WallpaperEngine/Data/Model/Object.h"
#include "WallpaperEngine/Data/Model/Puppet.h"
#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"
#include "WallpaperEngine/Render/RenderSettings.h"

namespace WallpaperEngine::Render::Planning {

struct ImagePass {
    const Data::Model::MaterialPass* material;
    const Data::Model::ImageEffectPassOverride* override = nullptr;
    const Data::Model::TextureMap* binds = nullptr;
    std::optional<std::string> target;
    std::string id;
};

struct ImagePassGroup {
    // Effects have a local FBO namespace. Base and generated final passes use the scene namespace.
    const Data::Model::Effect* effect = nullptr;
    std::optional<size_t> effectIndex;
    std::vector<ImagePass> passes;
};

// Authored pass data refers to the source Image. Generated materials, overrides and
// passes have stable addresses owned by this plan. The source Image must outlive it.
struct ImagePassPlan {
    bool renderable = false;
    std::vector<ImagePassGroup> groups;
    std::vector<Data::Model::MaterialUniquePtr> generatedMaterials;
    std::vector<Data::Model::MaterialPassUniquePtr> generatedPasses;
    std::vector<Data::Model::ImageEffectPassOverrideUniquePtr> generatedOverrides;
};

struct LoadedImagePuppet {
    Data::Model::PuppetModel mesh;
    std::optional<Evaluation::Sha256Digest> sourceDigest;
    bool imported = false;
    std::vector<Evaluation::PuppetEventTrack> eventTracks;
};

struct ImagePlan {
    LoadedImagePuppet puppet;
    ImagePassPlan passPlan;
};

[[nodiscard]] LoadedImagePuppet loadImagePuppet (const Data::Model::Image& image, const Data::Model::Project& project);
[[nodiscard]] bool usesCompositeTint (const Data::Model::ImageEffect& effect);
[[nodiscard]] ImagePassPlan planImagePasses (
    const Data::Model::Image& image, const Data::Model::Project& project, const RenderSettings& settings,
    bool hasPuppetGeometry
);
[[nodiscard]] ImagePlan planImage (
    const Data::Model::Image& image, const Data::Model::Project& project, const RenderSettings& settings,
    LoadedImagePuppet puppet
);

}
