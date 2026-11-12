#pragma once

extern "C" {
#include <libavutil/samplefmt.h>
}

namespace WallpaperEngine::Audio {
namespace Drivers {
    class AudioDriver;
    namespace Recorders {
	class PlaybackRecorder;
    }
}

class AudioContext {
public:
    explicit AudioContext (Drivers::AudioDriver& driver);

    [[nodiscard]] bool isPlaybackAvailable () const;
    [[nodiscard]] AVSampleFormat getFormat () const;
    [[nodiscard]] int getSampleRate () const;
    [[nodiscard]] int getChannels () const;
    [[nodiscard]] Drivers::Recorders::PlaybackRecorder& getRecorder () const;
    [[nodiscard]] Drivers::AudioDriver& getDriver () const;

private:
    Drivers::AudioDriver& m_driver;
};
} // namespace WallpaperEngine::Audio
