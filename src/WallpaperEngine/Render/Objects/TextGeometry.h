#pragma once

#include <array>
#include <glm/gtc/matrix_transform.hpp>

namespace WallpaperEngine::Render::Objects {
/** Counterclockwise XY/UV vertices, anchored at the top center. */
inline std::array<float, 24> textQuadVertices (const glm::vec2& size) {
    const float left = -size.x / 2.0f;
    const float right = size.x / 2.0f;
    // The scene framebuffer is presented from low to high Y. Glyph rows are uploaded top first.
    const float bottom = size.y;
    return {
	left, 0.0f, 0.0f, 0.0f, right, 0.0f,   1.0f, 0.0f, right, bottom, 1.0f, 1.0f,
	left, 0.0f, 0.0f, 0.0f, right, bottom, 1.0f, 1.0f, left,  bottom, 0.0f, 1.0f,
    };
}

inline glm::mat4
textModelMatrix (const glm::vec3& origin, const glm::vec3& scale, float angle, const glm::vec2& sceneSize) {
    const glm::vec3 sceneOrigin {
	origin.x - sceneSize.x / 2.0f,
	sceneSize.y / 2.0f - origin.y,
	origin.z,
    };
    auto model = glm::translate (glm::mat4 (1.0f), sceneOrigin);
    model = glm::rotate (model, -angle, glm::vec3 (0.0f, 0.0f, 1.0f));
    return glm::scale (model, scale);
}
}
