#pragma once

#include <glm/vec2.hpp>

#include "CFBO.h"
#include "WallpaperEngine/Data/Model/Effect.h"

namespace WallpaperEngine::Render {
using namespace WallpaperEngine::Data::Model;

class FBOProvider {
public:
    explicit FBOProvider (const FBOProvider* parent, glm::uvec2 limit = { 0, 0 });
    [[nodiscard]] glm::vec2 layerExtent (glm::vec2 size) const;

    std::shared_ptr<CFBO> create (const FBO& base, uint32_t flags, glm::vec2 size);
    std::shared_ptr<CFBO> create (
	const std::string& name, TextureFormat format, uint32_t flags, float scale, glm::vec2 realSize,
	glm::vec2 textureSize, bool deferred = false
    );
    std::shared_ptr<CFBO> alias (const std::string& newName, const std::string& original);
    void releaseAllocations () const;
    void share (const std::string& name, std::shared_ptr<CFBO> framebuffer);
    [[nodiscard]] std::shared_ptr<CFBO> find (const std::string& name) const;

private:
    const FBOProvider* m_parent;
    glm::uvec2 m_limit;
    std::map<std::string, std::shared_ptr<CFBO>> m_fbos = {};
};
}
