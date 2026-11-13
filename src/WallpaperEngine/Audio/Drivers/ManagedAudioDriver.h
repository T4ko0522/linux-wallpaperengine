#pragma once

#include "AudioDriver.h"
#include "wallpaperengine/scene.h"
#include <atomic>
#include <mutex>
#include <vector>

namespace WallpaperEngine::Audio::Drivers {
class ManagedAudioDriver final : public AudioDriver {
public:
    ManagedAudioDriver (
	const lwe_scene_audio_bridge& bridge, bool enabled, int volume, Detectors::AudioPlayingDetector& detector,
	Recorders::PlaybackRecorder& recorder
    );
    ~ManagedAudioDriver () override;
    ManagedAudioDriver (const ManagedAudioDriver&) = delete;
    ManagedAudioDriver& operator= (const ManagedAudioDriver&) = delete;
    bool isPlaybackAvailable () const override;
    AVSampleFormat getFormat () const override;
    int getSampleRate () const override;
    int getChannels () const override;
    void setSessionGain (float gain, bool muted) override;
    void start ();
    void close () noexcept;

private:
    void addStream (AudioStream& stream) override;
    void removeStream (AudioStream& stream) noexcept override;
    static void callback (void* userdata, float* destination, uint32_t frames) noexcept;
    const lwe_scene_audio_bridge m_bridge;
    const int m_volume;
    void* m_device = nullptr;
    lwe_scene_audio_spec m_spec {};
    std::atomic<float> m_gain { 0.0f };
    std::mutex m_mutex;
    std::vector<AudioStream*> m_streams;
};
}
