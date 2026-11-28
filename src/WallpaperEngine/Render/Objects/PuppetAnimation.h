#pragma once

#include "WallpaperEngine/Data/Model/Puppet.h"

#include <optional>
#include <span>

namespace WallpaperEngine::Render::Objects {
struct PuppetLayer {
    uint32_t animationId;
    float rate;
    float blend;
    bool visible;
    bool additive;
    std::optional<float> clipTime = std::nullopt;
};

/** Evaluates layered poses and writes the mesh's centered, y-up render positions. */
void skinPuppet (
    const Data::Model::PuppetModel& model, std::span<const PuppetLayer> layers, float time,
    std::vector<glm::vec3>& positions
);
}
