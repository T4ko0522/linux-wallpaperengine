#pragma once

#include "WallpaperEngine/Audio/Drivers/AudioDriver.h"

#include <SDL.h>
#include <vector>

namespace WallpaperEngine::Audio::Drivers {
struct SDLAudioSettings {
    bool enabled = true;
    int volume = SDL_MIX_MAXVOLUME;
};

class SDLAudioDriver final : public AudioDriver {
public:
    SDLAudioDriver (
	SDLAudioSettings settings, Detectors::AudioPlayingDetector& detector, Recorders::PlaybackRecorder& recorder
    );
    ~SDLAudioDriver () override;

    SDLAudioDriver (const SDLAudioDriver&) = delete;
    SDLAudioDriver& operator= (const SDLAudioDriver&) = delete;

    [[nodiscard]] bool isPlaybackAvailable () const override;
    [[nodiscard]] AVSampleFormat getFormat () const override;
    [[nodiscard]] int getSampleRate () const override;
    [[nodiscard]] int getChannels () const override;

private:
    void addStream (AudioStream& stream) override;
    void removeStream (AudioStream& stream) noexcept override;
    static void audioCallback (void* userdata, uint8_t* destination, int length) noexcept;

    const int m_volume;
    SDL_AudioDeviceID m_device = 0;
    SDL_AudioSpec m_audioSpec {};
    std::vector<AudioStream*> m_streams;
};
} // namespace WallpaperEngine::Audio::Drivers
