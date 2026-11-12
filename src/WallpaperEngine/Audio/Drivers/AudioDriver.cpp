#include "AudioDriver.h"

namespace WallpaperEngine::Audio::Drivers {
AudioDriver::AudioDriver (Detectors::AudioPlayingDetector& detector, Recorders::PlaybackRecorder& recorder) :
    m_detector (detector), m_recorder (recorder) { }

void AudioDriver::update () {
    this->m_recorder.update ();
    this->m_detector.update ();
}

Detectors::AudioPlayingDetector& AudioDriver::getAudioDetector () const { return this->m_detector; }

Recorders::PlaybackRecorder& AudioDriver::getRecorder () const { return this->m_recorder; }
} // namespace WallpaperEngine::Audio::Drivers
