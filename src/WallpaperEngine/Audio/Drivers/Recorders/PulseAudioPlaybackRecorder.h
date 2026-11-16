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
    std::array<Spectrum, 2> m_destinations {};
};
} // namespace WallpaperEngine::Audio::Drivers::Recorders
