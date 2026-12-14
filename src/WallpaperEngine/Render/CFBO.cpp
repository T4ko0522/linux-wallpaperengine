#include "CFBO.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Logging/Log.h"

using namespace WallpaperEngine::Render;
using WallpaperEngine::Data::Utils::ScopeGuard;

CFBO::CFBO (
    std::string name, const TextureFormat format, const uint32_t flags, const float scale, uint32_t realWidth,
    uint32_t realHeight, uint32_t textureWidth, uint32_t textureHeight, bool deferred
) : m_scale (scale), m_name (std::move (name)), m_format (format), m_flags (flags) {
    this->m_resolution = { textureWidth, textureHeight, realWidth, realHeight };

    // create the textureframe entries
    const auto frame = std::make_shared<Frame> ();

    frame->frameNumber = 0;
    frame->frametime = 0;
    frame->height1 = textureHeight;
    frame->height2 = realHeight;
    frame->width1 = textureWidth;
    frame->width2 = realWidth;
    frame->x = 0;
    frame->y = 0;

    this->m_frames.push_back (frame);
    if (!deferred) {
	allocate ();
    }
}

void CFBO::allocate () const {
    if (m_texture != GL_NONE) {
	return;
    }
    GLint draw = 0, read = 0, texture = 0, unpack = 0;
    GLboolean mask[4];
    const bool scissor = glIsEnabled (GL_SCISSOR_TEST);
    glGetIntegerv (GL_DRAW_FRAMEBUFFER_BINDING, &draw);
    glGetIntegerv (GL_READ_FRAMEBUFFER_BINDING, &read);
    glGetIntegerv (GL_TEXTURE_BINDING_2D, &texture);
    glGetIntegerv (GL_PIXEL_UNPACK_BUFFER_BINDING, &unpack);
    glGetBooleanv (GL_COLOR_WRITEMASK, mask);
    ScopeGuard restore ([&] {
	glBindFramebuffer (GL_DRAW_FRAMEBUFFER, draw);
	glBindFramebuffer (GL_READ_FRAMEBUFFER, read);
	glBindTexture (GL_TEXTURE_2D, texture);
	glBindBuffer (GL_PIXEL_UNPACK_BUFFER, unpack);
	glColorMaski (0, mask[0], mask[1], mask[2], mask[3]);
	if (scissor) {
	    glEnable (GL_SCISSOR_TEST);
	}
    });
    glDisable (GL_SCISSOR_TEST);
    glColorMaski (0, GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
    glBindBuffer (GL_PIXEL_UNPACK_BUFFER, 0);
    ScopeGuard rollback ([this] {
	glDeleteTextures (1, &this->m_texture);
	glDeleteRenderbuffers (1, &this->m_depthbuffer);
	m_depthbuffer = GL_NONE;
	glDeleteFramebuffers (1, &this->m_framebuffer);
	m_texture = GL_NONE;
	m_framebuffer = GL_NONE;
    });
    // create an empty texture so the FBO is transparent
    constexpr GLenum drawBuffers[1] = { GL_COLOR_ATTACHMENT0 };
    // create the main framebuffer
    glGenFramebuffers (1, &this->m_framebuffer);
    glBindFramebuffer (GL_FRAMEBUFFER, this->m_framebuffer);
    // create the main texture
    glGenTextures (1, &this->m_texture);
    // bind the new texture to set settings on it
    glBindTexture (GL_TEXTURE_2D, this->m_texture);
    // give OpenGL an empty image
    glTexImage2D (
	GL_TEXTURE_2D, 0, GL_RGBA8, getTextureWidth (0), getTextureHeight (0), 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr
    );
    // label stuff for debugging
#if !NDEBUG
    glObjectLabel (GL_TEXTURE, this->m_texture, -1, this->m_name.c_str ());
#endif /* DEBUG */
    // set filtering parameters, otherwise the texture is not rendered
    if (m_flags & TextureFlags_ClampUVs) {
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    } else if (m_flags & TextureFlags_ClampUVsBorder) {
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_BORDER);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_BORDER);
    } else {
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_REPEAT);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_REPEAT);
    }

    if (m_flags & TextureFlags_NoInterpolation) {
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    } else {
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    }

    glTexParameterf (GL_TEXTURE_2D, GL_TEXTURE_MAX_ANISOTROPY, 8.0f);

    // set the texture as the colour attachmend #0
    glFramebufferTexture2D (GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, this->m_texture, 0);
    // finally set the list of draw buffers
    glDrawBuffers (1, drawBuffers);

    // ensure first framebuffer is okay
    if (glCheckFramebufferStatus (GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
	sLog.exception ("Framebuffers are not properly set");
    }

    // Layer framebuffers must start transparent. The scene clear color is often opaque,
    // and using it here makes empty layer areas render as solid rectangles.
    constexpr GLfloat transparent[4] = {};
    glClearBufferfv (GL_COLOR, 0, transparent);

    if (m_requiresDepth) {
	attachDepthBuffer ();
    }
    rollback.cancel ();
}

CFBO::~CFBO () { releaseAllocation (); }

void CFBO::releaseAllocation () const {
    // Free OpenGL storage without changing metadata or aliases.
    glDeleteTextures (1, &this->m_texture);
    glDeleteRenderbuffers (1, &this->m_depthbuffer);
    glDeleteFramebuffers (1, &this->m_framebuffer);
    m_texture = m_depthbuffer = m_framebuffer = GL_NONE;
}

const std::string& CFBO::getName () const { return this->m_name; }

const float& CFBO::getScale () const { return this->m_scale; }

TextureFormat CFBO::getFormat () const { return this->m_format; }

uint32_t CFBO::getFlags () const { return this->m_flags; }

GLuint CFBO::getFramebuffer () const {
    allocate ();
    return this->m_framebuffer;
}

GLuint CFBO::getDepthbuffer () const {
    if (m_requiresDepth) {
	allocate ();
    }
    return this->m_depthbuffer;
}

void CFBO::attachDepthBuffer () const {
    m_requiresDepth = true;
    if (this->m_depthbuffer != GL_NONE) {
	return;
    }
    const GLuint framebuffer = this->getFramebuffer ();
    if (m_depthbuffer != GL_NONE) {
	return;
    }
    GLint previousDraw = 0, previousRenderbuffer = 0;
    glGetIntegerv (GL_DRAW_FRAMEBUFFER_BINDING, &previousDraw);
    glGetIntegerv (GL_RENDERBUFFER_BINDING, &previousRenderbuffer);
    ScopeGuard restore ([&] {
	glBindFramebuffer (GL_DRAW_FRAMEBUFFER, previousDraw);
	glBindRenderbuffer (GL_RENDERBUFFER, previousRenderbuffer);
    });

    glBindFramebuffer (GL_DRAW_FRAMEBUFFER, framebuffer);
    glGenRenderbuffers (1, &this->m_depthbuffer);
    ScopeGuard rollback ([this] {
	glFramebufferRenderbuffer (GL_DRAW_FRAMEBUFFER, GL_DEPTH_ATTACHMENT, GL_RENDERBUFFER, GL_NONE);
	glDeleteRenderbuffers (1, &this->m_depthbuffer);
	this->m_depthbuffer = GL_NONE;
    });
    if (this->m_depthbuffer == GL_NONE) {
	sLog.exception ("Could not create scene depth buffer");
    }
    glBindRenderbuffer (GL_RENDERBUFFER, this->m_depthbuffer);
    glRenderbufferStorage (GL_RENDERBUFFER, GL_DEPTH_COMPONENT24, getTextureWidth (0), getTextureHeight (0));
    glFramebufferRenderbuffer (GL_DRAW_FRAMEBUFFER, GL_DEPTH_ATTACHMENT, GL_RENDERBUFFER, this->m_depthbuffer);
    if (glCheckFramebufferStatus (GL_DRAW_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
	sLog.exception ("Could not attach scene depth buffer");
    }
    rollback.cancel ();
}

GLuint CFBO::getTextureID (uint32_t imageIndex) const {
    allocate ();
    return this->m_texture;
}

uint32_t CFBO::getTextureWidth (uint32_t imageIndex) const { return this->m_resolution.x; }

uint32_t CFBO::getTextureHeight (uint32_t imageIndex) const { return this->m_resolution.y; }

uint32_t CFBO::getRealWidth () const { return this->m_resolution.z; }

uint32_t CFBO::getRealHeight () const { return this->m_resolution.w; }

const std::vector<FrameSharedPtr>& CFBO::getFrames () const { return this->m_frames; }

const glm::vec4* CFBO::getResolution () const { return &this->m_resolution; }

bool CFBO::isAnimated () const { return false; }

uint32_t CFBO::getSpritesheetCols () const {
    return 0; // FBOs don't have spritesheets
}

uint32_t CFBO::getSpritesheetRows () const {
    return 0; // FBOs don't have spritesheets
}

uint32_t CFBO::getSpritesheetFrames () const {
    return 0; // FBOs don't have spritesheets
}

float CFBO::getSpritesheetDuration () const {
    return 0.0f; // FBOs don't have spritesheets
}

void CFBO::incrementUsageCount () const { }
void CFBO::decrementUsageCount () const { }
void CFBO::update () const { }
// FBOs are always ready
bool CFBO::isReady () const { return true; }
