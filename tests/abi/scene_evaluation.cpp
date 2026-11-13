#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"
#include "WallpaperEngine/Render/Objects/PuppetAnimation.h"
#include "wallpaperengine/scene.h"

#include <GL/glew.h>
#include <GLFW/glfw3.h>

#include <algorithm>
#include <bit>
#include <cstdlib>
#include <dlfcn.h>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <map>
#include <stdexcept>
#include <string_view>
#include <utility>

namespace {
size_t legacySkinCalls = 0;
}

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
    Scene (const fs::path& project, const fs::path& assets) {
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
	expectStatus (lwe_scene_create (&options, &handle));
    }

    ~Scene () {
	if (handle) {
	    (void)lwe_scene_destroy (&handle);
	}
    }

    Scene (const Scene&) = delete;
    Scene& operator= (const Scene&) = delete;

    void update (float time) const {
	lwe_scene_update update {};
	update.struct_size = sizeof (update);
	update.generation = identity.generation;
	update.time = time;
	update.delta_time = 1.0f / 60;
	update.unix_time_ms = 1700000000123LL;
	expectStatus (lwe_scene_update_frame (handle, &update));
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
	integer (uint16_t { 1 });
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
	packet.integer (static_cast<uint8_t> (object.puppet.has_value ()));
	packet.integer (static_cast<uint8_t> (object.parent.has_value ()));
	packet.integer (uint8_t { 0 });
	packet.integer (static_cast<uint32_t> (object.layerAdditive.size ()));
	packet.integer (object.puppet ? object.puppet->vertexCount : 0u);
	packet.append (object.puppet ? object.puppet->mdlSha256 : Eval::Sha256Digest {});
	packet.id (object.parent.value_or (0));
	for (bool additive : object.layerAdditive) {
	    packet.integer (static_cast<uint8_t> (additive));
	}
    }
    return packet.finish ();
}

Bytes outputPacket (const Eval::AssetLayout& layout, Eval::FrameKey key, std::span<const Eval::FrameObject> objects) {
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
	for (const auto& value : object.positions) {
	    packet.vec (value);
	}
    }
    return packet.finish ();
}

enum class Reply { Valid, WrongDigest, Short, Fail, StaleRevision };

struct Callback {
    Eval::AssetLayout layout;
    lwe_scene* scene;
    std::vector<Eval::FrameObject> objects;
    std::vector<Eval::InputObject> expectedInputs;
    uint64_t expectedFrame = 1;
    uint64_t expectedRevision = 0;
    struct Revision {
	size_t imageSlot;
	float localX;
	float outputX;
    };
    std::optional<Revision> afterText = std::nullopt;
    float time = 0;
    Reply reply = Reply::Valid;
    unsigned calls = 0;
    bool checkReentry = false;
    bool staleRevisionAfterText = false;
    std::string failure;
};

lwe_status evaluate (
    void* userdata, const uint8_t* input, size_t inputSize, uint8_t* output, size_t capacity, size_t* written
) noexcept {
    auto& state = *static_cast<Callback*> (userdata);
    ++state.calls;
    try {
	const auto expected = Eval::encodeInputSnapshot (
	    state.layout, { identity, state.expectedFrame, state.expectedRevision }, state.time, state.expectedInputs
	);
	const std::span actual (input, inputSize);
	const auto [actualByte, expectedByte] = std::ranges::mismatch (actual, expected);
	require (
	    actualByte == actual.end () && expectedByte == expected.end (),
	    "unexpected post-tick scene snapshot for frame " + std::to_string (state.expectedFrame) + " revision "
		+ std::to_string (state.expectedRevision) + " at byte " + std::to_string (actualByte - actual.begin ())
	);
	require (capacity == Eval::frameEncodedSize (state.layout), "unexpected callback output capacity");
	if (state.checkReentry) {
	    expectStatus (
		lwe_scene_set_property (state.scene, text ("show"), text ("true")), LWE_FAILED, "cannot reenter"
	    );
	    state.checkReentry = false;
	}
	if (state.reply == Reply::Fail) {
	    return LWE_FAILED;
	}
	const auto revision = state.reply == Reply::StaleRevision ? uint64_t { 0 } : state.expectedRevision;
	auto packet = outputPacket (state.layout, { identity, state.expectedFrame, revision }, state.objects);
	require (packet.size () == capacity, "unexpected test packet length");
	if (state.reply == Reply::WrongDigest) {
	    packet[48] ^= 1;
	}
	std::ranges::copy (packet, output);
	*written = state.reply == Reply::Short ? packet.size () - 1 : packet.size ();
	if (state.afterText && state.expectedRevision == 0) {
	    const auto change = *state.afterText;
	    state.expectedRevision = 1;
	    state.expectedInputs[change.imageSlot].origin.x = change.localX;
	    state.objects[change.imageSlot].origin.x = change.outputX;
	    state.afterText.reset ();
	    if (state.staleRevisionAfterText) {
		state.reply = Reply::StaleRevision;
		state.staleRevisionAfterText = false;
	    }
	}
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

void checkImageAndFrames (const fs::path& project, const fs::path& assets, const GlContext& gl) {
    const Scene scene (project, assets);
    const std::array<Eval::ObjectLayout, 1> objects { { { 1, Eval::ObjectKind::Image, {}, {}, {} } } };
    auto packet = assetLayout (objects);
    Callback callback {
	.layout = Eval::decodeAssetLayout (packet),
	.scene = scene.handle,
	.objects = { { 1, { 40, 48, 0 }, { 1, 1, 1 }, 0, true, {} } },
	.expectedInputs = { { { 81, 48, 0 }, { 1, 1, 1 }, { 0, 0, 0 }, false, {} } },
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
    render (scene, gl, callback);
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

void checkText (const fs::path& project, const GlContext& gl) {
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
            {1, {110, 36, 0}, {1, 1, 1}, 1.5707963267948966f, true, {}},
            {2, {50, 48, 0}, {1, 1, 1}, 0, true, {}},
            {3, {34, 66, 0}, {1, 1, 1}, 0, false, {}},
        },
        .expectedInputs = {
            {{110, 36, 0}, {1, 1, 1}, {0, 0, 1.5707963267948966f}, true, {}},
            {{10, 0, 0}, {1, 1, 1}, {0, 0, 0}, true, {}},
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
	    // At 16 ppem, the centered glyph occupies [42,58) x [48,64).
	    // Allow one neighboring texel per edge for the filtered scene blit.
	    const bool inGlyph = x >= 42 && x < 58 && y >= 48 && y < 64;
	    if (inGlyph && pixel[0] == 255 && pixel[1] == 255 && pixel[2] == 255) {
		++solidGlyphPixels;
	    }
	    if (x >= 41 && x < 59 && y >= 47 && y < 65) {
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

void checkTextScriptRevisions (
    const fs::path& project, const fs::path& assets, const fs::path& fonts, const GlContext& gl
) {
    const TemporaryProject temporary (project);
    const auto fontPath = fs::path ("materials/fonts/fixture.ttf");
    fs::create_directories ((temporary.path / fontPath).parent_path ());
    fs::copy_file (fonts / fontPath, temporary.path / fontPath);
    const Scene scene (temporary.path, assets);
    const std::array<Eval::ObjectLayout, 2> objects { {
	{ 1, Eval::ObjectKind::Text, {}, {}, {} },
	{ 2, Eval::ObjectKind::Image, {}, {}, {} },
    } };
    const auto packet = assetLayout (objects);
    Callback callback {
        .layout = Eval::decodeAssetLayout (packet),
        .scene = scene.handle,
        .objects = {
            {1, {20, 24, 0}, {1, 1, 1}, 0, true, {}},
            {2, {40, 48, 0}, {1, 1, 1}, 0, true, {}},
        },
        .expectedInputs = {
            {{20, 24, 0}, {1, 1, 1}, {0, 0, 0}, true, {}},
            {{80, 48, 0}, {1, 1, 1}, {0, 0, 0}, true, {}},
        },
        .afterText = Callback::Revision {1, 90, 120},
        .time = 1.0f,
        .failure = {},
    };

    expectStatus (install (scene, packet, callback));
    scene.update (callback.time);
    render (scene, gl, callback);
    require (
	callback.calls == 2, "Text script did not produce revision 1; callback count=" + std::to_string (callback.calls)
    );
    const auto stalePixel = gl.pixel (40, 48);
    const auto revisedPixel = gl.pixel (120, 48);
    const auto rgb = [] (const Pixel& pixel) {
	return std::to_string (pixel[0]) + "," + std::to_string (pixel[1]) + "," + std::to_string (pixel[2]);
    };
    require (
	revisedPixel == rectangle && stalePixel == background,
	"Image did not use revision 1; old position RGB=" + rgb (stalePixel)
	    + ", revised position RGB=" + rgb (revisedPixel)
    );
    render (scene, gl, callback);
    require (callback.calls == 2, "successful frame reran the Text script or evaluator");

    callback.expectedFrame = 2;
    callback.expectedRevision = 0;
    callback.time = 2.0f;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (
	callback.calls == 3 && gl.pixel (120, 48) == rectangle, "unchanged Text script inputs triggered evaluation"
    );

    callback.expectedFrame = 3;
    callback.time = 3.0f;
    callback.afterText = Callback::Revision { 1, 100, 40 };
    scene.update (callback.time);
    gl.clearTarget ();
    callback.reply = Reply::Valid;
    // Return the earlier revision when the script has changed the snapshot.
    callback.staleRevisionAfterText = true;
    render (scene, gl, callback, LWE_FAILED, "frame identity");
    require (callback.calls == 5 && gl.pixel (120, 48) == Pixel { 0, 0, 0, 255 }, "stale revision drew to the target");
    render (scene, gl, callback, LWE_FAILED, "already attempted");
    require (callback.calls == 5, "stale-revision frame reran the evaluator");

    callback.expectedFrame = 4;
    callback.expectedRevision = 0;
    callback.time = 4.0f;
    callback.reply = Reply::Valid;
    scene.update (callback.time);
    render (scene, gl, callback);
    require (
	callback.calls == 6 && gl.pixel (40, 48) == rectangle && gl.pixel (120, 48) == background,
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
    const auto mdlPath = temporary.path / "models/card.mdl";
    const Eval::PuppetLayout mdl { 4, readMdlDigest (mdlPath) };
    const auto initialLegacyCalls = legacySkinCalls;
    const Scene scene (temporary.path, temporary.path);
    require (fs::remove (mdlPath), "could not remove loaded puppet asset");
    const std::array<Eval::ObjectLayout, 2> objects { {
	{ 1, Eval::ObjectKind::Image, {}, mdl, { false, false } },
	{ 2, Eval::ObjectKind::Image, {}, mdl, { false } },
    } };
    const auto packet = assetLayout (objects);
    Callback callback {
        .layout = Eval::decodeAssetLayout (packet),
        .scene = scene.handle,
        .objects = {
            {1, {80, 48, 0}, {1, 1, 1}, 0, true, {{30, 12, 0}, {54, 12, 0}, {54, -12, 0}, {30, -12, 0}}},
            {2, {40, 48, 0}, {1, 1, 1}, 0, false, {{-12, 12, 0}, {12, 12, 0}, {12, -12, 0}, {-12, -12, 0}}},
        },
        .expectedInputs = {
            {{80, 48, 0}, {1, 1, 1}, {0, 0, 0}, true, {{7, 1, 0.5f, true}, {256, 1, 0.5f, true}}},
            {{40, 48, 0}, {1, 1, 1}, {0, 0, 0}, true, {{7, 1, 1, false}}},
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
} // namespace

int main (int argc, char** argv) {
    try {
	require (argc == 2, "usage: scene-evaluation-live REPOSITORY_ROOT");
	const fs::path root = argv[1];
	const auto assets = root / "tests/rewrite/fixtures";
	const auto projects = root / "tests/abi/fixtures/evaluation";
	const GlContext gl;
	checkImageAndFrames (projects / "scripted-image", assets / "authored-size", gl);
	checkText (assets / "parented-text", gl);
	checkTextScriptRevisions (projects / "scripted-text", assets / "authored-size", assets / "parented-text", gl);
	checkPuppet (assets / "puppet-effects", gl);
	checkLegacyStaticPuppet (assets / "puppet-effects", gl);
	require (glGetError () == GL_NO_ERROR, "OpenGL error after evaluation tests");
	std::cout << "external evaluation snapshots, frame recovery, and Image/Text/puppet pixels verified\n";
	return EXIT_SUCCESS;
    } catch (const std::exception& error) {
	std::cerr << error.what () << '\n';
	return EXIT_FAILURE;
    }
}
