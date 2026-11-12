#pragma once

#include <glm/vec2.hpp>
#include <optional>

namespace WallpaperEngine::Render::Objects {
inline glm::vec2 imageGeometrySize (
    const glm::vec2& authored, const std::optional<glm::vec2>& texture, const std::optional<glm::vec2>& model
) {
    if (authored.x != 0.0f && authored.y != 0.0f) {
	return authored;
    }
    return texture.value_or (model.value_or (authored));
}
}
