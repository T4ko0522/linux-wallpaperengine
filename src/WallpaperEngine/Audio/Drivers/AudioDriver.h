#pragma once

extern "C" {
#include <libavutil/samplefmt.h>
}

#include "WallpaperEngine/Audio/Drivers/Detectors/AudioPlayingDetector.h"
#include "WallpaperEngine/Audio/Drivers/Recorders/PlaybackRecorder.h"

namespace WallpaperEngine::Audio {
class AudioStream;

namespace Drivers {
    class AudioDriver {
    public:
	AudioDriver (Detectors::AudioPlayingDetector& detector, Recorders::PlaybackRecorder& recorder);
	virtual ~AudioDriver () = default;

	virtual void update ();
	virtual void setSessionGain (float gain, bool muted) = 0;

	[[nodiscard]] virtual bool isPlaybackAvailable () const = 0;
	[[nodiscard]] virtual AVSampleFormat getFormat () const = 0;
	[[nodiscard]] virtual int getSampleRate () const = 0;
	[[nodiscard]] virtual int getChannels () const = 0;

	[[nodiscard]] Detectors::AudioPlayingDetector& getAudioDetector () const;
	[[nodiscard]] Recorders::PlaybackRecorder& getRecorder () const;

    private:
	friend class WallpaperEngine::Audio::AudioStream;

	virtual void addStream (AudioStream& stream) = 0;
	virtual void removeStream (AudioStream& stream) noexcept = 0;

	Detectors::AudioPlayingDetector& m_detector;
	Recorders::PlaybackRecorder& m_recorder;
    };
} // namespace Drivers
} // namespace WallpaperEngine::Audio
