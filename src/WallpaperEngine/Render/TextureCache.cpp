#include "TextureCache.h"

#include "AlbumTexture.h"
#include "WallpaperEngine/FileSystem/Container.h"

#include "CTexture.h"
#include "WallpaperEngine/Assets/AssetLoadException.h"
#include "WallpaperEngine/Render/Helpers/ContextAware.h"

#include "WallpaperEngine/Assets/AssetLocator.h"
#include "WallpaperEngine/Data/Parsers/TextureParser.h"
#include "WallpaperEngine/Media/MediaSource.h"

#include <algorithm>
#include <chrono>
#include <filesystem>
#include <fstream>

using namespace WallpaperEngine::Render;
using WallpaperEngine::Assets::AssetLoadException;
using namespace WallpaperEngine::FileSystem;
using namespace WallpaperEngine::Data::Parsers;
using namespace WallpaperEngine::Data::Assets;

TextureCache::TextureCache (RenderContext& context) : Helpers::ContextAware (context) {
    // these textures are special cases, so make sure they're created only upon request
    this->m_currentThumbnail = std::make_shared<AlbumTexture> (this->getContext ());

#if !NDEBUG
    glObjectLabel (GL_TEXTURE, this->m_currentThumbnail->getTextureID (0), -1, "$mediaThumbnail");
#endif

    this->m_previousThumbnail = std::make_shared<AlbumTexture> (this->getContext ());

#if !NDEBUG
    glObjectLabel (GL_TEXTURE, this->m_previousThumbnail->getTextureID (0), -1, "$mediaPreviousThumbnail");
#endif

    // load the latest texture (if available)
    this->m_currentThumbnail->load ();

    // add these to the cache and return the right one
    this->store ("$mediaThumbnail", this->m_currentThumbnail);
    this->store ("$mediaPreviousThumbnail", this->m_previousThumbnail);

    this->m_mediaSubscription.emplace (
	this->getContext ().getMediaSource ().addAlbumArtListener ([this] (const Media::MediaSource::MediaInfo& data) {
	    if (this->m_currentThumbnail->isReady ()) {
		// copy over pixel data and setup the new texture with the new data
		this->m_previousThumbnail->copyContents (*this->m_currentThumbnail);
	    }

	    // load the next image
	    this->m_currentThumbnail->load ();
	})
    );
}

TextureCache::~TextureCache () = default;

void TextureCache::releaseUnusedVideos (std::optional<uint64_t> frame) const {
    for (const auto& [name, texture] : m_textureCache) {
	if (const auto* video = dynamic_cast<const CTexture*> (texture.get ())) {
	    video->releaseUnusedVideo (frame);
	}
    }
}

void TextureCache::setImported (std::map<std::string, TextureUniquePtr> textures, const Assets::AssetLocator& locator) {
    m_importedLocator = locator;
    m_imported = std::move (textures);
}

std::shared_ptr<const TextureProvider>
TextureCache::upload (const std::string& filename, TextureUniquePtr parsed, const Assets::AssetLocator& locator) {
    // A loaded texture can outlive changes to the context's active asset locators.
    auto texture = std::make_shared<CTexture> (
	getContext (), std::move (parsed), [assets = locator, filename] (Texture& header) {
	    TextureParser::loadSpritesheet (header, filename, [&assets] (const std::string& name) {
		return assets.readString (std::filesystem::path ("materials") / name);
	    });
	}
    );
#if !NDEBUG
    glObjectLabel (GL_TEXTURE, texture->getTextureID (0), -1, filename.c_str ());
#endif
    store (filename, texture);
    return texture;
}

std::shared_ptr<const TextureProvider> TextureCache::resolve (const std::string& filename) {
    if (const auto found = this->m_textureCache.find (filename); found != this->m_textureCache.end ()) {
	return found->second;
    }
    if (auto imported = m_imported.extract (filename); imported) {
	return upload (filename, std::move (imported.mapped ()), *m_importedLocator);
    }

    // search for the texture in all the different containers just in case
    for (const auto* locator : this->getContext ().getAssetLocators ()) {
	try {
	    auto parsedTexture = TextureParser::parse (BinaryReader (locator->texture (filename)), false);
	    return upload (filename, std::move (parsedTexture), *locator);
	} catch (AssetLoadException&) {
	    // ignored, this happens if we're looking at the wrong background
	}
    }

    // TODO: FILL IN WITH A CHECKERED PATTERN TEXTURE INSTEAD?
    throw AssetLoadException ("Cannot find file", filename, std::error_code ());
}

void TextureCache::store (const std::string& name, std::shared_ptr<const TextureProvider> texture) {
    this->m_textureCache.insert_or_assign (name, texture);
}
