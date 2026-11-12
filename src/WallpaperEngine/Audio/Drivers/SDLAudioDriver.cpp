#include "SDLAudioDriver.h"
#include "WallpaperEngine/Audio/AudioStream.h"
#include "WallpaperEngine/Logging/Log.h"

#include <algorithm>
#include <cstring>

namespace WallpaperEngine::Audio::Drivers {
namespace {
    class DeviceLock {
    public:
	explicit DeviceLock (SDL_AudioDeviceID device) : m_device (device) { SDL_LockAudioDevice (device); }
	~DeviceLock () { SDL_UnlockAudioDevice (m_device); }

	DeviceLock (const DeviceLock&) = delete;
	DeviceLock& operator= (const DeviceLock&) = delete;

    private:
	SDL_AudioDeviceID m_device;
    };
}

void SDLAudioDriver::audioCallback (void* userdata, uint8_t* destination, int length) noexcept {
    auto& driver = *static_cast<SDLAudioDriver*> (userdata);
    std::memset (destination, 0, length);

    if (driver.getAudioDetector ().anythingPlaying ()) {
	return;
    }

    // SDL holds the device lock while invoking the callback.
    for (auto* stream : driver.m_streams) {
	stream->mix (destination, length, driver.m_volume);
    }
}

SDLAudioDriver::SDLAudioDriver (
    const SDLAudioSettings settings, Detectors::AudioPlayingDetector& detector, Recorders::PlaybackRecorder& recorder
) : AudioDriver (detector, recorder), m_volume (std::clamp (settings.volume, 0, SDL_MIX_MAXVOLUME)) {
    if (!settings.enabled) {
	sLog.out ("Audio is disabled, not opening any audio device");
	return;
    }

    if (SDL_InitSubSystem (SDL_INIT_AUDIO) < 0) {
	sLog.error ("Cannot initialize SDL audio system: ", SDL_GetError ());
	return;
    }

    SDL_AudioSpec requestedSpec {};
    requestedSpec.freq = 48000;
    requestedSpec.format = AUDIO_F32SYS;
    requestedSpec.channels = 2;
    requestedSpec.samples = 4096;
    requestedSpec.callback = audioCallback;
    requestedSpec.userdata = this;

    // SDL converts to the device format while keeping the mix format fixed.
    this->m_device = SDL_OpenAudioDevice (nullptr, false, &requestedSpec, &this->m_audioSpec, 0);
    if (!this->m_device) {
	SDL_QuitSubSystem (SDL_INIT_AUDIO);
	sLog.error ("SDL_OpenAudioDevice: ", SDL_GetError ());
	return;
    }

    SDL_PauseAudioDevice (this->m_device, 0);
}

SDLAudioDriver::~SDLAudioDriver () {
    if (this->m_device) {
	SDL_CloseAudioDevice (this->m_device);
	SDL_QuitSubSystem (SDL_INIT_AUDIO);
    }
}

void SDLAudioDriver::addStream (AudioStream& stream) {
    const DeviceLock lock (this->m_device);
    this->m_streams.push_back (&stream);
}

void SDLAudioDriver::removeStream (AudioStream& stream) noexcept {
    const DeviceLock lock (this->m_device);
    std::erase (this->m_streams, &stream);
}

bool SDLAudioDriver::isPlaybackAvailable () const { return this->m_device != 0; }

AVSampleFormat SDLAudioDriver::getFormat () const { return AV_SAMPLE_FMT_FLT; }

int SDLAudioDriver::getSampleRate () const { return this->m_audioSpec.freq; }

int SDLAudioDriver::getChannels () const { return this->m_audioSpec.channels; }
} // namespace WallpaperEngine::Audio::Drivers
