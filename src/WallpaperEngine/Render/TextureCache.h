#pragma once

#include <functional>
#include <map>
#include <memory>
#include <optional>
#include <string>

#include "TextureProvider.h"
#include "WallpaperEngine/Assets/AssetLocator.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Render/Helpers/ContextAware.h"
#include "WallpaperEngine/Render/RenderContext.h"

using namespace WallpaperEngine::Render;

namespace WallpaperEngine::Render {
class AlbumTexture;
namespace Helpers {
    class ContextAware;
}

class RenderContext;

class TextureCache final : Helpers::ContextAware {
public:
    explicit TextureCache (RenderContext& context);
    ~TextureCache () override;
    void releaseUnusedVideos (std::optional<uint64_t> frame) const;

    /**
     * Checks if the given texture was already loaded and returns it
     * If the texture was not loaded yet, it tries to load it from the container
     *
     * @param filename
     * @return
     */
    std::shared_ptr<const TextureProvider> resolve (const std::string& filename);
    const AlbumTexture& currentAlbumThumbnail () const { return *m_currentThumbnail; }
    void
    setImported (std::map<std::string, Data::Assets::TextureUniquePtr> textures, const Assets::AssetLocator& locator);

    /**
     * Registers a texture in the cache
     *
     * @param name
     * @param texture
     */
    void store (const std::string& name, std::shared_ptr<const TextureProvider> texture);

private:
    std::shared_ptr<const TextureProvider>
    upload (const std::string& filename, Data::Assets::TextureUniquePtr parsed, const Assets::AssetLocator& locator);
    std::map<std::string, Data::Assets::TextureUniquePtr> m_imported;
    std::optional<Assets::AssetLocator> m_importedLocator;
    /** The previous album thumbnail texture */
    std::shared_ptr<const AlbumTexture> m_previousThumbnail = nullptr;
    /** The current album thumbnail texture */
    std::shared_ptr<const AlbumTexture> m_currentThumbnail = nullptr;
    /** Cached textures */
    std::map<std::string, std::shared_ptr<const TextureProvider>> m_textureCache = {};
    /** The callback to de-register media events */
    std::optional<Data::Utils::ScopeGuard<std::function<void ()>>> m_mediaSubscription;
};
} // namespace WallpaperEngine::Render
