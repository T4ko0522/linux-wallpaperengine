#include "CTexture.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Logging/Log.h"

#include <lz4.h>
#include <utility>

#define STB_IMAGE_IMPLEMENTATION
#include "RenderContext.h"

#include <stb_image.h>

using namespace WallpaperEngine::Render;
using WallpaperEngine::Data::Utils::ScopeGuard;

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

    const GLint internalFormat = this->setupInternalFormat ();
    // allocate texture ids list
    this->m_textureID.resize (this->m_header->imageCount);
    // ask opengl for the correct amount of textures and framebuffers
    glGenTextures (this->m_textureID.size (), this->m_textureID.data ());

    const bool tightlyPacked = this->m_header->freeImageFormat == FIF_UNKNOWN
	&& (this->m_header->format == TextureFormat_R8 || this->m_header->format == TextureFormat_RG88);
    GLint previousAlignment = 0;
    if (tightlyPacked) {
	glGetIntegerv (GL_UNPACK_ALIGNMENT, &previousAlignment);
	glPixelStorei (GL_UNPACK_ALIGNMENT, 1);
    }
    ScopeGuard restoreAlignment ([&] {
	if (tightlyPacked) {
	    glPixelStorei (GL_UNPACK_ALIGNMENT, previousAlignment);
	}
    });

    for (const auto& [index, mipmaps] : this->m_header->images) {
	this->setupOpenGLParameters (index);

	int level = 0;

	for (const auto& mipmap : mipmaps) {
	    stbi_uc* handle = nullptr;
	    ScopeGuard releaseImage ([&handle] { stbi_image_free (handle); });
	    const void* dataptr = mipmap->uncompressedData.get ();
	    int width = mipmap->width;
	    int height = mipmap->height;
	    const uint32_t bufferSize = mipmap->uncompressedSize;
	    GLenum textureFormat = GL_RGBA;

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
		if (this->m_header->deferredImageDecode
		    && (!stbi_info_from_memory (encoded, bufferSize, &width, &height, &fileChannels)
			|| !matchesInspectedSize ())) {
		    sLog.exception ("Imported TEX image dimensions do not match");
		}

		dataptr = handle = stbi_load_from_memory (encoded, bufferSize, &width, &height, &fileChannels, 4);
		if (this->m_header->deferredImageDecode && (!handle || !matchesInspectedSize ())) {
		    sLog.exception ("Cannot decode imported TEX image");
		}
	    } else {
		if (this->m_header->format == TextureFormat_R8) {
		    textureFormat = GL_RED;
		} else if (this->m_header->format == TextureFormat_RG88) {
		    textureFormat = GL_RG;
		}
	    }

	    switch (internalFormat) {
		case GL_RGBA8:
		case GL_RG8:
		case GL_R8:
		    glTexImage2D (
			GL_TEXTURE_2D, level, internalFormat, width, height, 0, textureFormat, GL_UNSIGNED_BYTE, dataptr
		    );
		    break;
		case GL_COMPRESSED_RGBA_S3TC_DXT1_EXT:
		case GL_COMPRESSED_RGBA_S3TC_DXT3_EXT:
		case GL_COMPRESSED_RGBA_S3TC_DXT5_EXT:
		    glCompressedTexImage2D (
			GL_TEXTURE_2D, level, internalFormat, width, height, 0, bufferSize, dataptr
		    );
		    break;
		default:
		    sLog.exception ("Cannot load texture, unknown format", this->m_header->format);
	    }

	    level++;
	}
    }
    releaseTextures.cancel ();
}

CTexture::~CTexture () {
    // first release the player to prevent using null references
    this->m_player.reset ();

    glDeleteTextures (this->m_textureID.size (), this->m_textureID.data ());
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

GLint CTexture::setupInternalFormat () const {
    if (this->m_header->freeImageFormat != FIF_UNKNOWN) {
	return GL_RGBA8;
    }

    // detect the image format and hand it to openGL to be used
    switch (this->m_header->format) {
	case TextureFormat_DXT5:
	    return GL_COMPRESSED_RGBA_S3TC_DXT5_EXT;
	case TextureFormat_DXT3:
	    return GL_COMPRESSED_RGBA_S3TC_DXT3_EXT;
	case TextureFormat_DXT1:
	    return GL_COMPRESSED_RGBA_S3TC_DXT1_EXT;
	case TextureFormat_ARGB8888:
	    return GL_RGBA8;
	case TextureFormat_R8:
	    return GL_R8;
	case TextureFormat_RG88:
	    return GL_RG8;
	default:
	    sLog.exception ("Cannot determine texture format");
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

void CTexture::update () const {
    if (this->m_player) {
	this->m_player->render ();
    }
}

// CTextures are always ready to be rendered at all times
bool CTexture::isReady () const { return true; }
