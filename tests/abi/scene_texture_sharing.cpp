#include "WallpaperEngine/Media/MediaSource.h"
#include "WallpaperEngine/Render/CTexture.h"
#include "WallpaperEngine/Render/RenderContext.h"
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <cassert>
#include <cstring>

using namespace WallpaperEngine::Render;
using namespace WallpaperEngine::Data::Assets;
namespace {
class Media final : public WallpaperEngine::Media::MediaSource {
    void update () override { }
};
TextureUniquePtr pixels (char value = 42, uint32_t flags = 0) {
    auto header = std::make_unique<Texture> ();
    header->format = TextureFormat_ARGB8888;
    header->width = header->height = header->textureWidth = header->textureHeight = header->imageCount = 1;
    header->flags = flags;
    auto mip = std::make_shared<Mipmap> ();
    mip->width = mip->height = 1;
    mip->uncompressedSize = 4;
    mip->uncompressedData = std::make_unique<char[]> (4);
    std::memset (mip->uncompressedData.get (), value, 4);
    header->images[0].push_back (std::move (mip));
    return header;
}
}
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
    {
	Media media;
	const auto resolve
	    = [] (const char* name) -> void* { return reinterpret_cast<void*> (eglGetProcAddress (name)); };
	auto firstContext = std::make_unique<RenderContext> (
	    RenderSettings {}, media, std::vector<const WallpaperEngine::Assets::AssetLocator*> {}, resolve
	);
	RenderContext secondContext ({}, media, {}, resolve);
	auto first = std::make_unique<CTexture> (*firstContext, pixels (), std::function<void (Texture&)> {});
	auto second = std::make_unique<CTexture> (secondContext, pixels (), std::function<void (Texture&)> {});
	const auto id = first->getTextureID (0);
	assert (second->getTextureID (0) == id);
	{
	    CTexture different (secondContext, pixels (43), {});
	    CTexture filtering (secondContext, pixels (42, TextureFlags_NoInterpolation), {});
	    assert (different.getTextureID (0) != id);
	    assert (filtering.getTextureID (0) != id);
	}
	auto isolated = eglCreateContext (display, config, EGL_NO_CONTEXT, nullptr);
	assert (isolated != EGL_NO_CONTEXT);
	assert (eglMakeCurrent (display, EGL_NO_SURFACE, EGL_NO_SURFACE, isolated));
	{
	    RenderContext isolatedContext ({}, media, {}, resolve);
	    CTexture isolatedTexture (isolatedContext, pixels (), {});
	    unsigned char rgba[4] {};
	    glBindTexture (GL_TEXTURE_2D, isolatedTexture.getTextureID (0));
	    glGetTexImage (GL_TEXTURE_2D, 0, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
	    assert (rgba[0] == 42 && rgba[3] == 42);
	}
	assert (eglMakeCurrent (display, EGL_NO_SURFACE, EGL_NO_SURFACE, context));
	assert (eglDestroyContext (display, isolated));
	first.reset ();
	firstContext.reset ();
	assert (glIsTexture (id));
	second->update ();
	glBindTexture (GL_TEXTURE_2D, second->getTextureID (0));
	unsigned char rgba[4] {};
	glGetTexImage (GL_TEXTURE_2D, 0, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
	assert (rgba[0] == 42 && rgba[3] == 42);
	second.reset ();
	assert (!glIsTexture (id));
	// RenderContext's media textures must also be destroyed while EGL is current.
    }
    assert (glGetError () == GL_NO_ERROR);
    eglMakeCurrent (display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    eglDestroyContext (display, context);
    eglTerminate (display);
}
