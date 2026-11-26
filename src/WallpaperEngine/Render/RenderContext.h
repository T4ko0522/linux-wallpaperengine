#pragma once

#include <functional>
#include <map>
#include <memory>
#include <string>
#include <vector>

#include "RenderSettings.h"
#include "WallpaperEngine/Data/Assets/Types.h"

namespace WallpaperEngine {
namespace Assets {
    class AssetLocator;
}
namespace Media {
    class MediaSource;
}

namespace Render {
    class AlbumTexture;
    class CWallpaper;
    class TextureCache;
    class TextureProvider;

    class RenderContext {
    public:
	RenderContext (
	    RenderSettings settings, Media::MediaSource& mediaSource,
	    std::vector<const Assets::AssetLocator*> assetLocators = {},
	    std::function<void*(const char*)> getProcAddress = {}
	);
	~RenderContext ();

	void setWallpaper (const std::string& display, std::shared_ptr<CWallpaper> wallpaper);
	void setPause (bool newState) const;
	void setFrame (const RenderFrame& frame);
	void setAssetLocators (std::vector<const Assets::AssetLocator*> assetLocators);
	void setImportedTextures (
	    std::map<std::string, Data::Assets::TextureUniquePtr> textures, const Assets::AssetLocator& locator
	);
	[[nodiscard]] const RenderSettings& getSettings () const;
	[[nodiscard]] const RenderFrame& getFrame () const;
	[[nodiscard]] const std::vector<const Assets::AssetLocator*>& getAssetLocators () const;
	[[nodiscard]] void* getProcAddress (const char* name) const;
	[[nodiscard]] std::shared_ptr<const TextureProvider> resolveTexture (const std::string& name) const;
	[[nodiscard]] const AlbumTexture& currentAlbumThumbnail () const;
	[[nodiscard]] const std::map<std::string, std::shared_ptr<CWallpaper>>& getWallpapers () const;
	[[nodiscard]] Media::MediaSource& getMediaSource () const;

    private:
	const RenderSettings m_settings;
	Media::MediaSource& m_mediaSource;
	std::vector<const Assets::AssetLocator*> m_assetLocators;
	std::function<void*(const char*)> m_getProcAddress;
	RenderFrame m_frame;
	std::unique_ptr<TextureCache> m_textureCache;
	std::map<std::string, std::shared_ptr<CWallpaper>> m_wallpapers;
    };
} // namespace Render
} // namespace WallpaperEngine
