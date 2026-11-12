#pragma once

#include <atomic>

namespace WallpaperEngine::Audio::Drivers::Detectors {
class AudioPlayingDetector {
public:
    virtual ~AudioPlayingDetector () = default;

    [[nodiscard]] bool anythingPlaying () const;
    void setIsPlaying (bool newState);
    virtual void update ();

private:
    std::atomic<bool> m_isPlaying = false;
};
} // namespace WallpaperEngine::Audio::Drivers::Detectors
