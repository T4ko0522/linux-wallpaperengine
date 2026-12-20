#include "wallpaperengine/scene.h"

#include <GL/glew.h>
#include <GLFW/glfw3.h>
#include <nlohmann/json.hpp>

#include <algorithm>
#include <array>
#include <cassert>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <span>
#include <string>

namespace {
namespace fs = std::filesystem;
using json = nlohmann::json;
using Pixel = std::array<unsigned char, 4>;
constexpr uint32_t width = 160;
constexpr uint32_t height = 96;
constexpr float step = 0.0625f;
constexpr Pixel background { 51, 102, 204, 255 };
constexpr Pixel white { 255, 255, 255, 255 };

lwe_string text (const std::string& value) { return { value.data (), value.size () }; }

void ok (lwe_status status) {
    if (status != LWE_OK) {
	char message[1024];
	lwe_scene_error (message, sizeof message);
	std::cerr << message << '\n';
    }
    assert (status == LWE_OK);
}

void* resolveGl (void*, const char* name) { return reinterpret_cast<void*> (glfwGetProcAddress (name)); }

struct Fixture {
    fs::path directory;
    json scene;
    std::string assets;

    Fixture (const fs::path& root) : assets ((root / "tests/rewrite/fixtures/authored-size").string ()) {
	auto name = (fs::temp_directory_path () / "lwe-particle-evaluation-XXXXXX").string ();
	const auto* path = mkdtemp (name.data ());
	assert (path);
	directory = path;
	fs::copy (root / "tests/abi/fixtures/particle", directory, fs::copy_options::recursive);
	std::ifstream input (directory / "scene.json");
	scene = json::parse (input);
    }

    ~Fixture () { fs::remove_all (directory); }

    void write (const json& value) const {
	std::ofstream output (directory / "scene.json");
	output << value;
	assert (output);
    }
};

struct Scene {
    lwe_scene* handle = nullptr;
    lwe_scene_update update {};

    explicit Scene (const Fixture& fixture, bool disableMouseTrails = false) {
	const auto project = fixture.directory.string ();
	lwe_scene_options options {};
	options.struct_size = sizeof options;
	options.abi_version = LWE_SCENE_ABI_VERSION;
	options.generation = 42;
	options.width = width;
	options.height = height;
	options.project_directory = text (project);
	options.assets_directory = text (fixture.assets);
	options.get_proc_address = resolveGl;
	options.disable_mouse_trails = disableMouseTrails;
	ok (lwe_scene_create (&options, &handle));
	update.struct_size = sizeof update;
	update.generation = 42;
	update.time = 1.0f - step;
	update.delta_time = step;
    }

    ~Scene () { ok (lwe_scene_destroy (&handle)); }

    unsigned draw (const lwe_scene_target& target, std::span<const float, 16> bands) {
	std::ranges::copy (bands, update.bands.left.audio16);
	update.bands.right = update.bands.left;
	update.time += step;
	ok (lwe_scene_update_frame (handle, &update));
	GLuint query;
	glGenQueries (1, &query);
	glBeginQuery (GL_PRIMITIVES_GENERATED, query);
	ok (lwe_scene_render (handle, &target));
	glEndQuery (GL_PRIMITIVES_GENERATED);
	GLuint primitives = 0;
	glGetQueryObjectuiv (query, GL_QUERY_RESULT, &primitives);
	glDeleteQueries (1, &query);
	assert (glGetError () == GL_NO_ERROR);
	return primitives;
    }
};

Pixel pixel (const lwe_scene_target& target, int x, int y) {
    glBindFramebuffer (GL_FRAMEBUFFER, target.framebuffer);
    Pixel color;
    glReadPixels (x, y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, color.data ());
    return color;
}

void checkEmitterTiming (const Fixture& fixture, const lwe_scene_target& target) {
    for (const auto* name : { "sphererandom", "boxrandom" }) {
	auto authored = fixture.scene;
	auto& definition = authored["objects"][0]["particle"];
	definition["maxcount"] = 10;
	definition["emitter"][0].update (
	    { { "name", name },
	      { "instantaneous", 0 },
	      { "rate", 16 },
	      { "flags", 4 },
	      { "delay", 2 * step },
	      { "duration", 6 * step },
	      { "minperiodicduration", 2 * step },
	      { "maxperiodicduration", 2 * step },
	      { "minperiodicdelay", 2 * step },
	      { "maxperiodicdelay", 2 * step } }
	);
	fixture.write (authored);
	Scene scene (fixture);
	std::array<float, 16> bands {};
	const auto empty = scene.draw (target, bands);
	// Two ticks of delay, then two bursts separated by two idle ticks.
	for (auto count : { 0, 0, 1, 2, 2, 2, 3, 4, 4, 4, 4 }) {
	    assert (scene.draw (target, bands) == empty + 2 * count);
	}
    }
}

void checkAudioEmission (const Fixture& fixture, const lwe_scene_target& target) {
    for (const auto* name : { "boxrandom", "sphererandom" }) {
	auto authored = fixture.scene;
	auto& definition = authored["objects"][0]["particle"];
	definition["maxcount"] = 8;
	auto& emitter = authored["objects"][0]["particle"]["emitter"][0];
	emitter.update (
	    { { "name", name }, { "instantaneous", 0 }, { "rate", 64 }, { "audioprocessingmode", 3 },
	      { "audioprocessingbounds", "0.25 0.75" }, { "audioprocessingexponent", 2 },
	      { "audioprocessingfrequencystart", 2 }, { "audioprocessingfrequencyend", 2 } }
	);
	fixture.write (authored);
	Scene scene (fixture);
	std::array<float, 16> bands {};
	const auto empty = scene.draw (target, bands);
	assert (scene.draw (target, bands) == empty);
	bands[1] = 1.0f;
	assert (scene.draw (target, bands) == empty);
	bands[2] = 0.5f;
	// 64 per second * 1/16 second * ((0.5 - 0.25) / 0.5)^2 = one sprite.
	assert (scene.draw (target, bands) == empty + 2);
	assert (pixel (target, 80, 48) == white);
	bands[2] = 0.75f;
	assert (scene.draw (target, bands) == empty + 10);
    }
}

void checkSpriteAndRopeQuadCounts (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    auto& sprite = authored["objects"][0];
    sprite["origin"] = "40 48 0";
    sprite["particle"]["initializer"] = json::array ({
	{ { "name", "lifetimerandom" }, { "min", 0.1875 }, { "max", 0.1875 } },
    });
    sprite["particle"]["emitter"][0].update ({
	{ "instantaneous", 0 }, { "rate", 32 }, { "audioprocessingmode", 3 },
	{ "audioprocessingbounds", "0.25 0.75" }, { "audioprocessingexponent", 1 },
	{ "audioprocessingfrequencystart", 2 }, { "audioprocessingfrequencyend", 2 },
    });
    auto rope = sprite;
    rope["id"] = 2;
    rope["name"] = "Rope";
    rope["origin"] = "100 48 0";
    rope["particle"]["renderer"] = json::array ({ { { "name", "rope" }, { "subdivision", 2 } } });
    authored["objects"].push_back (std::move (rope));
    fixture.write (authored);

    const auto shaders = fixture.directory / "shaders";
    // Give every rope sub-segment its own visible cell, even with coincident particles.
    std::ofstream (shaders / "genericropeparticle.vert") << R"(
attribute vec4 a_PositionVec4;
attribute vec4 a_TexCoordVec4C1;
attribute vec2 a_TexCoordC4;
uniform mat4 g_ModelViewProjectionMatrix;
void main() {
    vec2 offset = vec2(a_TexCoordVec4C1.w + a_TexCoordC4.x, a_TexCoordC4.y - 0.5) * 6.0;
    gl_Position = g_ModelViewProjectionMatrix * vec4(a_PositionVec4.xyz + vec3(offset, 0.0), 1.0);
}
)";
    fs::copy_file (shaders / "particle.frag", shaders / "genericropeparticle.frag");

    Scene scene (fixture);
    std::array<float, 16> bands {};
    const auto empty = scene.draw (target, bands);
    bands[2] = 1.0f;
    assert (scene.draw (target, bands) == empty + 8); // 2 sprites and 2 rope sub-segments.
    assert (pixel (target, 40, 48) == white);
    assert (pixel (target, 101, 48) == white);
    assert (pixel (target, 125, 48) == background);
    assert (scene.draw (target, bands) == empty + 20); // 4 sprites and 6 rope sub-segments.
    assert (pixel (target, 125, 48) == white);
    bands[2] = 0.0f;
    assert (scene.draw (target, bands) == empty + 8);
    assert (pixel (target, 101, 48) == white);
    assert (pixel (target, 125, 48) == background);
    assert (scene.draw (target, bands) == empty);
    assert (pixel (target, 40, 48) == background);
    assert (pixel (target, 101, 48) == background);
}

void checkIndependentRopeTrails (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    auto& particle = authored["objects"][0]["particle"];
    particle["renderer"] = json::array ({ { { "name", "ropetrail" }, { "length", 0.5 }, { "segments", 4 } } });
    particle["initializer"] = json::array (
	{
	    { { "name", "velocityrandom" }, { "min", "128 0 0" }, { "max", "128 0 0" } },
	}
    );
    particle["operator"] = json::array ({ { { "name", "movement" }, { "drag", 0 } } });
    particle["emitter"][0]["origin"] = "-64 0 0";
    auto second = particle["emitter"][0];
    second["origin"] = "16 0 0";
    particle["emitter"].push_back (second);
    fixture.write (authored);

    // Project each segment between its actual endpoints, with a fixed width for pixel checks.
    const auto shaders = fixture.directory / "shaders";
    fs::copy_file (
	shaders / "particle.frag", shaders / "genericropeparticle.frag", fs::copy_options::overwrite_existing
    );
    std::ofstream (shaders / "genericropeparticle.vert") << R"(
attribute vec4 a_PositionVec4;
attribute vec4 a_TexCoordVec4;
attribute vec4 a_TexCoordVec4C1;
attribute vec2 a_TexCoordC4;
uniform vec4 g_RenderVar0;
uniform mat4 g_ModelViewProjectionMatrix;
void main() {
    vec3 p = mix(a_PositionVec4.xyz, a_TexCoordVec4.xyz, a_TexCoordC4.y);
    float n = a_TexCoordVec4.w;
    float segment = a_TexCoordVec4C1.w;
    float phase = g_RenderVar0.z;
    float lengthUV = n - 1.0 + (n < g_RenderVar0.w ? phase : 0.0);
    float v = (segment == 0.0 ? a_TexCoordC4.y * phase : segment - 1.0 + phase + a_TexCoordC4.y) / lengthUV;
    p.y += (a_TexCoordC4.x - 0.5) * 6.0;
    if (!(v >= 0.0 && v <= 1.0)) p.y += 200.0;
    gl_Position = g_ModelViewProjectionMatrix * vec4(p, 1.0);
}
)";
    std::array<float, 16> bands {};
    Scene scene (fixture);
    const auto empty = scene.draw (target, bands);
    assert (scene.draw (target, bands) == empty + 4);
    assert (pixel (target, 20, 48) == white);
    assert (pixel (target, 60, 48) == background);
    assert (pixel (target, 100, 48) == white);
    scene.draw (target, bands);
    // After three 1/16 s steps each trail spans one full 1/8 s interval and half the next.
    assert (scene.draw (target, bands) == empty + 8);
    assert (pixel (target, 36, 48) == white);
    assert (pixel (target, 60, 48) == background);

    particle["emitter"].erase (1);
    fixture.write (authored);
    Scene single (fixture);
    assert (single.draw (target, bands) == empty);
    assert (single.draw (target, bands) == empty + 2);
    assert (pixel (target, 20, 48) == white);
    // At 9/16 s the head is at x=88 and the half-second tail ends at x=24, between samples.
    for (int i = 0; i < 8; ++i) {
	single.draw (target, bands);
    }
    // The final filtered blit mixes adjacent texels. Locate each edge at half coverage.
    constexpr int midpoint = (background[0] + white[0]) / 2;
    assert (pixel (target, 22, 48) == background);
    assert (pixel (target, 23, 48)[0] < midpoint);
    assert (pixel (target, 24, 48)[0] > midpoint);
    assert (pixel (target, 25, 48) == white);
    assert (pixel (target, 86, 48) == white);
    assert (pixel (target, 87, 48)[0] > midpoint);
    assert (pixel (target, 88, 48)[0] < midpoint);
    assert (pixel (target, 89, 48) == background);
}

void checkAudioVortex (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    auto& definition = authored["objects"][0]["particle"];
    definition["emitter"][0]["origin"] = "20 0 0";
    definition["operator"] = json::array (
	{ { { "name", "vortex" }, { "speedinner", 8192 }, { "distanceinner", 30 },
	    { "audioprocessingmode", 3 }, { "audioprocessingbounds", "0.25 0.75" },
	    { "audioprocessingexponent", 2 }, { "audioprocessingfrequencystart", 2 },
	    { "audioprocessingfrequencyend", 2 } },
	  { { "name", "movement" }, { "drag", 0 }, { "gravity", "0 0 0" } } }
    );
    fixture.write (authored);
    Scene scene (fixture);
    std::array<float, 16> bands {};
    scene.draw (target, bands);
    scene.draw (target, bands);
    assert (pixel (target, 100, 48) == white);
    assert (pixel (target, 100, 63) == background);
    bands[1] = 1.0f;
    scene.draw (target, bands);
    assert (pixel (target, 100, 63) == background);
    bands[2] = 0.5f;
    // Tangential acceleration contributes 8192 * 0.25 * (1/16)^2 = 8 pixels in this frame.
    scene.draw (target, bands);
    assert (pixel (target, 100, 63) == white);
    assert (pixel (target, 100, 42) == background);
}

void checkExternalParticleEvaluation (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    auto& emitter = authored["objects"][0]["particle"]["emitter"][0];
    emitter.update (
	{ { "instantaneous", 0 }, { "rate", 8 }, { "audioprocessingmode", 3 },
	  { "audioprocessingbounds", "0.25 0.75" }, { "audioprocessingexponent", 2 },
	  { "audioprocessingfrequencystart", 12 }, { "audioprocessingfrequencyend", 9 } }
    );
    auto& particle = authored["objects"][0]["particle"];
    particle["controlpoint"] = json::array ({ { { "id", 1 }, { "offset", "12 0 0" } } });
    particle["initializer"] = json::array ({
	{ { "name", "sizerandom" }, { "min", 32 }, { "max", 32 } },
	{ { "name", "alpharandom" }, { "min", 0.75 }, { "max", 0.25 } },
    });
    particle["operator"] = json::array ({
	{ { "name", "controlpointattract" }, { "controlpoint", 1 }, { "origin", "4 0 0" },
	  { "scale", 24 }, { "threshold", 64 } },
	{ { "name", "movement" }, { "gravity", "8 16 0" }, { "drag", 2 } },
	{ { "name", "vortex" }, { "controlpoint", 1 }, { "offset", "2 0 0" },
	  { "flags", 7 }, { "axis", "0 0 2" }, { "audioprocessingmode", 3 } },
	{ { "name", "turbulence" }, { "scale", 0.5 }, { "timescale", 0 }, { "mask", "1 0 0" },
	  { "speedmin", 64 }, { "speedmax", 96 }, { "phasemin", 2 }, { "phasemax", 6 },
	  { "audioprocessingmode", 1 }, { "audioprocessingfrequencystart", 10 },
	  { "audioprocessingfrequencyend", 10 } },
	{ { "name", "angularmovement" }, { "force", "1 2 3" }, { "drag", 4 } },
	{ { "name", "sizechange" }, { "starttime", 0.25 }, { "endtime", 0.75 },
	  { "startvalue", 1 }, { "endvalue", 2 } },
	{ { "name", "oscillatesize" }, { "frequencymin", 2 }, { "frequencymax", 2 },
	  { "scalemin", 0.5 }, { "scalemax", 1.5 } },
	{ { "name", "oscillateposition" }, { "frequencymin", 4 }, { "frequencymax", 6 },
	  { "scalemin", 0.25 }, { "scalemax", 0.75 }, { "phasemin", -1 }, { "phasemax", 0.5 } },
    });
    fixture.write (authored);
    Scene scene (fixture);
    struct State {
	lwe_scene* handle;
	unsigned calls = 0;
	unsigned initializerCalls = 0;
	unsigned alphaInitializerCalls = 0;
	unsigned oscillatorInitializerCalls = 0;
	unsigned positionOscillatorInitializerCalls = 0;
	unsigned positionCalls = 0;
	unsigned radialVelocityCalls = 0;
	unsigned expectedPositionKind = LWE_PARTICLE_INIT_BOX_POSITION;
	unsigned ageCalls = 0;
	unsigned attractCalls = 0;
	unsigned movementCalls = 0;
	unsigned vortexCalls = 0;
	unsigned turbulenceCalls = 0;
	float turbulenceSample = 0;
	unsigned rotationCalls = 0;
	unsigned curveCalls = 0;
	unsigned oscillationCalls = 0;
	unsigned positionOscillationCalls = 0;
    } state { scene.handle };
    lwe_scene_particle_evaluator_v1 evaluator {
	.struct_size = sizeof evaluator,
	.abi_version = LWE_SCENE_PARTICLE_EVALUATOR_VERSION,
	.generation = 41,
	.evaluate = [] (
	    void* userdata, const lwe_scene_particle_input* input, lwe_scene_particle_output* output
	) -> lwe_status {
	    auto& state = *static_cast<State*> (userdata);
	    assert (lwe_scene_resize (state.handle, width, height) == LWE_FAILED);
	    if (input->rate == 0) {
		assert (input->bands[10] == 0.625f);
		if (input->audio_mode == 1) {
		    assert (input->first_band == 10 && input->last_band == 10);
		    *output = { 0.0, 0.25f, 0 };
		} else {
		    assert (input->audio_mode == 3);
		    *output = { 0.0, 0.625f, 0 };
		}
		return LWE_OK;
	    }
	    assert (input->rate == 8 && input->delta_time == step && input->available == 4);
	    assert (input->audio_mode == 3 && input->first_band == 12 && input->last_band == 9);
	    assert (input->lower_bound == 0.25f && input->upper_bound == 0.75f && input->exponent == 2);
	    assert (input->bands[2] == 1.0f && input->bands[10] == 0.625f);
	    if (++state.calls == 1) {
		assert (input->carry == 0.0);
		*output = { 0.75, 0.0f, 0 };
	    } else {
		assert (input->carry == 0.0);
		*output = { 0.375, 0.5f, 1 };
	    }
	    return LWE_OK;
	},
	.step = [] (
	    void* userdata, const lwe_scene_particle_step* input, lwe_scene_particle_row* rows, uint32_t count
	) -> lwe_status {
	    auto& state = *static_cast<State*> (userdata);
	    assert (lwe_scene_resize (state.handle, width, height) == LWE_FAILED);
	    assert (input->delta_time == step && count == 1 && rows[0].alive == 1);
	    if (input->operation == LWE_PARTICLE_AGE) {
		assert (state.initializerCalls == 1 && rows[0].age == 0.0f);
		++state.ageCalls;
		rows[0].age = step;
		rows[0].expired = 0;
	    } else if (input->operation == LWE_PARTICLE_ATTRACT) {
		assert (state.ageCalls == 1);
		assert (input->force.center[0] == 16 && input->force.strength == 24 && input->force.threshold == 32);
		++state.attractCalls;
		rows[0].velocity[0] = 1.5f;
	    } else if (input->operation == LWE_PARTICLE_MOVE) {
		assert (state.attractCalls == 1 && rows[0].velocity[0] == 1.5f);
		assert (input->gravity[0] == 8 && input->gravity[1] == -16);
		assert (input->drag == 2 && input->speed == 1);
		assert (rows[0].age == step && rows[0].position[0] == 0.0f);
		++state.movementCalls;
		rows[0].position[0] = 32.0f;
	    } else if (input->operation == LWE_PARTICLE_VORTEX) {
		assert (state.movementCalls == 1 && rows[0].position[0] == 32.0f);
		assert (input->force.center[0] == 14 && input->force.axis[2] == 2);
		assert (input->force.flags == 7 && input->force.response == 0.625f);
		++state.vortexCalls;
	    } else if (input->operation == LWE_PARTICLE_TURBULENCE) {
		assert (state.vortexCalls == 1);
		assert (input->force.mask[0] == 1 && input->force.mask[1] == 0);
		assert (input->force.noise_offset == 0 && input->force.noise_scale == 0.5f);
		assert (input->force.response == 0.25f && input->force.strength == 64);
		assert (input->force.noise_phase_delta == 4 && input->force.noise_speed_delta == 32);
		assert (rows[0].turbulence_sample >= 0 && rows[0].turbulence_sample < 1);
		++state.turbulenceCalls;
	    } else {
		assert (input->operation == LWE_PARTICLE_ROTATE && state.turbulenceCalls == 1);
		assert (input->gravity[0] == 1 && input->gravity[1] == 2 && input->gravity[2] == 3);
		assert (input->drag == 4 && input->speed == 1);
		assert (rows[0].age == step && rows[0].position[0] == 0.0f && rows[0].velocity[2] == 0.0f);
		++state.rotationCalls;
		rows[0].position[2] = 0.785398163f;
	    }
	    return LWE_OK;
	},
	.curve = [] (
	    void* userdata, const lwe_scene_particle_curve* input, lwe_scene_particle_curve_row* rows, uint32_t count
	) -> lwe_status {
	    auto& state = *static_cast<State*> (userdata);
	    assert (lwe_scene_resize (state.handle, width, height) == LWE_FAILED);
	    assert (state.rotationCalls == 1 && count == 1 && rows[0].age == step);
	    assert (rows[0].lifetime == 1 && rows[0].initial[0] == 18);
	    assert (input->kind == LWE_PARTICLE_CURVE_LINEAR);
	    assert (input->start_time == 0.25f && input->end_time == 0.75f);
	    assert (input->start[0] == 1 && input->end[0] == 2);
	    ++state.curveCalls;
	    rows[0].value[0] = 24.0f;
	    return LWE_OK;
	},
	.oscillate = [] (
	    void* userdata, const lwe_scene_particle_oscillation* input, lwe_scene_particle_oscillation_row* rows,
	    uint32_t count
	) -> lwe_status {
	    auto& state = *static_cast<State*> (userdata);
	    assert (lwe_scene_resize (state.handle, width, height) == LWE_FAILED);
	    assert (state.curveCalls == 1 && count == 1 && rows[0].age == step);
	    if (input->kind == LWE_PARTICLE_OSCILLATE_POSITION) {
		assert (state.oscillationCalls == 1 && state.positionOscillatorInitializerCalls == 3);
		for (int axis = 0; axis < 3; ++axis) {
		    assert (rows[0].frequency[axis] == 4 + axis);
		    assert (rows[0].amplitude[axis] == 0.25f + axis * 0.125f);
		    assert (rows[0].phase[axis] == 0.5f - 0.5f * axis);
		    rows[0].value[axis] = 0;
		}
		++state.positionOscillationCalls;
		return LWE_OK;
	    }
	    assert (input->kind == LWE_PARTICLE_OSCILLATE_SCALAR);
	    assert (input->scale_min == 0.5f && input->scale_max == 1.5f);
	    assert (rows[0].frequency[0] == 2 && rows[0].amplitude[0] == 24.0f && rows[0].phase[0] == 0.25f);
	    ++state.oscillationCalls;
	    rows[0].value[0] = 40.0f;
	    return LWE_OK;
	},
	.events = [] (void*, uint32_t, lwe_scene_particle_event_row*, uint32_t,
		      lwe_scene_particle_draw_random, void*) -> lwe_status { return LWE_FAILED; },
	.follow = [] (void*, const lwe_scene_particle_follow_source*, uint32_t,
		      lwe_scene_particle_follow_row*, uint32_t) -> lwe_status { return LWE_FAILED; },
	.initialize = [] (void* userdata, const lwe_scene_particle_initializer* input, float (*value)[3]) -> lwe_status {
	    auto& state = *static_cast<State*> (userdata);
	    assert (lwe_scene_resize (state.handle, width, height) == LWE_FAILED);
	    if (input->kind == LWE_PARTICLE_INIT_PRODUCT) {
		if (input->multiplier[1] == 1) {
		    for (int axis = 0; axis < 3; ++axis) {
			assert (input->sample[axis] >= 0 && input->sample[axis] < 1);
		    }
		    if (input->min[0] == 4) {
			assert (input->max[0] == 6 && input->min[1] == 0.25f && input->max[1] == 0.75f);
			assert (input->min[2] == -1 && input->max[2] == 0.5f);
			const auto axis = state.positionOscillatorInitializerCalls++;
			assert (axis < 3);
			(*value)[0] = 4 + axis;
			(*value)[1] = 0.25f + axis * 0.125f;
			(*value)[2] = 0.5f - 0.5f * axis;
			return LWE_OK;
		    }
		    assert (input->min[0] == 2 && input->max[0] == 2);
		    assert (input->min[1] == 0.5f && input->max[1] == 1.5f);
		    assert (input->min[2] == 0.0f && input->max[2] > 6.28f && input->max[2] < 6.29f);
		    ++state.oscillatorInitializerCalls;
		    (*value)[0] = 2;
		    (*value)[1] = 1;
		    (*value)[2] = 0.25f;
		    return LWE_OK;
		}
		assert (input->sample[0] >= 0 && input->sample[0] < 1);
		assert (input->min[0] == 0.75f && input->max[0] == 0.25f && input->multiplier[0] == 1);
		++state.alphaInitializerCalls;
		(*value)[0] = 1;
		return LWE_OK;
	    }
	    if (input->kind == LWE_PARTICLE_INIT_RADIAL_VELOCITY) {
		assert (input->sample[0] >= 0 && input->sample[0] < 1);
		assert (input->min[0] == 16 && input->max[0] == 16);
		for (int axis = 0; axis < 3; ++axis) {
		    assert (input->position[axis] == 0);
		    (*value)[axis] = axis == 1 ? 16 : 0;
		}
		++state.radialVelocityCalls;
		return LWE_OK;
	    }
	    if (input->kind == LWE_PARTICLE_INIT_BOX_POSITION || input->kind == LWE_PARTICLE_INIT_DISK_POSITION
		|| input->kind == LWE_PARTICLE_INIT_SPHERE_POSITION) {
		assert (input->kind == state.expectedPositionKind);
		for (int axis = 0; axis < 3; ++axis) {
		    assert (input->sample[axis] >= 0 && input->sample[axis] < 1);
		    if (input->kind == LWE_PARTICLE_INIT_BOX_POSITION) {
			assert (input->forward[axis] >= 0 && input->forward[axis] < 1);
		    }
		    assert (input->min[axis] == 0 && input->max[axis] == 0);
		    (*value)[axis] = 0;
		}
		++state.positionCalls;
		return LWE_OK;
	    }
	    assert (input->kind == LWE_PARTICLE_INIT_SIZE && input->min[0] == 32 && input->max[0] == 32);
	    assert (input->sample[0] >= 0 && input->sample[0] < 1 && input->multiplier[0] == 1);
	    ++state.initializerCalls;
	    (*value)[0] = 18;
	    return LWE_OK;
	},
	.userdata = &state,
    };
    assert (lwe_scene_set_particle_evaluator_v1 (scene.handle, &evaluator) == LWE_STALE_GENERATION);
    evaluator.generation = 42;
    --evaluator.abi_version;
    assert (lwe_scene_set_particle_evaluator_v1 (scene.handle, &evaluator) == LWE_UNSUPPORTED_VERSION);
    ++evaluator.abi_version;
    ok (lwe_scene_set_particle_evaluator_v1 (scene.handle, &evaluator));
    assert (lwe_scene_set_particle_evaluator_v1 (scene.handle, &evaluator) == LWE_FAILED);
    std::array<float, 16> bands {};
    bands[2] = 1.0f;
    bands[10] = 0.625f;
    const auto empty = scene.draw (target, bands);
    assert (scene.draw (target, bands) == empty);
    assert (scene.draw (target, bands) == empty + 2);
    assert (state.calls == 2);
    assert (state.initializerCalls == 1 && state.positionCalls == 1);
    assert (state.alphaInitializerCalls == 1);
    assert (state.oscillatorInitializerCalls == 1);
    assert (state.ageCalls == 1);
    assert (state.attractCalls == 1);
    assert (state.movementCalls == 1);
    assert (state.vortexCalls == 1);
    assert (state.turbulenceCalls == 1);
    assert (state.rotationCalls == 1);
    assert (state.curveCalls == 1);
    assert (state.oscillationCalls == 1);
    assert (state.positionOscillationCalls == 1);
    assert (pixel (target, 80, 48) == background);
    assert (pixel (target, 112, 48) == white);
    // The rotated 40px sprite covers this point after oscillation, outside the 24px curve result.
    assert (pixel (target, 132, 48) == white);
    assert (pixel (target, 128, 64) == background);

    emitter["instantaneous"] = 1;
    emitter["rate"] = 0;
    particle["operator"] = json::array ({ particle["operator"][3] });
    fixture.write (authored);
    Scene continuous (fixture);
    State continuousState { continuous.handle };
    evaluator.userdata = &continuousState;
    evaluator.evaluate = [] (void*, const lwe_scene_particle_input*, lwe_scene_particle_output* output) -> lwe_status {
	*output = { 0, 1, 0 };
	return LWE_OK;
    };
    evaluator.step = [] (
	void* userdata, const lwe_scene_particle_step* input, lwe_scene_particle_row* rows, uint32_t count
    ) -> lwe_status {
	auto& state = *static_cast<State*> (userdata);
	assert (count == 1);
	if (input->operation == LWE_PARTICLE_AGE) {
	    rows[0].expired = 0;
	} else {
	    assert (input->operation == LWE_PARTICLE_TURBULENCE);
	    if (state.turbulenceCalls++ == 0) {
		state.turbulenceSample = rows[0].turbulence_sample;
	    }
	    assert (rows[0].turbulence_sample == state.turbulenceSample);
	}
	return LWE_OK;
    };
    ok (lwe_scene_set_particle_evaluator_v1 (continuous.handle, &evaluator));
    continuous.draw (target, bands);
    continuous.draw (target, bands);
    continuous.draw (target, bands);
    assert (continuousState.initializerCalls == 1 && continuousState.turbulenceCalls == 2);

    for (const unsigned flags : { 0u, 4u }) {
	emitter["name"] = "sphererandom";
	emitter["speedmin"] = 16;
	emitter["speedmax"] = 16;
	particle["flags"] = flags;
	fixture.write (authored);
	Scene sphere (fixture);
	State sphereState { sphere.handle };
	sphereState.expectedPositionKind = flags == 0 ? LWE_PARTICLE_INIT_DISK_POSITION : LWE_PARTICLE_INIT_SPHERE_POSITION;
	evaluator.userdata = &sphereState;
	ok (lwe_scene_set_particle_evaluator_v1 (sphere.handle, &evaluator));
	sphere.draw (target, bands);
	sphere.draw (target, bands);
	sphere.draw (target, bands);
	assert (sphereState.positionCalls == 1 && sphereState.initializerCalls == 1
	    && sphereState.radialVelocityCalls == 1);
    }
    emitter["name"] = "boxrandom";
    emitter.erase ("speedmin");
    emitter.erase ("speedmax");
    particle.erase ("flags");

    emitter["instantaneous"] = 2;
    particle.erase ("operator");
    fixture.write (authored);
    Scene rejected (fixture);
    State rejectedState { rejected.handle };
    evaluator.userdata = &rejectedState;
    evaluator.initialize = [] (void* userdata, const lwe_scene_particle_initializer* input, float (*value)[3]) -> lwe_status {
	if (input->kind == LWE_PARTICLE_INIT_BOX_POSITION) {
	    std::fill_n (*value, 3, 0.0f);
	    return LWE_OK;
	}
	auto& state = *static_cast<State*> (userdata);
	if (++state.initializerCalls == 2) {
	    return LWE_FAILED;
	}
	(*value)[0] = 20;
	return LWE_OK;
    };
    ok (lwe_scene_set_particle_evaluator_v1 (rejected.handle, &evaluator));
    assert (rejected.draw (target, bands) == empty);
    rejected.update.time += step;
    ok (lwe_scene_update_frame (rejected.handle, &rejected.update));
    assert (lwe_scene_render (rejected.handle, &target) == LWE_FAILED);
    assert (rejectedState.initializerCalls == 2);
    assert (rejected.draw (target, bands) == empty);
}
void checkParentControlPoint (const Fixture& fixture, const lwe_scene_target& target) {
    for (const unsigned flags : { 4u, 12u }) {
	auto authored = fixture.scene;
	auto& parent = authored["objects"][0]["particle"];
	auto child = parent;
	child["controlpoint"] = json::array (
	    { { { "id", 0 }, { "flags", flags }, { "parentcontrolpoint", 1 } } }
	);
	child["emitter"][0]["controlpoint"] = 0;
	child["initializer"] = json::array ({ { { "name", "sizerandom" }, { "min", 4 }, { "max", 4 } } });
	// Use the shipping preset's children[].name path representation.
	parent["children"] = json::array (
	    { { { "name", "child.json" }, { "origin", "30 0 0" }, { "scale", "2 2 1" } } }
	);
	parent["controlpoint"] = json::array ({ { { "id", 1 }, { "offset", "-20 0 0" } } });
	parent["emitter"].clear ();
	std::ofstream (fixture.directory / "child.json") << child;
	fixture.write (authored);

	Scene scene (fixture);
	const std::array<float, 16> bands {};
	scene.draw (target, bands);
	scene.draw (target, bands);
	// Parent world x is 60. With raw copy, child world x is 110 + 2 * -20 = 70.
	const int x = flags == 4 ? 60 : 70;
	const int other = flags == 4 ? 70 : 60;
	assert (pixel (target, x, 48) == white);
	assert (pixel (target, other, 48) == background);
	assert (pixel (target, 110, 48) == background);
	const auto directory = fixture.directory.string ();
	const lwe_scene_plan_options options {
	    .struct_size = sizeof options,
	    .abi_version = LWE_SCENE_PLAN_VERSION,
	    .generation = 42,
	    .project_directory = text (directory),
	    .assets_directory = text (fixture.assets),
	};
	lwe_scene_plan* plan = nullptr;
	ok (lwe_scene_plan_create (&options, &plan));
	uint32_t passCount = 0;
	ok (lwe_scene_plan_count (plan, &passCount));
	assert (passCount == 3);
	size_t size = 0;
	ok (lwe_scene_plan_copy_variant (plan, 2, nullptr, 0, &size));
	std::string descriptor (size, '\0');
	ok (lwe_scene_plan_copy_variant (plan, 2, descriptor.data (), descriptor.size (), &size));
	assert (json::parse (descriptor.c_str ()).at ("pass_id") == "object/1/child/0/particle");
	ok (lwe_scene_plan_destroy (&plan));
    }
}
void checkParentParticlePositions (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    auto& parent = authored["objects"][0]["particle"];
    auto child = parent;
    child["emitter"][0]["controlpoint"] = 3;
    child["initializer"] = json::array ({ { { "name", "sizerandom" }, { "min", 4 }, { "max", 4 } } });
    parent["children"] = json::array (
	{ { { "name", "child.json" }, { "origin", "30 0 0" }, { "scale", "2 2 1" }, { "flags", 1 },
	    { "controlpointstartindex", 3 } } }
    );
    parent["emitter"][0]["origin"] = "-20 0 0";
    parent["initializer"] = json::array ({ { { "name", "sizerandom" }, { "min", 0 }, { "max", 0 } } });
    std::ofstream (fixture.directory / "child.json") << child;
    fixture.write (authored);

    Scene scene (fixture);
    const std::array<float, 16> bands {};
    scene.draw (target, bands);
    scene.draw (target, bands);
    assert (pixel (target, 60, 48) == white);
    assert (pixel (target, 110, 48) == background);
}
void checkEventChildren (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    auto& parent = authored["objects"][0]["particle"];
    auto child = parent;
    child["initializer"] = json::array (
	{ { { "name", "sizerandom" }, { "min", 8 }, { "max", 8 } },
	  { { "name", "lifetimerandom" }, { "min", 0.1875 }, { "max", 0.1875 } } }
    );
    parent["emitter"][0]["origin"] = "-20 0 0";
    parent["initializer"] = json::array (
	{ { { "name", "sizerandom" }, { "min", 0 }, { "max", 0 } },
	  { { "name", "velocityrandom" }, { "min", "256 0 0" }, { "max", "256 0 0" } },
	  { { "name", "lifetimerandom" }, { "min", 0.125 }, { "max", 0.125 } } }
    );
    parent["operator"] = json::array ({ { { "name", "movement" }, { "drag", 0 }, { "gravity", "0 0 0" } } });
    parent["children"] = json::array (
	{ { { "name", "child.json" }, { "type", "eventspawn" }, { "origin", "0 10 0" } },
	  { { "name", "follow.json" }, { "type", "eventfollow" }, { "origin", "0 20 0" } },
	  { { "name", "child.json" }, { "type", "eventdeath" }, { "origin", "0 30 0" } },
	  { { "name", "child.json" }, { "type", "eventspawn" }, { "origin", "0 -10 0" }, { "probability", 0 } },
	  { { "name", "child.json" }, { "type", "eventspawn" }, { "origin", "0 -20 0" }, { "maxcount", 0 } },
	  { { "name", "follow.json" }, { "type", "eventfollow" }, { "origin", "0 -30 0" }, { "maxcount", 0 } } }
    );
    std::ofstream (fixture.directory / "child.json") << child;
    child["emitter"][0]["rate"] = 16;
    std::ofstream (fixture.directory / "follow.json") << child;
    fixture.write (authored);

    Scene scene (fixture);
    const std::array<float, 16> bands {};
    const unsigned empty = scene.draw (target, bands);
    assert (pixel (target, 60, 38) == background);
    assert (scene.draw (target, bands) == empty + 6);
    assert (pixel (target, 60, 38) == white);
    assert (pixel (target, 76, 38) == background);
    assert (pixel (target, 76, 28) == white);
    assert (pixel (target, 60, 28) == background);
    assert (pixel (target, 92, 18) == background);
    assert (pixel (target, 60, 58) == background);
    assert (pixel (target, 60, 68) == background);
    assert (pixel (target, 76, 78) == background);
    assert (scene.draw (target, bands) == empty + 8);
    assert (pixel (target, 60, 38) == white);
    assert (pixel (target, 92, 28) == white);
    assert (pixel (target, 76, 28) == background);
    assert (pixel (target, 92, 18) == white);
    assert (pixel (target, 92, 78) == background);
    assert (scene.draw (target, bands) == empty + 2);
    assert (pixel (target, 60, 38) == background);
    assert (pixel (target, 92, 28) == background);
    assert (pixel (target, 92, 18) == white);
    assert (scene.draw (target, bands) == empty);
}

void checkFollowingChildStopsStaticDescendants (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    auto& parent = authored["objects"][0]["particle"];
    auto grandchild = parent;
    grandchild["emitter"][0]["instantaneous"] = 0;
    grandchild["emitter"][0]["rate"] = 16;
    grandchild["initializer"] = json::array (
	{ { { "name", "sizerandom" }, { "min", 8 }, { "max", 8 } },
	  { { "name", "lifetimerandom" }, { "min", 0.1875 }, { "max", 0.1875 } } }
    );
    auto child = parent;
    child["emitter"] = json::array ();
    child["children"] = json::array (
	{ { { "name", "grandchild.json" }, { "type", "static" }, { "origin", "0 20 0" } } }
    );
    parent["emitter"][0]["origin"] = "-20 0 0";
    auto delayed = parent["emitter"][0];
    delayed["origin"] = "20 0 0";
    delayed["delay"] = 0.375;
    parent["emitter"].push_back (std::move (delayed));
    parent["initializer"] = json::array (
	{ { { "name", "sizerandom" }, { "min", 0 }, { "max", 0 } },
	  { { "name", "lifetimerandom" }, { "min", 0.1875 }, { "max", 0.1875 } } }
    );
    parent["children"] = json::array (
	{ { { "name", "child.json" }, { "type", "eventfollow" }, { "maxcount", 1 }, { "origin", "0 10 0" } } }
    );
    std::ofstream (fixture.directory / "grandchild.json") << grandchild;
    std::ofstream (fixture.directory / "child.json") << child;
    fixture.write (authored);

    Scene scene (fixture);
    const std::array<float, 16> bands {};
    const auto draw = [&] (Pixel first, Pixel second = background) {
	scene.draw (target, bands);
	assert (pixel (target, 60, 18) == first);
	assert (pixel (target, 100, 18) == second);
    };
    draw (background);
    draw (white); // First birth and initial grandchild emission.
    draw (white);
    draw (white); // Parent expired; a grandchild particle still lives.
    draw (background); // Grandchild stopped emitting and the final particle is gone.
    draw (background);
    draw (background);
    draw (background, white); // Second birth reused the single follow slot.
}

void checkDeathChildBudget (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    auto& parent = authored["objects"][0]["particle"];
    auto child = parent;
    child["initializer"] = json::array (
	{ { { "name", "sizerandom" }, { "min", 8 }, { "max", 8 } } }
    );
    parent["initializer"] = json::array (
	{ { { "name", "sizerandom" }, { "min", 0 }, { "max", 0 } },
	  { { "name", "lifetimerandom" }, { "min", 0.125 }, { "max", 0.125 } } }
    );
    auto emitter = parent["emitter"][0];
    emitter["origin"] = "-20 0 0";
    parent["emitter"][0] = emitter;
    emitter["origin"] = "20 0 0";
    parent["emitter"].push_back (emitter);
    parent["children"] = json::array ({
	{ { "name", "child.json" }, { "type", "eventdeath" }, { "origin", "0 10 0" }, { "maxcount", 0 } },
	{ { "name", "child.json" }, { "type", "eventdeath" }, { "origin", "0 20 0" }, { "maxcount", 1 } },
	{ { "name", "child.json" }, { "type", "eventdeath" }, { "origin", "0 30 0" }, { "maxcount", 1 } },
    });
    std::ofstream (fixture.directory / "child.json") << child;
    fixture.write (authored);

    Scene scene (fixture);
    const std::array<float, 16> bands {};
    scene.draw (target, bands);
    scene.draw (target, bands);
    assert (pixel (target, 60, 38) == background);
    scene.draw (target, bands);
    assert (pixel (target, 60, 38) == white);
    assert (pixel (target, 60, 28) == white);
    assert (pixel (target, 60, 18) == background);
    for (const int y : { 38, 28, 18 }) {
	assert (pixel (target, 100, y) == background);
    }
}

void checkEventChildCount (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    auto& parent = authored["objects"][0]["particle"];
    auto child = parent;
    child["initializer"] = json::array (
	{ { { "name", "sizerandom" }, { "min", 8 }, { "max", 8 } },
	  { { "name", "lifetimerandom" }, { "min", 0.125 }, { "max", 0.125 } } }
    );
    parent["initializer"] = json::array ({ { { "name", "sizerandom" }, { "min", 0 }, { "max", 0 } } });
    auto emitter = parent["emitter"][0];
    emitter["origin"] = "-20 0 0";
    parent["emitter"][0] = emitter;
    emitter["origin"] = "20 0 0";
    parent["emitter"].push_back (emitter);
    emitter["origin"] = "40 0 0";
    emitter["delay"] = 0.125;
    parent["emitter"].push_back (emitter);
    parent["children"] = json::array ({ {
	{ "name", "container.json" }, { "type", "eventspawn" }, { "maxcount", 1 }
    } });
    std::ofstream (fixture.directory / "child.json") << child;
    auto container = child;
    container["emitter"] = json::array ();
    container["children"] = json::array ({ { { "name", "child.json" } } });
    std::ofstream (fixture.directory / "container.json") << container;
    fixture.write (authored);

    Scene scene (fixture);
    const std::array<float, 16> bands {};
    const unsigned empty = scene.draw (target, bands);
    assert (scene.draw (target, bands) == empty + 2);
    assert (pixel (target, 60, 48) == white);
    assert (pixel (target, 100, 48) == background);
    assert (scene.draw (target, bands) == empty);
    assert (scene.draw (target, bands) == empty + 2);
    assert (pixel (target, 120, 48) == white);
}

void checkDefaultEventChildCount (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    auto& parent = authored["objects"][0]["particle"];
    auto child = parent;
    child["initializer"] = json::array (
	{ { { "name", "lifetimerandom" }, { "min", 1 }, { "max", 1 } } }
    );
    parent["maxcount"] = 11;
    parent["emitter"] = json::array ();
    for (int i = 0; i < 11; ++i) {
	auto emitter = child["emitter"][0];
	emitter["origin"] = std::to_string (-50 + i * 10) + " 0 0";
	parent["emitter"].push_back (emitter);
    }
    parent["children"] = json::array ({ { { "name", "child.json" }, { "type", "eventspawn" } } });
    std::ofstream (fixture.directory / "child.json") << child;
    fixture.write (authored);
    Scene scene (fixture);
    const std::array<float, 16> bands {};
    const auto empty = scene.draw (target, bands);
    // Eleven parent particles plus ten child particles, two triangles each.
    assert (scene.draw (target, bands) == empty + 42);
}

void checkAlphaToCoverage (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    authored["objects"][0]["particle"]["material"] = "materials/coverage.json";
    fixture.write (authored);
    std::ofstream (fixture.directory / "materials/coverage.json") << R"({
        "passes":[{"shader":"coverage","blending":"alphatocoverage","textures":["rectangle"]}]
    })";
    const auto shaders = fixture.directory / "shaders";
    fs::copy_file (shaders / "particle.vert", shaders / "coverage.vert");
    std::ofstream (shaders / "coverage.frag") << R"glsl(
void main() {
    float alpha = gl_FragCoord.x < 80.0 ? 0.0 : 0.4;
    gl_FragColor = vec4(1.0, 0.0, 0.0, alpha);
}
)glsl";

    Scene scene (fixture);
    const std::array<float, 16> bands {};
    scene.draw (target, bands);
    scene.draw (target, bands);
    assert (pixel (target, 78, 48) == background);
    const auto covered = pixel (target, 82, 48);
    assert (covered[0] >= 132 && covered[0] <= 133);
    assert (covered[1] >= 61 && covered[1] <= 62);
    assert (covered[2] >= 122 && covered[2] <= 123);
}

void writeSpriteSheetPhaseAssets (const Fixture& fixture) {
    fs::copy_file (fs::path (fixture.assets) / "materials/rectangle.tex", fixture.directory / "materials/rectangle.tex");
    std::ofstream (fixture.directory / "materials/rectangle.tex-json") << json {
	{ "spritesheetsequences", json::array ({ { { "frames", 2 }, { "width", 4 }, { "height", 4 }, { "duration", 2 } } }) }
    };
    std::ofstream (fixture.directory / "shaders/particle.vert") << R"glsl(
attribute vec3 a_Position;
attribute vec4 a_TexCoordVec4;
attribute vec4 a_TexCoordVec4C1;
uniform mat4 g_ModelViewProjectionMatrix;
varying float v_Sequence;
varying float v_InvalidPhase;
void main() {
    vec2 corner = (a_TexCoordVec4.xy - vec2(0.5)) * a_TexCoordVec4.w;
    gl_Position = g_ModelViewProjectionMatrix * vec4(a_Position + vec3(corner, 0.0), 1.0);
    v_Sequence = a_TexCoordVec4C1.w;
    v_InvalidPhase = v_Sequence >= 0.0 && v_Sequence < 1.0 ? 0.0 : 1.0;
}
)glsl";
    std::ofstream (fixture.directory / "shaders/particle.frag") << R"glsl(
varying float v_Sequence;
varying float v_InvalidPhase;
void main() {
#if SPRITESHEET
    gl_FragColor = vec4(v_Sequence, 1.0, v_InvalidPhase, 1.0);
#else
    gl_FragColor = vec4(v_Sequence, 0.0, v_InvalidPhase, 1.0);
#endif
}
)glsl";
}

Pixel spritePhaseAtHalfLife (const Fixture& fixture, const lwe_scene_target& target, json authored) {
    auto& particle = authored["objects"][0]["particle"];
    particle["initializer"] = json::array ({ { { "name", "lifetimerandom" }, { "min", 0.5 }, { "max", 0.5 } } });
    fixture.write (authored);
    Scene scene (fixture);
    const std::array<float, 16> bands {};
    scene.draw (target, bands);
    assert (pixel (target, 80, 48) == background);
    for (int frame = 0; frame < 4; ++frame) {
	scene.draw (target, bands);
    }
    // At age 0.25, the sprite is halfway through its 0.5 second lifetime.
    return pixel (target, 80, 48);
}

void checkSpriteSequenceUsesParticleLifetime (const Fixture& fixture, const lwe_scene_target& target) {
    const auto color = spritePhaseAtHalfLife (fixture, target, fixture.scene);
    const bool halfway = color[0] >= 127 && color[0] <= 129 && color[1] == 255 && color[2] == 0;
    if (!halfway) {
	std::cerr << "Expected halfway sprite sequence with SPRITESHEET enabled, got RGB "
		  << static_cast<int> (color[0]) << ',' << static_cast<int> (color[1]) << ','
		  << static_cast<int> (color[2]) << '\n';
    }
    assert (halfway);
}

void checkRandomSpritePhaseStaysFixed (const Fixture& fixture, const lwe_scene_target& target) {
    constexpr int columns = 8;
    constexpr int rows = 4;
    const auto xOffset = [] (int column) { return 8 * column - 28; };
    const auto yOffset = [] (int row) { return 12 * row - 18; };
    constexpr std::array centers { 40, 120 };
    constexpr std::array multipliers { 0.0f, 0.5f };
    auto authored = fixture.scene;
    auto layer = authored["objects"][0];
    auto& particle = layer["particle"];
    const auto emitter = particle["emitter"][0];
    particle["emitter"] = json::array ();
    particle["animationmode"] = "randomframe";
    particle["maxcount"] = rows * columns;
    // Keep the sampled pixels inside the sprites after the framebuffer is filtered.
    particle["initializer"] = json::array (
	{ { { "name", "sizerandom" }, { "min", 8 }, { "max", 8 } },
	  { { "name", "lifetimerandom" }, { "min", 0.5 }, { "max", 0.5 } } }
    );
    for (int row = 0; row < rows; ++row) {
	for (int column = 0; column < columns; ++column) {
	    auto placed = emitter;
	    placed["origin"] = std::to_string (xOffset (column)) + " " + std::to_string (yOffset (row)) + " 0";
	    particle["emitter"].push_back (std::move (placed));
	}
    }
    authored["objects"] = json::array ();
    for (size_t group = 0; group < centers.size (); ++group) {
	layer["id"] = group + 1;
	layer["origin"] = std::to_string (centers[group]) + " 48 0";
	particle["sequencemultiplier"] = multipliers[group];
	authored["objects"].push_back (layer);
    }
    fixture.write (authored);

    Scene scene (fixture);
    const std::array<float, 16> bands {};
    scene.draw (target, bands);
    scene.draw (target, bands);
    const auto capture = [&] {
	std::array<std::array<Pixel, rows * columns>, centers.size ()> pixels {};
	for (size_t group = 0; group < centers.size (); ++group) {
	    for (int row = 0; row < rows; ++row) {
		for (int column = 0; column < columns; ++column) {
		    pixels[group][row * columns + column]
			= pixel (target, centers[group] + xOffset (column), 48 + yOffset (row));
		}
	    }
	}
	return pixels;
    };
    const auto initial = capture ();
    for (size_t group = 0; group < initial.size (); ++group) {
	std::array<bool, 256> values {};
	bool outsideOldCenters = false;
	bool belowHalf = false;
	bool aboveHalf = false;
	for (const auto& color : initial[group]) {
	    assert (color[1] == 255 && color[2] == 0);
	    const auto phase = color[0];
	    values[phase] = true;
	    const bool oldCenter = (phase >= 63 && phase <= 65) || (phase >= 190 && phase <= 192);
	    outsideOldCenters |= !oldCenter;
	    belowHalf |= phase < 127;
	    aboveHalf |= phase > 128;
	}
	if (!outsideOldCenters) {
	    std::cerr << "All random sprite phases remain near the two frame centers at multiplier "
		      << multipliers[group] << '\n';
	}
	assert (outsideOldCenters);
	assert (std::ranges::count (values, true) >= 8);
	// Even the zero and fractional multipliers leave the random phase able to span both halves.
	assert (belowHalf && aboveHalf);
    }
    for (int frame = 0; frame < 4; ++frame) {
	scene.draw (target, bands);
	assert (capture () == initial);
    }
}

void checkOnceSpriteModeWrapsAsSequence (const Fixture& fixture, const lwe_scene_target& target) {
    auto authored = fixture.scene;
    auto& particle = authored["objects"][0]["particle"];
    particle["animationmode"] = "once";
    particle["sequencemultiplier"] = 2;
    const auto color = spritePhaseAtHalfLife (fixture, target, std::move (authored));
    // Twice the lifetime progress of 0.5 wraps the sequence back to its beginning.
    const bool wrapped = color[0] == 0 && color[1] == 255 && color[2] == 0;
    if (!wrapped) {
	std::cerr << "Expected a wrapped sprite sequence for mode once, got RGB "
		  << static_cast<int> (color[0]) << ',' << static_cast<int> (color[1]) << ','
		  << static_cast<int> (color[2]) << '\n';
    }
    assert (wrapped);
}
void checkMouseTrails (const Fixture& fixture, const lwe_scene_target& target) {
    const std::array<float, 16> bands {};
    auto authored = fixture.scene;
    // Control point flags identify both the cursor sprites and rope trails in authored scenes.
    for (const auto* renderer : { "sprite", "rope", "spritetrail" }) {
	for (const auto& point :
	     { json { { "id", 0 }, { "flags", 1 } }, json { { "id", 3 }, { "locktopointer", true } } }) {
	    auto& definition = authored["objects"][0]["particle"];
	    definition["controlpoint"] = json::array ({ point });
	    definition["renderer"] = json::array ({ { { "name", renderer } } });
	    definition["emitter"][0]["instantaneous"] = 4;
	    definition["emitter"][0]["controlpoint"] = 0;
	    fixture.write (authored);
	    unsigned enabled;
	    {
		Scene scene (fixture, false);
		scene.draw (target, bands);
		enabled = scene.draw (target, bands);
	    }
	    {
		Scene scene (fixture, true);
		const auto disabled = scene.draw (target, bands);
		assert (pixel (target, width / 2, height / 2) == background);
		assert (scene.draw (target, bands) < enabled);
		assert (pixel (target, width / 2, height / 2) == background);
		assert (scene.draw (target, bands) == disabled);
	    }
	}
    }
    // The setting preserves particles whose control points have no pointer binding.
    for (const auto& point : { json { { "id", 0 }, { "flags", 0 } }, json { { "id", 1 }, { "flags", 2 } } }) {
	auto ordinary = fixture.scene;
	ordinary["objects"][0]["particle"]["controlpoint"] = json::array ({ point });
	fixture.write (ordinary);
	Scene scene (fixture, true);
	scene.draw (target, bands);
	scene.draw (target, bands);
	assert (pixel (target, width / 2, height / 2) == white);
    }
}
} // namespace

int main (int argc, char** argv) {
    assert (argc == 2);
    assert (glfwInit ());
    glfwWindowHint (GLFW_VISIBLE, GLFW_FALSE);
    glfwWindowHint (GLFW_CONTEXT_VERSION_MAJOR, 3);
    glfwWindowHint (GLFW_CONTEXT_VERSION_MINOR, 3);
    auto* window = glfwCreateWindow (width, height, "Particle evaluation", nullptr, nullptr);
    assert (window);
    glfwMakeContextCurrent (window);
    glewExperimental = GL_TRUE;
    const auto result = glewInit ();
    assert (result == GLEW_OK || result == GLEW_ERROR_NO_GLX_DISPLAY);
    (void)glGetError ();
    lwe_scene_target target { sizeof target, 0, 0 };
    GLuint texture;
    glGenTextures (1, &texture);
    glBindTexture (GL_TEXTURE_2D, texture);
    glTexImage2D (GL_TEXTURE_2D, 0, GL_RGBA8, width, height, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
    glGenFramebuffers (1, &target.framebuffer);
    glBindFramebuffer (GL_FRAMEBUFFER, target.framebuffer);
    glFramebufferTexture2D (GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
    assert (glCheckFramebufferStatus (GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE);

    const Fixture fixture (argv[1]);
    checkEmitterTiming (fixture, target);
    checkAudioEmission (fixture, target);
    checkSpriteAndRopeQuadCounts (fixture, target);
    checkIndependentRopeTrails (fixture, target);
    checkMouseTrails (fixture, target);
    checkAudioVortex (fixture, target);
    checkExternalParticleEvaluation (fixture, target);
    checkParentControlPoint (fixture, target);
    checkParentParticlePositions (fixture, target);
    checkEventChildren (fixture, target);
    checkFollowingChildStopsStaticDescendants (fixture, target);
    checkDeathChildBudget (fixture, target);
    checkEventChildCount (fixture, target);
    checkDefaultEventChildCount (fixture, target);
    checkAlphaToCoverage (fixture, target);
    writeSpriteSheetPhaseAssets (fixture);
    checkSpriteSequenceUsesParticleLifetime (fixture, target);
    checkRandomSpritePhaseStaysFixed (fixture, target);
    checkOnceSpriteModeWrapsAsSequence (fixture, target);

    glDeleteFramebuffers (1, &target.framebuffer);
    glDeleteTextures (1, &texture);
    glfwDestroyWindow (window);
    glfwTerminate ();
}
