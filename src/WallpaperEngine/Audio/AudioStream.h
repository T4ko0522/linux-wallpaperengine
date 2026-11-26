#pragma once

#include "WallpaperEngine/Data/Utils/BinaryReader.h"

#include <cstdint>
#include <memory>

namespace WallpaperEngine::Audio {
class AudioContext;
namespace Drivers {
    class SDLAudioDriver;
    class ManagedAudioDriver;
}

/** A decoded stream that remains registered with the audio driver for its lifetime.
 * The audio context and its driver must outlive the stream.
 */
class AudioStream {
public:
    AudioStream (AudioContext& audio, Data::Utils::ReadStreamSharedPtr buffer, bool repeat);
    ~AudioStream ();
    [[nodiscard]] bool finished () const;
    void setPaused (bool paused);

    AudioStream (const AudioStream&) = delete;
    AudioStream& operator= (const AudioStream&) = delete;

private:
    friend class Drivers::SDLAudioDriver;
    friend class Drivers::ManagedAudioDriver;

    void mix (uint8_t* destination, int length, int volume) noexcept;

    struct Playback;
    AudioContext& m_audio;
    std::unique_ptr<Playback> m_playback;
};
} // namespace WallpaperEngine::Audio
