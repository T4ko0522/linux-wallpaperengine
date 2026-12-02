#include "AlbumTexture.h"

#include "RenderContext.h"
#include "WallpaperEngine/Assets/AssetLoadException.h"
#include "WallpaperEngine/Assets/AssetLocator.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Media/MediaSource.h"
#include "pic.h"
#include "stb_image.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdlib>
#include <limits>
#include <stdexcept>
#include <vector>

using namespace WallpaperEngine::Render;
using WallpaperEngine::Assets::AssetLoadException;
using WallpaperEngine::Data::Utils::ScopeGuard;
using WallpaperEngine::FileSystem::ReadStream;

namespace {
AlbumTexture::Palette extractPalette (const uint8_t* pixels, size_t width, size_t height) {
    struct ColorBin {
	uint32_t weight = 0;
	glm::uvec3 sum { 0 };
    };
    std::array<ColorBin, 4096> bins {};
    const auto columns = std::min<size_t> (width, 64);
    const auto rows = std::min<size_t> (height, 64);
    for (size_t y = 0; y < rows; ++y) {
	for (size_t x = 0; x < columns; ++x) {
	    const auto* pixel
		= pixels + 4 * (((2 * y + 1) * height / (2 * rows)) * width + (2 * x + 1) * width / (2 * columns));
	    auto& bin = bins[((pixel[0] >> 4) << 8) | ((pixel[1] >> 4) << 4) | (pixel[2] >> 4)];
	    bin.weight += pixel[3];
	    bin.sum += glm::uvec3 (pixel[0], pixel[1], pixel[2]) * static_cast<uint32_t> (pixel[3]);
	}
    }
    const auto choose = [&bins] (auto distinct, glm::vec3 fallback) {
	uint32_t highest = 0;
	for (const auto& bin : bins) {
	    if (bin.weight > highest) {
		const auto color = glm::vec3 (bin.sum) / (255.0f * static_cast<float> (bin.weight));
		if (distinct (color)) {
		    highest = bin.weight;
		    fallback = color;
		}
	    }
	}
	return fallback;
    };
    const auto different = [] (glm::vec3 a, glm::vec3 b) {
	const auto difference = a - b;
	return glm::dot (difference, difference) >= (64.0f * 64.0f) / (255.0f * 255.0f);
    };
    const auto primary = choose ([] (glm::vec3) { return true; }, glm::vec3 (0.0f));
    const auto secondary = choose ([&] (glm::vec3 color) { return different (primary, color); }, primary);
    const auto tertiary = choose (
	[&] (glm::vec3 color) { return different (primary, color) && different (secondary, color); }, secondary
    );
    const auto linear
	= [] (float value) { return value <= 0.04045f ? value / 12.92f : std::pow ((value + 0.055f) / 1.055f, 2.4f); };
    const auto luminance = glm::dot (
	glm::vec3 (linear (primary.r), linear (primary.g), linear (primary.b)), glm::vec3 (0.2126f, 0.7152f, 0.0722f)
    );
    const float blackContrast = (luminance + 0.05f) / 0.05f;
    const float whiteContrast = 1.05f / (luminance + 0.05f);
    return { primary, secondary, tertiary, glm::vec3 (blackContrast >= whiteContrast ? 0.0f : 1.0f) };
}
}

int albumtexture_read (void* user, char* data, int size) {
    auto* stream = static_cast<ReadStream*> (user);

    stream->read (data, size);

    return stream->gcount ();
}

void albumtexture_skip (void* user, int n) {
    auto* stream = static_cast<ReadStream*> (user);
    stream->seekg (n, std::ios::cur);
}

int albumtexture_eof (void* user) { return static_cast<ReadStream*> (user)->eof (); }

size_t albumtexture_pic_read (void* user, uint8_t* data, size_t size) {
    auto* stream = static_cast<ReadStream*> (user);
    stream->read (reinterpret_cast<char*> (data), static_cast<std::streamsize> (size));
    return static_cast<size_t> (stream->gcount ());
}

stbi_io_callbacks album_texture_callbacks
    = { .read = albumtexture_read, .skip = albumtexture_skip, .eof = albumtexture_eof };

AlbumTexture::AlbumTexture (RenderContext& context) : Helpers::ContextAware (context) {
    // setup a basic texture with clamping and no mipmaps
    this->m_resolution = glm::vec4 (1.0f, 1.0f, 1.0f, 1.0f);

    glGenTextures (1, &this->m_textureID);
    glBindTexture (GL_TEXTURE_2D, this->m_textureID);

    glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_BASE_LEVEL, 0);
    glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MAX_LEVEL, 0);

    glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

    glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);

    glTexParameterf (GL_TEXTURE_2D, GL_TEXTURE_MAX_ANISOTROPY, 8.0f);
}

AlbumTexture::~AlbumTexture () { glDeleteTextures (1, &this->m_textureID); }

GLuint AlbumTexture::getTextureID (uint32_t imageIndex) const { return this->m_textureID; }
uint32_t AlbumTexture::getTextureWidth (uint32_t imageIndex) const { return this->m_width; }
uint32_t AlbumTexture::getTextureHeight (uint32_t imageIndex) const { return this->m_height; }
uint32_t AlbumTexture::getRealWidth () const { return this->m_width; }
uint32_t AlbumTexture::getRealHeight () const { return this->m_height; }
TextureFormat AlbumTexture::getFormat () const { return TextureFormat_ARGB8888; }
uint32_t AlbumTexture::getFlags () const { return TextureFlags_NoFlags; }
const std::vector<FrameSharedPtr>& AlbumTexture::getFrames () const { return this->m_frames; }
const glm::vec4* AlbumTexture::getResolution () const { return &this->m_resolution; }
bool AlbumTexture::isAnimated () const { return false; }
uint32_t AlbumTexture::getSpritesheetCols () const { return 1; }
uint32_t AlbumTexture::getSpritesheetRows () const { return 1; }
uint32_t AlbumTexture::getSpritesheetFrames () const { return 1; }
float AlbumTexture::getSpritesheetDuration () const { return 0.0f; }

void AlbumTexture::incrementUsageCount () const { }
void AlbumTexture::decrementUsageCount () const { }
void AlbumTexture::update () const { }

void AlbumTexture::copyContents (const TextureProvider& other) const {
    // RGBA8 readback needs four bytes per pixel and a GLsizei-sized buffer.
    const auto width = other.getTextureWidth (0);
    const auto height = other.getTextureHeight (0);
    if (height && width > static_cast<uint32_t> (std::numeric_limits<GLsizei>::max ()) / 4 / height) {
	throw std::length_error ("Album art is too large to copy");
    }
    std::vector<uint8_t> buffer (static_cast<size_t> (width) * height * 4);

    // Read the source texture
    glBindTexture (GL_TEXTURE_2D, other.getTextureID (0));

    if (GLEW_VERSION_4_5) {
	glGetnTexImage (
	    GL_TEXTURE_2D, 0, GL_RGBA, GL_UNSIGNED_BYTE, static_cast<GLsizei> (buffer.size ()), buffer.data ()
	);
    } else {
	glGetTexImage (GL_TEXTURE_2D, 0, GL_RGBA, GL_UNSIGNED_BYTE, buffer.data ());
    }

    // Upload into another texture
    glBindTexture (GL_TEXTURE_2D, this->m_textureID);
    glTexImage2D (GL_TEXTURE_2D, 0, GL_RGBA8, width, height, 0, GL_RGBA, GL_UNSIGNED_BYTE, buffer.data ());

    // copy over the important metadata
    this->m_width = width;
    this->m_height = height;
    this->m_resolution = *other.getResolution ();
}

void AlbumTexture::load () const {
    this->m_width = 0;
    this->m_height = 0;
    this->m_palette = {};

    for (const auto* locator : this->getContext ().getAssetLocators ()) {
	try {
	    // try to open the file in any of the asset locators
	    auto contents = locator->read ("$mediaThumbnail");

	    int width, height, channels;

	    const auto position = contents->tellg ();
	    std::array<uint8_t, 4> prefix {};
	    bool isPic = false;
	    if (position != std::streampos (-1)) {
		contents->read (reinterpret_cast<char*> (prefix.data ()), prefix.size ());
		isPic = lwe_pic_is (prefix.data (), static_cast<size_t> (contents->gcount ()));
		contents->clear ();
		contents->seekg (position);
	    } else {
		contents->clear ();
	    }
	    auto* dataptr = isPic
		? lwe_pic_load (albumtexture_pic_read, contents.get (), &width, &height)
		: stbi_load_from_callbacks (&album_texture_callbacks, contents.get (), &width, &height, &channels, 4);

	    if (dataptr == nullptr) {
		continue;
	    }

	    ScopeGuard guard ([dataptr, isPic] {
		if (isPic) {
		    std::free (dataptr);
		} else {
		    stbi_image_free (dataptr);
		}
	    });

	    if (width == 0 || height == 0) {
		continue;
	    }

	    this->m_width = width;
	    this->m_height = height;
	    this->m_palette = extractPalette (dataptr, width, height);
	    this->m_resolution = glm::vec4 (this->m_width, this->m_height, this->m_width, this->m_height);

	    // setup texture contents
	    glBindTexture (GL_TEXTURE_2D, this->m_textureID);
	    glTexImage2D (GL_TEXTURE_2D, 0, GL_RGBA, width, height, 0, GL_RGBA, GL_UNSIGNED_BYTE, dataptr);
	    return;
	} catch (AssetLoadException&) {
	    // this is expected if the thumbnail is not available
	}
    }
}

bool AlbumTexture::isReady () const {
    // these are only ready to be rendered if their content's are present
    return this->m_width > 0 && this->m_height > 0;
}
