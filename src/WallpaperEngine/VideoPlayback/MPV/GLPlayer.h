#pragma once

#include "MemoryStreamProtocol.h"
#include "WallpaperEngine/Render/Helpers/ContextAware.h"

#include <GL/glew.h>
#include <chrono>
#include <mpv/client.h>
#include <mpv/render.h>
#include <optional>

namespace WallpaperEngine::VideoPlayback::MPV {
class GLPlayer : public Render::Helpers::ContextAware {
public:
    GLPlayer (
	Render::RenderContext& context, GLuint outputTexture, MemoryStreamProtocolUniquePtr stream, int64_t baseWidth,
	int64_t baseHeight
    );
    ~GLPlayer () override;

    /**
     * Increments the usage count of the player
     *
     * Records ownership of the video. Decoding starts when render() first needs it.
     */
    void incrementUsageCount ();
    /**
     * Decrements the usage count of the player
     *
     * Directly controls playback, only stopped when nothing is using it
     * De-initializes mpv if needed
     */
    void decrementUsageCount ();

    void setUntimed ();
    void setMuted ();
    void setVolume (double volume);

    void render ();
    void releaseIfUnused (std::optional<uint64_t> frame);

private:
    void prepareGL ();
    void init ();
    void play ();
    void stop ();

    GLuint m_outputTexture;
    GLuint m_fbo = GL_NONE;
    mutable int64_t m_width;
    mutable int64_t m_height;
    mutable bool m_videoConfigured = false;
    mutable bool m_videoReconfigurePending = false;
    mutable std::optional<uint64_t> m_firstSceneFrame;
    mutable bool m_softwareFallbackRequested = false;
    mutable bool m_softwareFallbackPending = false;
    mutable bool m_softwareFallbackAwaitingReply = false;
    mutable std::chrono::steady_clock::time_point m_softwareFallbackStarted;
    mpv_handle* m_handle = nullptr;
    mpv_render_context* m_renderContext = nullptr;
    double m_volume = 0.0f;
    bool m_muted = false;
    bool m_untimed = false;
    MemoryStreamProtocolUniquePtr m_stream;
    uint32_t m_usageCount = 0;
    std::optional<uint64_t> m_lastUsedFrame;
    bool m_hasCompletedFrame = false;
    bool m_resuming = false;
};

using GLPlayerUniquePtr = std::unique_ptr<GLPlayer>;
};
