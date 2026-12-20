#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"
#include "WallpaperEngine/Render/Objects/PuppetAnimation.h"
#include "wallpaperengine/scene.h"

#include <GL/glew.h>
#include <GLFW/glfw3.h>

#include <algorithm>
#include <bit>
#include <chrono>
#include <cmath>
#include <cstdlib>
#include <dlfcn.h>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <map>
#include <new>
#include <nlohmann/json.hpp>
#include <stdexcept>
#include <string_view>
#include <thread>
#include <utility>

namespace {
size_t legacySkinCalls = 0;
thread_local size_t watchedAllocationSize = 0;
thread_local size_t watchedAllocations = 0;
}

void* operator new (size_t size) {
    if (void* result = std::malloc (size ? size : 1)) {
	if (watchedAllocationSize && size == watchedAllocationSize) {
	    ++watchedAllocations;
	}
	return result;
    }
    throw std::bad_alloc ();
}

void operator delete (void* pointer) noexcept { std::free (pointer); }
void operator delete (void* pointer, size_t) noexcept { std::free (pointer); }

// Observe the native evaluator through the shared library's ELF symbol.
void WallpaperEngine::Render::Objects::skinPuppet (
    const Data::Model::PuppetModel& model, std::span<const PuppetLayer> layers, float time,
    std::vector<glm::vec3>& positions
) {
    using Skin = decltype (&skinPuppet);
    Dl_info info {};
    if (!dladdr (reinterpret_cast<void*> (&skinPuppet), &info) || !info.dli_sname) {
	std::abort ();
    }
    static const auto original = reinterpret_cast<Skin> (dlsym (RTLD_NEXT, info.dli_sname));
    if (!original) {
	std::abort ();
    }
    ++legacySkinCalls;
    original (model, layers, time, positions);
}

namespace {
namespace fs = std::filesystem;
namespace Eval = WallpaperEngine::Render::Evaluation;
using Bytes = std::vector<uint8_t>;
using Pixel = std::array<uint8_t, 4>;
constexpr uint32_t width = 160;
constexpr uint32_t height = 96;
constexpr Eval::SceneIdentity identity { 17, 42 };
constexpr Pixel background { 51, 102, 204, 255 };
constexpr Pixel rectangle { 224, 80, 32, 255 };

void require (bool condition, std::string_view message) {
    if (!condition) {
	throw std::runtime_error (std::string (message));
    }
}

lwe_string text (std::string_view value) { return { value.data (), value.size () }; }

void expectStatus (lwe_status status, lwe_status expected = LWE_OK, std::string_view reason = {}) {
    std::array<char, 1024> message {};
    lwe_scene_error (message.data (), message.size ());
    if (status != expected
	|| (!reason.empty () && std::string_view (message.data ()).find (reason) == std::string_view::npos)) {
	throw std::runtime_error (
	    "ABI status " + std::to_string (status) + ", expected " + std::to_string (expected) + " "
	    + std::string (reason) + "; diagnostic: " + message.data ()
	);
    }
}

void* resolveGl (void*, const char* name) { return reinterpret_cast<void*> (glfwGetProcAddress (name)); }

class GlContext {
public:
    GlContext () {
	if (const auto* platform = std::getenv ("LWE_TEST_GL_PLATFORM")) {
	    const std::string_view name = platform;
	    require (name == "x11" || name == "wayland", "invalid LWE_TEST_GL_PLATFORM");
#if GLFW_VERSION_MAJOR > 3 || (GLFW_VERSION_MAJOR == 3 && GLFW_VERSION_MINOR >= 4)
	    glfwInitHint (GLFW_PLATFORM, name == "x11" ? GLFW_PLATFORM_X11 : GLFW_PLATFORM_WAYLAND);
#else
	    throw std::runtime_error ("explicit GLFW platform requires GLFW 3.4");
#endif
	}
	require (glfwInit (), "glfwInit failed");
	glfwWindowHint (GLFW_VISIBLE, GLFW_FALSE);
	glfwWindowHint (GLFW_CONTEXT_VERSION_MAJOR, 3);
	glfwWindowHint (GLFW_CONTEXT_VERSION_MINOR, 3);
	window = glfwCreateWindow (width, height, "Native evaluation test", nullptr, nullptr);
	require (window, "glfwCreateWindow failed");
	glfwMakeContextCurrent (window);
	glewExperimental = GL_TRUE;
	const auto status = glewInit ();
	require (status == GLEW_OK || status == GLEW_ERROR_NO_GLX_DISPLAY, "GLEW initialization failed");
	(void)glGetError ();
	std::cout << "renderer=" << glGetString (GL_RENDERER) << " version=" << glGetString (GL_VERSION) << std::endl;

	glGenTextures (1, &colorTexture);
	glBindTexture (GL_TEXTURE_2D, colorTexture);
	glTexImage2D (GL_TEXTURE_2D, 0, GL_RGBA8, width, height, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
	glGenFramebuffers (1, &target.framebuffer);
	glBindFramebuffer (GL_FRAMEBUFFER, target.framebuffer);
	glFramebufferTexture2D (GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, colorTexture, 0);
	require (glCheckFramebufferStatus (GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE, "borrowed FBO incomplete");
    }

    ~GlContext () {
	glDeleteFramebuffers (1, &target.framebuffer);
	glDeleteTextures (1, &colorTexture);
	glfwDestroyWindow (window);
	glfwTerminate ();
    }

    Pixel pixel (int x, int y) const {
	Pixel result {};
	glBindFramebuffer (GL_FRAMEBUFFER, target.framebuffer);
	glReadPixels (x, y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, result.data ());
	return result;
    }

    std::vector<Pixel> readTarget () const {
	std::vector<Pixel> pixels (width * height);
	glBindFramebuffer (GL_FRAMEBUFFER, target.framebuffer);
	glReadPixels (0, 0, width, height, GL_RGBA, GL_UNSIGNED_BYTE, pixels.data ());
	return pixels;
    }

    void clearTarget () const {
	glBindFramebuffer (GL_FRAMEBUFFER, target.framebuffer);
	glDisable (GL_SCISSOR_TEST);
	glColorMask (GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
	glClearColor (0, 0, 0, 1);
	glClear (GL_COLOR_BUFFER_BIT);
    }

    lwe_scene_target target { sizeof (lwe_scene_target), 0, 0 };

private:
    GLFWwindow* window = nullptr;
    GLuint colorTexture = 0;
};

class Scene {
public:
    Scene (const fs::path& project, const fs::path& assets, bool audio = false) {
	const auto projectPath = project.string ();
	const auto assetsPath = assets.string ();
	lwe_scene_options options {};
	options.struct_size = sizeof (options);
	options.abi_version = LWE_SCENE_ABI_VERSION;
	options.generation = identity.generation;
	options.unix_time_ms = 1700000000123LL;
	options.get_proc_address = resolveGl;
	options.project_directory = text (projectPath);
	options.assets_directory = text (assetsPath);
	options.width = width;
	options.height = height;
	options.audio_enabled = audio;
	options.volume = 128;
	expectStatus (lwe_scene_create (&options, &handle));
    }

    ~Scene () {
	if (handle) {
	    (void)lwe_scene_destroy (&handle);
	}
    }

    Scene (const Scene&) = delete;
    Scene& operator= (const Scene&) = delete;

    void update (
	float time, const lwe_scene_audio_bands& bands = {}, std::string_view title = {}, std::string_view artwork = {},
	double position = 0, float mouseX = -1, float mouseY = -1, uint32_t buttons = 0,
	std::span<const lwe_scene_pointer_sample> samples = {}
    ) const {
	lwe_scene_update update {};
	update.struct_size = sizeof (update);
	update.generation = identity.generation;
	update.time = time;
	update.delta_time = 1.0f / 60;
	update.unix_time_ms = 1700000000123LL;
	update.title = text (title);
	update.artwork_url = text (artwork);
	update.position = position;
	update.bands = bands;
	update.mouse_x = mouseX;
	update.mouse_y = mouseY;
	update.mouse_buttons = buttons;
	expectStatus (lwe_scene_update_with_pointer (handle, &update, samples.data (), samples.size ()));
    }

    lwe_scene* handle = nullptr;
};

class TemporaryProject {
public:
    explicit TemporaryProject (const fs::path& fixture) {
	auto name = (fs::temp_directory_path () / "lwe-evaluation-XXXXXX").string ();
	const auto* directory = mkdtemp (name.data ());
	require (directory, "could not create temporary evaluation project");
	path = directory;
	try {
	    fs::copy (fixture, path, fs::copy_options::recursive);
	} catch (...) {
	    remove ();
	    throw;
	}
    }

    ~TemporaryProject () { remove (); }

    TemporaryProject (const TemporaryProject&) = delete;
    TemporaryProject& operator= (const TemporaryProject&) = delete;

    fs::path path;

private:
    void remove () const {
	std::error_code error;
	fs::remove_all (path, error);
    }
};

class WirePacket {
public:
    explicit WirePacket (uint16_t kind) {
	bytes = { 'L', 'W', 'E', 'T' };
	integer (static_cast<uint16_t> (kind == 2 ? 8 : 3));
	integer (kind);
	integer (uint64_t { 0 }); // Filled once the packet is complete.
    }

    template <typename T> void integer (T value) {
	static_assert (std::is_unsigned_v<T>);
	for (size_t byte = 0; byte < sizeof (T); ++byte) {
	    bytes.push_back (static_cast<uint8_t> (value >> (8 * byte)));
	}
    }

    void id (int32_t value) { integer (std::bit_cast<uint32_t> (value)); }

    void f32 (float value) { integer (std::bit_cast<uint32_t> (value)); }

    void vec (const glm::vec3& value) {
	f32 (value.x);
	f32 (value.y);
	f32 (value.z);
    }

    void append (std::span<const uint8_t> values) { bytes.insert (bytes.end (), values.begin (), values.end ()); }

    Bytes finish () {
	const auto size = static_cast<uint64_t> (bytes.size ());
	for (size_t byte = 0; byte < sizeof (size); ++byte) {
	    bytes[8 + byte] = static_cast<uint8_t> (size >> (8 * byte));
	}
	return std::move (bytes);
    }

private:
    Bytes bytes;
};

Bytes assetLayout (std::span<const Eval::ObjectLayout> objects, Eval::SceneIdentity key = identity) {
    WirePacket packet (1);
    packet.integer (key.sceneId);
    packet.integer (key.generation);
    packet.integer (static_cast<uint32_t> (objects.size ()));
    for (const auto& object : objects) {
	packet.id (object.id);
	packet.integer (static_cast<uint8_t> (object.kind));
	packet.integer (static_cast<uint8_t> (
	    object.puppet && object.puppet->cliplessPositions ? 2 : object.puppet.has_value ()
	));
	packet.integer (static_cast<uint8_t> (object.parent.has_value ()));
	packet.integer (static_cast<uint8_t> (object.directMesh));
	packet.integer (static_cast<uint32_t> (object.layerAdditive.size ()));
	packet.integer (object.puppet ? object.puppet->vertexCount : 0u);
	packet.append (object.puppet ? object.puppet->mdlSha256 : Eval::Sha256Digest {});
	packet.id (object.parent.value_or (0));
	for (bool additive : object.layerAdditive) {
	    packet.integer (static_cast<uint8_t> (additive));
	}
	if (object.puppet && object.puppet->cliplessPositions) {
	    for (const auto& position : *object.puppet->cliplessPositions) {
		packet.vec (position);
	    }
	}
    }
    return packet.finish ();
}

Bytes outputPacket (
    const Eval::AssetLayout& layout, Eval::FrameKey key, std::span<const Eval::FrameObject> objects, float zoom,
    const glm::vec3& origin, const glm::quat& orientation, bool selected
) {
    WirePacket packet (2);
    packet.integer (layout.identity ().sceneId);
    packet.integer (layout.identity ().generation);
    packet.integer (key.frameId);
    packet.integer (key.revision);
    packet.append (layout.digest ());
    packet.integer (static_cast<uint32_t> (objects.size ()));
    for (size_t slot = 0; slot < objects.size (); ++slot) {
	const auto& object = objects[slot];
	packet.integer (static_cast<uint32_t> (slot));
	packet.id (object.id);
	packet.vec (object.origin);
	packet.vec (object.scale);
	packet.f32 (object.angle);
	packet.integer (static_cast<uint8_t> (object.visible));
	packet.integer (static_cast<uint8_t> (!object.positions.empty ()));
	packet.integer (uint16_t { 0 });
	packet.integer (static_cast<uint32_t> (object.positions.size ()));
	packet.f32 (object.alpha);
	for (size_t column = 0; column < 4; ++column) {
	    for (size_t row = 0; row < 4; ++row) {
		packet.f32 (object.modelTransform[column][row]);
	    }
	}
	for (const auto& value : object.positions) {
	    packet.vec (value);
	}
    }
    packet.f32 (zoom);
    packet.vec (origin);
    packet.vec ({ orientation.x, orientation.y, orientation.z });
    packet.f32 (orientation.w);
    packet.integer (static_cast<uint32_t> (selected));
    return packet.finish ();
}

enum class Reply { Valid, WrongDigest, Short, Fail, WrongRevision };

struct Callback {
    Eval::AssetLayout layout;
    lwe_scene* scene;
    std::vector<Eval::FrameObject> objects;
    std::vector<Eval::InputObject> expectedInputs;
    uint64_t expectedFrame = 1;
    float time = 0;
    Reply reply = Reply::Valid;
    unsigned calls = 0;
    bool checkReentry = false;
    float cameraZoom = 1.0f;
    glm::vec3 cameraOrigin {};
    glm::quat cameraOrientation { 1, 0, 0, 0 };
    bool cameraSelected = false;
    std::string failure;
};

lwe_status evaluate (
    void* userdata, const uint8_t* input, size_t inputSize, uint8_t* output, size_t capacity, size_t* written
) noexcept {
    auto& state = *static_cast<Callback*> (userdata);
    ++state.calls;
    try {
	const auto expected = Eval::encodeInputSnapshot (
	    state.layout, { identity, state.expectedFrame, 0 }, state.time, state.expectedInputs
	);
	const std::span actual (input, inputSize);
	const auto [actualByte, expectedByte] = std::ranges::mismatch (actual, expected);
	require (
	    actualByte == actual.end () && expectedByte == expected.end (),
	    "unexpected post-tick scene snapshot for frame " + std::to_string (state.expectedFrame) + " at byte " + std::to_string (actualByte - actual.begin ())
		+ (actualByte != actual.end () && expectedByte != expected.end () ? " (actual "
			   + std::to_string (*actualByte) + ", expected " + std::to_string (*expectedByte) + ")"
										  : "")
	);
	require (capacity == Eval::frameEncodedSize (state.layout), "unexpected callback output capacity");
	require (
	    std::all_of (output, output + capacity, [] (uint8_t value) { return value == 0; }),
	    "callback output must be cleared before every evaluation"
	);
	if (state.checkReentry) {
	    expectStatus (
		lwe_scene_set_property (state.scene, text ("show"), text ("true")), LWE_FAILED, "cannot reenter"
	    );
	    state.checkReentry = false;
	}
	if (state.reply == Reply::Fail) {
	    std::fill (output, output + capacity, uint8_t { 0xa5 });
	    return LWE_FAILED;
	}
	const auto revision = state.reply == Reply::WrongRevision ? uint64_t { 1 } : uint64_t { 0 };
	auto packet = outputPacket (
	    state.layout, { identity, state.expectedFrame, revision }, state.objects,
	    state.cameraZoom, state.cameraOrigin, state.cameraOrientation, state.cameraSelected
	);
	require (packet.size () == capacity, "unexpected test packet length");
	if (state.reply == Reply::WrongDigest) {
	    packet[48] ^= 1;
	}
	std::ranges::copy (packet, output);
	*written = state.reply == Reply::Short ? packet.size () - 1 : packet.size ();
	return LWE_OK;
    } catch (const std::exception& error) {
	state.failure = error.what ();
    } catch (...) {
	state.failure = "unknown exception in callback";
    }
    return LWE_FAILED;
}

lwe_status
install (const Scene& scene, const Bytes& packet, Callback& callback, uint64_t generation = identity.generation) {
    const lwe_scene_evaluator_v1 evaluator {
	sizeof (lwe_scene_evaluator_v1),
	LWE_SCENE_EVALUATOR_VERSION,
	generation,
	packet.data (),
	packet.size (),
	evaluate,
	&callback,
    };
    return lwe_scene_set_evaluator_v1 (scene.handle, &evaluator);
}

void render (
    const Scene& scene, const GlContext& gl, const Callback& callback, lwe_status status = LWE_OK,
    std::string_view reason = {}
) {
    const auto actual = lwe_scene_render (scene.handle, &gl.target);
    require (callback.failure.empty (), callback.failure);
    expectStatus (actual, status, reason);
}

void checkBackground (const GlContext& gl, int ticks) {
    const auto pixel = gl.pixel (140, 48);
    const auto red = (255 * ticks + 8) / 16;
    require (
	std::abs (pixel[0] - red) <= 1 && pixel[1] == 102 && pixel[2] == 204 && pixel[3] == 255,
	"global timer did not advance exactly once per attempted frame"
    );
}

void checkTextureAnimation (const fs::path& root, const GlContext& gl) {
    const auto fixture = root / "tests/rewrite/fixtures/authored-size";
    TemporaryProject project (fixture);
    fs::copy_file (
	root / "crates/scene/tests/fixtures/input_tex/original-compiler-two-sequences.tex",
	project.path / "materials/rectangle.tex", fs::copy_options::overwrite_existing
    );
    struct State {
	uint32_t selected = 2;
	uint32_t calls = 0;
	bool valid = true;
    } state;
    const auto callback = [] (void* userdata, double time, const float* cycle, uint32_t cycleCount, const float* frames,
			      uint32_t frameCount, uint32_t* selected) -> lwe_status {
	auto& state = *static_cast<State*> (userdata);
	++state.calls;
	state.valid = state.valid && time == 2.5 && cycleCount == 3 && frameCount == 3;
	if (cycleCount == 3 && frameCount == 3) {
	    state.valid = state.valid && cycle[0] == 1.0f && cycle[1] == 2.0f && cycle[2] == 2.0f
		&& std::equal (cycle, cycle + 3, frames);
	}
	*selected = state.selected;
	return LWE_OK;
    };
    const Scene scene (project.path, fixture);
    expectStatus (
	lwe_scene_set_texture_animation_evaluator_v1 (scene.handle, identity.generation + 1, callback, &state),
	LWE_STALE_GENERATION
    );
    expectStatus (lwe_scene_set_texture_animation_evaluator_v1 (scene.handle, identity.generation, callback, &state));
    expectStatus (
	lwe_scene_set_texture_animation_evaluator_v1 (scene.handle, identity.generation, callback, &state), LWE_INVALID_ARGUMENT
    );
    scene.update (2.5f);
    expectStatus (lwe_scene_render (scene.handle, &gl.target));
    require (state.valid && state.calls != 0, "TEX duration tables were not passed to the evaluator");
    state.selected = 3;
    scene.update (2.5f);
    expectStatus (lwe_scene_render (scene.handle, &gl.target), LWE_FAILED, "invalid external texture animation frame");
    state.selected = UINT32_MAX;
    scene.update (2.5f);
    expectStatus (lwe_scene_render (scene.handle, &gl.target));
}

void checkScriptTextureAnimation (const fs::path& root, const GlContext& gl) {
    const auto assets = root / "tests/rewrite/fixtures/authored-size";
    TemporaryProject project (assets);
    fs::copy_file (
	root / "crates/scene/tests/fixtures/input_tex/original-compiler-two-sequences.tex",
	project.path / "materials/rectangle.tex", fs::copy_options::overwrite_existing
    );
    const auto scenePath = project.path / "scene.json";
    auto sceneJson = nlohmann::json::parse (std::ifstream (scenePath));
    sceneJson["objects"][0]["visible"] = { { "value", true }, { "script", R"JS(
let next = true;
export let update = function first(value) {
    const a = thisLayer.getTextureAnimation();
    const b = thisLayer.getTextureAnimation();
    const expected = 'play,pause,stop,isPlaying,getFrame,setFrame,join,frameCount,duration,rate';
    if (a === b || a.setFrame === b.setFrame || Object.keys(a).join(',') !== expected)
        return false;
    if (a.setFrame.name !== 'setFrame' || a.setFrame.length !== 1 || !a.isPlaying() || a.frameCount !== 3)
        return false;
    const method = Object.getOwnPropertyDescriptor(a, 'setFrame');
    const rate = Object.getOwnPropertyDescriptor(a, 'rate');
    const count = Object.getOwnPropertyDescriptor(a, 'frameCount');
    if (!method.enumerable || !method.configurable || !method.writable ||
        rate.configurable || !rate.enumerable || typeof rate.set !== 'function' ||
        count.set !== undefined || count.configurable)
        return false;
    const detached = a.setFrame;
    detached(1);
    a.setFrame = () => {};
    if (b.getFrame() !== 1)
        return false;
    a.rate = 2;
    if (b.rate !== 2)
        return false;
    update = function later() {
        next = !next;
        detached(2);
        return next && b.getFrame() === 2;
    };
    return true;
};
)JS" } };
    std::ofstream (scenePath) << sceneJson;
    std::ofstream (project.path / "shaders/rectangle.frag") << R"GLSL(
void main () { gl_FragColor = vec4 (0.25, 0.5, 0.75, 1.0); }
)GLSL";
    const Scene scene (project.path, assets);
    const auto renderVisible = [&] (float time) {
	scene.update (time);
	gl.clearTarget ();
	expectStatus (lwe_scene_render (scene.handle, &gl.target));
	const auto pixel = gl.pixel (80, 48);
	return pixel != background;
    };
    require (renderVisible (0.25f), "texture handle identity, own descriptors or detached invocation changed");
    require (!renderVisible (0.50f), "reassigned module update was not called");
    require (renderVisible (0.75f), "saved texture handle did not retain its layer");
}

void checkImageAndFrames (const fs::path& project, const fs::path& assets, const GlContext& gl) {
    const Scene scene (project, assets);
    const std::array<Eval::ObjectLayout, 1> objects { { { 1, Eval::ObjectKind::Image, {}, {}, {} } } };
    auto packet = assetLayout (objects);
    Callback callback {
	.layout = Eval::decodeAssetLayout (packet),
	.scene = scene.handle,
	.objects = { { 1, { 40, 48, 0 }, { 1, 1, 1 }, 0, true, {} } },
	.expectedInputs = { { { 81, 48, 0 }, { 1, 1, 1 }, { 0, 0, 0 }, false, {}, std::nullopt, true } },
	.checkReentry = true,
	.failure = {},
    };

    expectStatus (install (scene, packet, callback, 41), LWE_STALE_GENERATION, "generation");
    expectStatus (
	install (scene, assetLayout (objects, { 17, 41 }), callback), LWE_INVALID_ARGUMENT, "layout generation"
    );
    auto wrong = objects;
    wrong[0].id = 17;
    expectStatus (install (scene, assetLayout (wrong), callback), LWE_FAILED, "roster mismatch");
    wrong = objects;
    wrong[0].kind = Eval::ObjectKind::Text;
    expectStatus (install (scene, assetLayout (wrong), callback), LWE_FAILED, "roster mismatch");
    wrong = objects;
    wrong[0].parent = 9;
    expectStatus (install (scene, assetLayout (wrong), callback), LWE_FAILED, "roster mismatch");
    wrong = objects;
    wrong[0].layerAdditive.push_back (false);
    expectStatus (install (scene, assetLayout (wrong), callback), LWE_FAILED, "animation layer layout mismatch");
    wrong = objects;
    wrong[0].puppet = Eval::PuppetLayout { 4, {} };
    expectStatus (install (scene, assetLayout (wrong), callback), LWE_FAILED, "puppet presence mismatch");
    expectStatus (install (scene, packet, callback));
    expectStatus (install (scene, packet, callback), LWE_FAILED, "once");
    std::ranges::fill (packet, 0); // The scene must own the descriptor now.

    expectStatus (lwe_scene_set_property (scene.handle, text ("show"), text ("false")));
    callback.time = 1.0f;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (callback.calls == 1 && !callback.checkReentry, "first frame callback count and reentry");
    checkBackground (gl, 1);
    require (
	gl.pixel (40, 48) == rectangle && gl.pixel (80, 48) == gl.pixel (140, 48),
	"external image transform and visible override"
    );
    gl.clearTarget ();
    render (scene, gl, callback);
    require (callback.calls == 1 && gl.pixel (40, 48) == rectangle, "same frame only blits");
    checkBackground (gl, 1);

    expectStatus (lwe_scene_set_property (scene.handle, text ("show"), text ("true")));
    callback.expectedInputs[0].visible = true;
    callback.expectedInputs[0].origin.x = 82;
    callback.objects[0].visible = false;
    callback.expectedFrame = 2;
    callback.time = 2.0f;
    scene.update (callback.time);
    watchedAllocationSize = Eval::frameEncodedSize (callback.layout);
    watchedAllocations = 0;
    render (scene, gl, callback);
    watchedAllocationSize = 0;
    require (watchedAllocations == 0, "steady frame allocated another evaluation output buffer");
    require (callback.calls == 2 && gl.pixel (40, 48) == gl.pixel (140, 48), "external hidden override");
    checkBackground (gl, 2);

    constexpr std::array failures {
	std::pair { Reply::WrongDigest, std::string_view ("layout digest") },
	std::pair { Reply::Short, std::string_view ("packet length") },
	std::pair { Reply::Fail, std::string_view ("evaluation failed") },
    };
    for (const auto& [reply, reason] : failures) {
	callback.reply = reply;
	++callback.expectedFrame;
	callback.time += 1.0f;
	callback.expectedInputs[0].origin.x += 1.0f;
	scene.update (callback.time);
	gl.clearTarget ();
	const unsigned before = callback.calls;
	render (scene, gl, callback, reply == Reply::Short ? LWE_INVALID_ARGUMENT : LWE_FAILED, reason);
	require (
	    callback.calls == before + 1 && gl.pixel (40, 48) == Pixel { 0, 0, 0, 255 }, "failed frame changed target"
	);
	render (scene, gl, callback, LWE_FAILED, "already attempted");
	require (callback.calls == before + 1, "failed frame reevaluated");
    }

    callback.reply = Reply::Valid;
    callback.objects[0].visible = true;
    callback.expectedFrame = 6;
    callback.time = 6.0f;
    callback.expectedInputs[0].origin.x = 86;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (callback.calls == 6 && gl.pixel (40, 48) == rectangle, "new update recovers after failure");
    checkBackground (gl, 6);
}

void checkTextPointSize (const fs::path& project, const GlContext& gl) {
    const TemporaryProject temporary (project);
    const auto path = temporary.path / "scene.json";
    auto authored = nlohmann::json::parse (std::ifstream (path));
    auto layer = authored["objects"][1];
    layer.erase ("parent");
    layer["origin"] = "80 48 0";
    layer["pointsize"] = 12;
    // The fixture's F fills one em. At 300 dpi, 12 points span 50 scene pixels.
    auto draw = [&] {
	authored["objects"] = nlohmann::json::array ({ layer });
	std::ofstream (path) << authored;
	const Scene scene (temporary.path, temporary.path);
	scene.update (0);
	expectStatus (lwe_scene_render (scene.handle, &gl.target));
    };
    draw ();
    require (
	gl.pixel (56, 24)[0] == 255 && gl.pixel (103, 24)[0] == 255 && gl.pixel (56, 71)[0] == 255,
	"12 pt glyph must cover 50 px centered on the origin"
    );
    require (gl.pixel (53, 24) == background && gl.pixel (56, 74) == background, "glyph exceeds 50 px");
    const auto twelvePoints = gl.readTarget ();
    layer["pointsize"] = 12.01;
    draw ();
    require (gl.readTarget () == twelvePoints, "point size must truncate to 26.6 precision");
    for (auto [size, bound] : { std::pair { 0, 1 }, std::pair { 300, 256 } }) {
	layer["pointsize"] = size;
	layer["scale"] = size == 300 ? "0.05 0.05 1" : "1 1 1";
	draw ();
	const auto clamped = gl.readTarget ();
	layer["pointsize"] = bound;
	draw ();
	require (gl.readTarget () == clamped, "point size outside 1..256 was not clamped");
    }
    layer["pointsize"] = 12;
    layer["horizontalalign"] = "right";
    layer["verticalalign"] = "top";
    layer["scale"] = "0.5 0.5 1";
    draw ();
    require (
	gl.pixel (56, 49)[0] == 255 && gl.pixel (78, 49)[0] == 255 && gl.pixel (82, 49) == background,
	"right alignment must precede layer scaling"
    );
    layer["horizontalalign"] = "left";
    layer["verticalalign"] = "bottom";
    layer["text"] = "F\nF";
    draw ();
    require (
	gl.pixel (81, 24)[0] == 255 && gl.pixel (103, 24)[0] == 255 && gl.pixel (81, 46)[0] == 255
	    && gl.pixel (81, 50) == background,
	"bottom alignment must include the second line"
    );
}

void checkText (const fs::path& project, const GlContext& gl) {
    {
	const Scene native (project, project);
	native.update (0);
	expectStatus (lwe_scene_render (native.handle, &gl.target));
	// Scale the child offset (10,2) to (20,3), then rotate it to (-3,20).
	// The resulting (107,56) anchor is centered before rotation. The
	// fixture's F has 4px strokes and a 12px middle bar.
	struct Sample {
	    int x;
	    int y;
	    Pixel color;
	};
	for (const auto& [x, y, color] : std::array<Sample, 9> { {
	    { 98, 27, { 255, 255, 255, 255 } },
	    { 109, 37, { 255, 255, 255, 255 } },
	    { 116, 51, { 255, 255, 255, 255 } },
	    { 109, 27, background },
	    { 116, 38, background },
	    { 93, 51, background },
	    { 121, 51, background },
	    { 98, 22, background },
	    { 98, 58, background },
	} }) {
	    const auto actual = gl.pixel (x, y);
	    require (
		std::abs (actual[0] - color[0]) <= 1 && std::abs (actual[1] - color[1]) <= 1
		    && std::abs (actual[2] - color[2]) <= 1,
		"native Text parent rotation, scale or glyph boundary at " + std::to_string (x) + "," + std::to_string (y)
	    );
	}
    }
    const Scene scene (project, project);
    const std::array<Eval::ObjectLayout, 3> objects { {
	{ 1, Eval::ObjectKind::Base, {}, {}, {} },
	{ 2, Eval::ObjectKind::Text, 1, {}, {} },
	{ 3, Eval::ObjectKind::Text, {}, {}, {} },
    } };
    const auto packet = assetLayout (objects);
    Callback callback {
        .layout = Eval::decodeAssetLayout (packet),
        .scene = scene.handle,
        .objects = {
            {1, {110, 36, 0}, {2, 1.5f, 1}, 1.5707963267948966f, true, {}},
            {2, {50, 48, 0}, {1, 1, 1}, 0, true, {}},
            {3, {34, 66, 0}, {1, 1, 1}, 0, false, {}},
        },
        .expectedInputs = {
            {{110, 36, 0}, {2, 1.5f, 1}, {0, 0, 1.5707963267948966f}, true, {}},
            {{10, 2, 0}, {1, 1, 1}, {0, 0, 0}, true, {}},
            {{34, 66, 0}, {1.5f, 2, 1}, {0, 0, 0}, true, {}},
        },
        .failure = {},
    };
    expectStatus (install (scene, packet, callback));
    scene.update (callback.time);
    render (scene, gl, callback);
    require (callback.calls == 1, "text callback count");
    const auto pixels = gl.readTarget ();
    size_t glyphPixels = 0;
    size_t solidGlyphPixels = 0;
    size_t strayPixels = 0;
    int minX = width;
    int minY = height;
    int maxX = -1;
    int maxY = -1;
    std::map<Pixel, size_t> colors;
    for (int y = 0; y < static_cast<int> (height); ++y) {
	for (int x = 0; x < static_cast<int> (width); ++x) {
	    const auto& pixel = pixels[y * width + x];
	    ++colors[pixel];
	    if (std::equal (pixel.begin (), pixel.begin () + 3, background.begin ())) {
		continue;
	    }
	    minX = std::min (minX, x);
	    minY = std::min (minY, y);
	    maxX = std::max (maxX, x);
	    maxY = std::max (maxY, y);
	    // The 17px mask centered at (50,48) starts at half-pixel coordinates.
	    // Allow one neighboring texel per edge for the filtered scene blit.
	    const bool inGlyph = x >= 42 && x < 58 && y >= 40 && y < 56;
	    if (inGlyph && pixel[0] == 255 && pixel[1] == 255 && pixel[2] == 255) {
		++solidGlyphPixels;
	    }
	    if (x >= 40 && x < 60 && y >= 38 && y < 58) {
		++glyphPixels;
	    } else {
		++strayPixels;
	    }
	}
    }
    if (solidGlyphPixels == 0 || strayPixels != 0) {
	std::cerr << "Text RGB glyph pixels=" << glyphPixels << " solid core=" << solidGlyphPixels
		  << " stray=" << strayPixels << " bounds=(" << minX << ',' << minY << ")-(" << maxX << ',' << maxY
		  << ") GL error=" << glGetError () << '\n';
	std::vector<std::pair<size_t, Pixel>> byFrequency;
	for (const auto& [color, count] : colors) {
	    byFrequency.emplace_back (count, color);
	}
	std::ranges::sort (byFrequency, std::greater {});
	for (const auto& [count, color] :
	     std::span (byFrequency).first (std::min (byFrequency.size (), size_t { 8 }))) {
	    std::cerr << "Text pixels RGBA=(" << +color[0] << ',' << +color[1] << ',' << +color[2] << ',' << +color[3]
		      << ") count=" << count << '\n';
	}
	throw std::runtime_error ("external text position or visibility was ignored");
    }
}

void checkScriptPropertyNotifications (const fs::path& project, const fs::path& assets, const GlContext& gl) {
    const Scene scene (project, assets);
    const std::array<Eval::ObjectLayout, 1> objects { { { 1, Eval::ObjectKind::Image, {}, {}, {} } } };
    const auto packet = assetLayout (objects);
    Callback callback {
	.layout = Eval::decodeAssetLayout (packet),
	.scene = scene.handle,
	.objects = { { 1, { 40, 48, 0 }, { 1, 1, 1 }, 0, true, {} } },
	.expectedInputs = { { { 40, 48, 0 }, { 1, 1, 1 }, { 0, 0, 0 }, true, {}, std::nullopt, true } },
	.time = 1.0f,
	.failure = {},
    };
    expectStatus (install (scene, packet, callback));
    scene.update (callback.time);
    render (scene, gl, callback);
    require (gl.pixel (40, 48) == rectangle && gl.pixel (80, 48) == background, "initial user properties");

    const std::array invalid {
	lwe_plan_property { text ("position"), text ("65") },
	lwe_plan_property { text ("missing"), text ("10") },
    };
    expectStatus (lwe_scene_set_properties (scene.handle, invalid.data (), invalid.size ()), LWE_INVALID_ARGUMENT);
    callback.expectedFrame = 2;
    callback.time = 2.0f;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (gl.pixel (40, 48) == rectangle, "invalid batch applied its first property");

    const std::array valid {
	lwe_plan_property { text ("position"), text ("100") },
	lwe_plan_property { text ("offset"), text ("20") },
    };
    expectStatus (lwe_scene_set_properties (scene.handle, valid.data (), valid.size ()));
    callback.expectedFrame = 3;
    callback.time = 3.0f;
    callback.objects[0].origin.x = 120;
    callback.expectedInputs[0].origin.x = 120;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (gl.pixel (120, 48) == rectangle && gl.pixel (40, 48) == background, "changed user property");

    expectStatus (lwe_scene_set_property (scene.handle, text ("position"), text ("100.0")));
    callback.expectedFrame = 4;
    callback.time = 4.0f;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (gl.pixel (120, 48) == rectangle, "unchanged user property produced an event");

    for (const auto frame : { 5, 6, 7 }) {
	callback.expectedFrame = frame;
	callback.time = static_cast<float> (frame);
	scene.update (callback.time);
	render (scene, gl, callback);
	require (gl.pixel (120, 48) == rectangle, "invalid script return value changed the image");
    }
}

void checkTextChangesAndPointSize (const fs::path& project, const GlContext& gl) {
    const TemporaryProject animated (project);
    const TemporaryProject expected (project);
    const auto path = animated.path / "scene.json";
    const auto authored = nlohmann::json::parse (std::ifstream (path));
    const std::array<std::pair<const char*, float>, 7> frames { {
	{ "F", 3.84375f }, { "FF", 3.84375f }, { "F F", 3.84375f }, { "FéF", 3.84375f },
	{ "", 3.84375f }, { "FF", 5.765625f }, { "F", 3.5f },
    } };
    auto texts = nlohmann::json::array ();
    auto sizes = nlohmann::json::array ();
    for (const auto& [text, size] : frames) {
	texts.push_back (text);
	sizes.push_back (size);
    }
    auto animatedScene = authored;
    auto& layer = animatedScene["objects"][1];
    layer["text"] = { { "value", "F" }, { "script", "export function update() { return " + texts.dump ()
	+ "[Math.floor(engine.time)]; }" } };
    layer["pointsize"] = { { "value", frames.front ().second }, { "script", "export function update() { return " + sizes.dump ()
	+ "[Math.floor(engine.runtime)]; }" } };
    std::ofstream (path) << animatedScene;

    const Scene scene (animated.path, animated.path);
    for (size_t frame = 0; frame < frames.size (); ++frame) {
	const auto& [text, size] = frames[frame];
	auto staticScene = authored;
	staticScene["objects"][1]["text"] = {
	    { "value", "F" }, { "script", "export function update() { return " + nlohmann::json (text).dump () + "; }" },
	};
	staticScene["objects"][1]["pointsize"] = size;
	std::ofstream (expected.path / "scene.json") << staticScene;
	std::vector<Pixel> reference;
	{
	    const Scene fresh (expected.path, expected.path);
	    fresh.update (static_cast<float> (frame));
	    expectStatus (lwe_scene_render (fresh.handle, &gl.target));
	    reference = gl.readTarget ();
	}
	scene.update (static_cast<float> (frame));
	expectStatus (lwe_scene_render (scene.handle, &gl.target));
	require (gl.readTarget () == reference, "Text changes diverged from a fresh scene at frame " + std::to_string (frame));
    }
}

void checkTextScriptWritesBeforeEvaluation (
    const fs::path& project, const fs::path& assets, const fs::path& fonts, const GlContext& gl
) {
    constexpr int earlyImageY = 80;
    constexpr int earlyPixelY = height - earlyImageY; // Authored y is measured from the top.
    constexpr int earlyOutputX = 110;
    const TemporaryProject temporary (project);
    const auto fontPath = fs::path ("materials/fonts/fixture.ttf");
    fs::create_directories ((temporary.path / fontPath).parent_path ());
    fs::copy_file (fonts / fontPath, temporary.path / fontPath);
    const Scene scene (temporary.path, assets);
    const std::array<Eval::ObjectLayout, 4> objects { {
	{ 3, Eval::ObjectKind::Image, {}, {}, {} },
	{ 1, Eval::ObjectKind::Text, {}, {}, {} },
	{ 2, Eval::ObjectKind::Image, {}, {}, {} },
	{ 4, Eval::ObjectKind::Text, {}, {}, {} },
    } };
    const auto packet = assetLayout (objects);
    Callback callback {
	.layout = Eval::decodeAssetLayout (packet),
	.scene = scene.handle,
	.objects = {
	    {3, {earlyOutputX, earlyImageY, 0}, {1, 1, 1}, 0, true, {}},
	    {1, {20, 24, 0}, {1, 1, 1}, 0, false, {}},
	    {2, {120, 48, 0}, {1, 1, 1}, 0, true, {}},
	    {4, {20, 24, 0}, {1, 1, 1}, 0, false, {}},
	},
	.expectedInputs = {
	    {{85, earlyImageY, 0}, {1, 1, 1}, {0, 0, 0}, true, {}},
	    {{20, 24, 0}, {1, 1, 1}, {0, 0, 0}, false, {}},
	    {{90, 48, 0}, {1, 1, 1}, {0, 0, 0}, true, {}},
	    {{20, 24, 0}, {1, 1, 1}, {0, 0, 0}, false, {}},
	},
	.time = 1.0f,
	.failure = {},
    };

    expectStatus (install (scene, packet, callback));
    callback.expectedInputs[0].scriptWroteOrigin = true;
    callback.expectedInputs[2].scriptWroteOrigin = true;
    callback.expectedInputs[3].originTimelineTime = 0.0f;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (callback.calls == 1, "Text wrote after the initial evaluation");
    require (
	gl.pixel (earlyOutputX, earlyPixelY) == rectangle && gl.pixel (60, earlyPixelY) == background,
	"Image drawn before Text did not use the same frame's write"
    );
    require (
	gl.pixel (120, 48) == rectangle && gl.pixel (40, 48) == background,
	"Image drawn after Text did not use the same frame's write"
    );
    render (scene, gl, callback);
    require (callback.calls == 1, "successful frame reran the Text script or evaluator");

    callback.expectedFrame = 2;
    callback.time = 2.0f;
    callback.expectedInputs[3].originTimelineTime = 1.0f;
    callback.reply = Reply::WrongRevision;
    scene.update (callback.time);
    gl.clearTarget ();
    render (scene, gl, callback, LWE_FAILED, "frame identity");
    constexpr Pixel cleared { 0, 0, 0, 255 };
    require (
	callback.calls == 2 && gl.pixel (earlyOutputX, earlyPixelY) == cleared && gl.pixel (120, 48) == cleared,
	"invalid evaluation revision drew to the target"
    );
    render (scene, gl, callback, LWE_FAILED, "already attempted");
    require (callback.calls == 2, "failed-frame retry reran the evaluator");

    callback.expectedFrame = 3;
    callback.time = 3.0f;
    callback.expectedInputs[0].origin.x = 130;
    callback.expectedInputs[2].origin.x = 100;
    callback.expectedInputs[3].originTimelineTime = 2.0f;
    callback.objects[0].origin.x = 25;
    callback.objects[2].origin.x = 40;
    callback.reply = Reply::Valid;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (
	callback.calls == 3 && gl.pixel (25, earlyPixelY) == rectangle && gl.pixel (earlyOutputX, earlyPixelY) == background
	    && gl.pixel (40, 48) == rectangle && gl.pixel (120, 48) == background,
	"Text script advanced on a failed-frame retry or evaluation did not recover"
    );
}

Eval::Sha256Digest readMdlDigest (const fs::path& path) {
    std::ifstream input (path, std::ios::binary);
    require (static_cast<bool> (input), "fixture MDL missing");
    const Bytes bytes { std::istreambuf_iterator<char> (input), std::istreambuf_iterator<char> () };
    return Eval::sha256 (bytes);
}

void checkPuppet (const fs::path& project, const GlContext& gl) {
    const TemporaryProject temporary (project);
    const auto scenePath = temporary.path / "scene.json";
    auto sceneInput = nlohmann::json::parse (std::ifstream (scenePath));
    sceneInput["objects"][0]["animationlayers"][0]["rate"] = { { "value", 1 }, { "user", "rate" } };
    auto hiddenImage = sceneInput["objects"][1];
    hiddenImage["id"] = 3;
    hiddenImage["origin"] = "20 48 0";
    hiddenImage["visible"] = false;
    hiddenImage["animationlayers"][0]["visible"] = true;
    sceneInput["objects"].push_back (std::move (hiddenImage));
    std::ofstream (scenePath) << sceneInput;
    const auto projectPath = temporary.path / "project.json";
    auto projectInput = nlohmann::json::parse (std::ifstream (projectPath));
    projectInput["general"]["properties"]["rate"] = { { "type", "slider" }, { "value", 1 }, { "min", -1 }, { "max", 1 } };
    std::ofstream (projectPath) << projectInput;
    const auto mdlPath = temporary.path / "models/card.mdl";
    const Eval::PuppetLayout mdl { 4, readMdlDigest (mdlPath) };
    const auto initialLegacyCalls = legacySkinCalls;
    const Scene scene (temporary.path, temporary.path);
    require (fs::remove (mdlPath), "could not remove loaded puppet asset");
    const std::array<Eval::ObjectLayout, 3> objects { {
	{ 1, Eval::ObjectKind::Image, {}, mdl, { false, false } },
	{ 2, Eval::ObjectKind::Image, {}, mdl, { false } },
	{ 3, Eval::ObjectKind::Image, {}, mdl, { false } },
    } };
    const auto packet = assetLayout (objects);
    Callback callback {
        .layout = Eval::decodeAssetLayout (packet),
        .scene = scene.handle,
        .objects = {
            {1, {80, 48, 0}, {1, 1, 1}, 0, true, {{30, 12, 0}, {54, 12, 0}, {54, -12, 0}, {30, -12, 0}}},
            {2, {40, 48, 0}, {1, 1, 1}, 0, false, {{-12, 12, 0}, {12, 12, 0}, {12, -12, 0}, {-12, -12, 0}}},
            {3, {20, 48, 0}, {1, 1, 1}, 0, false, {{-12, 12, 0}, {12, 12, 0}, {12, -12, 0}, {-12, -12, 0}}},
        },
        .expectedInputs = {
            {{80, 48, 0}, {1, 1, 1}, {0, 0, 0}, true, {{7, 1, 0.5f, true, 1.0f / 60}, {256, 1, 0.5f, true, 1.0f / 60}}},
            {{40, 48, 0}, {1, 1, 1}, {0, 0, 0}, true, {{7, 1, 1, false, 0.0f}}},
            {{20, 48, 0}, {1, 1, 1}, {0, 0, 0}, false, {{7, 1, 1, true, 1.0f / 60}}},
        },
        .time = 0.25f,
        .failure = {},
    };

    auto wrong = objects;
    // Both images used the same path. The second descriptor still needs its own match.
    wrong[1].puppet->mdlSha256[0] ^= 1;
    expectStatus (install (scene, assetLayout (wrong), callback), LWE_FAILED, "puppet hash mismatch");
    wrong = objects;
    wrong[0].puppet->vertexCount = 3;
    expectStatus (install (scene, assetLayout (wrong), callback), LWE_FAILED, "puppet vertex count mismatch");
    wrong = objects;
    wrong[0].layerAdditive[0] = true;
    expectStatus (install (scene, assetLayout (wrong), callback), LWE_FAILED, "animation layer layout mismatch");
    expectStatus (install (scene, packet, callback));
    scene.update (callback.time);
    render (scene, gl, callback);
    require (
	callback.calls == 1 && gl.pixel (122, 48) != background && gl.pixel (80, 48) == background
	    && gl.pixel (40, 48) == background,
	"puppet did not use supplied displaced pose and hidden sibling"
    );
    require (legacySkinCalls == initialLegacyCalls, "external puppet used native skinning");

    auto& layers = callback.expectedInputs[0].layers;
    auto& hiddenLayers = callback.expectedInputs[2].layers;
    expectStatus (lwe_scene_set_property (scene.handle, text ("rate"), text ("0")));
    callback.time = 4.0f;
    callback.expectedFrame = 2;
    layers[0].rate = 0.0f;
    layers[1].clipTime = 2.0f / 60.0f;
    hiddenLayers[0].clipTime = 2.0f / 60.0f;
    scene.update (callback.time);
    render (scene, gl, callback);

    expectStatus (lwe_scene_set_property (scene.handle, text ("rate"), text ("-1")));
    callback.time = 8.0f;
    callback.expectedFrame = 3;
    layers[0].rate = -1.0f;
    layers[0].clipTime = 0.0f;
    layers[1].clipTime = *layers[1].clipTime + 1.0f / 60.0f;
    hiddenLayers[0].clipTime = *hiddenLayers[0].clipTime + 1.0f / 60.0f;
    scene.update (callback.time);
    render (scene, gl, callback);

    callback.time = 12.0f;
    callback.expectedFrame = 4;
    callback.cameraSelected = true;
    callback.cameraOrigin = { -69.282032f, 0, 40.0f };
    callback.cameraOrientation = glm::angleAxis (-glm::radians (60.0f), glm::vec3 (0, 1, 0));
    callback.objects[0].origin.z = -24.0f;
    expectStatus (lwe_scene_set_property (scene.handle, text ("rate"), text ("0")));
    layers[0].rate = 0.0f;
    layers[1].clipTime = *layers[1].clipTime + 1.0f / 60.0f;
    hiddenLayers[0].clipTime = *hiddenLayers[0].clipTime + 1.0f / 60.0f;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (
	gl.pixel (80, 48) != background && gl.pixel (100, 48) == background,
	"the final puppet pass must project the evaluated layer depth"
    );
}

void checkEffectVisibility (const fs::path& project, const GlContext& gl) {
    TemporaryProject fixture (project);
    std::ifstream sceneInput (fixture.path / "scene.json");
    auto sceneJson = nlohmann::json::parse (sceneInput);
    sceneJson["objects"].erase (1);
    auto& image = sceneJson["objects"].at (0);
    image["effects"] = nlohmann::json::parse (R"([
        {"id": 1, "file": "effects/intermediate.json", "visible": {"value": false, "user": "mirror"}},
        {"id": 2, "file": "effects/mirror.json", "visible": {"value": true, "user": "final"}}
    ])");
    std::ofstream (fixture.path / "scene.json") << sceneJson;
    std::ofstream (fixture.path / "effects/intermediate.json") << R"({
        "fbos": [{"name": "_rt_intermediate"}],
        "passes": [{"material": "materials/mirror.json", "target": "_rt_intermediate"}]
    })";
    std::ofstream (fixture.path / "project.json") << R"({
        "title": "Live effect visibility", "type": "scene", "file": "scene.json",
        "general": {"properties": {
            "mirror": {"type": "bool", "value": false},
            "final": {"type": "bool", "value": true}
        }}
    })";

    const Scene scene (fixture.path, fixture.path);
    const auto draw = [&] (float time, Pixel expected) {
	scene.update (time);
	gl.clearTarget ();
	expectStatus (lwe_scene_render (scene.handle, &gl.target));
	const auto pixel = gl.pixel (119, 48);
	require (gl.pixel (80, 48) == background && pixel == expected,
	    "effect visibility at " + std::to_string (time) + " drew RGB "
		+ std::to_string (pixel[0]) + "," + std::to_string (pixel[1]) + "," + std::to_string (pixel[2]));
    };
    constexpr Pixel green { 32, 184, 144, 255 };
    draw (0.25f, green);
    expectStatus (lwe_scene_set_property (scene.handle, text ("mirror"), text ("true")));
    draw (1, rectangle);
    expectStatus (lwe_scene_set_property (scene.handle, text ("final"), text ("false")));
    draw (2, green);
    expectStatus (lwe_scene_set_property (scene.handle, text ("mirror"), text ("false")));
    draw (3, rectangle);
}

void checkEffectThumbnail (const fs::path& project, const fs::path& art, const GlContext& gl) {
    TemporaryProject fixture (project);
    fs::create_directory (fixture.path / "effects");
    std::ifstream sceneInput (fixture.path / "scene.json");
    auto sceneJson = nlohmann::json::parse (sceneInput);
    sceneJson["objects"][0]["effects"] = nlohmann::json::array ({
	{
	    { "file", "effects/cover.json" },
	    { "visible", {
		{ "value", false },
		{ "script", R"(
		    let cancelHide;
		    export function mediaThumbnailChanged(event) {
			if (cancelHide) cancelHide();
			thisObject.visible = event.hasThumbnail && Math.abs(event.primaryColor.x - 32 / 255) < 0.01
			    && Math.abs(event.primaryColor.y - 112 / 255) < 0.01
			    && Math.abs(event.primaryColor.z - 64 / 255) < 0.01
			    && event.highContrastColor.x === 1;
			if (event.hasThumbnail) {
			    cancelHide = engine.setTimeout(() => { thisObject.visible = false; }, 250);
			}
		    }
		)" },
	    } },
	},
    });
    std::ofstream (fixture.path / "scene.json") << sceneJson;
    std::ofstream (fixture.path / "effects/cover.json") << R"({
        "passes": [{"material": "materials/cover-effect.json"}]
    })";
    std::ofstream (fixture.path / "materials/cover-effect.json") << R"({
        "passes": [{"shader": "cover-effect"}]
    })";
    fs::copy_file (fixture.path / "shaders/rectangle.vert", fixture.path / "shaders/cover-effect.vert");
    std::ofstream (fixture.path / "shaders/cover-effect.frag") << R"(
        uniform sampler2D g_Texture0;
        varying vec2 v_TexCoord;
        void main() { gl_FragColor = texSample2D(g_Texture0, v_TexCoord).bgra; }
    )";

    const Scene scene (fixture.path, fixture.path);
    const auto url = "file://" + art.string ();
    constexpr Pixel swapped { 32, 80, 224, 255 };
    const auto draw = [&] (float time, std::string_view artwork, Pixel expected, double position = 0) {
	scene.update (time, {}, {}, artwork, position);
	gl.clearTarget ();
	expectStatus (lwe_scene_render (scene.handle, &gl.target));
	require (gl.pixel (80, 48) == expected, "thumbnail effect visibility at " + std::to_string (time));
    };
    draw (0, {}, rectangle);
    draw (0.25f, url, swapped);
    draw (0.375f, url, swapped, 1'000'000);
    draw (0.5f, url, rectangle, 10'000'000);
    draw (0.75f, {}, rectangle);
    draw (1.0f, url, swapped);
    draw (1.125f, {}, rectangle);
    draw (1.25f, "file:///nonexistent/lwe-fixture-cover.ppm", rectangle);
}

void checkSceneScriptPointer (const fs::path& project, const GlContext& gl) {
    TemporaryProject fixture (project);
    const auto path = fixture.path / "scene.json";
    auto authored = nlohmann::json::parse (std::ifstream (path));
    authored["objects"].push_back (
	{ { "id", 10 }, { "name", "Pointer test parent" }, { "solid", true }, { "origin", "0 0 0" } }
    );
    authored["objects"][0]["parent"] = 10;
    authored["objects"][0]["solid"] = true;
    authored["objects"][0]["visible"] = false;
    authored["objects"][0]["origin"] = { { "value", "80 48 0" }, { "script", R"JS(
            let dragging = false;
            let released = false;
            let origin;
            let parent;
            export function init(value) { parent = thisLayer.getParent(); }
            export function cursorEnter() { thisLayer.visible = true; }
            export function cursorLeave() { thisLayer.visible = false; }
            export function cursorDown(event) {
                released = false;
                dragging = parent.name === "Pointer test parent" && input.cursorLeftDown
                    && Math.abs(event.localPosition.x - 32) < 0.01
                    && Math.abs(input.cursorWorldPosition.y - event.worldPosition.y) < 0.01;
            }
            export function cursorMove(event) {
                if (dragging) origin = event.worldPosition.add(new Vec3(0, 0, 0));
            }
            export function cursorUp() {
                dragging = false;
                released = !input.cursorLeftDown;
                thisLayer.visible = true;
            }
            export function cursorClick() {
                if (released) origin = new Vec3(40, 24, 0);
            }
            export function update(value) { return origin || value; }
        )JS" } };
    std::ofstream (path) << authored;

    const Scene scene (fixture.path, project);
    const auto frame = [&] (float time, float x, float y, uint32_t buttons) {
	scene.update (time, {}, {}, {}, 0, x, y, buttons);
	expectStatus (lwe_scene_render (scene.handle, &gl.target));
    };
    frame (0, -1, -1, 0);
    require (gl.pixel (80, 48) == background, "the Solid handle starts hidden");
    frame (0.1f, 80, 48, 0);
    require (gl.pixel (80, 48) == rectangle, "entering a hidden Solid handle reveals it");
    frame (0.2f, 80, 48, 2);
    frame (0.3f, 80, 48, 0);
    require (gl.pixel (80, 48) == rectangle, "right click does not fire cursorClick");

    frame (0.4f, 80, 48, 1);
    frame (0.5f, 127, 71, 1);
    require (gl.pixel (80, 48) == background, "leaving the dragged layer dispatches cursorLeave");
    frame (0.6f, -1, -1, 0);
    require (
	gl.pixel (127, 71) == rectangle && gl.pixel (127, 25) == background && gl.pixel (40, 24) == background,
	"drag moves the layer to the pointer and releasing off the canvas cancels click"
    );
    frame (0.7f, 40, 24, 0);
    require (
	gl.pixel (127, 71) == rectangle && gl.pixel (40, 24) == background,
	"release outside the canvas ends the SceneScript drag"
    );

    const std::array click { lwe_scene_pointer_sample { 127, 71, 1 }, lwe_scene_pointer_sample { 127, 71, 0 } };
    scene.update (0.8f, {}, {}, {}, 0, 127, 71, 0, click);
    expectStatus (lwe_scene_render (scene.handle, &gl.target));
    require (
	gl.pixel (40, 72) == rectangle && gl.pixel (127, 71) == background,
	"releasing on the same layer calls cursorUp before cursorClick"
    );
}

void checkEvaluatedAlpha (const fs::path& project, const GlContext& gl) {
    TemporaryProject fixture (project);
    std::ofstream (fixture.path / "materials/rectangle.json") << R"({
        "passes": [{"shader": "rectangle", "textures": ["rectangle"], "blending": "translucent"}]
    })";
    std::ofstream (fixture.path / "shaders/rectangle.frag") << R"(
        uniform sampler2D g_Texture0;
        uniform float g_Alpha;
        varying vec2 v_TexCoord;
        void main() {
            gl_FragColor = texSample2D(g_Texture0, v_TexCoord);
            gl_FragColor.a *= g_Alpha;
        }
    )";
    const Scene scene (fixture.path, fixture.path);
    const std::array<Eval::ObjectLayout, 1> objects { { { 1, Eval::ObjectKind::Image, {}, {}, {} } } };
    const auto packet = assetLayout (objects);
    Callback callback {
	.layout = Eval::decodeAssetLayout (packet),
	.scene = scene.handle,
	.objects = { { 1, { 80, 48, 0 }, { 1, 1, 1 }, 0, true, {}, 0.5f } },
	.expectedInputs = { { { 80, 48, 0 }, { 1, 1, 1 }, {}, true, {} } },
	.failure = {},
    };
    expectStatus (install (scene, packet, callback));
    scene.update (callback.time);
    render (scene, gl, callback);
    const auto sample = gl.pixel (80, 48);
    const Pixel midpoint { 138, 91, 118, 255 };
    for (size_t channel = 0; channel < sample.size (); ++channel) {
	require (std::abs (sample[channel] - midpoint[channel]) <= 1, "evaluated alpha blend differs");
    }
    ++callback.expectedFrame;
    callback.time += 0.1f;
    callback.objects[0].alpha = 1.0f;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (gl.pixel (80, 48) == rectangle, "evaluated alpha did not update the existing pass");
}

void checkEvaluatedCameraProjection (const fs::path& project, const GlContext& gl, float commonZoom = 1.0f) {
    TemporaryProject fixture (project);
    const auto file = fixture.path / "scene.json";
    std::ifstream input (file);
    auto sceneJson = nlohmann::json::parse (input);
    input.close ();
    sceneJson["general"]["zoom"] = commonZoom;
    std::ofstream (file) << sceneJson;
    const Scene scene (fixture.path, fixture.path);
    const std::array<Eval::ObjectLayout, 1> objects { { { 1, Eval::ObjectKind::Image, {}, {}, {} } } };
    const auto packet = assetLayout (objects);
    Callback callback {
	.layout = Eval::decodeAssetLayout (packet),
	.scene = scene.handle,
	.objects = { { 1, { 80, 48, 0 }, { 1, 1, 1 }, 0, true, {} } },
	.expectedInputs = { { { 80, 48, 0 }, { 1, 1, 1 }, {}, true, {} } },
	.failure = {},
    };
    expectStatus (install (scene, packet, callback));
    callback.cameraSelected = true;
    const auto draw = [&] (float zoom, Pixel edge) {
	callback.cameraZoom = zoom;
	scene.update (callback.time);
	render (scene, gl, callback);
	require (gl.pixel (80, 48) == rectangle && gl.pixel (44, 48) == edge, "camera zoom projection");
	++callback.expectedFrame;
	callback.time += 0.1f;
    };
    draw (1.0f, background);
    draw (2.0f, rectangle);
    draw (1e-30f, background);
    draw (2.0f, rectangle);
    callback.cameraOrigin.z = 20.0f;
    draw (1.0f, background);
    callback.cameraOrigin.z = 1200.0f;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (gl.pixel (80, 48) == background, "selected camera depth must apply the far clip plane");
}

void checkSelectedCameraViewOverride (const fs::path& project, const GlContext& gl) {
    TemporaryProject fixture (project);
    const auto file = fixture.path / "scene.json";
    std::ifstream input (file);
    auto authored = nlohmann::json::parse (input);
    input.close ();
    authored["camera"]["up"] = "1 0 0";
    std::ofstream (file) << authored;
    const Scene scene (fixture.path, fixture.path);
    const std::array<Eval::ObjectLayout, 1> objects { { { 1, Eval::ObjectKind::Image, {}, {}, {} } } };
    const auto packet = assetLayout (objects);
    Callback callback {
	.layout = Eval::decodeAssetLayout (packet),
	.scene = scene.handle,
	.objects = { { 1, { 80, 48, 0 }, { 1, 1, 1 }, 0, true, {} } },
	.expectedInputs = { { { 80, 48, 0 }, { 1, 1, 1 }, {}, true, {} } },
	.failure = {},
    };
    expectStatus (install (scene, packet, callback));
    for (const bool selected : { false, true, false }) {
	callback.cameraSelected = selected;
	scene.update (callback.time);
	render (scene, gl, callback);
	require (gl.pixel (56, 48) == (selected ? rectangle : background), "selected camera must replace the base view");
	++callback.expectedFrame;
	callback.time += 0.1f;
    }
}

void checkTimelineEvent (const fs::path& project, const fs::path& assets, const fs::path& tone, const GlContext& gl) {
    using namespace std::chrono_literals;
    TemporaryProject fixture (project);
    fs::copy_file (tone, fixture.path / "tone.wav");
    const auto pcm = fixture.path / "output.pcm";
    require (setenv ("SDL_AUDIODRIVER", "disk", 1) == 0, "could not select isolated audio output");
    require (setenv ("SDL_DISKAUDIOFILE", pcm.c_str (), 1) == 0, "could not set isolated audio output");

    const Scene scene (fixture.path, assets, true);
    static size_t selected = 0;
    selected = 0;
    const auto select = [] (
	uint32_t mode, uint32_t fps, uint32_t length, float elapsed, const uint64_t* frames, size_t events,
	lwe_scene_timeline_event_cursor* cursor, lwe_scene_timeline_event_range* ranges, size_t capacity,
	size_t* written
    ) -> lwe_status {
	if (mode != 0 || fps != 10 || length != 10 || events != 3 || capacity == 0 || cursor->cycle != 0.0
	    || cursor->next > events || frames[0] != 5 || frames[1] != 7 || frames[2] != 7) {
	    return LWE_INVALID_ARGUMENT;
	}
	++selected;
	const auto first = cursor->next;
	while (cursor->next < events && static_cast<float> (frames[cursor->next]) / fps <= elapsed) {
	    ++cursor->next;
	}
	*written = 0;
	if (cursor->next != first) {
	    ranges[0] = { 0.0, first, cursor->next - first };
	    *written = 1;
	}
	return LWE_OK;
    };
    expectStatus (lwe_scene_set_timeline_event_selector_v1 (scene.handle, identity.generation + 1, select), LWE_STALE_GENERATION);
    expectStatus (lwe_scene_set_timeline_event_selector_v1 (scene.handle, identity.generation, select));
    expectStatus (lwe_scene_set_timeline_event_selector_v1 (scene.handle, identity.generation, select), LWE_INVALID_ARGUMENT);
    const std::array<Eval::ObjectLayout, 2> objects {
	{ { 1, Eval::ObjectKind::Image, {}, {}, {} }, { 2, Eval::ObjectKind::Sound, {}, {}, {} } }
    };
    const auto packet = assetLayout (objects);
    Callback callback {
	.layout = Eval::decodeAssetLayout (packet),
	.scene = scene.handle,
	.objects = {
	    { 1, { 30, 48, 0 }, { 1, 1, 1 }, 0, false, {} },
	    { 2, {}, { 1, 1, 1 }, 0, true, {} },
	},
	.expectedInputs = {
	    { .origin = { 30, 48, 0 }, .scale = { 1, 1, 1 }, .angles = {}, .visible = false,
	      .layers = {}, .scriptWroteVisible = true },
	    { {}, { 1, 1, 1 }, {}, true, {} },
	},
	.failure = {},
    };
    expectStatus (install (scene, packet, callback));
    const auto drawAt = [&] (float time) {
	callback.time = time;
	scene.update (time);
	render (scene, gl, callback);
	++callback.expectedFrame;
    };
    const auto audible = [&] {
	std::ifstream output (pcm, std::ios::binary);
	float sample = 0;
	while (output.read (reinterpret_cast<char*> (&sample), sizeof sample)) {
	    if (std::abs (sample) > 0.001f) {
		return true;
	    }
	}
	return false;
    };
    const auto waitForPcm = [&] (uintmax_t after) {
	const auto until = std::chrono::steady_clock::now () + 2s;
	std::error_code error;
	while (std::chrono::steady_clock::now () < until) {
	    if (const auto size = fs::file_size (pcm, error); !error && size > after) {
		return size;
	    }
	    std::this_thread::sleep_for (5ms);
	}
	throw std::runtime_error ("isolated audio output did not write PCM");
    };

    drawAt (0.4f);
    require (gl.pixel (30, 48) == background, "rectangle visible before the cue");
    const auto beforeUpdate = waitForPcm (65536);
    require (!audible (), "sound before the timeline cue");

    expectStatus (lwe_scene_set_property (scene.handle, text ("position"), text ("100")));
    callback.time = 0.8f;
    scene.update (callback.time);
    waitForPcm (beforeUpdate + 65536);
    require (!audible (), "frame update played audio before rendering the cue frame");
    callback.expectedInputs[0].visible = true;
    callback.objects[0].visible = true;
    render (scene, gl, callback);
    ++callback.expectedFrame;
    require (gl.pixel (30, 48) == rectangle, "crossed events must run in order before script update and drawing");
    const auto until = std::chrono::steady_clock::now () + 2s;
    while (!audible () && std::chrono::steady_clock::now () < until) {
	std::this_thread::sleep_for (5ms);
    }
    require (audible (), "timeline cue did not reach the PCM output");

    for (const float time : { 0.8f, 0.6f, 1.1f }) {
	drawAt (time);
	require (gl.pixel (30, 48) == rectangle, "single timeline replayed a delivered cue");
    }
    require (selected == 5, "every rendered cue frame must call the host selector");
}

void checkScriptAudioBuffers (const fs::path& project, const fs::path& assets, const GlContext& gl) {
    TemporaryProject fixture (project);
    const auto path = fixture.path / "scene.json";
    std::ifstream input (path);
    auto authored = nlohmann::json::parse (input);
    input.close ();
    authored["objects"][0]["origin"]["script"] = R"js(
	const small = engine.registerAudioBuffers(engine.AUDIO_RESOLUTION_16);
	const medium = engine.registerAudioBuffers(engine.AUDIO_RESOLUTION_32);
	const large = engine.registerAudioBuffers(engine.AUDIO_RESOLUTION_64);
	const held = small.average;
	let valid = [small, medium, large].every((bands, i) =>
	    ['average', 'left', 'right'].every(key =>
		bands[key] instanceof Float32Array && bands[key].length === 16 * (2 ** i))
	    && bands.left !== bands.right && bands.right !== bands.average && bands.average !== bands.left);
	try { engine.registerAudioBuffers(16.5); valid = false; } catch (error) {}
	let sampled = 0;
	let mediaSample = 0;
	engine.setTimeout(() => { sampled = held[15]; }, 0);
	export function mediaPropertiesChanged(event) {
	    if (event.title === 'Audio test') mediaSample = held[15];
	}
	export function update(value) {
	    const current = held[15];
	    const matches = engine.runtime === 1
		? sampled === 0.25 && mediaSample === 0.25 && current === 0.25
		    && small.left[15] === 0.5 && small.right[15] === 0
		    && medium.left[31] === 0.5 && medium.right[31] === 0.25
		    && large.left[63] === 0 && large.right[63] === 1.5 && large.average[63] === 0.75
		: current === 0.5 && small.left[15] === 0.25 && small.right[15] === 0.75
		    && medium.left.length === 0 && medium.right[31] === 0.125 && large.right[63] === 0;
	    if (engine.runtime === 1) medium.left.buffer.transfer();
	    return { x: valid && held === small.average && matches ? (engine.runtime === 1 ? 40 : 110) : 80,
		     y: value.y, z: value.z };
	}
    )js";
    std::ofstream (path) << authored;
    const Scene scene (fixture.path, assets);
    lwe_scene_audio_bands bands {};
    bands.left.audio16[15] = 0.5f;
    bands.left.audio32[31] = 0.5f;
    bands.right.audio32[31] = 0.25f;
    bands.right.audio64[63] = 1.5f;
    scene.update (1, bands, "Audio test");
    expectStatus (lwe_scene_render (scene.handle, &gl.target));
    require (gl.pixel (40, 48) == rectangle, "script must see current audio in media, timer and update callbacks");
    bands = {};
    bands.left.audio16[15] = 0.25f;
    bands.right.audio16[15] = 0.75f;
    bands.right.audio32[31] = 0.125f;
    scene.update (2, bands);
    expectStatus (lwe_scene_render (scene.handle, &gl.target));
    require (gl.pixel (110, 48) == rectangle, "retained audio array must contain the second frame's spectrum");
}

void checkShaderAudioUniforms (const fs::path& project, const GlContext& gl) {
    TemporaryProject fixture (project);
    std::ofstream (fixture.path / "shaders/rectangle.frag") << R"(
	uniform float g_AudioSpectrum16Left[16];
	uniform float g_AudioSpectrum16Right[16];
	uniform float g_AudioSpectrum32Left[32];
	uniform float g_AudioSpectrum32Right[32];
	uniform float g_AudioSpectrum64Left[64];
	uniform float g_AudioSpectrum64Right[64];
	void main() {
	    vec3 left = vec3(g_AudioSpectrum16Left[15], g_AudioSpectrum32Left[31], g_AudioSpectrum64Left[63]);
	    vec3 right = vec3(g_AudioSpectrum16Right[15], g_AudioSpectrum32Right[31], g_AudioSpectrum64Right[63]);
	    gl_FragColor = vec4(0.5 * (left - right) + vec3(0.5), 1.0);
	}
    )";
    const Scene scene (fixture.path, fixture.path);
    lwe_scene_audio_bands bands {};
    bands.left.audio16[15] = 0.75f;
    bands.right.audio16[15] = 0.25f;
    bands.left.audio32[31] = 0.25f;
    bands.right.audio32[31] = 0.75f;
    bands.left.audio64[63] = 0.875f;
    bands.right.audio64[63] = 0.125f;
    const auto draw = [&] (float time, Pixel expected) {
	scene.update (time, bands);
	expectStatus (lwe_scene_render (scene.handle, &gl.target));
	const auto actual = gl.pixel (80, 48);
	for (size_t channel = 0; channel < actual.size (); ++channel) {
	    require (std::abs (actual[channel] - expected[channel]) <= 1, "shader stereo spectrum differs");
	}
    };
    draw (1, { 191, 64, 223, 255 });
    std::swap (bands.left, bands.right);
    draw (2, { 64, 191, 32, 255 });
}

void checkRepeatingTimelineEvents (
    const fs::path& project, const fs::path& assets, const GlContext& gl, std::string_view mode,
    const nlohmann::json& events, std::string_view trace, std::span<const std::pair<float, Pixel>> samples,
    unsigned fps = 10, unsigned length = 10
) {
    TemporaryProject fixture (project);
    const auto path = fixture.path / "scene.json";
    std::ifstream input (path);
    auto sceneJson = nlohmann::json::parse (input);
    input.close ();
    auto& objects = sceneJson.at ("objects");
    objects.erase (1);
    auto& object = objects.at (0);
    auto& options = object.at ("origin").at ("animation").at ("options");
    options["mode"] = mode;
    options["events"] = events;
    options["fps"] = fps;
    options["length"] = length;
    object.at ("visible")["script"]
	= "let trace = ''; export function animationEvent(event) { trace += event.name; } "
	  "export function update() { return trace === '" + std::string (trace) + "'; }";
    std::ofstream (path) << sceneJson;

    const Scene scene (fixture.path, assets);
    for (const auto& [time, expected] : samples) {
	scene.update (time);
	expectStatus (lwe_scene_render (scene.handle, &gl.target));
	require (gl.pixel (30, 48) == expected, std::string (mode) + " timeline event order or count changed");
    }
}

void checkRepeatingTimelineEvents (const fs::path& project, const fs::path& assets, const GlContext& gl) {
    const std::array<std::pair<float, Pixel>, 5> loop { { { 0.0f, background }, { 0.9f, background },
	{ 1.0f, rectangle }, { 1.0f, rectangle }, { 2.1f, background } } };
    checkRepeatingTimelineEvents (
	project, assets, gl, "loop", nlohmann::json::array ({
	    { { "frame", 0 }, { "name", "S" } }, { { "frame", 10 }, { "name", "E" } }
	}), "SES", loop
    );
    constexpr float boundary = static_cast<float> (17.0 / 30.0);
    const std::array<std::pair<float, Pixel>, 3> roundedLoop {{
	{ std::nextafter (boundary, 0.0f), background },
	{ boundary, rectangle },
	{ boundary, rectangle },
    }};
    checkRepeatingTimelineEvents (
	project, assets, gl, "loop", nlohmann::json::array ({
	    { { "frame", 0 }, { "name", "S" } }, { { "frame", 17 }, { "name", "E" } }
	}), "SES", roundedLoop, 30, 17
    );
    const std::array<std::pair<float, Pixel>, 4> mirror { { { 0.0f, background }, { 1.0f, background },
	{ 2.0f, rectangle }, { 2.0f, rectangle } } };
    checkRepeatingTimelineEvents (
	project, assets, gl, "mirror", nlohmann::json::array ({
	    { { "frame", 0 }, { "name", "S" } }, { { "frame", 4 }, { "name", "A" } },
	    { { "frame", 4 }, { "name", "B" } }, { { "frame", 10 }, { "name", "E" } }
	}), "SABEABS", mirror
    );
}

void checkStartsPausedTimeline (
    const fs::path& project, const fs::path& assets, const GlContext& gl, bool withCue, unsigned links = 0
) {
    TemporaryProject fixture (project);
    const auto path = fixture.path / "scene.json";
    std::ifstream input (path);
    auto json = nlohmann::json::parse (input);
    input.close ();
    auto& objects = json.at ("objects");
    objects.erase (1);
    auto& options = objects.at (0).at ("origin").at ("animation").at ("options");
    options["startpaused"] = true;
    options["name"] = "position";
    options["events"] = withCue ? nlohmann::json::array ({ { { "frame", 5 }, { "name", "cue" } } })
				: nlohmann::json (nullptr);
    if (links != 0) {
	options["children"] = nlohmann::json::array ({ { { "key", "scale" } } });
	auto child = objects[0]["origin"]["animation"];
	child["options"].erase ("startpaused");
	child["options"].erase ("name");
	child["options"].erase ("children");
	child["options"]["parent"] = { { "key", "origin" } };
	child["options"]["events"] = nlohmann::json::array ({ { { "frame", 5 }, { "name", "cue" } } });
	if (links == 2) {
	    auto leaf = child;
	    leaf["options"]["parent"]["key"] = "scale";
	    objects[0]["angles"] = { { "value", "0 0 0" }, { "animation", std::move (leaf) } };
	    child["options"].erase ("events");
	    child["options"]["children"] = nlohmann::json::array ({ nlohmann::json { { "key", "angles" } } });
	}
	objects[0]["scale"] = { { "value", "1 1 1" }, { "animation", std::move (child) } };
    }
    if (links == 3) {
	objects[0]["scale"]["animation"]["options"]["parent"]["key"] = "missing";
    } else if (links == 4) {
	options["parent"] = { { "key", "scale" } };
	objects[0]["scale"]["animation"]["options"]["children"] = nlohmann::json::array ({ { { "key", "origin" } } });
    }
    objects.at (0).at ("visible")["script"] = R"(
	let count = 0;
	export function applyUserProperties(changed) {
	    if (changed.position === 100) thisLayer.getAnimation('position').play();
	}
	export function animationEvent(event) { if (event.name === 'cue') ++count; }
	export function update() { return count === 1; }
    )";
    std::ofstream (path) << json;
    const Scene scene (fixture.path, assets);
    const std::array<Eval::ObjectLayout, 1> objectsLayout { { { 1, Eval::ObjectKind::Image, {}, {}, {} } } };
    const auto packet = assetLayout (objectsLayout);
    Callback callback {
	.layout = Eval::decodeAssetLayout (packet),
	.scene = scene.handle,
	.objects = { { 1, { 30, 48, 0 }, { 1, 1, 1 }, 0, false, {} } },
	.expectedInputs = { { .origin = { 30, 48, 0 }, .scale = { 1, 1, 1 }, .angles = {}, .visible = false,
			     .layers = {}, .scriptWroteVisible = true } },
	.failure = {},
    };
    expectStatus (install (scene, packet, callback));
    const auto draw = [&] (float time, std::optional<float> clock, Pixel expected) {
	callback.time = time;
	callback.expectedInputs[0].originTimelineTime = links == 4 ? std::nullopt : clock;
	if (links == 1 || links == 2) {
	    callback.expectedInputs[0].scaleTimelineTime = clock;
	}
	if (links == 2) {
	    callback.expectedInputs[0].anglesTimelineTime = clock;
	}
	callback.expectedInputs[0].visible = expected == rectangle;
	callback.objects[0].visible = expected == rectangle;
	scene.update (time);
	render (scene, gl, callback);
	++callback.expectedFrame;
	require (gl.pixel (30, 48) == expected, "start-paused cue did not follow the script playback clock");
    };
    draw (1.0f, std::nullopt, background);
    expectStatus (lwe_scene_set_property (scene.handle, text ("position"), text ("100")));
    draw (2.0f, 0.0f, background);
    draw (2.25f, 0.25f, background);
    const auto afterCue = withCue || links == 1 || links == 2 ? rectangle : background;
    draw (2.5f, 0.5f, afterCue);
    draw (3.0f, 1.0f, afterCue);
}

void checkCameraZoomTimeline (const fs::path& project, const fs::path& assets, const GlContext& gl) {
    TemporaryProject fixture (project);
    const auto path = fixture.path / "scene.json";
    std::ifstream input (path);
    auto sceneJson = nlohmann::json::parse (input);
    input.close ();
    auto& objects = sceneJson.at ("objects");
    objects.erase (1);
    objects.at (0)["name"] = "cue-target";
    objects.at (0)["origin"] = "30 48 0";
    objects.at (0)["visible"] = false;
    objects.push_back (nlohmann::json::parse (R"json({
	"id": 3727, "name": "Camera", "camera": "default",
	"origin": {"value": "0 0 0", "animation": {"options": {
	    "fps": 18, "length": 90, "mode": "single", "parent": {"key":"zoom"},
	    "events": [{"frame":9,"name":"cue"}]
	}}},
	"zoom": {"value": 4.5, "animation": {"options": {
	    "fps": 18, "length": 90, "mode": "single", "startpaused": true, "name":"zoom",
	    "children": [{"key":"origin"}]
	}}}
    })json"));
    objects.back ()["visible"] = { { "value", true }, { "script", R"js(
	let trace = '';
	export function applyUserProperties(changed) {
	    if (changed.position === 100) {
		trace += 'start';
		thisLayer.getAnimation('zoom').play();
	    }
	}
	export function animationEvent(event) {
	    if (event.name === 'cue') {
		trace += 'cue';
		thisScene.getLayer('cue-target').visible = trace === 'startcue';
	    }
	}
    )js" } };
    std::ofstream (path) << sceneJson;
    const Scene scene (fixture.path, assets);
    const auto drawAt = [&] (float time, Pixel expected) {
	scene.update (time);
	expectStatus (lwe_scene_render (scene.handle, &gl.target));
	require (gl.pixel (30, 48) == expected, "camera origin cue did not follow the zoom clock");
    };
    drawAt (1.0f, background);
    expectStatus (lwe_scene_set_property (scene.handle, text ("position"), text ("100")));
    drawAt (2.0f, background);
    drawAt (2.49f, background);
    drawAt (2.5f, rectangle);
    drawAt (3.0f, rectangle);
}

void checkNonDrawingParent (const fs::path& project, const GlContext& gl, bool emptyText) {
    TemporaryProject fixture (project);
    const auto model = fixture.path / "models/rectangle.json";
    std::ifstream input (model);
    auto passthrough = nlohmann::json::parse (input);
    input.close ();
    passthrough["passthrough"] = true;
    std::ofstream (fixture.path / "models/transform-parent.json") << passthrough;

    const auto sceneFile = fixture.path / "scene.json";
    std::ifstream sceneInput (sceneFile);
    auto json = nlohmann::json::parse (sceneInput);
    sceneInput.close ();
    json["objects"] = nlohmann::json::array ({
	{ { "id", 1 }, { "name", "Transform parent" }, { "image", "models/transform-parent.json" },
	  { "origin", "40 48 0" }, { "size", "24 24" } },
	{ { "id", 2 }, { "name", "Child image" }, { "image", "models/rectangle.json" },
	  { "origin", "60 0 0" }, { "size", "24 24" }, { "parent", 1 } }
    });
    if (emptyText) {
	auto& parent = json.at ("objects").at (0);
	parent.erase ("image");
	parent["text"] = "";
    }
    std::ofstream (sceneFile) << json;

    const Scene scene (fixture.path, fixture.path);
    const std::array<Eval::ObjectLayout, 2> objects {
	{ { 1, emptyText ? Eval::ObjectKind::Text : Eval::ObjectKind::Image, {}, {}, {} }, { 2, Eval::ObjectKind::Image, 1, {}, {} } }
    };
    const auto packet = assetLayout (objects);
    Callback callback {
	.layout = Eval::decodeAssetLayout (packet),
	.scene = scene.handle,
	.objects = {
	    { 1, { 40, 48, 0 }, { 1, 1, 1 }, 0, true, {} },
	    { 2, { 100, 48, 0 }, { 1, 1, 1 }, 0, true, {} },
	},
	.expectedInputs = {
	    { { 40, 48, 0 }, { 1, 1, 1 }, {}, true, {} },
	    { { 60, 0, 0 }, { 1, 1, 1 }, {}, true, {} },
	},
	.failure = {},
    };
    expectStatus (install (scene, packet, callback));
    scene.update (callback.time);
    render (scene, gl, callback);
    require (gl.pixel (40, 48) == background && gl.pixel (100, 48) == rectangle,
	"non-drawing parent must contribute its transform without drawing pixels");
}

void checkLegacyStaticPuppet (const fs::path& project, const GlContext& gl) {
    const TemporaryProject temporary (project);
    const auto mdlPath = temporary.path / "models/card.mdl";
    std::ifstream file (mdlPath, std::ios::binary);
    const std::string bytes { std::istreambuf_iterator<char> (file), std::istreambuf_iterator<char> () };
    const auto rig = bytes.find ("MDLS0003");
    require (rig != std::string::npos, "fixture rig marker missing");
    fs::resize_file (mdlPath, rig);
    const auto initialLegacyCalls = legacySkinCalls;
    const Scene scene (temporary.path, temporary.path);
    scene.update (0.25f);
    expectStatus (lwe_scene_render (scene.handle, &gl.target));
    require (gl.pixel (80, 48) != background && gl.pixel (120, 48) == background, "legacy static puppet first draw");
    scene.update (0.5f);
    expectStatus (lwe_scene_render (scene.handle, &gl.target));
    require (gl.pixel (80, 48) != background, "legacy static puppet lost its uploaded vertices");
    require (legacySkinCalls == initialLegacyCalls + 2, "legacy static puppet must skin once per visible Image");
}

void checkRegisteredCliplessPuppet (const fs::path& project, const GlContext& gl) {
    const TemporaryProject temporary (project);
    const auto scenePath = temporary.path / "scene.json";
    auto sceneInput = nlohmann::json::parse (std::ifstream (scenePath));
    sceneInput["objects"][1]["visible"] = false;
    for (auto& object : sceneInput["objects"]) {
	object.erase ("animationlayers");
    }
    std::ofstream (scenePath) << sceneInput;
    const auto mdlPath = temporary.path / "models/card.mdl";
    {
	std::ifstream file (mdlPath, std::ios::binary);
	const std::string bytes { std::istreambuf_iterator<char> (file), std::istreambuf_iterator<char> () };
	const auto rig = bytes.find ("MDLS0003");
	require (rig != std::string::npos, "fixture rig marker missing");
	fs::resize_file (mdlPath, rig);
    }
    const Scene scene (temporary.path, temporary.path);
    const auto pose = std::make_shared<const std::vector<glm::vec3>> (
	std::initializer_list<glm::vec3> { {-12, 12, 0}, {12, 12, 0}, {12, -12, 0}, {-12, -12, 0} }
    );
    const Eval::PuppetLayout mdl { 4, readMdlDigest (mdlPath), pose };
    const std::array<Eval::ObjectLayout, 2> objects { {
	{ 1, Eval::ObjectKind::Image, {}, mdl, {} },
	{ 2, Eval::ObjectKind::Image, {}, mdl, {} },
    } };
    const auto packet = assetLayout (objects);
    Callback callback {
	.layout = Eval::decodeAssetLayout (packet),
	.scene = scene.handle,
	.objects = {
	    { 1, {80, 48, 0}, {1, 1, 1}, 0, true, {} },
	    { 2, {40, 48, 0}, {1, 1, 1}, 0, false, {} },
	},
	.expectedInputs = {
	    { {80, 48, 0}, {1, 1, 1}, {}, true, {} },
	    { {40, 48, 0}, {1, 1, 1}, {}, false, {} },
	},
	.time = 0.25f,
	.failure = {},
    };
    const auto initialLegacyCalls = legacySkinCalls;
    expectStatus (install (scene, packet, callback));
    require (Eval::frameEncodedSize (callback.layout) == 344, "clipless poses belong to the asset layout");
    scene.update (callback.time);
    render (scene, gl, callback);
    const auto card = gl.pixel (80, 48);
    require (card != background && gl.pixel (40, 48) == background, "initial clipless pose and hidden instance");

    callback.expectedFrame = 2;
    callback.time = 0.5f;
    callback.reply = Reply::WrongDigest;
    scene.update (callback.time);
    render (scene, gl, callback, LWE_FAILED, "digest");

    callback.expectedFrame = 3;
    callback.time = 0.75f;
    callback.reply = Reply::Valid;
    callback.objects[1].visible = true;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (gl.pixel (80, 48) == card && gl.pixel (40, 48) == card,
	"registered pose survives failure and draws the newly visible instance");
    require (legacySkinCalls == initialLegacyCalls, "registered clipless puppet used native skinning");
    require (glGetError () == GL_NO_ERROR, "OpenGL error after registered clipless Puppet evaluation");
}
} // namespace

int main (int argc, char** argv) {
    try {
	const std::string_view test = argc == 3 ? argv[2] : "";
	require (
	    argc == 2
		|| (argc == 3
		    && (test == "text" || test == "texture-animation" || test == "timeline-sound" || test == "property-batch"
			|| test == "album-art" || test == "clipless-puppet" || test == "scene-pointer")),
	    "usage: scene-evaluation-live REPOSITORY_ROOT "
	    "[text|texture-animation|timeline-sound|property-batch|album-art|clipless-puppet|scene-pointer]"
	);
	const fs::path root = argv[1];
	const auto assets = root / "tests/rewrite/fixtures";
	const auto projects = root / "tests/abi/fixtures/evaluation";
	const GlContext gl;
	if (test.empty () || test == "text") {
	    checkTextPointSize (assets / "parented-text", gl);
	    checkText (assets / "parented-text", gl);
	    checkTextChangesAndPointSize (assets / "parented-text", gl);
	    checkTextScriptWritesBeforeEvaluation (
		projects / "scripted-text", assets / "authored-size", assets / "parented-text", gl
	    );
	    if (test == "text") {
		return EXIT_SUCCESS;
	    }
	}
	if (test == "scene-pointer") {
	    checkSceneScriptPointer (assets / "authored-size", gl);
	    return EXIT_SUCCESS;
	}
	if (test == "clipless-puppet") {
	    checkRegisteredCliplessPuppet (assets / "puppet-effects", gl);
	    return EXIT_SUCCESS;
	}
	if (test == "property-batch") {
	    checkScriptPropertyNotifications (projects / "property-script", assets / "authored-size", gl);
	    return EXIT_SUCCESS;
	}
	if (test == "album-art") {
	    checkEffectThumbnail (assets / "authored-size", projects.parent_path () / "media/cover.ppm", gl);
	    return EXIT_SUCCESS;
	}
	if (test == "timeline-sound") {
	    checkTimelineEvent (projects / "timeline-event", assets / "authored-size",
		projects.parent_path () / "sound-once/tone.wav", gl);
	    return EXIT_SUCCESS;
	}
	checkTextureAnimation (root, gl);
	checkScriptTextureAnimation (root, gl);
	if (argc == 3) {
	    std::cout << "external TEX frame selection and invalid frame recovery verified\n";
	    return EXIT_SUCCESS;
	}
	checkSceneScriptPointer (assets / "authored-size", gl);
	checkEffectThumbnail (assets / "authored-size", projects.parent_path () / "media/cover.ppm", gl);
	checkImageAndFrames (projects / "scripted-image", assets / "authored-size", gl);
	checkScriptPropertyNotifications (projects / "property-script", assets / "authored-size", gl);
	checkScriptAudioBuffers (projects / "property-script", assets / "authored-size", gl);
	checkShaderAudioUniforms (assets / "authored-size", gl);
	checkTimelineEvent (projects / "timeline-event", assets / "authored-size",
	    projects.parent_path () / "sound-once/tone.wav", gl);
	checkRepeatingTimelineEvents (projects / "timeline-event", assets / "authored-size", gl);
	checkStartsPausedTimeline (projects / "timeline-event", assets / "authored-size", gl, true);
	checkStartsPausedTimeline (projects / "timeline-event", assets / "authored-size", gl, false);
	checkStartsPausedTimeline (projects / "timeline-event", assets / "authored-size", gl, false, 1);
	checkStartsPausedTimeline (projects / "timeline-event", assets / "authored-size", gl, false, 2);
	checkStartsPausedTimeline (projects / "timeline-event", assets / "authored-size", gl, false, 3);
	checkStartsPausedTimeline (projects / "timeline-event", assets / "authored-size", gl, false, 4);
	checkCameraZoomTimeline (projects / "timeline-event", assets / "authored-size", gl);
	checkEvaluatedCameraProjection (assets / "authored-size", gl);
	checkEvaluatedCameraProjection (assets / "authored-size", gl, 1e-30f);
	checkSelectedCameraViewOverride (assets / "authored-size", gl);
	checkPuppet (assets / "puppet-effects", gl);
	checkEffectVisibility (assets / "puppet-effects", gl);
	checkEvaluatedAlpha (assets / "authored-size", gl);
	checkLegacyStaticPuppet (assets / "puppet-effects", gl);
	checkRegisteredCliplessPuppet (assets / "puppet-effects", gl);
	checkNonDrawingParent (assets / "authored-size", gl, false);
	checkNonDrawingParent (assets / "authored-size", gl, true);
	require (glGetError () == GL_NO_ERROR, "OpenGL error after evaluation tests");
	std::cout << "external evaluation snapshots, frame recovery, and Image/Text/puppet pixels verified\n";
	return EXIT_SUCCESS;
    } catch (const std::exception& error) {
	std::cerr << error.what () << '\n';
	return EXIT_FAILURE;
    }
}
