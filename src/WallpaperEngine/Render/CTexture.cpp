#include "CTexture.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Logging/Log.h"

#include <array>
#include <cstdlib>
#include <lz4.h>
#include <map>
#include <optional>
#include <stdexcept>
#include <utility>
extern "C" {
#include <libavutil/mem.h>
#include <libavutil/sha.h>
}

#define STB_IMAGE_IMPLEMENTATION
#include "RenderContext.h"

#include "pic.h"
#include <stb_image.h>

using namespace WallpaperEngine::Render;
using WallpaperEngine::Data::Utils::ScopeGuard;

namespace {
// Restrict sharing to the exact EGL context. All outputs of a WaylandHost use
// this context, and independent hosts cannot accidentally reuse its GL names.
void* currentEglContext (RenderContext& context) {
    using Current = void* (*)();
    const auto current = reinterpret_cast<Current> (context.getProcAddress ("eglGetCurrentContext"));
    return current ? current () : nullptr;
}
using StorageKey = std::pair<void*, std::array<uint8_t, 32>>;
StorageKey storageKey (void* context, const Texture& texture) {
    const std::unique_ptr<AVSHA, decltype (&av_free)> digest (av_sha_alloc (), av_free);
    if (!digest || av_sha_init (digest.get (), 256) != 0) {
	throw std::runtime_error ("cannot initialize texture digest");
    }
    const auto number = [&] (uint32_t value) {
	// Fixed-width values delimit images and mip levels independently of host ABI.
	const uint8_t bytes[] = { uint8_t (value), uint8_t (value >> 8), uint8_t (value >> 16), uint8_t (value >> 24) };
	av_sha_update (digest.get (), bytes, sizeof (bytes));
    };
    number (texture.format);
    number (texture.flags);
    number (texture.freeImageFormat);
    number (texture.deferredImageDecode);
    number (texture.imageCount);
    number (texture.images.size ());
    for (const auto& [index, mipmaps] : texture.images) {
	number (index);
	number (mipmaps.size ());
	for (const auto& mip : mipmaps) {
	    number (mip->width);
	    number (mip->height);
	    number (mip->decodedWidth);
	    number (mip->decodedHeight);
	    number (mip->uncompressedSize);
	    if (mip->uncompressedSize < 0 || (mip->uncompressedSize && !mip->uncompressedData)) {
		throw std::runtime_error ("invalid texture pixel data");
	    }
	    av_sha_update (
		digest.get (), reinterpret_cast<const uint8_t*> (mip->uncompressedData.get ()), mip->uncompressedSize
	    );
	}
    }
    StorageKey key { context, {} };
    av_sha_final (digest.get (), key.second.data ());
    return key;
}
struct PixelUpload {
    GLint storage;
    GLenum channels = 0;
    GLenum type = GL_UNSIGNED_BYTE;
    unsigned rawBytesPerPixel = 0;
};

PixelUpload pixelUpload (const Texture& texture) {
    if (texture.freeImageFormat != FIF_UNKNOWN) {
	return { GL_RGBA8, GL_RGBA };
    }
    switch (texture.format) {
	case TextureFormat_DXT1:
	    return { GL_COMPRESSED_RGBA_S3TC_DXT1_EXT };
	case TextureFormat_DXT3:
	    return { GL_COMPRESSED_RGBA_S3TC_DXT3_EXT };
	case TextureFormat_DXT5:
	    return { GL_COMPRESSED_RGBA_S3TC_DXT5_EXT };
	case TextureFormat_BC7:
	    if (!GLEW_VERSION_4_2 && !GLEW_ARB_texture_compression_bptc) {
		sLog.exception ("BC7 textures require OpenGL BPTC support");
	    }
	    return { GL_COMPRESSED_RGBA_BPTC_UNORM };
	case TextureFormat_ARGB8888:
	    return { GL_RGBA8, GL_RGBA, GL_UNSIGNED_BYTE, 4 };
	case TextureFormat_RGB888:
	    return { GL_RGB8, GL_RGB, GL_UNSIGNED_BYTE, 3 };
	case TextureFormat_RGB565:
	    return { GL_RGB8, GL_RGB, GL_UNSIGNED_SHORT_5_6_5, 2 };
	case TextureFormat_RGBa1010102:
	    return { GL_RGB10_A2, GL_RGBA, GL_UNSIGNED_INT_2_10_10_10_REV, 4 };
	case TextureFormat_R8:
	    return { GL_R8, GL_RED, GL_UNSIGNED_BYTE, 1 };
	case TextureFormat_RG88:
	    return { GL_RG8, GL_RG, GL_UNSIGNED_BYTE, 2 };
	case TextureFormat_R16f:
	    return { GL_R16F, GL_RED, GL_HALF_FLOAT, 2 };
	case TextureFormat_RG1616f:
	    return { GL_RG16F, GL_RG, GL_HALF_FLOAT, 4 };
	case TextureFormat_RGB161616f:
	    return { GL_RGB16F, GL_RGB, GL_HALF_FLOAT, 6 };
	case TextureFormat_RGBA16161616f:
	    return { GL_RGBA16F, GL_RGBA, GL_HALF_FLOAT, 8 };
	default:
	    sLog.exception ("Cannot determine texture format");
    }
}
}

struct CTexture::SharedStorage {
    std::vector<GLuint> textures;
    ~SharedStorage () { glDeleteTextures (textures.size (), textures.data ()); }
};

CTexture::CTexture (RenderContext& context, TextureUniquePtr header, std::function<void (Texture&)> loadSpritesheet) :
    Helpers::ContextAware (context), m_header (std::move (header)), m_loadSpritesheet (std::move (loadSpritesheet)) {
    // ensure the header is parsed
    this->setupResolution ();

    ScopeGuard releaseTextures ([this] {
	this->m_player.reset ();
	glDeleteTextures (this->m_textureID.size (), this->m_textureID.data ());
    });

    // Video textures have a single framebuffer and mip level.
    if (this->m_header->isVideoMp4 || this->m_header->flags & TextureFlags_Video) {
	if (this->m_header->images.empty () || this->m_header->images.begin ()->second.empty ()) {
	    sLog.exception ("Cannot load video texture, no mipmaps found");
	}

	// generate the texture and set it up to be used by the player
	this->m_textureID.resize (1);
	glGenTextures (1, this->m_textureID.data ());
	this->setupOpenGLParameters (0);

	const auto mipmap = *this->m_header->images.begin ()->second.begin ();

	this->m_player = std::make_unique<GLPlayer> (
	    this->getContext (), this->m_textureID[0],
	    std::make_unique<MemoryStreamProtocol> (mipmap->uncompressedData.get (), mipmap->uncompressedSize),
	    this->m_header->textureWidth, this->m_header->textureHeight
	);
	// setup texture video player
	this->m_player->setMuted ();
	this->m_player->setVolume (0.0f);
	this->m_player->setUntimed ();
	releaseTextures.cancel ();
	return;
    }

    // Video render targets and mutable media thumbnails never enter this cache.
    static thread_local std::map<StorageKey, std::weak_ptr<SharedStorage>> storage;
    std::erase_if (storage, [] (const auto& entry) { return entry.second.expired (); });
    std::optional<StorageKey> key;
    if (auto* current = currentEglContext (context)) {
	key = storageKey (current, *m_header);
	if (auto found = storage.find (*key); found != storage.end ()) {
	    if (auto shared = found->second.lock ()) {
		m_sharedStorage = std::move (shared);
		m_textureID = m_sharedStorage->textures;
		releaseTextures.cancel ();
		return;
	    }
	}
    }

    const auto upload = pixelUpload (*this->m_header);
    // allocate texture ids list
    this->m_textureID.resize (this->m_header->imageCount);
    // ask opengl for the correct amount of textures and framebuffers
    glGenTextures (this->m_textureID.size (), this->m_textureID.data ());

    GLint previousAlignment = 0;
    glGetIntegerv (GL_UNPACK_ALIGNMENT, &previousAlignment);
    glPixelStorei (GL_UNPACK_ALIGNMENT, 1);
    ScopeGuard restoreAlignment ([&] { glPixelStorei (GL_UNPACK_ALIGNMENT, previousAlignment); });

    for (const auto& [index, mipmaps] : this->m_header->images) {
	this->setupOpenGLParameters (index);

	int level = 0;

	for (const auto& mipmap : mipmaps) {
	    stbi_uc* handle = nullptr;
	    bool picAllocation = false;
	    ScopeGuard releaseImage ([&] {
		if (picAllocation) {
		    std::free (handle);
		} else {
		    stbi_image_free (handle);
		}
	    });
	    const void* dataptr = mipmap->uncompressedData.get ();
	    int width = mipmap->width;
	    int height = mipmap->height;
	    const uint32_t bufferSize = mipmap->uncompressedSize;

	    if (mipmap->decodedWidth != 0 && !this->m_header->deferredImageDecode) {
		width = mipmap->decodedWidth;
		height = mipmap->decodedHeight;
	    } else if (this->m_header->freeImageFormat != FIF_UNKNOWN) {
		int fileChannels;
		const auto* encoded = reinterpret_cast<const stbi_uc*> (mipmap->uncompressedData.get ());
		const auto matchesInspectedSize = [&] {
		    return width == static_cast<int> (mipmap->decodedWidth)
			&& height == static_cast<int> (mipmap->decodedHeight);
		};
		const bool isPic = lwe_pic_is (encoded, bufferSize);
		if (this->m_header->deferredImageDecode
		    && (!(isPic ? lwe_pic_info (encoded, bufferSize, &width, &height)
				: stbi_info_from_memory (encoded, bufferSize, &width, &height, &fileChannels))
			|| !matchesInspectedSize ())) {
		    sLog.exception ("Imported TEX image dimensions do not match");
		}

		if (isPic) {
		    picAllocation = true;
		    if (lwe_pic_info (encoded, bufferSize, &width, &height)) {
			handle = static_cast<stbi_uc*> (std::malloc (static_cast<size_t> (width) * height * 4));
			if (handle && !lwe_pic_decode (encoded, bufferSize, width, height, handle)) {
			    std::free (handle);
			    handle = nullptr;
			}
		    }
		    dataptr = handle;
		} else {
		    dataptr = handle = stbi_load_from_memory (encoded, bufferSize, &width, &height, &fileChannels, 4);
		}
		if (this->m_header->deferredImageDecode && (!handle || !matchesInspectedSize ())) {
		    sLog.exception ("Cannot decode imported TEX image");
		}
	    }

	    if (upload.rawBytesPerPixel
		&& (width <= 0 || height <= 0
		    || static_cast<uint64_t> (width) * height * upload.rawBytesPerPixel != bufferSize)) {
		sLog.exception ("Invalid raw TEX pixel size");
	    }
	    if (upload.channels != 0) {
		glTexImage2D (
		    GL_TEXTURE_2D, level, upload.storage, width, height, 0, upload.channels, upload.type, dataptr
		);
	    } else {
		glCompressedTexImage2D (GL_TEXTURE_2D, level, upload.storage, width, height, 0, bufferSize, dataptr);
	    }

	    level++;
	}
    }
    if (key) {
	// Keep the original guard responsible until the allocation is published.
	auto shared = std::make_shared<SharedStorage> ();
	storage.insert_or_assign (*key, shared);
	shared->textures = std::move (m_textureID);
	m_sharedStorage = std::move (shared);
	releaseTextures.cancel ();
	m_textureID = m_sharedStorage->textures;
    } else {
	releaseTextures.cancel ();
    }
}

CTexture::~CTexture () {
    // first release the player to prevent using null references
    this->m_player.reset ();

    if (!m_sharedStorage) {
	glDeleteTextures (this->m_textureID.size (), this->m_textureID.data ());
    }
}

void CTexture::setupResolution () {
    if (this->isAnimated ()) {
	this->m_resolution = { this->m_header->textureWidth, this->m_header->textureHeight, this->m_header->gifWidth,
			       this->m_header->gifHeight };
    } else {
	if (this->m_header->freeImageFormat != FIF_UNKNOWN) {
	    // wpengine-texture format always has one mipmap
	    // get first image size
	    const auto element = this->m_header->images.find (0)->second.begin ();

	    // set the texture resolution
	    this->m_resolution
		= { (*element)->width, (*element)->height, this->m_header->width, this->m_header->height };
	} else {
	    // set the texture resolution
	    this->m_resolution = { this->m_header->textureWidth, this->m_header->textureHeight, this->m_header->width,
				   this->m_header->height };
	}
    }
}

void CTexture::setupOpenGLParameters (const uint32_t textureID) const {
    // TODO: LABEL ELEMENTS TOO
    // bind the texture to assign information to it
    glBindTexture (GL_TEXTURE_2D, this->m_textureID[textureID]);

    // set mipmap levels
    glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_BASE_LEVEL, 0);
    glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MAX_LEVEL, this->m_header->images[textureID].size () - 1);

    // setup texture wrapping and filtering
    if (this->m_header->flags & TextureFlags_ClampUVs) {
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    } else {
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_REPEAT);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_REPEAT);
    }

    if (this->m_header->flags & TextureFlags_NoInterpolation) {
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST_MIPMAP_NEAREST);
    } else {
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR_MIPMAP_LINEAR);
    }

    glTexParameterf (GL_TEXTURE_2D, GL_TEXTURE_MAX_ANISOTROPY, 8.0f);
}

GLuint CTexture::getTextureID (const uint32_t imageIndex) const {
    // ensure we do not go out of bounds
    if (imageIndex >= this->m_textureID.size ()) {
	return this->m_textureID[0];
    }

    return this->m_textureID[imageIndex];
}

uint32_t CTexture::getTextureWidth (const uint32_t imageIndex) const {
    if (imageIndex >= this->m_header->imageCount) {
	return this->getHeader ().textureWidth;
    }

    return (*this->m_header->images[imageIndex].begin ())->width;
}

uint32_t CTexture::getTextureHeight (const uint32_t imageIndex) const {
    if (imageIndex >= this->m_header->imageCount) {
	return this->getHeader ().textureHeight;
    }

    return (*this->m_header->images[imageIndex].begin ())->height;
}

uint32_t CTexture::getRealWidth () const {
    return this->isAnimated () ? this->getHeader ().gifWidth : this->getHeader ().width;
}

uint32_t CTexture::getRealHeight () const {
    return this->isAnimated () ? this->getHeader ().gifHeight : this->getHeader ().height;
}

TextureFormat CTexture::getFormat () const { return this->getHeader ().format; }

uint32_t CTexture::getFlags () const { return this->getHeader ().flags; }

const Texture& CTexture::getHeader () const { return *this->m_header; }

const glm::vec4* CTexture::getResolution () const { return &this->m_resolution; }

const std::vector<FrameSharedPtr>& CTexture::getFrames () const { return this->getHeader ().frames; }

bool CTexture::isAnimated () const { return this->getHeader ().isAnimated (); }

const Texture& CTexture::getSpritesheet () const {
    // Particle fallback is the only consumer. Images use the original TEX frame records.
    if (auto load = std::exchange (m_loadSpritesheet, {})) {
	load (*m_header);
    }
    return *m_header;
}

uint32_t CTexture::getSpritesheetCols () const { return this->getSpritesheet ().spritesheetCols; }

uint32_t CTexture::getSpritesheetRows () const { return this->getSpritesheet ().spritesheetRows; }

uint32_t CTexture::getSpritesheetFrames () const { return this->getSpritesheet ().spritesheetFrames; }

float CTexture::getSpritesheetDuration () const { return this->getSpritesheet ().spritesheetDuration; }

void CTexture::incrementUsageCount () const {
    if (this->m_player) {
	this->m_player->incrementUsageCount ();
    }
}

void CTexture::decrementUsageCount () const {
    if (this->m_player) {
	this->m_player->decrementUsageCount ();
    }
}

void CTexture::releaseUnusedVideo (std::optional<uint64_t> frame) const {
    if (m_player) {
	m_player->releaseIfUnused (frame);
    }
}

void CTexture::update () const {
    const auto frame = getContext ().getFrame ().number;
    if (this->m_player && m_updatedFrame != frame) {
	GLboolean colorMask[4];
	glGetBooleanv (GL_COLOR_WRITEMASK, colorMask);
	ScopeGuard restoreMask ([&] { glColorMask (colorMask[0], colorMask[1], colorMask[2], colorMask[3]); });
	glColorMask (GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
	this->m_player->render ();
	m_updatedFrame = frame;
    }
}

// CTextures are always ready to be rendered at all times
bool CTexture::isReady () const { return true; }
