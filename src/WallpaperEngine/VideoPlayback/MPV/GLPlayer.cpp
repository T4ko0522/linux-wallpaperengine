#include "GLPlayer.h"

#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Logging/Log.h"
#include "WallpaperEngine/Render/RenderContext.h"

#include <mpv/render_gl.h>
#include <string_view>
#include <utility>

using namespace WallpaperEngine::VideoPlayback::MPV;
using WallpaperEngine::Data::Utils::ScopeGuard;
using WallpaperEngine::Render::RenderContext;

namespace {
constexpr uint64_t SoftwareFallbackReply = 1;

bool gpuAllocationFailed (const mpv_event_log_message& message) {
    const std::string_view prefix = message.prefix ? message.prefix : "";
    const std::string_view text = message.text ? message.text : "";
    return (prefix == "ffmpeg" || prefix.starts_with ("ffmpeg/"))
	&& (text.find ("CUDA_ERROR_OUT_OF_MEMORY") != std::string_view::npos
	    || text.find ("VK_ERROR_OUT_OF_DEVICE_MEMORY") != std::string_view::npos
	    || text.find ("Error allocating a VDPAU video surface") != std::string_view::npos
	    || text.find ("resource allocation failed") != std::string_view::npos);
}
}

void* get_proc_address (void* ctx, const char* name) {
    return static_cast<GLPlayer*> (ctx)->getContext ().getProcAddress (name);
}

GLPlayer::GLPlayer (
    RenderContext& context, const GLuint outputTexture, MemoryStreamProtocolUniquePtr stream, const int64_t baseWidth,
    const int64_t baseHeight
) :
    ContextAware (context), m_outputTexture (outputTexture), m_width (baseWidth), m_height (baseHeight),
    m_stream (std::move (stream)) {
    this->prepareGL ();
}

GLPlayer::~GLPlayer () {
    // clean up any kept resources
    this->stop ();

    glDeleteFramebuffers (1, &this->m_fbo);
}

void GLPlayer::incrementUsageCount () { this->m_usageCount++; }

void GLPlayer::decrementUsageCount () {
    if (this->m_usageCount == 0) {
	sLog.exception ("GLPlayer usage count would underflow");
    }

    this->m_usageCount--;

    if (this->m_usageCount == 0) {
	this->stop ();
    }
}

void GLPlayer::setUntimed () {
    if (this->m_handle) {
	sLog.exception ("Cannot set untimed mode after playback has started");
    }

    this->m_untimed = true;
}

void GLPlayer::setMuted () {
    this->m_muted = true;

    if (this->m_handle) {
	mpv_set_property_string (this->m_handle, "mute", "yes");
    }
}

void GLPlayer::setVolume (double volume) {
    this->m_volume = volume;

    if (this->m_handle) {
	mpv_set_property (this->m_handle, "volume", MPV_FORMAT_DOUBLE, &this->m_volume);
    }
}

void GLPlayer::releaseIfUnused (std::optional<uint64_t> frame) {
    if (m_handle && (!frame || m_lastUsedFrame != frame)) {
	stop ();
    }
}

void GLPlayer::render () {
    if (this->m_handle == nullptr) {
	this->play ();
	m_resuming = m_hasCompletedFrame;
    }

    const auto frame = this->getContext ().getFrame ().number;
    m_lastUsedFrame = frame;
    if (!this->m_firstSceneFrame) {
	this->m_firstSceneFrame = frame;
    }

    if (this->m_softwareFallbackPending
	&& std::chrono::steady_clock::now () - this->m_softwareFallbackStarted >= std::chrono::seconds (15)) {
	sLog.exception ("Video texture software decoder recovery timed out");
    }

    // A decoder error storm must leave time for the other Scene layers and controls.
    for (int count = 0; count < 256; ++count) {
	const mpv_event* event = mpv_wait_event (this->m_handle, 0);

	if (event == nullptr || event->event_id == MPV_EVENT_NONE) {
	    break;
	}

	if (event->event_id == MPV_EVENT_LOG_MESSAGE && event->data
	    && gpuAllocationFailed (*static_cast<const mpv_event_log_message*> (event->data))
	    && !this->m_softwareFallbackRequested && this->getContext ().getSettings ().hwdec != "no") {
	    const char* decoder = "no";
	    if (mpv_set_property_async (this->m_handle, SoftwareFallbackReply, "hwdec", MPV_FORMAT_STRING, &decoder)
		< 0) {
		sLog.exception ("Cannot switch video texture to software decoding after GPU allocation failure");
	    }
	    this->m_softwareFallbackRequested = true;
	    this->m_softwareFallbackPending = true;
	    this->m_softwareFallbackAwaitingReply = true;
	    this->m_softwareFallbackStarted = std::chrono::steady_clock::now ();
	    sLog.diagnostic ("Video texture GPU allocation failed; switching to software decoding");
	}
	if (event->event_id == MPV_EVENT_SET_PROPERTY_REPLY && event->reply_userdata == SoftwareFallbackReply
	    && this->m_softwareFallbackAwaitingReply) {
	    if (event->error < 0) {
		sLog.exception ("Cannot recover video texture with software decoding: ", event->error);
	    }
	    this->m_softwareFallbackAwaitingReply = false;
	}
	if (event->event_id == MPV_EVENT_SHUTDOWN || event->event_id == MPV_EVENT_QUEUE_OVERFLOW) {
	    sLog.exception ("Video texture lost its mpv playback state");
	}
	if (event->event_id == MPV_EVENT_END_FILE) {
	    this->m_videoConfigured = false;
	    const auto* ended = static_cast<const mpv_event_end_file*> (event->data);
	    if (ended && ended->reason == MPV_END_FILE_REASON_ERROR) {
		sLog.exception ("Video texture playback failed: ", ended->error);
	    }
	}

	if (event->event_id == MPV_EVENT_VIDEO_RECONFIG) {
	    this->m_videoReconfigurePending = true;
	}
    }

    // Keep the last completed texture while the decoder is being reinitialized.
    if (this->m_softwareFallbackPending || m_resuming) {
	if (this->m_softwareFallbackAwaitingReply) {
	    return;
	}
	mpv_render_frame_info info {};
	if (mpv_render_context_get_info (this->m_renderContext, { MPV_RENDER_PARAM_NEXT_FRAME_INFO, &info }) < 0) {
	    sLog.exception ("Cannot inspect recovered video texture frame");
	}
	if (!(info.flags & MPV_RENDER_FRAME_INFO_PRESENT)
	    || (info.flags & (MPV_RENDER_FRAME_INFO_REDRAW | MPV_RENDER_FRAME_INFO_REPEAT))) {
	    return;
	}
    }

    if (this->m_videoReconfigurePending) {
	this->m_videoReconfigurePending = false;
	// A texture may be updated by several layers in the first Scene frame.
	// Use the underlying properties in that frame to keep the initial synchronization.
	const bool initial = frame == *this->m_firstSceneFrame;
	const char* widthProperty = initial ? "video-out-params/dw" : "dwidth";
	const char* heightProperty = initial ? "video-out-params/dh" : "dheight";
	int64_t width, height;
	if (mpv_get_property (this->m_handle, widthProperty, MPV_FORMAT_INT64, &width) < 0
	    || mpv_get_property (this->m_handle, heightProperty, MPV_FORMAT_INT64, &height) < 0 || width <= 0
	    || height <= 0) {
	    this->m_videoConfigured = false;
	    return;
	}
	if (!this->m_videoConfigured || width != this->m_width || height != this->m_height) {
	    this->m_videoConfigured = true;
	    this->m_width = width;
	    this->m_height = height;
	    glBindTexture (GL_TEXTURE_2D, this->m_outputTexture);
	    glTexImage2D (
		GL_TEXTURE_2D, 0, GL_RGBA8, this->m_width, this->m_height, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr
	    );
	}
    }

    // render the next
    glViewport (0, 0, this->m_width, this->m_height);

    mpv_opengl_fbo fbo { static_cast<int> (this->m_fbo), static_cast<int> (this->m_width),
			 static_cast<int> (this->m_height), GL_RGBA8 };

    // no need to flip as it'll be handled by the wallpaper rendering code
    int flip_y = 0;
    // The host controls frame timing for the Scene and all its textures.
    int block_for_target_time = 0;

    mpv_render_param params[] = { { MPV_RENDER_PARAM_OPENGL_FBO, &fbo },
				  { MPV_RENDER_PARAM_FLIP_Y, &flip_y },
				  { MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &block_for_target_time },
				  { MPV_RENDER_PARAM_INVALID, nullptr } };

    if (mpv_render_context_render (this->m_renderContext, params) < 0) {
	sLog.exception ("Cannot render video texture");
    }
    this->m_softwareFallbackPending = false;
    m_hasCompletedFrame = true;
    m_resuming = false;
}

void GLPlayer::prepareGL () {
    glGenFramebuffers (1, &this->m_fbo);
    ScopeGuard releaseFramebuffer ([this] { glDeleteFramebuffers (1, &this->m_fbo); });
    glBindFramebuffer (GL_FRAMEBUFFER, this->m_fbo);
    glBindTexture (GL_TEXTURE_2D, this->m_outputTexture);
    // reset texture's contents
    glTexImage2D (GL_TEXTURE_2D, 0, GL_RGBA8, this->m_width, this->m_height, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
    constexpr GLenum drawBuffers[1] = { GL_COLOR_ATTACHMENT0 };
    glFramebufferTexture2D (GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, this->m_outputTexture, 0);
    glDrawBuffers (1, drawBuffers);

    // ensure first framebuffer is okay
    if (glCheckFramebufferStatus (GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
	sLog.exception ("Framebuffers are not properly set");
    }

    // clear the framebuffer
    glClear (GL_COLOR_BUFFER_BIT);
    releaseFramebuffer.cancel ();
}

void GLPlayer::init () {
    this->m_handle = mpv_create ();

    if (this->m_handle == nullptr) {
	sLog.exception ("Cannot create mpv context for video texture");
    }

    // setup mpv options for playback
    // The host owns SIGINT and SIGTERM; terminal teardown resets both.
    mpv_set_option_string (this->m_handle, "terminal", "no");
    mpv_set_option_string (this->m_handle, "input-cursor", "no");
    mpv_set_option_string (this->m_handle, "cursor-autohide", "no");
    mpv_set_option_string (this->m_handle, "config", "no");
    mpv_set_option_string (this->m_handle, "fbo-format", "rgba8");
    mpv_set_option_string (this->m_handle, "vo", "libmpv");
    mpv_set_option_string (this->m_handle, "profile", "fast");
    mpv_set_option_string (this->m_handle, "untimed", this->m_untimed ? "yes" : "no");
    if (this->m_muted) {
	mpv_set_option_string (this->m_handle, "aid", "no");
    }

    if (mpv_initialize (this->m_handle) < 0) {
	sLog.exception ("Could not initialize mpv context");
    }

    if (mpv_request_log_messages (this->m_handle, "error") < 0) {
	sLog.exception ("Cannot observe video texture decoder errors");
    }

    // ensure video is muted and plays in a loop
    const auto& hwdec = this->getContext ().getSettings ().hwdec;
    mpv_set_property_string (this->m_handle, "hwdec", hwdec.c_str ());
    mpv_set_property_string (this->m_handle, "loop", "inf");
    mpv_set_property (this->m_handle, "volume", MPV_FORMAT_DOUBLE, &this->m_volume);

    // initialize gl context for mpv
    mpv_opengl_init_params gl_init_params { get_proc_address, this };
    mpv_render_param params[] { { MPV_RENDER_PARAM_API_TYPE, const_cast<char*> (MPV_RENDER_API_TYPE_OPENGL) },
				{ MPV_RENDER_PARAM_OPENGL_INIT_PARAMS, &gl_init_params },
				{ MPV_RENDER_PARAM_INVALID, nullptr } };

    if (mpv_render_context_create (&this->m_renderContext, this->m_handle, params) < 0) {
	sLog.exception ("Failed to initialize MPV's GL context");
    }

    // mute the video if required
    mpv_set_property_string (this->m_handle, "mute", this->m_muted ? "yes" : "no");
    mpv_set_property_string (this->m_handle, "pause", "no");
}

void GLPlayer::play () {
    if (this->m_handle != nullptr) {
	sLog.exception ("Cannot play the same GLPlayer twice");
    }

    if (!this->m_stream) {
	sLog.exception ("Cannot play a GLPlayer without a source");
    }

    ScopeGuard rollback ([this] { this->stop (); });
    this->init ();

    this->m_stream->registerReadCallback (this->m_handle);
    const char* command[] = { "loadfile", "buffer://", nullptr };
    if (mpv_command (this->m_handle, command) < 0) {
	sLog.exception ("Cannot load video texture to play");
    }
    rollback.cancel ();
}

void GLPlayer::stop () {
    this->m_softwareFallbackAwaitingReply = false;
    this->m_videoConfigured = false;
    this->m_videoReconfigurePending = false;
    this->m_firstSceneFrame.reset ();
    this->m_softwareFallbackRequested = false;
    this->m_softwareFallbackPending = false;

    // clean up mpv and get it ready to start again at some point
    if (this->m_renderContext) {
	mpv_render_context_free (this->m_renderContext);
	this->m_renderContext = nullptr;
    }

    if (this->m_handle) {
	mpv_terminate_destroy (this->m_handle);
	this->m_handle = nullptr;
    }
}
