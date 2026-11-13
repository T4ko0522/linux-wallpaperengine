#include "ManagedAudioDriver.h"
#include "WallpaperEngine/Audio/AudioStream.h"
#include <algorithm>
#include <cstdlib>
#include <cstring>
#include <stdexcept>

namespace WallpaperEngine::Audio::Drivers {
static_assert (std::atomic<float>::is_always_lock_free);
ManagedAudioDriver::ManagedAudioDriver (
    const lwe_scene_audio_bridge& bridge, bool enabled, int volume, Detectors::AudioPlayingDetector& detector,
    Recorders::PlaybackRecorder& recorder
) : AudioDriver (detector, recorder), m_bridge (bridge), m_volume (std::clamp (volume, 0, 128)) {
    m_bridge.retain (m_bridge.context);
    try {
	if (!enabled) {
	    return;
	}
	const lwe_scene_audio_spec requested { sizeof (lwe_scene_audio_spec), LWE_SCENE_AUDIO_F32_NATIVE, 48000, 2,
					       512 };
	const auto status = m_bridge.open_paused (m_bridge.context, &requested, callback, this, &m_device, &m_spec);
	if (status == LWE_OK && !m_device) {
	    std::abort ();
	}
	if (status != LWE_OK) {
	    throw std::runtime_error ("managed audio open failed");
	}
	if (m_spec.struct_size != sizeof (m_spec) || m_spec.format != requested.format
	    || m_spec.sample_rate != requested.sample_rate || m_spec.channels != requested.channels
	    || m_spec.frames != requested.frames) {
	    throw std::runtime_error ("invalid managed audio obtained spec");
	}
    } catch (...) {
	close ();
	m_bridge.release (m_bridge.context);
	throw;
    }
}
ManagedAudioDriver::~ManagedAudioDriver () {
    close ();
    m_bridge.release (m_bridge.context);
}
void ManagedAudioDriver::start () {
    if (m_device && m_bridge.start (m_bridge.context, m_device) != LWE_OK) {
	// A failed start may already have invoked the callback: quiesce before unwind.
	close ();
	throw std::runtime_error ("managed audio start failed");
    }
}
void ManagedAudioDriver::close () noexcept {
    m_gain.store (0.0f, std::memory_order_relaxed);
    if (!m_device) {
	return;
    }
    // Never hold m_mutex while the service waits for the callback to return.
    if (m_bridge.close_and_quiesce (m_bridge.context, m_device) != LWE_OK) {
	std::abort ();
    }
    m_device = nullptr;
}
void ManagedAudioDriver::setSessionGain (float gain, bool muted) {
    m_gain.store (muted ? 0.0f : gain, std::memory_order_relaxed);
}
bool ManagedAudioDriver::isPlaybackAvailable () const { return m_device != nullptr; }
AVSampleFormat ManagedAudioDriver::getFormat () const { return AV_SAMPLE_FMT_FLT; }
int ManagedAudioDriver::getSampleRate () const { return static_cast<int> (m_spec.sample_rate); }
int ManagedAudioDriver::getChannels () const { return static_cast<int> (m_spec.channels); }
void ManagedAudioDriver::addStream (AudioStream& stream) {
    const std::lock_guard lock (m_mutex);
    m_streams.push_back (&stream);
}
void ManagedAudioDriver::removeStream (AudioStream& stream) noexcept {
    const std::lock_guard lock (m_mutex);
    std::erase (m_streams, &stream);
}
void ManagedAudioDriver::callback (void* userdata, float* destination, uint32_t frames) noexcept {
    auto& self = *static_cast<ManagedAudioDriver*> (userdata);
    // Spec is fixed before start, and remains live until close acknowledges quiescence.
    if (frames > self.m_spec.frames) {
	std::abort ();
    }
    const auto bytes = frames * self.m_spec.channels * sizeof (float);
    std::memset (destination, 0, bytes);
    const std::unique_lock lock (self.m_mutex, std::try_to_lock);
    if (!lock.owns_lock () || self.getAudioDetector ().anythingPlaying ()) {
	return;
    }
    const float gain = self.m_gain.load (std::memory_order_relaxed);
    for (auto* stream : self.m_streams) {
	stream->mix (reinterpret_cast<uint8_t*> (destination), bytes, gain == 0 ? 0 : self.m_volume);
    }
    for (uint32_t i = 0; i < frames * self.m_spec.channels; ++i) {
	destination[i] *= gain;
    }
}
}
