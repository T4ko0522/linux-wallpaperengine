#include "AudioPlayingDetector.h"

namespace WallpaperEngine::Audio::Drivers::Detectors {
bool AudioPlayingDetector::anythingPlaying () const { return this->m_isPlaying.load (std::memory_order_relaxed); }

void AudioPlayingDetector::setIsPlaying (const bool newState) {
    this->m_isPlaying.store (newState, std::memory_order_relaxed);
}

void AudioPlayingDetector::update () { }
} // namespace WallpaperEngine::Audio::Drivers::Detectors
