#include "PulseAudioPlaybackRecorder.h"
#include "kiss_fftr.h"

#include <algorithm>
#include <array>
#include <chrono>
#include <cmath>
#include <cstring>
#include <pulse/pulseaudio.h>
#include <string>

namespace WallpaperEngine::Audio::Drivers::Recorders {
namespace {
    using Clock = std::chrono::steady_clock;
    using namespace std::chrono_literals;

    constexpr size_t waveBufferSize = 1024;
    constexpr uint8_t channels = 2;
    constexpr size_t captureBufferSize = waveBufferSize * channels;
    constexpr auto connectTimeout = 2s;
    constexpr auto retryInterval = 1s;
    constexpr int maxEventsPerUpdate = 32;

    float moveTowards (float current, float target, float maxDelta) {
	return current + std::clamp (target - current, -maxDelta, maxDelta);
    }

    void releaseStream (pa_stream* stream) noexcept {
	pa_stream_set_read_callback (stream, nullptr, nullptr);
	pa_stream_disconnect (stream);
	pa_stream_unref (stream);
    }

    void releaseQuery (pa_operation* operation) noexcept {
	if (pa_operation_get_state (operation) == PA_OPERATION_RUNNING) {
	    pa_operation_cancel (operation);
	}
	pa_operation_unref (operation);
    }
}

struct PulseAudioPlaybackRecorder::Capture {
    ~Capture () { disconnect (); }

    void disconnect () noexcept {
	query.reset ();
	stream.reset ();
	if (context) {
	    pa_context_set_subscribe_callback (context.get (), nullptr, nullptr);
	    pa_context_disconnect (context.get ());
	    context.reset ();
	}
	monitorName.clear ();
	writePosition = 0;
	frameReady = false;
	monitorChanged = true;
	subscribed = false;
    }

    [[nodiscard]] bool isCapturing () const { return stream && pa_stream_get_state (stream.get ()) == PA_STREAM_READY; }

    void update () {
	if (!loop || !fft) {
	    return;
	}

	const auto now = Clock::now ();
	if (!context && now >= nextConnection) {
	    nextConnection = now + retryInterval;
	    context.reset (pa_context_new (pa_mainloop_get_api (loop.get ()), "wallpaperengine-audioprocessing"));
	    if (!context || pa_context_connect (context.get (), nullptr, PA_CONTEXT_NOFLAGS, nullptr) < 0) {
		disconnect ();
		return;
	    }
	    connectionStarted = now;
	}
	if (!context) {
	    return;
	}

	for (int event = 0; event < maxEventsPerUpdate && pa_mainloop_iterate (loop.get (), 0, nullptr) > 0; ++event) {
	}

	const auto state = pa_context_get_state (context.get ());
	if (state != PA_CONTEXT_READY) {
	    if (!PA_CONTEXT_IS_GOOD (state) || now - connectionStarted >= connectTimeout) {
		disconnect ();
		nextConnection = now + retryInterval;
	    }
	    return;
	}

	if (!subscribed) {
	    pa_context_set_subscribe_callback (context.get (), onSubscription, this);
	    if (auto* operation = pa_context_subscribe (
		    context.get (),
		    static_cast<pa_subscription_mask_t> (PA_SUBSCRIPTION_MASK_SINK | PA_SUBSCRIPTION_MASK_SOURCE),
		    nullptr, nullptr
		)) {
		pa_operation_unref (operation);
		subscribed = true;
	    }
	}

	if (query && pa_operation_get_state (query.get ()) != PA_OPERATION_RUNNING) {
	    query.reset ();
	} else if (query && now - queryStarted >= connectTimeout) {
	    disconnect ();
	    nextConnection = now + retryInterval;
	    return;
	}

	if (stream && !PA_STREAM_IS_GOOD (pa_stream_get_state (stream.get ()))) {
	    stream.reset ();
	    writePosition = 0;
	    frameReady = false;
	    monitorChanged = true;
	}

	if (monitorChanged && !query && now >= nextMonitorQuery) {
	    query.reset (pa_context_get_server_info (context.get (), onServerInfo, this));
	    queryStarted = now;
	    nextMonitorQuery = now + retryInterval;
	    monitorChanged = !query;
	}
    }

    static void onSubscription (pa_context*, pa_subscription_event_type_t, uint32_t, void* userdata) noexcept {
	static_cast<Capture*> (userdata)->monitorChanged = true;
    }

    static void onServerInfo (pa_context*, const pa_server_info* info, void* userdata) noexcept {
	auto& capture = *static_cast<Capture*> (userdata);
	try {
	    if (!info || !info->default_sink_name || !capture.selectMonitor (info->default_sink_name)) {
		capture.monitorChanged = true;
	    }
	} catch (...) {
	    capture.monitorChanged = true;
	}
    }

    bool selectMonitor (const char* sink) {
	std::string monitor = std::string (sink) + ".monitor";
	if (stream) {
	    const auto state = pa_stream_get_state (stream.get ());
	    const char* device = state == PA_STREAM_READY ? pa_stream_get_device_name (stream.get ()) : nullptr;
	    if ((device && monitor == device) || (state == PA_STREAM_CREATING && monitor == monitorName)) {
		return true;
	    }
	    stream.reset ();
	    writePosition = 0;
	    frameReady = false;
	}

	const pa_sample_spec spec { PA_SAMPLE_U8, 44100, channels };
	stream.reset (pa_stream_new (context.get (), "output monitor", &spec, nullptr));
	if (!stream) {
	    return false;
	}
	monitorName = std::move (monitor);
	pa_stream_set_read_callback (stream.get (), onRead, this);
	pa_buffer_attr attributes {};
	attributes.fragsize = pa_usec_to_bytes (10 * PA_USEC_PER_MSEC, &spec);
	attributes.maxlength = pa_usec_to_bytes (750 * PA_USEC_PER_MSEC, &spec);
	if (pa_stream_connect_record (stream.get (), monitorName.c_str (), &attributes, PA_STREAM_ADJUST_LATENCY) < 0) {
	    stream.reset ();
	    return false;
	}
	return true;
    }

    static void onRead (pa_stream* stream, size_t, void* userdata) noexcept {
	auto& capture = *static_cast<Capture*> (userdata);
	// Snapshot the queued byte count so newly arriving audio cannot keep this
	// nonblocking callback running indefinitely. Only the newest complete FFT
	// window is retained while draining the backlog.
	size_t remaining = pa_stream_readable_size (stream);
	if (remaining == static_cast<size_t> (-1)) {
	    return;
	}
	while (remaining > 0) {
	    const void* buffer = nullptr;
	    size_t size = 0;
	    if (pa_stream_peek (stream, &buffer, &size) < 0 || size == 0) {
		return;
	    }
	    const size_t consumed = size;
	    auto* data = static_cast<const uint8_t*> (buffer);
	    while (size > 0) {
		const size_t count = std::min (size, captureBufferSize - capture.writePosition);
		if (data) {
		    std::memcpy (capture.pending.data () + capture.writePosition, data, count);
		    data += count;
		} else {
		    // PulseAudio holes contain silence; PA_SAMPLE_U8 is centered at 128.
		    std::memset (capture.pending.data () + capture.writePosition, 128, count);
		}
		capture.writePosition += count;
		size -= count;
		if (capture.writePosition == captureBufferSize) {
		    capture.audio.swap (capture.pending);
		    capture.frameReady = true;
		    capture.writePosition = 0;
		}
	    }
	    if (pa_stream_drop (stream) < 0) {
		return;
	    }
	    remaining -= std::min (remaining, consumed);
	}
    }

    std::unique_ptr<kiss_fftr_state, decltype (&free)> fft { kiss_fftr_alloc (waveBufferSize, 0, nullptr, nullptr),
							     free };
    std::unique_ptr<pa_mainloop, decltype (&pa_mainloop_free)> loop { pa_mainloop_new (), pa_mainloop_free };
    std::unique_ptr<pa_context, decltype (&pa_context_unref)> context { nullptr, pa_context_unref };
    std::unique_ptr<pa_stream, decltype (&releaseStream)> stream { nullptr, releaseStream };
    std::unique_ptr<pa_operation, decltype (&releaseQuery)> query { nullptr, releaseQuery };
    Clock::time_point connectionStarted {};
    Clock::time_point nextConnection {};
    Clock::time_point queryStarted {};
    Clock::time_point nextMonitorQuery {};
    bool subscribed = false;
    bool monitorChanged = true;
    std::string monitorName;

    std::array<uint8_t, captureBufferSize> audio {};
    std::array<uint8_t, captureBufferSize> pending {};
    size_t writePosition = 0;
    bool frameReady = false;
};

PulseAudioPlaybackRecorder::PulseAudioPlaybackRecorder () : m_capture (std::make_unique<Capture> ()) { }

PulseAudioPlaybackRecorder::~PulseAudioPlaybackRecorder () = default;

bool PulseAudioPlaybackRecorder::isCapturing () const { return this->m_capture->isCapturing (); }

void PulseAudioPlaybackRecorder::update () {
    this->m_capture->update ();

    if (!this->isCapturing ()) {
	m_destinations = {};
    }
    const auto smooth = [] (Spectrum current, const Spectrum& target) {
	const auto step = [] (float value, float destination) { return moveTowards (value, destination, 0.3f); };
	std::ranges::transform (current.audio16, target.audio16, current.audio16.begin (), step);
	std::ranges::transform (current.audio32, target.audio32, current.audio32.begin (), step);
	std::ranges::transform (current.audio64, target.audio64, current.audio64.begin (), step);
	return current;
    };
    this->setBands (
	smooth (this->spectrum (AudioChannel::Left), m_destinations[0]),
	smooth (this->spectrum (AudioChannel::Right), m_destinations[1])
    );

    if (!this->m_capture->frameReady) {
	return;
    }

    this->m_capture->frameReady = false;

    // Analyze each channel before averaging. Downmixing PCM can cancel
    // opposite-phase channels even when both contain a strong spectrum.
    std::array<float, waveBufferSize> samples;
    std::array<kiss_fft_cpx, waveBufferSize / 2 + 1> frequencies;
    for (size_t channel = 0; channel < channels; ++channel) {
	for (size_t i = 0; i < waveBufferSize; ++i) {
	    samples[i] = (this->m_capture->audio[i * channels + channel] - 128) / 128.0f;
	}
	kiss_fftr (this->m_capture->fft.get (), samples.data (), frequencies.data ());
	auto& destination = m_destinations[channel];
	for (int band = 0; band < 64; ++band) {
	    const auto frequency = frequencies[band * 2];
	    const float power = frequency.r * frequency.r + frequency.i * frequency.i;
	    const float level = power > 0.0f ? 0.35f * log10 (power) : 0.0f;
	    const auto weighted = [band, level] (float scale) {
		const float weight = static_cast<float> (2.0f - pow (M_E, (1.0f - band / scale) - 0.5f));
		return std::fmin (1.0f, level * weight);
	    };
	    destination.audio64[band] = weighted (63.0f);
	    destination.audio32[band >> 1] = weighted (31.0f);
	    destination.audio16[band >> 2] = weighted (15.0f);
	}
    }
}

} // namespace WallpaperEngine::Audio::Drivers::Recorders
