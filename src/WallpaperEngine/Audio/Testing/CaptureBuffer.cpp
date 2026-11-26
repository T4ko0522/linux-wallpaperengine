// Standalone PulseAudio boundary test; link with the recorder, PlaybackRecorder,
// Log, kissfft and libpulse. No server or audio device is used.
#include "WallpaperEngine/Audio/Drivers/Recorders/PulseAudioPlaybackRecorder.h"

#include <pulse/pulseaudio.h>

#include <cassert>
#include <deque>
#include <vector>

namespace {
pa_buffer_attr requested {};
pa_stream_request_cb_t readCallback = nullptr;
void* readData = nullptr;
struct Fragment {
    std::vector<uint8_t> samples;
    bool hole = false;
};
std::deque<Fragment> fragments;
bool notifyRead = false;
bool continuousEvents = false;
bool failReadable = false;
bool emptyPeek = false;
bool failPeek = false;
bool failDrop = false;
bool appendOnDrop = false;
int iterations = 0;
int peeks = 0;
int drops = 0;
int streamToken;
auto* const fakeStream = reinterpret_cast<pa_stream*> (&streamToken);
}

extern "C" {
int pa_context_connect (pa_context*, const char*, pa_context_flags_t, const pa_spawn_api*) { return 0; }
pa_context_state_t pa_context_get_state (const pa_context*) { return PA_CONTEXT_READY; }
pa_operation* pa_context_subscribe (pa_context*, pa_subscription_mask_t, pa_context_success_cb_t, void*) {
    return nullptr;
}
pa_operation* pa_context_get_server_info (pa_context* context, pa_server_info_cb_t callback, void* data) {
    pa_server_info info {};
    info.default_sink_name = "test";
    callback (context, &info, data);
    return nullptr;
}
int pa_mainloop_iterate (pa_mainloop*, int block, int*) {
    assert (block == 0);
    ++iterations;
    if (notifyRead) {
	notifyRead = false;
	readCallback (fakeStream, 1, readData);
    }
    return continuousEvents ? 1 : 0;
}
size_t pa_stream_readable_size (const pa_stream*) {
    if (failReadable) {
	return static_cast<size_t> (-1);
    }
    size_t size = 0;
    for (const auto& fragment : fragments) {
	size += fragment.samples.size ();
    }
    return size;
}
int pa_stream_peek (pa_stream*, const void** data, size_t* size) {
    ++peeks;
    if (failPeek) {
	return -1;
    }
    *size = fragments.empty () || emptyPeek ? 0 : fragments.front ().samples.size ();
    *data = fragments.empty () || fragments.front ().hole ? nullptr : fragments.front ().samples.data ();
    return 0;
}
int pa_stream_drop (pa_stream*) {
    ++drops;
    if (failDrop) {
	return -1;
    }
    fragments.pop_front ();
    if (appendOnDrop) {
	fragments.push_back ({ std::vector<uint8_t> (882, 128) });
    }
    return 0;
}
pa_stream* pa_stream_new (pa_context*, const char*, const pa_sample_spec* spec, const pa_channel_map*) {
    assert (spec->format == PA_SAMPLE_U8 && spec->rate == 44100 && spec->channels == 2);
    return fakeStream;
}
void pa_stream_set_read_callback (pa_stream*, pa_stream_request_cb_t callback, void* data) {
    readCallback = callback;
    readData = data;
}
int pa_stream_connect_record (pa_stream*, const char*, const pa_buffer_attr* attributes, pa_stream_flags_t) {
    requested = *attributes;
    return 0;
}
pa_stream_state_t pa_stream_get_state (const pa_stream*) { return PA_STREAM_READY; }
const char* pa_stream_get_device_name (const pa_stream*) { return "test.monitor"; }
int pa_stream_disconnect (pa_stream*) { return 0; }
void pa_stream_unref (pa_stream*) { }
}

int main () {
    using WallpaperEngine::Audio::Drivers::Recorders::PulseAudioPlaybackRecorder;
    PulseAudioPlaybackRecorder recorder;
    recorder.update ();
    assert (recorder.isCapturing ());
    // 44100 Hz, stereo unsigned 8-bit: 882 bytes/10 ms, 66150 bytes/750 ms.
    assert (requested.fragsize == 882);
    assert (requested.maxlength == 66150);

    // One notification must consume every fragment already queued, including holes.
    fragments = { { std::vector<uint8_t> (882, 128) },
		  { std::vector<uint8_t> (882), true },
		  { std::vector<uint8_t> (4096, 192) } };
    notifyRead = true;
    recorder.update ();
    assert (fragments.empty ());
    assert (drops == 3);

    // Newly arriving data must not turn a callback into an unbounded drain.
    fragments = { { std::vector<uint8_t> (882, 128) } };
    appendOnDrop = true;
    notifyRead = true;
    recorder.update ();
    assert (fragments.size () == 1);
    assert (drops == 4);
    appendOnDrop = false;

    // Failed peeks cannot be dropped; a failed drop must terminate the drain.
    failPeek = true;
    notifyRead = true;
    recorder.update ();
    assert (drops == 4);
    failPeek = false;
    failDrop = true;
    const auto peeksBefore = peeks;
    notifyRead = true;
    recorder.update ();
    assert (peeks == peeksBefore + 1);
    assert (drops == 5);
    failDrop = false;
    failReadable = true;
    notifyRead = true;
    recorder.update ();
    assert (peeks == peeksBefore + 1);
    assert (drops == 5);
    failReadable = false;
    emptyPeek = true;
    notifyRead = true;
    recorder.update ();
    assert (drops == 5);
    emptyPeek = false;
    fragments.clear ();

    // A hole is unsigned-8-bit silence, and must replace older PCM in the FFT window.
    {
	PulseAudioPlaybackRecorder silenceRecorder;
	silenceRecorder.update ();
	std::vector<uint8_t> tone (4096);
	for (size_t i = 0; i < tone.size (); ++i) {
	    tone[i] = (i / 2) % 16 < 8 ? 255 : 0;
	}
	fragments = { { std::move (tone) }, { std::vector<uint8_t> (4096), true } };
	notifyRead = true;
	silenceRecorder.update ();
	silenceRecorder.update ();
	for (float band :
	     silenceRecorder.spectrum (WallpaperEngine::Audio::Drivers::Recorders::AudioChannel::Average).audio64) {
	    assert (band == 0.0f);
	}
    }

    // A busy server still gets at most 32 nonblocking iterations per update.
    continuousEvents = true;
    iterations = 0;
    recorder.update ();
    assert (iterations == 32);
}
