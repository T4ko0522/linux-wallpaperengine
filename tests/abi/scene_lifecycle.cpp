#include "WallpaperEngine/Scripting/ScriptEngine.h"
#include "WallpaperEngine/Scripting/ScriptableObject.h"
#include "wallpaperengine/scene.h"

#include "WallpaperEngine/Assets/SceneAssets.h"
#include "WallpaperEngine/Audio/Drivers/SDLAudioDriver.h"
#include "WallpaperEngine/Data/Parsers/ProjectParser.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Logging/Log.h"
#include "WallpaperEngine/Media/MediaSource.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"
#include <GL/glew.h>
#include <GLFW/glfw3.h>
#include <array>
#include <atomic>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <unistd.h>
extern "C" {
#include <libavformat/avformat.h>
}
#include <cassert>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <dlfcn.h>
#include <sstream>
#include <string>
#include <unordered_set>

void checkScriptModules (WallpaperEngine::Scripting::ScriptEngine& engine);

namespace {
enum class GLObject { Buffer, VertexArray, Texture, Framebuffer, Shader, Program, Count };
constexpr std::array names { "buffer", "vertex array", "texture", "framebuffer", "shader", "program" };
using IDs = std::unordered_set<GLuint>;
std::array<IDs, static_cast<size_t> (GLObject::Count)> live;
std::array<IDs, static_cast<size_t> (GLObject::Count)> used;
bool tracking = false;

size_t index (GLObject object) { return static_cast<size_t> (object); }

template <typename T> T resolveNext (const char* name) {
    auto function = reinterpret_cast<T> (dlsym (RTLD_NEXT, name));
    assert (function);
    return function;
}

// Observe the real SDL boundary: a successful scene must actually mix PCM, and
// stop must close the device and join its callback before returning.
struct AudioObservation {
    SDL_AudioCallback callback = nullptr;
    void* userdata = nullptr;
    std::atomic<unsigned> callbacks { 0 };
    std::atomic<unsigned> audible { 0 };
    unsigned opened = 0;
    unsigned closed = 0;
    SDL_AudioDeviceID device = 0;
} audioObservation;
std::unordered_set<AVFormatContext*> audioInputs;
unsigned openedAudioInputs = 0;
unsigned failedAudioInputs = 0;

void observeAudio (void*, Uint8* destination, int length) {
    audioObservation.callback (audioObservation.userdata, destination, length);
    ++audioObservation.callbacks;
    for (int i = 0; i + sizeof (float) <= static_cast<size_t> (length); i += sizeof (float)) {
	float sample;
	std::memcpy (&sample, destination + i, sizeof (sample));
	if (sample > 0.1f && sample < 1.0f) {
	    ++audioObservation.audible;
	    break;
	}
    }
}

struct SubscriptionObservation {
    unsigned live = 0;
    unsigned added = 0;
    unsigned callbacks = 0;
};
std::array<SubscriptionObservation, 2> subscriptions;
struct ListenerLifetime {
    SubscriptionObservation& observation;
    explicit ListenerLifetime (SubscriptionObservation& value) : observation (value) {
	++observation.live;
	++observation.added;
    }
    ~ListenerLifetime () { --observation.live; }
};

void created (GLObject object, GLuint name) {
    if (tracking && name) {
	assert (live[index (object)].insert (name).second);
	used[index (object)].insert (name);
    }
}

void deleted (GLObject object, GLuint name) {
    if (tracking && name) {
	assert (live[index (object)].erase (name) == 1);
    }
}

void recordCreated (GLObject object, GLsizei count, const GLuint* ids) {
    for (GLsizei i = 0; i < count; ++i) {
	created (object, ids[i]);
    }
}

void recordDeleted (GLObject object, GLsizei count, const GLuint* ids) {
    for (GLsizei i = 0; i < count; ++i) {
	deleted (object, ids[i]);
    }
}

#define TRACK_GLEW_NAMES(kind, plural, TYPE)                                                                           \
    PFNGLGEN##TYPE##PROC realGen##plural;                                                                              \
    PFNGLDELETE##TYPE##PROC realDelete##plural;                                                                        \
    void GLAPIENTRY trackGen##plural (GLsizei count, GLuint* ids) {                                                    \
	realGen##plural (count, ids);                                                                                  \
	recordCreated (GLObject::kind, count, ids);                                                                    \
    }                                                                                                                  \
    void GLAPIENTRY trackDelete##plural (GLsizei count, const GLuint* ids) {                                           \
	realDelete##plural (count, ids);                                                                               \
	recordDeleted (GLObject::kind, count, ids);                                                                    \
    }

TRACK_GLEW_NAMES (Buffer, Buffers, BUFFERS)
TRACK_GLEW_NAMES (VertexArray, VertexArrays, VERTEXARRAYS)
TRACK_GLEW_NAMES (Framebuffer, Framebuffers, FRAMEBUFFERS)
#undef TRACK_GLEW_NAMES

PFNGLCREATESHADERPROC realCreateShader;
PFNGLDELETESHADERPROC realDeleteShader;
PFNGLCREATEPROGRAMPROC realCreateProgram;
PFNGLDELETEPROGRAMPROC realDeleteProgram;

GLuint GLAPIENTRY trackCreateShader (GLenum kind) {
    const GLuint id = realCreateShader (kind);
    created (GLObject::Shader, id);
    return id;
}
void GLAPIENTRY trackDeleteShader (GLuint id) {
    realDeleteShader (id);
    deleted (GLObject::Shader, id);
}
GLuint GLAPIENTRY trackCreateProgram () {
    const GLuint id = realCreateProgram ();
    created (GLObject::Program, id);
    return id;
}
void GLAPIENTRY trackDeleteProgram (GLuint id) {
    realDeleteProgram (id);
    deleted (GLObject::Program, id);
}
}

extern "C" SDL_AudioDeviceID SDL_OpenAudioDevice (
    const char* device, int capture, const SDL_AudioSpec* desired, SDL_AudioSpec* obtained, int changes
) {
    static const auto open = resolveNext<decltype (&SDL_OpenAudioDevice)> ("SDL_OpenAudioDevice");
    assert (!capture && desired->callback && desired->format == AUDIO_F32SYS);
    assert (!audioObservation.device);
    auto observed = *desired;
    audioObservation.callback = desired->callback;
    audioObservation.userdata = desired->userdata;
    observed.callback = observeAudio;
    observed.userdata = nullptr;
    const auto result = open (device, capture, &observed, obtained, changes);
    assert (result); // The production ABI permits silent audio fallback; this test does not.
    audioObservation.device = result;
    ++audioObservation.opened;
    return result;
}

extern "C" void SDL_CloseAudioDevice (SDL_AudioDeviceID device) {
    static const auto close = resolveNext<decltype (&SDL_CloseAudioDevice)> ("SDL_CloseAudioDevice");
    assert (device && device == audioObservation.device);
    close (device);
    audioObservation.device = 0;
    ++audioObservation.closed;
}

extern "C" int
avformat_open_input (AVFormatContext** context, const char* url, const AVInputFormat* format, AVDictionary** options) {
    static const auto open = resolveNext<decltype (&avformat_open_input)> ("avformat_open_input");
    const int result = open (context, url, format, options);
    if (result == 0) {
	assert (audioInputs.insert (*context).second);
	++openedAudioInputs;
    } else {
	// Observe acquisition at the failure boundary, before create can unwind
	// either the preceding valid input or the output device.
	const auto deviceAtFailure = audioObservation.device;
	const auto liveInputsAtFailure = audioInputs.size ();
	std::printf ("failed audio open: device=%u live_inputs=%zu\n", deviceAtFailure, liveInputsAtFailure);
	assert (deviceAtFailure != 0);
	assert (liveInputsAtFailure == 1);
	++failedAudioInputs;
    }
    return result;
}

extern "C" void avformat_close_input (AVFormatContext** context) {
    static const auto close = resolveNext<decltype (&avformat_close_input)> ("avformat_close_input");
    if (context && *context) {
	assert (audioInputs.erase (*context) == 1);
    }
    close (context);
}

// Linux/Itanium C++ ABI interposition, as with the GL/SDL boundary above. Forward
// registration unchanged, adding a capture whose lifetime observes actual removal
// from MediaSource, not merely an unsubscribe request by the owner.
#define OBSERVE_LISTENERS(method, slot)                                                                                \
    std::function<void ()> WallpaperEngine::Media::MediaSource::method (                                               \
	std::function<void (const MediaInfo&)> listener                                                                \
    ) {                                                                                                                \
	using Register = std::function<void ()> (*) (MediaSource*, std::function<void (const MediaInfo&)>);            \
	static const auto original = resolveNext<Register> ("_ZN15WallpaperEngine5Media11MediaSource19" #method        \
							    "ESt8functionIFvRKNS1_9MediaInfoEEE");                     \
	auto lifetime = std::make_shared<ListenerLifetime> (subscriptions[slot]);                                      \
	return original (this, [listener = std::move (listener), lifetime] (const MediaInfo& info) {                   \
	    ++lifetime->observation.callbacks;                                                                         \
	    listener (info);                                                                                           \
	});                                                                                                            \
    }
OBSERVE_LISTENERS (addMetadataListener, 0)
OBSERVE_LISTENERS (addAlbumArtListener, 1)
#undef OBSERVE_LISTENERS

// The renderer initializes GLEW on every create. Reinstall the observers after each initialization.
extern "C" GLenum GLEWAPIENTRY glewInit () {
    const auto realInit = resolveNext<decltype (&glewInit)> ("glewInit");
    const GLenum result = realInit ();
#define INSTALL_TRACKER(function)                                                                                      \
    real##function = gl##function;                                                                                     \
    gl##function = track##function;
    INSTALL_TRACKER (GenBuffers)
    INSTALL_TRACKER (DeleteBuffers)
    INSTALL_TRACKER (GenVertexArrays)
    INSTALL_TRACKER (DeleteVertexArrays)
    INSTALL_TRACKER (GenFramebuffers)
    INSTALL_TRACKER (DeleteFramebuffers)
    INSTALL_TRACKER (CreateShader)
    INSTALL_TRACKER (DeleteShader)
    INSTALL_TRACKER (CreateProgram)
    INSTALL_TRACKER (DeleteProgram)
#undef INSTALL_TRACKER
    return result;
}

// These two core functions are linked directly, outside the GLEW dispatch table.
extern "C" void GLAPIENTRY glGenTextures (GLsizei count, GLuint* ids) {
    static const auto generate = resolveNext<decltype (&glGenTextures)> ("glGenTextures");
    generate (count, ids);
    recordCreated (GLObject::Texture, count, ids);
}
extern "C" void GLAPIENTRY glDeleteTextures (GLsizei count, const GLuint* ids) {
    static const auto release = resolveNext<decltype (&glDeleteTextures)> ("glDeleteTextures");
    release (count, ids);
    recordDeleted (GLObject::Texture, count, ids);
}

namespace {
lwe_string string (const char* value) { return { value, std::strlen (value) }; }

void check (lwe_status actual, lwe_status expected = LWE_OK) {
    if (actual != expected) {
	char message[1024];
	lwe_scene_error (message, sizeof (message));
	std::fprintf (stderr, "ABI status %d, expected %d: %s\n", actual, expected, message);
    }
    assert (actual == expected);
}

void* resolveGL (void*, const char* name) { return reinterpret_cast<void*> (glfwGetProcAddress (name)); }

using ExpectedGL = std::array<bool, names.size ()>;
constexpr ExpectedGL allGL { true, true, true, true, true, true };
constexpr ExpectedGL sceneGL { false, false, true, true, false, false };
constexpr ExpectedGL failedShaderGL { false, false, true, true, true, false };

void assertReleased (const char* project, int iteration, ExpectedGL expected) {
    // glIs* also catches deferred program/shader deletion while still referenced by the context.
    const std::array<GLboolean (GLAPIENTRY*) (GLuint), names.size ()> exists { glIsBuffer,  glIsVertexArray,
									       glIsTexture, glIsFramebuffer,
									       glIsShader,  glIsProgram };
    for (size_t kind = 0; kind < names.size (); ++kind) {
	if (expected[kind]) {
	    assert (!used[kind].empty ());
	}
	for (const auto id : used[kind]) {
	    if (live[kind].contains (id) || exists[kind](id)) {
		std::fprintf (stderr, "%s iteration %d retained GL %s %u\n", project, iteration, names[kind], id);
		assert (false);
	    }
	}
	used[kind].clear ();
    }
}

void assertAudioStopped (bool enabled) {
    assert (audioObservation.device == 0);
    assert (audioObservation.opened == audioObservation.closed);
    assert (audioInputs.empty ());
    assert (SDL_WasInit (SDL_INIT_AUDIO) == 0);
    const auto callbacks = audioObservation.callbacks.load ();
    if (enabled) {
	SDL_Delay (100); // Longer than one requested 4096/48000 buffer.
    }
    assert (audioObservation.callbacks == callbacks);
}

long pssKiB () {
    std::ifstream rollup ("/proc/self/smaps_rollup");
    std::string line;
    while (std::getline (rollup, line)) {
	if (line.starts_with ("Pss:")) {
	    return std::stol (line.substr (4));
	}
    }
    return -1; // Observation only; driver/internal memory is not an acceptance claim.
}

class PersistentMediaSource final : public WallpaperEngine::Media::MediaSource {
public:
    void update () override { }

    void emit (const char* label, const std::string& artworkUrl) {
	MediaInfo info {};
	info.available = true;
	info.playbackState = Playing;
	info.duration = 60;
	info.title = label;
	info.album = label;
	info.url = artworkUrl;
	publishMediaInfo (std::move (info));
    }
};

void checkSceneSettings (WallpaperEngine::Render::Wallpapers::CScene& renderer) {
    using WallpaperEngine::Data::Model::DynamicValue;
    const auto& scene = renderer.getScene ();
    scene.colors.ambient->value->update (glm::vec3 (1, 0, 0), DynamicValue::User);
    scene.colors.skylight->value->update (glm::vec3 (0, 1, 0), DynamicValue::User);
    const auto& bloom = scene.camera.bloom;
    bloom.strength->value->update (0.75f, DynamicValue::User);
    bloom.threshold->value->update (0.25f, DynamicValue::User);

    auto* ctx = renderer.getScriptEngine ().getContext ();
    for (const bool enabled : { false, true }) {
	bloom.enabled->value->update (enabled, DynamicValue::User);
	const char* source = "thisScene.ambientcolor.x === 1 && thisScene.skylightcolor.y === 1 && "
			     "thisScene.bloomstrength === 0.75 && thisScene.bloomthreshold === 0.25 && "
			     "thisScene.clearenabled === true";
	const auto result = JS_Eval (ctx, source, std::strlen (source), "<scene-settings>", JS_EVAL_TYPE_GLOBAL);
	assert (!JS_IsException (result) && JS_ToBool (ctx, result) == 1);
	JS_FreeValue (ctx, result);
    }
    bloom.enabled->value->update (false, DynamicValue::User);
}

void checkScriptJobs (
    WallpaperEngine::Render::Wallpapers::CScene& scene, WallpaperEngine::Data::Model::DynamicValue& value
) {
    auto& engine = scene.getScriptEngine ();
    auto* ctx = engine.getContext ();
    auto* runtime = engine.getRuntime ();
    auto& layer
	= dynamic_cast<WallpaperEngine::Scripting::ScriptableObject&> (*scene.getObjectsByRenderOrder ().at (0));
    value.setScriptSource (R"JS(
        let completed = 0;
        export function update(value) {
            Promise.resolve().then(() => { ++completed; return value; });
            return completed;
        }
    )JS");
    engine.queueScript ("promise-test", value, layer);
    const auto runBatch = [&] {
	for (int i = 0; i < 10000; ++i) {
	    engine.tick ();
	    assert (!JS_IsJobPending (runtime));
	}
	JS_RunGC (runtime);
	JSMemoryUsage usage {};
	JS_ComputeMemoryUsage (runtime, &usage);
	return usage.malloc_size;
    };
    const auto warm = runBatch ();
    const auto after = runBatch ();
    assert (value.getInt () == 19999);
    assert (after <= warm + 4096);

    // A job throwing directly (unlike a rejected promise) leaves a pending exception.
    assert (
	JS_EnqueueJob (
	    ctx, [] (JSContext* context, int, JSValueConst*) { return JS_ThrowInternalError (context, "test job"); }, 0,
	    nullptr
	)
	== 0
    );
    engine.tick ();
    assert (!JS_HasException (ctx) && !JS_IsJobPending (runtime));

    const char* loop = "globalThis.repeat = true;"
		       "(function again() { if (repeat) Promise.resolve().then(again); })()";
    auto result = JS_Eval (ctx, loop, std::strlen (loop), "<repeat>", JS_EVAL_TYPE_GLOBAL);
    assert (!JS_IsException (result));
    JS_FreeValue (ctx, result);
    engine.tick ();
    assert (JS_IsJobPending (runtime));
    assert (JS_SetPropertyStr (ctx, engine.getGlobalThis (), "repeat", JS_FALSE) >= 0);
    engine.tick ();
    assert (!JS_IsJobPending (runtime));
}

void checkMediaErrors (
    WallpaperEngine::Render::Wallpapers::CScene& renderer, PersistentMediaSource& media, const std::string& artworkUrl,
    WallpaperEngine::Data::Model::DynamicValue& throwing, WallpaperEngine::Data::Model::DynamicValue& observing
) {
    auto& engine = renderer.getScriptEngine ();
    auto& layer
	= dynamic_cast<WallpaperEngine::Scripting::ScriptableObject&> (*renderer.getObjectsByRenderOrder ().at (0));
    throwing.setScriptSource (R"JS(
        function fail() { throw Error("media fixture"); }
        export { fail as mediaPropertiesChanged, fail as mediaPlaybackChanged,
                 fail as mediaTimelineChanged, fail as mediaThumbnailChanged };
    )JS");
    observing.setScriptSource (R"JS(
        let count = 0;
        function record() { count++; }
        export { record as mediaPropertiesChanged, record as mediaPlaybackChanged,
                 record as mediaTimelineChanged, record as mediaThumbnailChanged };
        export function update() { return count; }
    )JS");
    engine.queueScript ("media-a", throwing, layer);
    engine.queueScript ("media-b", observing, layer);
    static std::ostringstream errors;
    sLog.addError (&errors);
    media.emit ("While the scene is alive", artworkUrl);
    assert (!JS_HasException (engine.getContext ()));
    engine.tick ();
    assert (observing.getInt () == 4);
    for (const auto* name :
	 { "mediaPropertiesChanged", "mediaPlaybackChanged", "mediaTimelineChanged", "mediaThumbnailChanged" }) {
	assert (errors.str ().find (std::string (name) + "]: Error: media fixture") != std::string::npos);
    }
}

void checkSubscriptionLifetime (
    const char* projectDirectory, const char* assetsDirectory, const std::string& artworkUrl, bool broken
) {
    using namespace WallpaperEngine;
    using namespace Audio::Drivers;
    PersistentMediaSource media;
    Detectors::AudioPlayingDetector detector;
    Recorders::PlaybackRecorder recorder;
    SDLAudioDriver driver ({ .enabled = false }, detector, recorder);
    Audio::AudioContext audio (driver);
    auto assets = Assets::createSceneAssets (projectDirectory, assetsDirectory, media);
    auto json = Data::JSON::JSON::parse (assets->readString ("project.json"));
    auto project = Data::Parsers::ProjectParser::parse (json, std::move (assets));

    bool failed = false;
    try {
	Render::RenderSettings settings;
	settings.failOnObjectSetupError = true;
	Render::RenderContext context (settings, media, { project->assetLocator.get () });
	Data::Model::DynamicValue promiseValue (0), throwing (0), observing (0);
	Render::Wallpapers::CScene renderer (
	    *project->wallpaper, context, audio, Render::WallpaperState::TextureUVsScaling::StretchUVs, 0
	);
	checkSceneSettings (renderer);
	checkScriptJobs (renderer, promiseValue);
	checkScriptModules (renderer.getScriptEngine ());
	auto* js = renderer.getScriptEngine ().getContext ();
	const char* source
	    = "(() => { for (let i = 0; i < 16; ++i) {"
	      " const builder = createScriptProperties().addSlider({name:'speed', value:1})"
	      "   .addCheckbox({name:'enabled', value:true}).addText({name:'label', value:'test'});"
	      " if (typeof builder.finish !== 'function' || builder.finish() !== undefined) return false;"
	      " } return true; })()";
	const auto result
	    = JS_Eval (js, source, std::strlen (source), "<property-builder-lifetime>", JS_EVAL_TYPE_GLOBAL);
	assert (!JS_IsException (result) && JS_ToBool (js, result) == 1);
	JS_FreeValue (js, result);
	JS_RunGC (renderer.getScriptEngine ().getRuntime ());
	const auto before = subscriptions;
	checkMediaErrors (renderer, media, artworkUrl, throwing, observing);
	for (size_t i = 0; i < subscriptions.size (); ++i) {
	    assert (subscriptions[i].callbacks > before[i].callbacks);
	}
    } catch (const std::exception&) {
	if (!broken) {
	    throw;
	}
	failed = true;
    }
    assert (failed == broken);
    // The CLI shares a media source across scenes. A late publication must not access the old scene or cache.
    for (const auto& observation : subscriptions) {
	assert (observation.live == 0);
    }
    const auto before = subscriptions;
    media.emit ("After the scene is gone", artworkUrl);
    for (size_t i = 0; i < subscriptions.size (); ++i) {
	assert (subscriptions[i].callbacks == before[i].callbacks);
    }
}
}

int main (int argc, char** argv) {
    assert (argc == 10);
    const auto artworkUrl = "file://" + std::filesystem::absolute (argv[9]).string ();
    // Unique sink, no connection to the user's audio server.
    char audioPath[] = "/tmp/lwe-scene-lifecycle.XXXXXX";
    const int output = mkstemp (audioPath);
    assert (output >= 0);
    close (output);
    SDL_setenv ("SDL_AUDIODRIVER", "disk", 1);
    SDL_setenv ("SDL_DISKAUDIOFILE", audioPath, 1);
    std::setvbuf (stdout, nullptr, _IOLBF, 0);
    const char* platform = std::getenv ("LWE_TEST_GL_PLATFORM");
#if GLFW_VERSION_MAJOR > 3 || (GLFW_VERSION_MAJOR == 3 && GLFW_VERSION_MINOR >= 4)
    // Keep the hidden FBO test independent of client-side decorations.
    glfwInitHint (GLFW_WAYLAND_LIBDECOR, GLFW_WAYLAND_DISABLE_LIBDECOR);
    if (platform) {
	assert (std::strcmp (platform, "wayland") == 0 || std::strcmp (platform, "x11") == 0);
	glfwInitHint (
	    GLFW_PLATFORM, std::strcmp (platform, "wayland") == 0 ? GLFW_PLATFORM_WAYLAND : GLFW_PLATFORM_X11
	);
    }
#else
    if (platform) {
	std::fprintf (stderr, "LWE_TEST_GL_PLATFORM requires GLFW 3.4 or newer\n");
	return 1;
    }
#endif
    assert (glfwInit ());
    glfwWindowHint (GLFW_VISIBLE, GLFW_FALSE);
    glfwWindowHint (GLFW_CONTEXT_VERSION_MAJOR, 3);
    glfwWindowHint (GLFW_CONTEXT_VERSION_MINOR, 3);
    auto* window = glfwCreateWindow (160, 96, "Scene lifecycle", nullptr, nullptr);
    assert (window);
    glfwMakeContextCurrent (window);
    glewExperimental = GL_TRUE;
    const auto glewResult = glewInit ();
    assert (glewResult == GLEW_OK || glewResult == GLEW_ERROR_NO_GLX_DISPLAY);
    glGetError ();
#if GLFW_VERSION_MAJOR > 3 || (GLFW_VERSION_MAJOR == 3 && GLFW_VERSION_MINOR >= 4)
    std::printf ("GLFW platform %d, ", glfwGetPlatform ());
#endif
    std::printf ("OpenGL renderer %s, version %s\n", glGetString (GL_RENDERER), glGetString (GL_VERSION));

    GLuint hostFramebuffer, hostTexture;
    glGenFramebuffers (1, &hostFramebuffer);
    glGenTextures (1, &hostTexture);
    glBindTexture (GL_TEXTURE_2D, hostTexture);
    glTexImage2D (GL_TEXTURE_2D, 0, GL_RGBA8, 160, 96, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
    glBindFramebuffer (GL_FRAMEBUFFER, hostFramebuffer);
    glFramebufferTexture2D (GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, hostTexture, 0);
    assert (glCheckFramebufferStatus (GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE);

    lwe_scene_options options {};
    options.struct_size = sizeof (options);
    options.abi_version = LWE_SCENE_ABI_VERSION;
    options.width = 160;
    options.height = 96;
    options.get_proc_address = resolveGL;
    const lwe_scene_target target { sizeof (target), hostFramebuffer, 0 };

    namespace fs = std::filesystem;
    char particlePath[] = "/tmp/lwe-particle-lifecycle.XXXXXX";
    assert (mkdtemp (particlePath));
    WallpaperEngine::Data::Utils::ScopeGuard removeParticle ([&] {
	std::error_code error;
	fs::remove_all (particlePath, error);
    });
    fs::copy (argv[6], particlePath, fs::copy_options::recursive);
    const auto particleScene = fs::path (particlePath) / "scene.json";
    {
	std::ifstream input (particleScene);
	auto json = WallpaperEngine::Data::JSON::JSON::parse (input);
	// Reproduce the explicit zero count in the Workshop triangle particle.
	json["objects"][0]["particle"]["initializer"] = WallpaperEngine::Data::JSON::JSON::array (
	    { { { "name", "mapsequencearoundcontrolpoint" },
		{ "count", 0 },
		{ "speedmin", "0 0 0" },
		{ "speedmax", "0 0 0" } } }
	);
	input.close ();
	std::ofstream output (particleScene);
	output << json.dump ();
	assert (output);
    }

    struct Fixture {
	const char* project;
	const char* assets;
	bool broken;
	bool audio = false;
	bool particle = false;
	ExpectedGL expected = allGL;
    };
    const Fixture fixtures[] = { { argv[1], argv[1], false },
				 { argv[2], argv[2], false },
				 { argv[3], argv[3], false },
				 { argv[4], argv[2], false }, // Scripted text uses the shared test font.
				 { argv[5], argv[1], true, false, false, failedShaderGL },
				 { particlePath, argv[1], false, false, true },
				 { argv[8], argv[7], true, true, false, sceneGL },
				 { argv[7], argv[7], false, true, false, sceneGL } };
    const auto processCounts = [] {
	const auto count = [] (const char* path) {
	    return std::distance (std::filesystem::directory_iterator (path), std::filesystem::directory_iterator ());
	};
	return std::array { count ("/proc/self/fd"), count ("/proc/self/task") };
    };
    // One complete warmup cycle, then the existing 16 repetitions. Each failed
    // audio create is immediately followed by a successful audio regeneration.
    for (int iteration = -1; iteration < 16; ++iteration) {
	for (const auto& fixture : fixtures) {
	    const bool broken = fixture.broken;
	    options.audio_enabled = fixture.audio;
	    options.volume = 128;
	    options.project_directory = string (fixture.project);
	    options.assets_directory = string (fixture.assets);
	    options.generation++;
	    const auto opened = audioObservation.opened;
	    const auto audible = audioObservation.audible.load ();
	    const auto inputsOpened = openedAudioInputs;
	    const auto inputsFailed = failedAudioInputs;
	    const auto previousSubscriptions = subscriptions;
	    tracking = true;
	    lwe_scene* scene = nullptr;
	    check (lwe_scene_create (&options, &scene), broken ? LWE_FAILED : LWE_OK);
	    if (broken) {
		assert (!scene);
		assert (!used[index (GLObject::Framebuffer)].empty ());
	    } else {
		lwe_scene_update update {};
		update.struct_size = sizeof (update);
		update.generation = options.generation;
		update.delta_time = 1.0f / 60;
		update.media_available = 1;
		update.playback_state = 1;
		update.title = string ("Lifecycle fixture");
		update.album = string ("Test album");
		update.artwork_url = string (artworkUrl.c_str ());
		for (int frame = 0; frame < 3; ++frame) {
		    update.time += update.delta_time;
		    update.position = frame;
		    check (lwe_scene_update_frame (scene, &update));
		    check (lwe_scene_render (scene, &target));
		}
		for (size_t i = 0; i < subscriptions.size (); ++i) {
		    assert (subscriptions[i].callbacks > previousSubscriptions[i].callbacks);
		}
		if (fixture.particle) {
		    std::array<unsigned char, 4> pixel {};
		    glBindFramebuffer (GL_FRAMEBUFFER, hostFramebuffer);
		    glReadPixels (80, 48, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel.data ());
		    assert ((pixel == std::array<unsigned char, 4> { 255, 255, 255, 255 }));
		}
		if (fixture.audio) {
		    const auto deadline = std::chrono::steady_clock::now () + std::chrono::seconds (2);
		    while (audioObservation.audible == audible && std::chrono::steady_clock::now () < deadline) {
			SDL_Delay (5);
		    }
		    assert (audioObservation.audible > audible);
		}
		if (iteration % 2 == 0) {
		    check (lwe_scene_stop (scene));
		    assertReleased (fixture.project, iteration, fixture.expected);
		    assertAudioStopped (fixture.audio);
		    for (const auto& observation : subscriptions) {
			assert (observation.live == 0);
		    }
		    const auto stoppedSubscriptions = subscriptions;
		    check (lwe_scene_update_frame (scene, &update), LWE_STOPPED);
		    check (lwe_scene_render (scene, &target), LWE_STOPPED);
		    check (lwe_scene_set_property (scene, string ("unused"), string ("value")), LWE_STOPPED);
		    for (size_t i = 0; i < subscriptions.size (); ++i) {
			assert (subscriptions[i].callbacks == stoppedSubscriptions[i].callbacks);
		    }
		    check (lwe_scene_stop (scene));
		}
		check (lwe_scene_destroy (&scene));
		assert (!scene);
	    }
	    assertReleased (
		fixture.project, iteration, !broken && iteration % 2 == 0 ? ExpectedGL {} : fixture.expected
	    );
	    assert (audioObservation.opened == opened + fixture.audio);
	    assertAudioStopped (fixture.audio);
	    assert (openedAudioInputs == inputsOpened + fixture.audio);
	    assert (failedAudioInputs == inputsFailed + (fixture.audio && broken));
	    for (size_t i = 0; i < subscriptions.size (); ++i) {
		assert (subscriptions[i].added > previousSubscriptions[i].added);
		assert (subscriptions[i].live == 0);
	    }
	    const auto callbacks = audioObservation.callbacks.load ();
	    // Whole-process FD/thread/PSS values include driver/library caches and
	    // asynchronous workers. Record them; only owned resources have zero-live
	    // assertions above. This does not certify driver-internal reclamation.
	    const auto counts = processCounts ();
	    std::printf (
		"lifecycle %s iteration=%d fd=%ld threads=%ld audio_open=%u audio_close=%u callbacks=%u audible=%u "
		"subscriptions=%u/%u audio_inputs=%zu gl_live=0 pss_kib=%ld\n",
		fixture.project, iteration, counts[0], counts[1], audioObservation.opened, audioObservation.closed,
		callbacks, audioObservation.audible.load (), subscriptions[0].live, subscriptions[1].live,
		audioInputs.size (), pssKiB ()
	    );
	    tracking = false;
	    assert (glIsFramebuffer (hostFramebuffer) && glIsTexture (hostTexture));
	}
    }
    checkSubscriptionLifetime (argv[1], argv[1], artworkUrl, false);
    checkSubscriptionLifetime (argv[5], argv[1], artworkUrl, true);

    glDeleteFramebuffers (1, &hostFramebuffer);
    glDeleteTextures (1, &hostTexture);
    glfwDestroyWindow (window);
    glfwTerminate ();
    unlink (audioPath);
}
