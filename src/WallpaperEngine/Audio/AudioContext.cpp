#include "AudioContext.h"
#include "WallpaperEngine/Audio/Drivers/AudioDriver.h"

namespace WallpaperEngine::Audio {
AudioContext::AudioContext (Drivers::AudioDriver& driver) : m_driver (driver) { }

bool AudioContext::isPlaybackAvailable () const { return this->m_driver.isPlaybackAvailable (); }

AVSampleFormat AudioContext::getFormat () const { return this->m_driver.getFormat (); }

int AudioContext::getSampleRate () const { return this->m_driver.getSampleRate (); }

int AudioContext::getChannels () const { return this->m_driver.getChannels (); }

Drivers::Recorders::PlaybackRecorder& AudioContext::getRecorder () const { return this->m_driver.getRecorder (); }

Drivers::AudioDriver& AudioContext::getDriver () const { return this->m_driver; }
} // namespace WallpaperEngine::Audio
