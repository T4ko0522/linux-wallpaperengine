#pragma once

#include <cstdint>
#include <glm/mat4x4.hpp>
#include <glm/vec2.hpp>
#include <glm/vec3.hpp>
#include <glm/vec4.hpp>
#include <vector>

namespace WallpaperEngine::Data::Model {
struct PuppetVertex {
    glm::vec3 position;
    glm::vec2 uv;
    glm::uvec4 bones;
    glm::vec4 weights;
};

struct PuppetBone {
    int32_t parent;
    glm::mat4 bindLocal;
    glm::mat4 inverseBindWorld;
};

struct PuppetKeyframe {
    glm::vec3 position;
    glm::vec3 rotation;
    glm::vec3 scale;
};

struct PuppetClip {
    uint32_t id;
    float fps;
    bool loop;
    std::vector<std::vector<PuppetKeyframe>> tracks;
};

struct PuppetModel {
    std::vector<PuppetVertex> vertices;
    std::vector<uint16_t> indices;
    std::vector<PuppetBone> bones;
    std::vector<PuppetClip> clips;
};
}
