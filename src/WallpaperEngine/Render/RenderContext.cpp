#include "RenderContext.h"

#include "TextureCache.h"

#include <utility>

namespace WallpaperEngine::Render {
RenderContext::RenderContext (
    RenderSettings settings, Media::MediaSource& mediaSource, std::vector<const Assets::AssetLocator*> assetLocators,
    std::function<void*(const char*)> getProcAddress
) :
    m_settings (std::move (settings)), m_mediaSource (mediaSource), m_assetLocators (std::move (assetLocators)),
    m_getProcAddress (std::move (getProcAddress)), m_textureCache (std::make_unique<TextureCache> (*this)) { }

RenderContext::~RenderContext () = default;

void RenderContext::releaseVideoDecoders () { m_textureCache->releaseUnusedVideos (std::nullopt); }

void RenderContext::setFrame (const RenderFrame& frame) {
    // Resize also sets the frame, before its passes have sampled any texture.
    if (frame.number != m_frame.number) {
	m_textureCache->releaseUnusedVideos (m_frame.number);
    }
    this->m_frame = frame;
}

void RenderContext::setImportedTextures (
    std::map<std::string, Data::Assets::TextureUniquePtr> textures, const Assets::AssetLocator& locator
) {
    this->m_textureCache->setImported (std::move (textures), locator);
}

const RenderSettings& RenderContext::getSettings () const { return this->m_settings; }

const RenderFrame& RenderContext::getFrame () const { return this->m_frame; }

const std::vector<const Assets::AssetLocator*>& RenderContext::getAssetLocators () const {
    return this->m_assetLocators;
}

void* RenderContext::getProcAddress (const char* name) const {
    return this->m_getProcAddress ? this->m_getProcAddress (name) : nullptr;
}

std::shared_ptr<const TextureProvider> RenderContext::resolveTexture (const std::string& name) const {
    return this->m_textureCache->resolve (name);
}

const AlbumTexture& RenderContext::currentAlbumThumbnail () const { return m_textureCache->currentAlbumThumbnail (); }

Media::MediaSource& RenderContext::getMediaSource () const { return this->m_mediaSource; }

} // namespace WallpaperEngine::Render
