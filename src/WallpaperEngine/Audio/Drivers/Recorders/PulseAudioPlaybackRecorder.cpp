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

	const pa_sample_spec spec { PA_SAMPLE_U8, 44100, 1 };
	stream.reset (pa_stream_new (context.get (), "output monitor", &spec, nullptr));
	if (!stream) {
	    return false;
	}
	monitorName = std::move (monitor);
	pa_stream_set_read_callback (stream.get (), onRead, this);
	pa_buffer_attr attributes {};
	attributes.fragsize = pa_bytes_per_second (&spec) / 10;
	attributes.maxlength = attributes.fragsize + pa_bytes_per_second (&spec) * 750 / 100;
	if (pa_stream_connect_record (stream.get (), monitorName.c_str (), &attributes, PA_STREAM_ADJUST_LATENCY) < 0) {
	    stream.reset ();
	    return false;
	}
	return true;
    }

    static void onRead (pa_stream* stream, size_t, void* userdata) noexcept {
	auto& capture = *static_cast<Capture*> (userdata);
	const void* buffer = nullptr;
	size_t size = 0;
	if (pa_stream_peek (stream, &buffer, &size) < 0 || size == 0) {
	    return;
	}
	if (buffer) {
	    auto* data = static_cast<const uint8_t*> (buffer);
	    while (size > 0) {
		const size_t count = std::min (size, waveBufferSize - capture.writePosition);
		std::memcpy (capture.pending.data () + capture.writePosition, data, count);
		capture.writePosition += count;
		data += count;
		size -= count;
		if (capture.writePosition == waveBufferSize) {
		    capture.audio.swap (capture.pending);
		    capture.frameReady = true;
		    capture.writePosition = 0;
		}
	    }
	}
	pa_stream_drop (stream);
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

    std::array<uint8_t, waveBufferSize> audio {};
    std::array<uint8_t, waveBufferSize> pending {};
    size_t writePosition = 0;
    bool frameReady = false;
};

PulseAudioPlaybackRecorder::PulseAudioPlaybackRecorder () : m_capture (std::make_unique<Capture> ()) { }

PulseAudioPlaybackRecorder::~PulseAudioPlaybackRecorder () = default;

bool PulseAudioPlaybackRecorder::isCapturing () const { return this->m_capture->isCapturing (); }

void PulseAudioPlaybackRecorder::update () {
    this->m_capture->update ();

    if (!this->isCapturing ()) {
	std::ranges::fill (this->m_FFTdestination64, 0.0f);
	std::ranges::fill (this->m_FFTdestination32, 0.0f);
	std::ranges::fill (this->m_FFTdestination16, 0.0f);
    }
    // interpolate current values to the destination
    for (int i = 0; i < 64; i++) {
	this->audio64[i] = moveTowards (this->audio64[i], this->m_FFTdestination64[i], 0.3f);
	if (i >= 32) {
	    continue;
	}
	this->audio32[i] = moveTowards (this->audio32[i], this->m_FFTdestination32[i], 0.3f);
	if (i >= 16) {
	    continue;
	}
	this->audio16[i] = moveTowards (this->audio16[i], this->m_FFTdestination16[i], 0.3f);
    }

    if (!this->m_capture->frameReady) {
	return;
    }

    this->m_capture->frameReady = false;

    // convert audio data to deltas so the fft library can properly handle it
    std::array<float, waveBufferSize> samples;
    for (size_t i = 0; i < waveBufferSize; ++i) {
	samples[i] = (this->m_capture->audio[i] - 128) / 128.0f;
    }
    std::array<kiss_fft_cpx, waveBufferSize / 2 + 1> frequencies;
    kiss_fftr (this->m_capture->fft.get (), samples.data (), frequencies.data ());

    // now reduce to the different bands
    // use just one for loop to produce all 3
    for (int band = 0; band < 64; band++) {
	int index = band * 2;
	float f1 = frequencies[index].r;
	float f2 = frequencies[index].i;
	f2 = f1 * f1 + f2 * f2; // magnitude
	f1 = 0.0f;

	if (f2 > 0.0f) {
	    f1 = 0.35f * log10 (f2);
	}

	this->m_FFTdestination64[band]
	    = fmin (1.0f, f1 * static_cast<float> (2.0f - pow (M_E, (1.0f - band / 63.0f) * 1.0f - 0.5f)));
	this->m_FFTdestination32[band >> 1]
	    = fmin (1.0f, f1 * static_cast<float> (2.0f - pow (M_E, (1.0f - band / 31.0f) * 1.0f - 0.5f)));
	this->m_FFTdestination16[band >> 2]
	    = fmin (1.0f, f1 * static_cast<float> (2.0f - pow (M_E, (1.0f - band / 15.0f) * 1.0f - 0.5f)));
    }
}

} // namespace WallpaperEngine::Audio::Drivers::Recorders
