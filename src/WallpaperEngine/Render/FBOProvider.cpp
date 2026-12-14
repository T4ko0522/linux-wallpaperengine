#include "FBOProvider.h"
#include <algorithm>
#include <cmath>
#include <glm/common.hpp>
#include <limits>

using namespace WallpaperEngine::Render;
using namespace WallpaperEngine::Data::Model;

FBOProvider::FBOProvider (const FBOProvider* parent, glm::uvec2 limit) :
    m_parent (parent), m_limit (parent ? parent->m_limit : limit) { }

glm::vec2 FBOProvider::layerExtent (glm::vec2 size) const {
    if (!m_limit.x || !m_limit.y || size.x <= 0 || size.y <= 0) {
	return size;
    }
    const double scale = std::min (double (m_limit.x) / size.x, double (m_limit.y) / size.y);
    if (scale >= 1.0) {
	return size;
    }
    return glm::vec2 (glm::max (glm::round (glm::dvec2 (size) * scale), glm::dvec2 (1.0)));
}

namespace {
std::array<uint32_t, 2> scaledExtent (const FBO& base, glm::vec2 size) {
    if (!std::isfinite (size.x) || !std::isfinite (size.y) || size.x <= 0 || size.y <= 0 || !std::isfinite (base.scale)
	|| base.scale <= 0) {
	throw std::runtime_error ("invalid effect framebuffer size or scale");
    }
    glm::dvec2 extent = glm::dvec2 (size / base.scale);
    const double longest = std::max (size.x, size.y);
    if (base.fit && longest > static_cast<double> (*base.fit) * base.scale) {
	extent = glm::max (glm::dvec2 (size) / longest * static_cast<double> (*base.fit), glm::dvec2 (1.0));
    }
    extent = glm::trunc (extent);
    if (extent.x < 1 || extent.y < 1 || extent.x > std::numeric_limits<GLsizei>::max ()
	|| extent.y > std::numeric_limits<GLsizei>::max ()) {
	throw std::runtime_error ("invalid effect framebuffer extent");
    }
    return { static_cast<uint32_t> (extent.x), static_cast<uint32_t> (extent.y) };
}
}

std::shared_ptr<CFBO> FBOProvider::create (const FBO& base, uint32_t flags, const glm::vec2 size) {
    const auto extent = base.extent ? *base.extent : scaledExtent (base, size);
    const auto limited = layerExtent (glm::vec2 (extent[0], extent[1]));
    const uint32_t width = limited.x, height = limited.y;
    return this->m_fbos[base.name] = std::make_shared<CFBO> (
	       base.name,
	       // TODO: PROPERLY DETERMINE FBO FORMAT BASED ON THE STRING
	       TextureFormat_ARGB8888, flags, base.scale, width, height, width, height
	   );
}

std::shared_ptr<CFBO> FBOProvider::create (
    const std::string& name, TextureFormat format, uint32_t flags, float scale, glm::vec2 realSize,
    glm::vec2 textureSize, bool deferred
) {
    return this->m_fbos[name] = std::make_shared<CFBO> (
	       name, TextureFormat_ARGB8888, flags, scale, realSize.x, realSize.y, textureSize.x, textureSize.y,
	       deferred
	   );
}

std::shared_ptr<CFBO> FBOProvider::alias (const std::string& newName, const std::string& original) {
    return this->m_fbos[newName] = this->m_fbos[original];
}

std::shared_ptr<CFBO> FBOProvider::find (const std::string& name) const {
    if (const auto it = this->m_fbos.find (name); it != this->m_fbos.end ()) {
	return it->second;
    }

    if (this->m_parent == nullptr) {
	return nullptr;
    }

    return this->m_parent->find (name);
}

void FBOProvider::releaseAllocations () const {
    for (const auto& [name, framebuffer] : m_fbos) {
	if (framebuffer) {
	    framebuffer->releaseAllocation ();
	}
    }
}

void FBOProvider::share (const std::string& name, std::shared_ptr<CFBO> framebuffer) {
    m_fbos[name] = std::move (framebuffer);
}
