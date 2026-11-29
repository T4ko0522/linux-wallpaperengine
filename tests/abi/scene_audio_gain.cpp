#include "wallpaperengine/scene.h"
#include <GL/glew.h>
#include <GLFW/glfw3.h>
#include <SDL.h>
#include <nlohmann/json.hpp>
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
}
#include <atomic>
#include <cassert>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <dlfcn.h>
#include <memory>
#include <string>
#include <thread>
#include <unistd.h>
#include <vector>

namespace {
using Clock = std::chrono::steady_clock;
struct Packet {
    int64_t ns;
    int frames;
    float peak;
    bool forwarded;
};
struct Observation {
    std::vector<Packet> packets;
    bool singleCallback = false;
    bool permitCallback = false;
    SDL_AudioSpec spec {};
    SDL_AudioCallback callback;
    void* userdata;
    SDL_AudioDeviceID device = 0;
    std::atomic<unsigned> calls { 0 };
    std::atomic<float> peak { 0 };
    std::atomic<unsigned> audible { 0 };
};
std::vector<std::unique_ptr<Observation>> recordings;
std::atomic<unsigned> inputs { 0 };
unsigned failedInputs = 0;
int failAudio = 0;
std::atomic<bool> holdDecoder { false };
std::atomic<bool> decoderHeld { false };
std::atomic<unsigned> endOfInputs { 0 };
std::atomic<bool> trackPcm { false };
std::atomic<int64_t> decodedFrames { 0 }, consumedFrames { 0 };
void observe (void* data, Uint8* output, int length) {
    const auto started = Clock::now ();
    auto& o = *static_cast<Observation*> (data);
    assert (length == static_cast<int> (o.spec.size));
    const bool forwarded = (!o.singleCallback && !decoderHeld) || o.permitCallback;
    o.permitCallback = false;
    if (forwarded) {
	o.callback (o.userdata, output, length);
    } else {
	std::memset (output, 0, length);
    }
    float peak = 0;
    for (int i = 0; i < length / 4; ++i) {
	peak = std::max (peak, std::abs (reinterpret_cast<float*> (output)[i]));
    }
    o.packets.push_back (
	{ std::chrono::duration_cast<std::chrono::nanoseconds> (started.time_since_epoch ()).count (), length / 8, peak,
	  forwarded }
    );
    o.peak = peak;
    if (peak > 0) {
	++o.audible;
    }
    ++o.calls;
}
void ok (lwe_status status) {
    if (status != LWE_OK) {
	char error[1024];
	lwe_scene_error (error, sizeof (error));
	std::fprintf (stderr, "%s\n", error);
    }
    assert (status == LWE_OK);
}
float sample (Observation& o) {
    auto before = o.calls.load ();
    for (int i = 0; i < 600 && o.calls < before + 4; ++i) {
	SDL_Delay (5);
    }
    assert (o.calls >= before + 4);
    return o.peak;
}
// Pause at the SDL boundary so the first callback after the owner-thread
// setter is unambiguous. This tests callback granularity, not sink latency.
void firstPacketGain (lwe_scene* scene, Observation& o, float gain, int mute, float expected) {
    SDL_PauseAudioDevice (o.device, 1);
    o.singleCallback = true;
    o.permitCallback = true;
    const auto index = o.packets.size ();
    ok (lwe_scene_set_audio_gain (scene, 42, gain, mute));
    const auto updated = Clock::now ();
    SDL_PauseAudioDevice (o.device, 0);
    for (int i = 0; i < 3000 && o.calls <= index; ++i) {
	SDL_Delay (1);
    }
    SDL_PauseAudioDevice (o.device, 1);
    assert (o.packets.size () > index);
    const auto packet = o.packets[index];
    assert (packet.forwarded);
    assert (std::abs (packet.peak - expected) < 0.001f);
    const auto updateNs = std::chrono::duration_cast<std::chrono::nanoseconds> (updated.time_since_epoch ()).count ();
    std::printf (
	"gain-first gain=%f mute=%d index=%zu update_ns=%lld callback_ns=%lld delay_ms=%.6f peak=%f\n", gain, mute,
	index, static_cast<long long> (updateNs), static_cast<long long> (packet.ns), (packet.ns - updateNs) / 1e6,
	packet.peak
    );
    // Keep paused between controlled packets; normal cadence is measured outside this fixture.
}
lwe_string text (const std::string& s) { return { s.data (), s.size () }; }
GLuint compile (GLenum type, const std::string& source) {
    GLuint shader = glCreateShader (type);
    const char* ptr = source.c_str ();
    glShaderSource (shader, 1, &ptr, nullptr);
    glCompileShader (shader);
    GLint success = 0;
    glGetShaderiv (shader, GL_COMPILE_STATUS, &success);
    if (!success) {
	char info[4096] {};
	glGetShaderInfoLog (shader, sizeof (info), nullptr, info);
	throw std::runtime_error (info);
    }
    return shader;
}
std::string gpuReflection (GLuint program) {
    auto result = nlohmann::json::array ();
    for (bool uniform : { true, false }) {
	GLint count = 0, maxLength = 0;
	glGetProgramiv (program, uniform ? GL_ACTIVE_UNIFORMS : GL_ACTIVE_ATTRIBUTES, &count);
	glGetProgramiv (program, uniform ? GL_ACTIVE_UNIFORM_MAX_LENGTH : GL_ACTIVE_ATTRIBUTE_MAX_LENGTH, &maxLength);
	std::vector<char> name (std::max (maxLength, 1));
	for (GLint i = 0; i < count; ++i) {
	    GLsizei length = 0;
	    GLint size = 0;
	    GLenum type = 0;
	    if (uniform) {
		glGetActiveUniform (program, i, name.size (), &length, &size, &type, name.data ());
	    } else {
		glGetActiveAttrib (program, i, name.size (), &length, &size, &type, name.data ());
	    }
	    GLint location
		= uniform ? glGetUniformLocation (program, name.data ()) : glGetAttribLocation (program, name.data ());
	    result.push_back (
		{ { "storage", uniform ? "uniform" : "attribute" },
		  { "name", std::string (name.data (), length) },
		  { "gl_type", type },
		  { "array_size", size },
		  { "location", location } }
	    );
	}
    }
    return result.dump ();
}
std::vector<GLuint> programs;
lwe_scene_program_set* prepareAudioPlan (lwe_scene_plan* plan) {
    uint32_t count = 0;
    ok (lwe_scene_plan_count (plan, &count));
    std::vector<std::string> passes (count), variants (count), conversions (count), reflections (count);
    std::vector<lwe_completed_program> records (count);
    for (uint32_t i = 0; i < count; ++i) {
	size_t size = 0;
	ok (lwe_scene_plan_copy_variant (plan, i, nullptr, 0, &size));
	std::vector<char> json (size);
	ok (lwe_scene_plan_copy_variant (plan, i, json.data (), json.size (), &size));
	auto v = nlohmann::json::parse (json.data ());
	passes[i] = v.at ("pass_id");
	variants[i] = v.at ("variant_id");
	lwe_shader_conversion* conversion = nullptr;
	ok (lwe_scene_plan_convert (plan, i, &conversion));
	ok (lwe_shader_conversion_copy (conversion, nullptr, 0, &size));
	json.resize (size);
	ok (lwe_shader_conversion_copy (conversion, json.data (), size, &size));
	conversions[i] = json.data ();
	ok (lwe_shader_conversion_destroy (&conversion));
	auto c = nlohmann::json::parse (conversions[i]);
	auto vs = compile (GL_VERTEX_SHADER, c.at ("vertex")), fs = compile (GL_FRAGMENT_SHADER, c.at ("fragment"));
	auto program = glCreateProgram ();
	glAttachShader (program, vs);
	glAttachShader (program, fs);
	glLinkProgram (program);
	GLint linked = 0;
	glGetProgramiv (program, GL_LINK_STATUS, &linked);
	assert (linked);
	glDetachShader (program, vs);
	glDetachShader (program, fs);
	glDeleteShader (vs);
	glDeleteShader (fs);
	programs.push_back (program);
	reflections[i] = gpuReflection (program);
	records[i] = {
	    sizeof (lwe_completed_program), program, 42, 1, text (passes[i]), text (variants[i]), text (conversions[i]),
	    text (reflections[i])
	};
    }
    glFinish ();
    lwe_scene_program_set* result = nullptr;
    ok (lwe_scene_program_set_prepare (plan, 1, records.data (), count, &result));
    return result;
}
void* resolve (void*, const char* name) { return reinterpret_cast<void*> (glfwGetProcAddress (name)); }
}
// This fixture is 48 kHz PCM: decoded frames and float-stereo mix bytes
// provide a boundary-only lower bound on the queued PCM before gating.
extern "C" int avcodec_receive_frame (AVCodecContext* context, AVFrame* frame) {
    static auto receive
	= reinterpret_cast<decltype (&avcodec_receive_frame)> (dlsym (RTLD_NEXT, "avcodec_receive_frame"));
    const int result = receive (context, frame);
    if (result == 0 && trackPcm) {
	assert (frame->sample_rate == 48000);
	decodedFrames += frame->nb_samples;
    }
    return result;
}
extern "C" void SDL_MixAudioFormat (Uint8* dst, const Uint8* src, SDL_AudioFormat format, Uint32 length, int volume) {
    static auto mix = reinterpret_cast<decltype (&SDL_MixAudioFormat)> (dlsym (RTLD_NEXT, "SDL_MixAudioFormat"));
    mix (dst, src, format, length, volume);
    if (trackPcm) {
	assert (format == AUDIO_F32SYS && length % 8 == 0);
	consumedFrames += length / 8;
    }
}
// Gate the external demux boundary after PCM has been queued. AudioStream
// calls this without its PCM mutex: callbacks can consume the queued fixture
// while the worker is held here, removing try_lock contention from gain checks.
extern "C" int av_read_frame (AVFormatContext* context, AVPacket* packet) {
    static auto read = reinterpret_cast<decltype (&av_read_frame)> (dlsym (RTLD_NEXT, "av_read_frame"));
    if (holdDecoder && decodedFrames - consumedFrames >= 8192) {
	decoderHeld = true;
	while (holdDecoder) {
	    SDL_Delay (1);
	}
	decoderHeld = false;
    }
    const int result = read (context, packet);
    if (result == AVERROR_EOF) {
	++endOfInputs;
    }
    return result;
}
extern "C" int SDL_InitSubSystem (Uint32 flags) {
    static auto init = reinterpret_cast<decltype (&SDL_InitSubSystem)> (dlsym (RTLD_NEXT, "SDL_InitSubSystem"));
    if (failAudio == 1 && (flags & SDL_INIT_AUDIO)) {
	return SDL_SetError ("injected audio init failure");
    }
    return init (flags);
}
extern "C" SDL_AudioDeviceID SDL_OpenAudioDevice (
    const char* device, int capture, const SDL_AudioSpec* desired, SDL_AudioSpec* obtained, int changes
) {
    static auto open = reinterpret_cast<decltype (&SDL_OpenAudioDevice)> (dlsym (RTLD_NEXT, "SDL_OpenAudioDevice"));
    if (failAudio == 2) {
	SDL_SetError ("injected audio open failure");
	return 0;
    }
    auto observation = std::make_unique<Observation> ();
    observation->packets.reserve (8192);
    observation->callback = desired->callback;
    observation->userdata = desired->userdata;
    auto spec = *desired;
    spec.callback = observe;
    spec.userdata = observation.get ();
    auto id = open (device, capture, &spec, obtained, changes);
    assert (id);
    assert (changes == 0);
    assert (desired->freq == 48000 && desired->format == AUDIO_F32SYS && desired->channels == 2);
    assert (obtained->freq == 48000 && obtained->format == AUDIO_F32SYS && obtained->channels == 2);
    assert (obtained->samples == desired->samples && obtained->size == desired->samples * 8u);
    observation->spec = *obtained;
    std::printf (
	"spec requested=%u obtained=%u freq=%d format=%u channels=%u size=%u\n", desired->samples, obtained->samples,
	obtained->freq, obtained->format, obtained->channels, obtained->size
    );
    observation->device = id;
    recordings.push_back (std::move (observation));
    return id;
}
extern "C" void SDL_CloseAudioDevice (SDL_AudioDeviceID device) {
    static auto closeDevice
	= reinterpret_cast<decltype (&SDL_CloseAudioDevice)> (dlsym (RTLD_NEXT, "SDL_CloseAudioDevice"));
    closeDevice (device);
    for (auto& o : recordings) {
	if (o->device == device) {
	    o->device = 0;
	}
    }
}
extern "C" int
avformat_open_input (AVFormatContext** context, const char* url, const AVInputFormat* format, AVDictionary** options) {
    static auto open = reinterpret_cast<decltype (&avformat_open_input)> (dlsym (RTLD_NEXT, "avformat_open_input"));
    int status = open (context, url, format, options);
    if (status >= 0) {
	++inputs;
    } else {
	assert (inputs > 0);
	++failedInputs;
    }
    return status;
}
extern "C" void avformat_close_input (AVFormatContext** context) {
    static auto closeInput
	= reinterpret_cast<decltype (&avformat_close_input)> (dlsym (RTLD_NEXT, "avformat_close_input"));
    if (context && *context) {
	assert (inputs > 0);
	--inputs;
    }
    closeInput (context);
}
int main (int argc, char** argv) {
    assert (argc == 2);
    SDL_version version {};
    SDL_GetVersion (&version);
    const char* framesHint = SDL_getenv ("SDL_AUDIO_DEVICE_SAMPLE_FRAMES");
    std::printf (
	"SDL=%u.%u.%u SDL_AUDIO_DEVICE_SAMPLE_FRAMES=%s\n", version.major, version.minor, version.patch,
	framesHint ? framesHint : "unset"
    );
    assert (lwe_scene_set_audio_gain (nullptr, 1, 0.5f, 0) == LWE_INVALID_ARGUMENT);
    char sink[] = "/tmp/lwe-audio-gain.XXXXXX";
    int fd = mkstemp (sink);
    assert (fd >= 0);
    close (fd);
    SDL_setenv ("SDL_AUDIODRIVER", "disk", 1);
    SDL_setenv ("SDL_DISKAUDIOFILE", sink, 1);
    SDL_setenv ("SDL_AUDIO_DISK_OUTPUT_FILE", sink, 1);
    SDL_setenv ("SDL_AUDIO_DISK_TIMESCALE", "1", 1);
    glfwInitHint (GLFW_PLATFORM, GLFW_PLATFORM_X11);
    assert (glfwInit ());
    glfwWindowHint (GLFW_VISIBLE, GLFW_FALSE);
    glfwWindowHint (GLFW_CONTEXT_VERSION_MAJOR, 3);
    glfwWindowHint (GLFW_CONTEXT_VERSION_MINOR, 3);
    auto* window = glfwCreateWindow (160, 96, "audio gain", nullptr, nullptr);
    assert (window);
    glfwMakeContextCurrent (window);
    std::string root = argv[1], project = root + "/tests/abi/fixtures/sound",
		assets = root + "/tests/rewrite/fixtures/authored-size";
    lwe_scene_options options {};
    options.struct_size = sizeof (options);
    options.abi_version = LWE_SCENE_ABI_VERSION;
    options.generation = 42;
    options.project_directory = text (project);
    options.assets_directory = text (assets);
    options.width = 160;
    options.height = 96;
    options.audio_enabled = 1;
    options.volume = 64;
    options.get_proc_address = resolve;
    lwe_scene_plan_options po { sizeof (po), LWE_SCENE_PLAN_VERSION, 42, text (project), text (assets), nullptr, 0 };
    lwe_scene_plan* plan = nullptr;
    ok (lwe_scene_plan_create (&po, &plan));
    glewExperimental = GL_TRUE;
    assert (glewInit () == GLEW_OK);
    glGetError ();
    auto* set = prepareAudioPlan (plan);
    lwe_scene_attach_options ao { sizeof (ao), 1, options, 1, set };
    lwe_scene* scene = nullptr;
    // Both SDL failure paths must reject staged readiness and fully unwind.
    for (int failure : { 1, 2 }) {
	failAudio = failure;
	const auto opened = recordings.size ();
	assert (lwe_scene_attach (&plan, &ao, &scene) == LWE_FAILED);
	assert (!plan && !scene);
	char detail[1024];
	lwe_scene_error (detail, sizeof (detail));
	assert (std::strstr (detail, "audio output initialization failed"));
	assert (recordings.size () == opened && inputs == 0);
	assert (SDL_WasInit (SDL_INIT_AUDIO) == 0);
	ok (lwe_scene_program_set_destroy (&set));
	// Legacy synchronous creation still permits unavailable audio, but the
	// new playback setter must not pretend to apply gain to a missing device.
	ok (lwe_scene_create (&options, &scene));
	assert (lwe_scene_set_audio_gain (scene, 42, 1, 0) == LWE_FAILED);
	ok (lwe_scene_destroy (&scene));
	assert (inputs == 0 && SDL_WasInit (SDL_INIT_AUDIO) == 0);
	failAudio = 0;
	ok (lwe_scene_plan_create (&po, &plan));
	set = prepareAudioPlan (plan);
	ao.program_set = set;
	ok (lwe_scene_attach (&plan, &ao, &scene));
	assert (sample (*recordings.back ()) == 0);
	ok (lwe_scene_set_audio_gain (scene, 42, 1, 0));
	assert (sample (*recordings.back ()) > 0.01f);
	ok (lwe_scene_destroy (&scene));
	ok (lwe_scene_program_set_destroy (&set));
	assert (!recordings.back ()->device && inputs == 0 && SDL_WasInit (SDL_INIT_AUDIO) == 0);
	ok (lwe_scene_plan_create (&po, &plan));
	set = prepareAudioPlan (plan);
	ao.program_set = set;
    }
    trackPcm = true;
    ok (lwe_scene_attach (&plan, &ao, &scene));
    assert (!plan);
    ok (lwe_scene_program_set_destroy (&set));
    auto& recording = *recordings.back ();
    assert (recording.spec.samples == 512);
    assert (sample (recording) == 0);
    assert (recording.audible == 0);
    assert (consumedFrames > 0);
    ok (lwe_scene_set_audio_gain (scene, 42, 1, 0));
    const auto full = sample (recording);
    holdDecoder = true;
    for (int i = 0; i < 3000 && !decoderHeld; ++i) {
	SDL_Delay (1);
    }
    assert (decoderHeld);
    SDL_PauseAudioDevice (recording.device, 1);
    assert (decodedFrames - consumedFrames >= 5 * 512);
    for (float gain : { 0.0f, 0.5f, 1.0f }) {
	firstPacketGain (scene, recording, gain, 0, full * gain);
    }
    firstPacketGain (scene, recording, 1, 1, 0);
    firstPacketGain (scene, recording, 1, 0, full);
    holdDecoder = false;
    trackPcm = false;
    recording.singleCallback = false;
    SDL_PauseAudioDevice (recording.device, 0);
    assert (full > 0.01f);
    ok (lwe_scene_set_audio_gain (scene, 42, 0.5f, 0));
    const auto half = sample (recording);
    assert (std::abs (half / full - 0.5f) < 0.01f);
    ok (lwe_scene_set_audio_gain (scene, 42, 0, 0));
    assert (sample (recording) == 0);
    ok (lwe_scene_set_audio_gain (scene, 42, 0.5f, 1));
    assert (sample (recording) == 0);
    ok (lwe_scene_set_audio_gain (scene, 42, 1, 1));
    assert (sample (recording) == 0);
    ok (lwe_scene_set_audio_gain (scene, 42, 1, 0));
    assert (std::abs (sample (recording) / full - 1) < 0.01f);
    assert (lwe_scene_set_audio_gain (scene, 41, 0, 0) == LWE_STALE_GENERATION);
    for (float bad : { -1.0f, 1.1f, INFINITY, NAN }) {
	assert (lwe_scene_set_audio_gain (scene, 42, bad, 0) == LWE_INVALID_ARGUMENT);
    }
    assert (lwe_scene_set_audio_gain (scene, 42, 0, 2) == LWE_INVALID_ARGUMENT);
    std::thread wrong ([&] { assert (lwe_scene_set_audio_gain (scene, 42, 0, 0) == LWE_WRONG_THREAD); });
    wrong.join ();
    assert (std::abs (sample (recording) / full - 1) < 0.01f);
    // A second live session has independent gain/mute and device lifetime.
    lwe_scene* other = nullptr;
    ok (lwe_scene_create (&options, &other));
    auto& second = *recordings.back ();
    assert (sample (second) > 0.01f);
    ok (lwe_scene_set_audio_gain (other, 42, 0, 1));
    assert (sample (second) == 0);
    assert (std::abs (sample (recording) / full - 1) < 0.01f);
    ok (lwe_scene_set_audio_gain (scene, 42, 0, 0));
    ok (lwe_scene_set_audio_gain (other, 42, 1, 0));
    assert (sample (second) > 0.01f);
    assert (sample (recording) == 0);
    ok (lwe_scene_destroy (&other));
    assert (!second.device);
    ok (lwe_scene_stop (scene));
    const auto stoppedCalls = recording.calls.load ();
    SDL_Delay (120);
    assert (recording.calls == stoppedCalls && !recording.device);
    assert (lwe_scene_set_audio_gain (scene, 42, 0, 0) == LWE_STOPPED);
    ok (lwe_scene_destroy (&scene));
    const auto calls = recording.calls.load ();
    SDL_Delay (120);
    assert (recording.calls == calls);
    assert (!recording.device);
    // Synchronous create retains initial gain 1 and the original volume scaling.
    options.volume = 128;
    ok (lwe_scene_create (&options, &scene));
    auto& sync = *recordings.back ();
    assert (sync.spec.samples == 4096);
    const auto original = sample (sync);
    assert (std::abs (full / original - 0.5f) < 0.01f);
    ok (lwe_scene_destroy (&scene));
    assert (SDL_WasInit (SDL_INIT_AUDIO) == 0);
    assert (inputs == 0);
    // A one-shot sound finishes while muted; raising gain must not replay it.
    decodedFrames = 0;
    consumedFrames = 0;
    trackPcm = true;
    const auto endedBeforeOnce = endOfInputs.load ();
    project = root + "/tests/abi/fixtures/sound-once";
    po.project_directory = text (project);
    ok (lwe_scene_plan_create (&po, &plan));
    set = prepareAudioPlan (plan);
    ao.program_set = set;
    ok (lwe_scene_attach (&plan, &ao, &scene));
    ok (lwe_scene_program_set_destroy (&set));
    auto& once = *recordings.back ();
    ok (lwe_scene_set_audio_gain (scene, 42, 1, 1));
    for (int i = 0; i < 3000 && endOfInputs == endedBeforeOnce; ++i) {
	SDL_Delay (1);
    }
    assert (endOfInputs > endedBeforeOnce);
    assert (sample (once) == 0);
    assert (decodedFrames == 960 && consumedFrames == 960);
    ok (lwe_scene_set_audio_gain (scene, 42, 1, 0));
    assert (sample (once) == 0);
    assert (once.audible == 0);
    ok (lwe_scene_destroy (&scene));
    trackPcm = false;
    // Failure after acquiring audio resources closes the callback/device.
    project = root + "/tests/abi/fixtures/broken-sound";
    options.project_directory = text (project);
    assets = root + "/tests/abi/fixtures/sound";
    options.assets_directory = text (assets);
    const auto openedBeforeFailure = recordings.size ();
    assert (lwe_scene_create (&options, &scene) == LWE_FAILED);
    assert (recordings.size () == openedBeforeFailure + 1);
    assert (failedInputs == 1);
    assert (!scene);
    for (auto& o : recordings) {
	assert (!o->device);
    }
    assert (SDL_WasInit (SDL_INIT_AUDIO) == 0);
    assert (inputs == 0);
    project = root + "/tests/abi/fixtures/sound";
    options.project_directory = text (project);
    ok (lwe_scene_create (&options, &scene));
    assert (sample (*recordings.back ()) > 0.01f);
    ok (lwe_scene_destroy (&scene));
    std::vector<unsigned> stopped;
    for (auto& o : recordings) {
	assert (!o->device);
	stopped.push_back (o->calls);
    }
    SDL_Delay (120);
    for (size_t i = 0; i < recordings.size (); ++i) {
	assert (recordings[i]->calls == stopped[i]);
    }
    assert (SDL_WasInit (SDL_INIT_AUDIO) == 0);
    assert (inputs == 0);
    std::printf (
	"attach initial silence; gain full=%f half=%f original-volume128=%f; invalid/stale/thread/stopped PASS\n", full,
	half, original
    );
    for (size_t i = 0; i < recordings.size (); ++i) {
	const auto& o = *recordings[i];
	for (size_t j = 0; j < o.packets.size (); ++j) {
	    const auto& p = o.packets[j];
	    std::printf (
		"packet scene=%zu index=%zu ns=%lld frames=%d peak=%f forwarded=%d\n", i, j,
		static_cast<long long> (p.ns), p.frames, p.peak, p.forwarded
	    );
	}
    }
    for (auto program : programs) {
	assert (glIsProgram (program));
	glDeleteProgram (program);
    }
    glfwDestroyWindow (window);
    glfwTerminate ();
    unlink (sink);
}
