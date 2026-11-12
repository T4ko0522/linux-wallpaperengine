#include "WallpaperEngine/Scripting/ScriptEngine.h"
#include "wallpaperengine/scene.h"

#include "WallpaperEngine/Assets/SceneAssets.h"
#include "WallpaperEngine/Audio/Drivers/SDLAudioDriver.h"
#include "WallpaperEngine/Data/Parsers/ProjectParser.h"
#include "WallpaperEngine/Media/MediaSource.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"
#include <GL/glew.h>
#include <GLFW/glfw3.h>
#include <array>
#include <cassert>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <dlfcn.h>
#include <unordered_set>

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

void assertReleased (const char* project, int iteration, bool rendered) {
    // glIs* also catches deferred program/shader deletion while still referenced by the context.
    const std::array<GLboolean (GLAPIENTRY*) (GLuint), names.size ()> exists { glIsBuffer,  glIsVertexArray,
									       glIsTexture, glIsFramebuffer,
									       glIsShader,  glIsProgram };
    for (size_t kind = 0; kind < names.size (); ++kind) {
	if (rendered) {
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

class PersistentMediaSource final : public WallpaperEngine::Media::MediaSource {
public:
    void update () override { }

    void emit (const char* label) {
	MediaInfo info {};
	info.available = true;
	info.title = label;
	info.album = label;
	publishMediaInfo (std::move (info));
    }
};

void checkSubscriptionLifetime (const char* projectDirectory, const char* assetsDirectory, bool broken) {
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
	Render::Wallpapers::CScene renderer (
	    *project->wallpaper, context, audio, Render::WallpaperState::TextureUVsScaling::StretchUVs, 0
	);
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
	media.emit ("While the scene is alive");
    } catch (const std::exception&) {
	if (!broken) {
	    throw;
	}
	failed = true;
    }
    assert (failed == broken);
    // The CLI shares a media source across scenes. A late publication must not access the old scene or cache.
    media.emit ("After the scene is gone");
}
}

int main (int argc, char** argv) {
    assert (argc == 6);
    const char* platform = std::getenv ("LWE_TEST_GL_PLATFORM");
#if GLFW_VERSION_MAJOR > 3 || (GLFW_VERSION_MAJOR == 3 && GLFW_VERSION_MINOR >= 4)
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

    struct Fixture {
	const char* project;
	const char* assets;
	bool broken;
    };
    const Fixture fixtures[] = { { argv[1], argv[1], false },
				 { argv[2], argv[2], false },
				 { argv[3], argv[3], false },
				 { argv[4], argv[2], false }, // Scripted text uses the shared test font.
				 { argv[5], argv[1], true } };
    for (const auto& fixture : fixtures) {
	const bool broken = fixture.broken;
	options.project_directory = string (fixture.project);
	options.assets_directory = string (fixture.assets);
	for (int iteration = 0; iteration < 16; ++iteration) {
	    options.generation++;
	    tracking = true;
	    lwe_scene* scene = nullptr;
	    check (lwe_scene_create (&options, &scene), broken ? LWE_FAILED : LWE_OK);
	    if (broken) {
		assert (!scene);
		assert (!used[index (GLObject::Framebuffer)].empty ());
		assert (!used[index (GLObject::Shader)].empty ());
	    } else {
		lwe_scene_update update {};
		update.struct_size = sizeof (update);
		update.generation = options.generation;
		update.delta_time = 1.0f / 60;
		update.media_available = 1;
		update.playback_state = 1;
		update.title = string ("Lifecycle fixture");
		update.album = string ("Test album");
		for (int frame = 0; frame < 2; ++frame) {
		    update.time += update.delta_time;
		    update.position = frame;
		    check (lwe_scene_update_frame (scene, &update));
		    check (lwe_scene_render (scene, &target));
		}
		if (iteration % 2 == 0) {
		    check (lwe_scene_stop (scene));
		    assertReleased (fixture.project, iteration, true);
		    check (lwe_scene_update_frame (scene, &update), LWE_STOPPED);
		}
		check (lwe_scene_destroy (&scene));
		assert (!scene);
	    }
	    assertReleased (fixture.project, iteration, !broken && iteration % 2 != 0);
	    tracking = false;
	    assert (glIsFramebuffer (hostFramebuffer) && glIsTexture (hostTexture));
	}
    }
    checkSubscriptionLifetime (argv[1], argv[1], false);
    checkSubscriptionLifetime (argv[argc - 1], argv[1], true);

    glDeleteFramebuffers (1, &hostFramebuffer);
    glDeleteTextures (1, &hostTexture);
    glfwDestroyWindow (window);
    glfwTerminate ();
}
