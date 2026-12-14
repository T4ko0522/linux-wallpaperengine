#include "WallpaperEngine/Media/MediaSource.h"
#include "WallpaperEngine/Render/RenderContext.h"
#include "WallpaperEngine/VideoPlayback/MPV/GLPlayer.h"
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <cassert>
#include <cstring>
#include <ctime>
#include <deque>
#include <dlfcn.h>
#include <iostream>
#include <mpv/render_gl.h>
#include <mpv/stream_cb.h>
#include <stdexcept>

using WallpaperEngine::VideoPlayback::MPV::GLPlayer;
using WallpaperEngine::VideoPlayback::MPV::MemoryStreamProtocol;
namespace {
class Media final : public WallpaperEngine::Media::MediaSource {
    void update () override { }
};
std::deque<mpv_event> events;
mpv_event current {};
int playerCreations = 0;
int playerDestructions = 0;
int fallbackRequests = 0;
int renderCalls = 0;
int renderResult = 0;
int requestResult = 0;
int videoWidth = 8;
int dimensionReads = 0;
int synchronizedDimensionReads = 0;
int frameInfoReads = 0;
uint64_t frameFlags = MPV_RENDER_FRAME_INFO_PRESENT;
uint64_t fallbackId = 0;
time_t clockOffsetSeconds = 0;
constexpr int64_t Width = 8, Height = 8;
mpv_event_log_message oom { "ffmpeg/video", "error", "CUDA_ERROR_OUT_OF_MEMORY: out of memory", MPV_LOG_LEVEL_ERROR };
mpv_event_log_message ordinary { "ffmpeg/video", "error", "invalid packet", MPV_LOG_LEVEL_ERROR };
void enqueue (mpv_event_id id, void* data = nullptr, int error = 0, uint64_t reply = 0) {
    events.push_back ({ id, error, reply, data });
}
template <typename Callback> void throws (Callback callback) {
    bool failed = false;
    try {
	callback ();
    } catch (const std::runtime_error&) {
	failed = true;
    }
    assert (failed);
}
void reset () {
    events.clear ();
    fallbackRequests = renderCalls = renderResult = requestResult = 0;
    fallbackId = 0;
    videoWidth = 8;
    dimensionReads = 0;
    synchronizedDimensionReads = 0;
    frameInfoReads = 0;
    frameFlags = MPV_RENDER_FRAME_INFO_PRESENT;
}
void pixel (GLuint texture, unsigned char expected) {
    unsigned char rgba[Width * Height * 4];
    glBindTexture (GL_TEXTURE_2D, texture);
    glGetTexImage (GL_TEXTURE_2D, 0, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
    assert (rgba[0] == expected && rgba[1] == 0 && rgba[2] == 0);
}
}
extern "C" {
int clock_gettime (clockid_t clock, struct timespec* value) noexcept {
    static const auto real = reinterpret_cast<decltype (&clock_gettime)> (dlsym (RTLD_NEXT, "clock_gettime"));
    const auto result = real (clock, value);
    if (result == 0 && clock == CLOCK_MONOTONIC) {
	value->tv_sec += clockOffsetSeconds;
    }
    return result;
}

mpv_handle* mpv_create () {
    ++playerCreations;
    return reinterpret_cast<mpv_handle*> (1);
}
int mpv_initialize (mpv_handle*) { return 0; }
void mpv_terminate_destroy (mpv_handle*) { ++playerDestructions; }
int mpv_set_option_string (mpv_handle*, const char*, const char*) { return 0; }
int mpv_set_property_string (mpv_handle*, const char*, const char*) { return 0; }
int mpv_set_property (mpv_handle*, const char*, mpv_format, void*) { return 0; }
int mpv_request_log_messages (mpv_handle*, const char* level) {
    assert (strcmp (level, "error") == 0);
    return 0;
}
int mpv_get_property (mpv_handle*, const char* name, mpv_format format, void* value) {
    assert (format == MPV_FORMAT_INT64);
    ++dimensionReads;
    synchronizedDimensionReads += strncmp (name, "video-out-params/", sizeof ("video-out-params/") - 1) == 0;
    const bool width = strcmp (name, "dwidth") == 0 || strcmp (name, "video-out-params/dw") == 0;
    assert (width || strcmp (name, "dheight") == 0 || strcmp (name, "video-out-params/dh") == 0);
    *static_cast<int64_t*> (value) = width ? videoWidth : Height;
    return 0;
}
int mpv_set_property_async (mpv_handle*, uint64_t reply, const char* name, mpv_format format, void* data) {
    assert (strcmp (name, "hwdec") == 0 && format == MPV_FORMAT_STRING);
    assert (strcmp (*static_cast<const char* const*> (data), "no") == 0);
    fallbackId = reply;
    ++fallbackRequests;
    return requestResult;
}
mpv_event* mpv_wait_event (mpv_handle*, double timeout) {
    assert (timeout == 0);
    current = {};
    if (!events.empty ()) {
	current = events.front ();
	events.pop_front ();
    }
    return &current;
}
int mpv_command (mpv_handle*, const char**) { return 0; }
int mpv_stream_cb_add_ro (mpv_handle*, const char*, void*, mpv_stream_cb_open_ro_fn) { return 0; }
int mpv_render_context_create (mpv_render_context** result, mpv_handle*, mpv_render_param*) {
    *result = reinterpret_cast<mpv_render_context*> (1);
    return 0;
}
void mpv_render_context_free (mpv_render_context*) { }
int mpv_render_context_get_info (mpv_render_context*, mpv_render_param parameter) {
    assert (parameter.type == MPV_RENDER_PARAM_NEXT_FRAME_INFO);
    auto* info = static_cast<mpv_render_frame_info*> (parameter.data);
    *info = {};
    info->flags = frameFlags;
    ++frameInfoReads;
    return 0;
}
int mpv_render_context_render (mpv_render_context*, mpv_render_param* parameters) {
    ++renderCalls;
    auto fbo = static_cast<mpv_opengl_fbo*> (parameters[0].data);
    glBindFramebuffer (GL_FRAMEBUFFER, fbo->fbo);
    glClearColor (1, 0, 0, 1);
    glClear (GL_COLOR_BUFFER_BIT);
    return renderResult;
}
}
int main () {
    auto platform = reinterpret_cast<PFNEGLGETPLATFORMDISPLAYEXTPROC> (eglGetProcAddress ("eglGetPlatformDisplayEXT"));
    assert (platform);
    auto display = platform (EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, nullptr);
    assert (eglInitialize (display, nullptr, nullptr));
    assert (eglBindAPI (EGL_OPENGL_API));
    const EGLint attrs[] = { EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT, EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_NONE };
    EGLConfig config;
    EGLint count;
    assert (eglChooseConfig (display, attrs, &config, 1, &count) && count);
    auto gl = eglCreateContext (display, config, EGL_NO_CONTEXT, nullptr);
    assert (gl != EGL_NO_CONTEXT && eglMakeCurrent (display, EGL_NO_SURFACE, EGL_NO_SURFACE, gl));
    glewExperimental = GL_TRUE;
    glewInit ();
    while (glGetError () != GL_NO_ERROR) { }
    Media media;
    WallpaperEngine::Render::RenderSettings settings;
    {
	WallpaperEngine::Render::RenderContext context (settings, media);
	GLuint texture;
	glGenTextures (1, &texture);
	const auto player = [&] {
	    return GLPlayer (context, texture, std::make_unique<MemoryStreamProtocol> ("x", 1), Width, Height);
	};
	{
	    reset ();
	    playerCreations = playerDestructions = 0;
	    auto video = player ();
	    video.incrementUsageCount ();
	    assert (playerCreations == 0);
	    context.setFrame ({ .number = 10 });
	    video.render ();
	    assert (playerCreations == 1);
	    video.releaseIfUnused (10);
	    assert (playerDestructions == 0);
	    video.releaseIfUnused (11);
	    assert (playerDestructions == 1);
	    pixel (texture, 255);
	    context.setFrame ({ .number = 12 });
	    frameFlags = 0;
	    video.render ();
	    assert (playerCreations == 2 && renderCalls == 1);
	    pixel (texture, 255);
	    frameFlags = MPV_RENDER_FRAME_INFO_PRESENT;
	    video.render ();
	    assert (renderCalls == 2);
	    pixel (texture, 255);
	    video.releaseIfUnused (std::nullopt);
	    assert (playerDestructions == 2);
	    pixel (texture, 255);
	    context.setFrame ({});
	}
	{
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    video.render ();
	    pixel (texture, 255);
	    enqueue (MPV_EVENT_LOG_MESSAGE, &oom);
	    video.render ();
	    assert (fallbackRequests == 1 && renderCalls == 1);
	    pixel (texture, 255);
	    enqueue (MPV_EVENT_LOG_MESSAGE, &oom);
	    video.render ();
	    assert (fallbackRequests == 1 && renderCalls == 1);
	    enqueue (MPV_EVENT_SET_PROPERTY_REPLY, nullptr, 0, fallbackId);
	    video.render ();
	    assert (fallbackRequests == 1 && renderCalls == 2);
	    enqueue (MPV_EVENT_LOG_MESSAGE, &ordinary);
	    video.render ();
	    assert (fallbackRequests == 1 && renderCalls == 3);
	}
	{
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    video.render ();
	    enqueue (MPV_EVENT_LOG_MESSAGE, &oom);
	    enqueue (MPV_EVENT_VIDEO_RECONFIG);
	    videoWidth = 16;
	    video.render ();
	    assert (dimensionReads == 0);
	    pixel (texture, 255);
	    enqueue (MPV_EVENT_SET_PROPERTY_REPLY, nullptr, 0, fallbackId);
	    video.render ();
	    GLint width;
	    glBindTexture (GL_TEXTURE_2D, texture);
	    glGetTexLevelParameteriv (GL_TEXTURE_2D, 0, GL_TEXTURE_WIDTH, &width);
	    assert (width == 16 && dimensionReads == 2);
	    assert (synchronizedDimensionReads == 2);
	    enqueue (MPV_EVENT_VIDEO_RECONFIG);
	    video.render ();
	    assert (dimensionReads == 4 && synchronizedDimensionReads == 4);
	    context.setFrame ({ .number = 1 });
	    enqueue (MPV_EVENT_VIDEO_RECONFIG);
	    video.render ();
	    assert (dimensionReads == 6 && synchronizedDimensionReads == 4);
	}
	for (const char* message : { "VK_ERROR_OUT_OF_DEVICE_MEMORY", "Error allocating a VDPAU video surface",
				     "Failed to create decode context: 2 (resource allocation failed)." }) {
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    mpv_event_log_message failure { "ffmpeg", "error", message, MPV_LOG_LEVEL_ERROR };
	    enqueue (MPV_EVENT_LOG_MESSAGE, &failure);
	    video.render ();
	    assert (fallbackRequests == 1 && renderCalls == 0);
	    enqueue (MPV_EVENT_SET_PROPERTY_REPLY, nullptr, 0, fallbackId + 1);
	    video.render ();
	    assert (renderCalls == 0);
	    enqueue (MPV_EVENT_SET_PROPERTY_REPLY, nullptr, 0, fallbackId);
	    video.render ();
	    assert (renderCalls == 1);
	    enqueue (MPV_EVENT_LOG_MESSAGE, &failure);
	    video.render ();
	    assert (fallbackRequests == 1);
	}
	{
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    mpv_event_log_message failure { "ffmpegx", "error", oom.text, MPV_LOG_LEVEL_ERROR };
	    enqueue (MPV_EVENT_LOG_MESSAGE, &failure);
	    video.render ();
	    assert (fallbackRequests == 0 && renderCalls == 1);
	}
	{
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    enqueue (MPV_EVENT_LOG_MESSAGE, &oom);
	    video.render ();
	    clockOffsetSeconds = 14;
	    video.render ();
	    assert (renderCalls == 0);
	    clockOffsetSeconds = 16;
	    throws ([&] { video.render (); });
	    clockOffsetSeconds = 0;
	}
	for (uint64_t flags : { uint64_t (0), uint64_t (MPV_RENDER_FRAME_INFO_PRESENT | MPV_RENDER_FRAME_INFO_REDRAW),
				uint64_t (MPV_RENDER_FRAME_INFO_PRESENT | MPV_RENDER_FRAME_INFO_REPEAT) }) {
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    video.render ();
	    assert (frameInfoReads == 0);
	    enqueue (MPV_EVENT_LOG_MESSAGE, &oom);
	    video.render ();
	    clockOffsetSeconds = 10;
	    enqueue (MPV_EVENT_SET_PROPERTY_REPLY, nullptr, 0, fallbackId);
	    frameFlags = flags;
	    video.render ();
	    assert (renderCalls == 1);
	    pixel (texture, 255);
	    clockOffsetSeconds = 14;
	    video.render ();
	    assert (renderCalls == 1);
	    clockOffsetSeconds = 16;
	    throws ([&] { video.render (); });
	    clockOffsetSeconds = 0;
	}
	{
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    enqueue (MPV_EVENT_LOG_MESSAGE, &oom);
	    video.render ();
	    enqueue (MPV_EVENT_SET_PROPERTY_REPLY, nullptr, 0, fallbackId);
	    frameFlags = 0;
	    video.render ();
	    assert (renderCalls == 0);
	    frameFlags = MPV_RENDER_FRAME_INFO_PRESENT;
	    video.render ();
	    assert (renderCalls == 1);
	    clockOffsetSeconds = 16;
	    video.render ();
	    assert (renderCalls == 2 && frameInfoReads == 2);
	    clockOffsetSeconds = 0;
	}
	{
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    renderResult = MPV_ERROR_GENERIC;
	    throws ([&] { video.render (); });
	}
	{
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    mpv_event_end_file ended {};
	    ended.reason = MPV_END_FILE_REASON_ERROR;
	    ended.error = MPV_ERROR_VO_INIT_FAILED;
	    enqueue (MPV_EVENT_END_FILE, &ended);
	    throws ([&] { video.render (); });
	}
	{
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    enqueue (MPV_EVENT_LOG_MESSAGE, &oom);
	    video.render ();
	    enqueue (MPV_EVENT_SET_PROPERTY_REPLY, nullptr, MPV_ERROR_GENERIC, fallbackId);
	    throws ([&] { video.render (); });
	}
	{
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    requestResult = MPV_ERROR_GENERIC;
	    enqueue (MPV_EVENT_LOG_MESSAGE, &oom);
	    throws ([&] { video.render (); });
	}
	{
	    reset ();
	    auto video = player ();
	    video.incrementUsageCount ();
	    for (int i = 0; i < 600; ++i) {
		enqueue (MPV_EVENT_LOG_MESSAGE, &ordinary);
	    }
	    video.render ();
	    assert (!events.empty ());
	}
	{
	    settings.hwdec = "no";
	    WallpaperEngine::Render::RenderContext software (settings, media);
	    reset ();
	    GLPlayer video (software, texture, std::make_unique<MemoryStreamProtocol> ("x", 1), Width, Height);
	    video.incrementUsageCount ();
	    enqueue (MPV_EVENT_LOG_MESSAGE, &oom);
	    video.render ();
	    assert (fallbackRequests == 0 && renderCalls == 1);
	}
	glDeleteTextures (1, &texture);
    }
    eglMakeCurrent (display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    eglDestroyContext (display, gl);
    eglTerminate (display);
    std::cout << "embedded video recovers in place and reports terminal errors\n";
}
