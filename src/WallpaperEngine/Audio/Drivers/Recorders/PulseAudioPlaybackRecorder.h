#pragma once

#include "PlaybackRecorder.h"

#include <memory>

namespace WallpaperEngine::Audio::Drivers::Recorders {
class PulseAudioPlaybackRecorder final : public PlaybackRecorder {
public:
    PulseAudioPlaybackRecorder ();
    ~PulseAudioPlaybackRecorder () override;

    void update () override;
    [[nodiscard]] bool isCapturing () const;

private:
    struct Capture;
    std::unique_ptr<Capture> m_capture;
    float m_FFTdestination64[64] = { 0 };
    float m_FFTdestination32[32] = { 0 };
    float m_FFTdestination16[16] = { 0 };
};
} // namespace WallpaperEngine::Audio::Drivers::Recorders
