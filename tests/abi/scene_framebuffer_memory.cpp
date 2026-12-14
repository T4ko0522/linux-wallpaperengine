#include "WallpaperEngine/Render/FBOProvider.h"
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <cassert>
#include <iostream>

using namespace WallpaperEngine::Render;
int main () {
    auto platform = reinterpret_cast<PFNEGLGETPLATFORMDISPLAYEXTPROC> (eglGetProcAddress ("eglGetPlatformDisplayEXT"));
    assert (platform);
    auto display = platform (EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, nullptr);
    assert (eglInitialize (display, nullptr, nullptr));
    assert (eglBindAPI (EGL_OPENGL_API));
    const EGLint attributes[] = { EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT, EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_NONE };
    EGLConfig config;
    EGLint count;
    assert (eglChooseConfig (display, attributes, &config, 1, &count) && count);
    auto context = eglCreateContext (display, config, EGL_NO_CONTEXT, nullptr);
    assert (context != EGL_NO_CONTEXT);
    assert (eglMakeCurrent (display, EGL_NO_SURFACE, EGL_NO_SURFACE, context));
    glewExperimental = GL_TRUE;
    glewInit ();
    while (glGetError () != GL_NO_ERROR) { }
    std::weak_ptr<CFBO> released;
    GLuint releasedTexture = 0;
    {
	FBOProvider provider (nullptr);
	FBOProvider limited (nullptr, { 1920, 1080 });
	FBOProvider child (&limited);
	FBO effect { .name = "blur", .scale = 1 };
	auto large = child.create (effect, 0, { 3840, 2160 });
	assert (large->getTextureWidth (0) == 1920 && large->getRealHeight () == 1080);
	auto portrait = limited.layerExtent ({ 1200, 2400 });
	assert (portrait.x == 540 && portrait.y == 1080);
	assert (limited.layerExtent ({ 320, 180 }) == glm::vec2 (320, 180));
	assert (provider.layerExtent ({ 3840, 2160 }) == glm::vec2 (3840, 2160));
	auto unused = provider.create ("unused", TextureFormat_ARGB8888, 0, 1, { 16, 16 }, { 16, 16 }, true);
	assert (unused->getTextureWidth (0) == 16);
	assert (!unused->isAllocated ());
	auto alias = provider.alias ("alias", "unused");
	assert (alias == unused);
	FBOProvider first (nullptr), second (nullptr);
	first.share ("_rt_FullFrameBuffer", unused);
	second.share ("_rt_FullFrameBuffer", unused);
	assert (first.find ("_rt_FullFrameBuffer") == second.find ("_rt_FullFrameBuffer"));
	glEnable (GL_SCISSOR_TEST);
	glScissor (0, 0, 0, 0);
	glColorMask (GL_FALSE, GL_FALSE, GL_FALSE, GL_FALSE);
	glClearColor (1, 1, 1, 1);
	GLuint host;
	glGenFramebuffers (1, &host);
	glBindFramebuffer (GL_FRAMEBUFFER, host);
	const auto texture = unused->getTextureID (0);
	assert (unused->isAllocated () && texture);
	released = unused;
	releasedTexture = texture;
	GLint draw, read;
	glGetIntegerv (GL_DRAW_FRAMEBUFFER_BINDING, &draw);
	glGetIntegerv (GL_READ_FRAMEBUFFER_BINDING, &read);
	assert (draw == static_cast<GLint> (host) && read == static_cast<GLint> (host));
	assert (glIsEnabled (GL_SCISSOR_TEST));
	GLboolean mask[4];
	glGetBooleanv (GL_COLOR_WRITEMASK, mask);
	assert (!mask[0] && !mask[1] && !mask[2] && !mask[3]);
	glBindFramebuffer (GL_FRAMEBUFFER, alias->getFramebuffer ());
	unsigned char pixel[4] = { 255, 255, 255, 255 };
	glReadPixels (0, 0, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
	assert (pixel[0] == 0 && pixel[1] == 0 && pixel[2] == 0 && pixel[3] == 0);
	assert (alias->getTextureID (0) == texture);
	const auto check = __glewCheckFramebufferStatus;
	__glewCheckFramebufferStatus = [] (GLenum) -> GLenum { return GL_FRAMEBUFFER_INCOMPLETE_ATTACHMENT; };
	auto failed = provider.create ("failure", TextureFormat_ARGB8888, 0, 1, { 8, 8 }, { 8, 8 }, true);
	bool threw = false;
	try {
	    (void)failed->getFramebuffer ();
	} catch (const std::runtime_error&) {
	    threw = true;
	}
	__glewCheckFramebufferStatus = check;
	assert (threw && !failed->isAllocated ());
	assert (failed->getFramebuffer () && failed->isAllocated ());
	// Transition trimming retains metadata and aliases, then allocates lazily.
	unused->attachDepthBuffer ();
	assert (unused->getDepthbuffer () != GL_NONE);
	provider.releaseAllocations ();
	assert (!unused->isAllocated ());
	assert (!glIsTexture (texture));
	assert (unused->getTextureWidth (0) == 16);
	assert (alias->getTextureID (0) == unused->getTextureID (0));
	assert (unused->isAllocated ());
	assert (unused->getDepthbuffer () != GL_NONE);
	releasedTexture = unused->getTextureID (0);
	glDeleteFramebuffers (1, &host);
    }
    assert (released.expired () && !glIsTexture (releasedTexture));
    assert (glGetError () == GL_NO_ERROR);
    eglMakeCurrent (display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    eglDestroyContext (display, context);
    eglTerminate (display);
    std::cout << "deferred framebuffer preserves metadata, alias, GL state and transparent pixels\n";
}
