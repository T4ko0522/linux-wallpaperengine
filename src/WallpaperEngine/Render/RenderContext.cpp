#include "RenderContext.h"

#include "CWallpaper.h"
#include "TextureCache.h"

#include <ranges>
#include <utility>

namespace WallpaperEngine::Render {
RenderContext::RenderContext (
    RenderSettings settings, Media::MediaSource& mediaSource, std::vector<const Assets::AssetLocator*> assetLocators,
    std::function<void*(const char*)> getProcAddress
) :
    m_settings (std::move (settings)), m_mediaSource (mediaSource), m_assetLocators (std::move (assetLocators)),
    m_getProcAddress (std::move (getProcAddress)), m_textureCache (std::make_unique<TextureCache> (*this)) { }

RenderContext::~RenderContext () = default;

void RenderContext::setWallpaper (const std::string& display, std::shared_ptr<CWallpaper> wallpaper) {
    this->m_wallpapers.insert_or_assign (display, std::move (wallpaper));
}

void RenderContext::setPause (const bool newState) const {
    for (const auto& wallpaper : this->m_wallpapers | std::views::values) {
	wallpaper->setPause (newState);
    }
}

void RenderContext::setFrame (const RenderFrame& frame) { this->m_frame = frame; }

void RenderContext::setAssetLocators (std::vector<const Assets::AssetLocator*> assetLocators) {
    this->m_assetLocators = std::move (assetLocators);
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

const AlbumTexture& RenderContext::currentAlbumThumbnail () const {
    return m_textureCache->currentAlbumThumbnail ();
}

const std::map<std::string, std::shared_ptr<CWallpaper>>& RenderContext::getWallpapers () const {
    return this->m_wallpapers;
}

Media::MediaSource& RenderContext::getMediaSource () const { return this->m_mediaSource; }

} // namespace WallpaperEngine::Render
