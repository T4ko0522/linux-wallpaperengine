#include "wallpaperengine/scene.h"
#include <GL/glew.h>
#include <GLFW/glfw3.h>
#include <SDL.h>
#include <nlohmann/json.hpp>
extern "C" {
#include <libavformat/avformat.h>
}
#include <atomic>
#include <cassert>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <dlfcn.h>
#include <functional>
#include <future>
#include <memory>
#include <mutex>
#include <spawn.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <thread>
#include <unistd.h>
#include <vector>
extern char** environ;

namespace {
using namespace std::chrono_literals;
const auto mainTid = getpid ();
std::atomic<unsigned> inputs { 0 }, mixed { 0 };
void mainOnly () { assert (syscall (SYS_gettid) == mainTid); }
void ok (lwe_status status) {
    if (status != LWE_OK) {
	char message[1024];
	lwe_scene_error (message, sizeof message);
	std::fprintf (stderr, "%s\n", message);
    }
    assert (status == LWE_OK);
}
template <class F> void eventually (F&& predicate) {
    for (int i = 0; i < 3000 && !predicate (); ++i) {
	std::this_thread::sleep_for (1ms);
    }
    assert (predicate ());
}
lwe_string text (const std::string& value) { return { value.data (), value.size () }; }
void* resolve (void*, const char* name) { return reinterpret_cast<void*> (glfwGetProcAddress (name)); }
struct Device {
    SDL_AudioDeviceID id = 0;
    lwe_scene_audio_callback callback;
    void* userdata;
    std::atomic<unsigned> calls { 0 };
    std::atomic<float> peak { 0 }, intervalPeak { 0 };
    std::atomic<bool> hold { false }, held { false }, closing { false };
    static void audio (void* ptr, Uint8* output, int length) {
	auto& d = *static_cast<Device*> (ptr);
	if (d.hold) {
	    d.held = true;
	    while (d.hold) {
		std::this_thread::yield ();
	    }
	}
	d.callback (d.userdata, reinterpret_cast<float*> (output), length / 8);
	float peak = 0;
	for (int i = 0; i < length / 4; ++i) {
	    peak = std::max (peak, std::abs (reinterpret_cast<float*> (output)[i]));
	}
	d.peak = peak;
	float old = d.intervalPeak.load ();
	while (old < peak && !d.intervalPeak.compare_exchange_weak (old, peak)) { }
	++d.calls;
    }
};
// One outstanding synchronous request; close cannot be crowded out by producers.
// The fixture's real SDL operations run only in the process-main pump.
struct Service {
    enum Mode { Normal, OpenRejected, OpenOwnedFailure, BadSpec, StartFailure, CloseFailure, NullSuccess };
    std::mutex mutex;
    std::condition_variable wake;
    std::function<void ()> request;
    std::atomic<bool> done { false };
    std::atomic<int> references { 0 };
    Mode mode = Normal;
    unsigned starts = 0, closes = 0;
    int markerFd = -1;
    void markViolation () {
	const char marker = mode == CloseFailure ? 'c' : 'n';
	if (write (markerFd, &marker, 1) != 1) {
	    std::_Exit (96);
	}
    }
    std::vector<std::unique_ptr<Device>> devices;
    lwe_status call (std::function<lwe_status ()> fn) {
	assert (syscall (SYS_gettid) != mainTid);
	auto task = std::make_shared<std::packaged_task<lwe_status ()>> (std::move (fn));
	auto result = task->get_future ();
	{
	    std::lock_guard lock (mutex);
	    assert (!request);
	    request = [task] { (*task) (); };
	}
	wake.notify_one ();
	return result.get ();
    }
    void pump () {
	mainOnly ();
	while (!done) {
	    std::function<void ()> work;
	    {
		std::unique_lock lock (mutex);
		wake.wait_for (lock, 20ms, [&] { return request || done; });
		work = std::move (request);
		request = {};
	    }
	    if (work) {
		work ();
	    }
	}
    }
    lwe_scene_audio_bridge bridge () {
	return { sizeof (lwe_scene_audio_bridge),
		 1,
		 this,
		 [] (void* ptr) {
		     auto& s = *static_cast<Service*> (ptr);
		     assert (syscall (SYS_gettid) != mainTid);
		     ++s.references;
		 },
		 [] (void* ptr) {
		     auto& s = *static_cast<Service*> (ptr);
		     assert (syscall (SYS_gettid) != mainTid);
		     if (s.mode == CloseFailure || s.mode == NullSuccess) {
			 std::_Exit (97);
		     }
		     --s.references;
		 },
		 [] (void* ptr, const lwe_scene_audio_spec* wanted, lwe_scene_audio_callback callback, void* userdata,
		     void** device, lwe_scene_audio_spec* obtained) {
		     auto& s = *static_cast<Service*> (ptr);
		     return s.call ([&] {
			 mainOnly ();
			 *device = nullptr;
			 *obtained = {};
			 assert (
			     wanted->struct_size == 20 && wanted->format == 1 && wanted->sample_rate == 48000
			     && wanted->channels == 2 && wanted->frames == 512
			 );
			 if (s.mode == OpenRejected) {
			     return LWE_FAILED;
			 }
			 if (s.mode == NullSuccess) {
			     s.markViolation ();
			     return LWE_OK;
			 }
			 auto d = std::make_unique<Device> ();
			 d->callback = callback;
			 d->userdata = userdata;
			 assert (SDL_InitSubSystem (SDL_INIT_AUDIO) == 0);
			 SDL_AudioSpec spec {};
			 spec.freq = 48000;
			 spec.format = AUDIO_F32SYS;
			 spec.channels = 2;
			 spec.samples = 512;
			 spec.callback = Device::audio;
			 spec.userdata = d.get ();
			 SDL_AudioSpec actual {};
			 d->id = SDL_OpenAudioDevice (nullptr, 0, &spec, &actual, 0);
			 assert (d->id);
			 *obtained = { 20, 1, static_cast<uint32_t> (actual.freq), actual.channels, actual.samples };
			 if (s.mode == BadSpec) {
			     obtained->channels = 1;
			 }
			 *device = d.get ();
			 s.devices.push_back (std::move (d));
			 return s.mode == OpenOwnedFailure ? LWE_FAILED : LWE_OK;
		     });
		 },
		 [] (void* ptr, void* device) {
		     auto& s = *static_cast<Service*> (ptr);
		     return s.call ([&] {
			 mainOnly ();
			 auto& d = *static_cast<Device*> (device);
			 assert (d.calls == 0 && inputs > 0); // Renderer stream exists, still paused.
			 ++s.starts;
			 SDL_PauseAudioDevice (d.id, 0);
			 eventually ([&] { return d.calls > 0; });
			 assert (d.peak == 0); // Initial session gain precedes first callback.
			 return s.mode == StartFailure ? LWE_FAILED : LWE_OK;
		     });
		 },
		 [] (void* ptr, void* device) {
		     auto& s = *static_cast<Service*> (ptr);
		     return s.call ([&] {
			 mainOnly ();
			 auto& d = *static_cast<Device*> (device);
			 d.closing = true;
			 if (s.mode == CloseFailure) {
			     s.markViolation ();
			     return LWE_FAILED;
			 }
			 SDL_CloseAudioDevice (d.id);
			 d.id = 0;
			 SDL_QuitSubSystem (SDL_INIT_AUDIO);
			 ++s.closes;
			 return LWE_OK;
		     });
		 } };
    }
};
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
lwe_scene_program_set* prepareAudioPlan (lwe_scene_plan* plan, std::vector<GLuint>& programs) {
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

struct Session {
    std::vector<GLuint> programs;
    lwe_scene_plan* plan = nullptr;
    lwe_scene_program_set* set = nullptr;
    lwe_scene* scene = nullptr;
    lwe_scene_attach_options options {};
    Session (const std::string& root, const char* fixture) {
	auto project = root + "/tests/abi/fixtures/" + fixture;
	auto assets = root + "/tests/rewrite/fixtures/authored-size";
	lwe_scene_plan_options po { sizeof (po), LWE_SCENE_PLAN_VERSION, 42, text (project), text (assets), nullptr, 0 };
	ok (lwe_scene_plan_create (&po, &plan));
	set = prepareAudioPlan (plan, programs);
	options.struct_size = sizeof options;
	options.abi_version = LWE_SCENE_ATTACH_VERSION;
	options.share_group = 1;
	options.program_set = set;
	auto& o = options.scene;
	o.struct_size = sizeof o;
	o.abi_version = LWE_SCENE_ABI_VERSION;
	o.generation = 42;
	o.width = 160;
	o.height = 96;
	o.audio_enabled = 1;
	o.volume = 64;
	o.get_proc_address = resolve;
    }
    ~Session () {
	ok (lwe_scene_destroy (&scene));
	ok (lwe_scene_plan_destroy (&plan));
	ok (lwe_scene_program_set_destroy (&set));
	for (auto program : programs) {
	    glDeleteProgram (program);
	}
    }
    lwe_status attach (const lwe_scene_audio_bridge& bridge) {
	return lwe_scene_attach_managed_audio_v1 (&plan, &options, &bridge, &scene);
    }
};
float sample (Device& device) {
    auto calls = device.calls.load ();
    // Retire any callback that read the old gain before the setter completed.
    eventually ([&] { return device.calls > calls + 2; });
    device.intervalPeak = 0;
    calls = device.calls.load ();
    eventually ([&] { return device.calls > calls + 8; });
    return device.intervalPeak;
}
}
// Any direct native lifecycle call from the render worker is a hard regression.
extern "C" int SDL_InitSubSystem (Uint32 flags) {
    mainOnly ();
    static auto fn = reinterpret_cast<decltype (&SDL_InitSubSystem)> (dlsym (RTLD_NEXT, "SDL_InitSubSystem"));
    return fn (flags);
}
extern "C" void SDL_QuitSubSystem (Uint32 flags) {
    mainOnly ();
    static auto fn = reinterpret_cast<decltype (&SDL_QuitSubSystem)> (dlsym (RTLD_NEXT, "SDL_QuitSubSystem"));
    fn (flags);
}
extern "C" SDL_AudioDeviceID
SDL_OpenAudioDevice (const char* name, int capture, const SDL_AudioSpec* wanted, SDL_AudioSpec* obtained, int changes) {
    mainOnly ();
    static auto fn = reinterpret_cast<decltype (&SDL_OpenAudioDevice)> (dlsym (RTLD_NEXT, "SDL_OpenAudioDevice"));
    return fn (name, capture, wanted, obtained, changes);
}
extern "C" void SDL_CloseAudioDevice (SDL_AudioDeviceID device) {
    mainOnly ();
    static auto fn = reinterpret_cast<decltype (&SDL_CloseAudioDevice)> (dlsym (RTLD_NEXT, "SDL_CloseAudioDevice"));
    fn (device);
}
extern "C" void SDL_PauseAudioDevice (SDL_AudioDeviceID device, int pause) {
    mainOnly ();
    static auto fn = reinterpret_cast<decltype (&SDL_PauseAudioDevice)> (dlsym (RTLD_NEXT, "SDL_PauseAudioDevice"));
    fn (device, pause);
}
extern "C" void SDL_LockAudioDevice (SDL_AudioDeviceID) { assert (false && "managed path must not lock SDL devices"); }
extern "C" void SDL_UnlockAudioDevice (SDL_AudioDeviceID) {
    assert (false && "managed path must not unlock SDL devices");
}
extern "C" void SDL_MixAudioFormat (Uint8* dst, const Uint8* src, SDL_AudioFormat format, Uint32 length, int volume) {
    static auto fn = reinterpret_cast<decltype (&SDL_MixAudioFormat)> (dlsym (RTLD_NEXT, "SDL_MixAudioFormat"));
    fn (dst, src, format, length, volume);
    mixed += length;
}
extern "C" int
avformat_open_input (AVFormatContext** c, const char* name, const AVInputFormat* format, AVDictionary** options) {
    static auto fn = reinterpret_cast<decltype (&avformat_open_input)> (dlsym (RTLD_NEXT, "avformat_open_input"));
    auto result = fn (c, name, format, options);
    if (result >= 0) {
	++inputs;
    }
    return result;
}
extern "C" void avformat_close_input (AVFormatContext** c) {
    static auto fn = reinterpret_cast<decltype (&avformat_close_input)> (dlsym (RTLD_NEXT, "avformat_close_input"));
    if (c && *c) {
	--inputs;
    }
    fn (c);
}
int main (int argc, char** argv) {
    assert (argc == 2 || argc == 5);
    mainOnly ();
    struct rlimit core { 0, 0 };
    assert (setrlimit (RLIMIT_CORE, &core) == 0);
    char temporary[] = "/tmp/lwe-managed-audio-XXXXXX";
    const char* sink = argc == 5 ? argv[3] : temporary;
    if (argc == 2) {
	auto fd = mkstemp (temporary);
	assert (fd >= 0);
	close (fd);
	for (const char* mode : { "close-failure", "null-success" }) {
	    int markers[2];
	    assert (pipe (markers) == 0);
	    auto fdText = std::to_string (markers[1]);
	    char* args[] = { argv[0], argv[1], const_cast<char*> (mode), temporary, fdText.data (), nullptr };
	    pid_t child = 0;
	    assert (posix_spawn (&child, argv[0], nullptr, nullptr, args, environ) == 0);
	    close (markers[1]);
	    int status = 0;
	    assert (waitpid (child, &status, 0) == child);
	    char marker = 0;
	    assert (read (markers[0], &marker, 1) == 1);
	    close (markers[0]);
	    assert (marker == (std::strcmp (mode, "close-failure") == 0 ? 'c' : 'n'));
	    assert (WIFSIGNALED (status) && WTERMSIG (status) == SIGABRT);
	    std::printf ("contract violation %s aborted before releasing userdata\n", mode);
	}
    }
    SDL_setenv ("SDL_AUDIODRIVER", "disk", 1);
    SDL_setenv ("SDL_DISKAUDIOFILE", sink, 1);
    SDL_setenv ("SDL_AUDIO_DISK_OUTPUT_FILE", sink, 1);
    SDL_setenv ("SDL_AUDIO_DISK_TIMESCALE", "1", 1);
    glfwInitHint (GLFW_PLATFORM, GLFW_PLATFORM_X11);
    assert (glfwInit ());
    glfwWindowHint (GLFW_VISIBLE, GLFW_FALSE);
    glfwWindowHint (GLFW_CONTEXT_VERSION_MAJOR, 3);
    glfwWindowHint (GLFW_CONTEXT_VERSION_MINOR, 3);
    auto* window = glfwCreateWindow (160, 96, "managed audio test", nullptr, nullptr);
    assert (window);
    Service service;
    if (argc == 5) {
	service.markerFd = std::atoi (argv[4]);
    }
    std::thread render ([&] {
	glfwMakeContextCurrent (window);
	glewExperimental = GL_TRUE;
	assert (glewInit () == GLEW_OK);
	glGetError ();
	auto bridge = service.bridge ();
	if (argc == 5) {
	    service.mode = std::strcmp (argv[2], "close-failure") == 0 ? Service::CloseFailure : Service::NullSuccess;
	    Session s (argv[1], "sound");
	    if (s.attach (bridge) != LWE_OK) {
		std::_Exit (98);
	    }
	    (void)lwe_scene_stop (s.scene);
	    std::_Exit (99); // A contract violation must abort, never return/release.
	}
	// Bridge shape, version and callbacks are validated without consuming the plan.
	{
	    Session s (argv[1], "sound");
	    auto invalid = bridge;
	    invalid.struct_size = 0;
	    assert (s.attach (invalid) == LWE_INVALID_ARGUMENT && s.plan);
	    invalid = bridge;
	    invalid.abi_version = LWE_SCENE_AUDIO_BRIDGE_VERSION + 1;
	    assert (s.attach (invalid) == LWE_UNSUPPORTED_VERSION && s.plan);
	    invalid = bridge;
	    invalid.context = nullptr;
	    assert (s.attach (invalid) == LWE_INVALID_ARGUMENT && s.plan);
	    invalid = bridge;
	    invalid.retain = nullptr;
	    assert (s.attach (invalid) == LWE_INVALID_ARGUMENT && s.plan);
	    invalid = bridge;
	    invalid.release = nullptr;
	    assert (s.attach (invalid) == LWE_INVALID_ARGUMENT && s.plan);
	    invalid = bridge;
	    invalid.open_paused = nullptr;
	    assert (s.attach (invalid) == LWE_INVALID_ARGUMENT && s.plan);
	    invalid = bridge;
	    invalid.start = nullptr;
	    assert (s.attach (invalid) == LWE_INVALID_ARGUMENT && s.plan);
	    invalid = bridge;
	    invalid.close_and_quiesce = nullptr;
	    assert (s.attach (invalid) == LWE_INVALID_ARGUMENT && s.plan);
	    assert (service.references == 0 && service.devices.empty ());
	    s.options.scene.generation = 43;
	    assert (s.attach (bridge) == LWE_STALE_GENERATION && s.plan);
	}
	for (auto mode :
	     { Service::OpenRejected, Service::OpenOwnedFailure, Service::BadSpec, Service::StartFailure }) {
	    service.mode = mode;
	    Session s (argv[1], "sound");
	    assert (s.attach (bridge) == LWE_FAILED);
	    assert (!s.scene && !s.plan && service.references == 0 && inputs == 0);
	    for (const auto& d : service.devices) {
		assert (!d->id);
	    }
	}
	service.mode = Service::Normal;
	{
	    Session s (argv[1], "broken-sound");
	    auto starts = service.starts;
	    assert (s.attach (bridge) == LWE_FAILED && !s.plan && !s.scene);
	    assert (service.starts == starts && service.references == 0 && inputs == 0);
	}
	// Repeated lifecycle and independent gains. GL always remains on this owner.
	for (int iteration = 0; iteration < 3; ++iteration) {
	    Session a (argv[1], "sound"), b (argv[1], "sound");
	    ok (a.attach (bridge));
	    auto& ad = *service.devices.back ();
	    auto consumed = mixed.load ();
	    assert (sample (ad) == 0 && mixed > consumed);
	    ok (b.attach (bridge));
	    auto& bd = *service.devices.back ();
	    ok (lwe_scene_set_audio_gain (a.scene, 42, 1, 0));
	    float full = sample (ad);
	    assert (full > .01f && sample (bd) == 0);
	    ok (lwe_scene_set_audio_gain (a.scene, 42, .5f, 0));
	    assert (std::abs (sample (ad) / full - .5f) < .02f);
	    ok (lwe_scene_set_audio_gain (a.scene, 42, 1, 1));
	    assert (sample (ad) == 0);
	    ok (lwe_scene_set_audio_gain (b.scene, 42, 1, 0));
	    assert (sample (bd) > .01f && sample (ad) == 0);
	    assert (lwe_scene_set_audio_gain (a.scene, 41, 1, 0) == LWE_STALE_GENERATION);
	    assert (lwe_scene_set_audio_gain (a.scene, 42, NAN, 0) == LWE_INVALID_ARGUMENT);
	    std::thread wrong ([&] { assert (lwe_scene_stop (a.scene) == LWE_WRONG_THREAD); });
	    wrong.join ();
	    // Hold a real callback just before entering native code. close must wait,
	    // keeping the stream and callback userdata live through that final call.
	    ad.hold = true;
	    eventually ([&] { return ad.held.load (); });
	    std::thread release ([&] {
		eventually ([&] { return ad.closing.load (); });
		std::this_thread::sleep_for (30ms);
		assert (inputs == 2 && service.references == 2);
		ad.hold = false;
	    });
	    ok (lwe_scene_stop (a.scene));
	    release.join ();
	    assert (glfwGetCurrentContext () == window && inputs == 1);
	    ok (lwe_scene_stop (a.scene));
	    auto stopped = ad.calls.load ();
	    std::this_thread::sleep_for (30ms);
	    assert (ad.calls == stopped);
	    assert (lwe_scene_set_audio_gain (a.scene, 42, 1, 0) == LWE_STOPPED);
	    ok (lwe_scene_destroy (&a.scene));
	    ok (lwe_scene_destroy (&a.scene));
	    ok (lwe_scene_destroy (&b.scene));
	    assert (inputs == 0 && service.references == 0);
	}
	{
	    Session silent (argv[1], "sound");
	    silent.options.scene.audio_enabled = 0;
	    auto count = service.devices.size ();
	    ok (silent.attach (bridge));
	    assert (service.devices.size () == count);
	    assert (lwe_scene_set_audio_gain (silent.scene, 42, 1, 0) == LWE_FAILED);
	}
	assert (service.references == 0);
	glfwMakeContextCurrent (nullptr);
	service.done = true;
	service.wake.notify_one ();
    });
    service.pump ();
    render.join ();
    assert (service.closes == service.devices.size () && SDL_WasInit (SDL_INIT_AUDIO) == 0);
    glfwDestroyWindow (window);
    glfwTerminate ();
    unlink (sink);
    std::printf ("main_tid=%d closed=%u started=%u managed lifecycle PASS\n", mainTid, service.closes, service.starts);
}
