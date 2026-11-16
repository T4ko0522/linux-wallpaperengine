#include "WallpaperEngine/Render/Planning/ConvertedShader.h"
#include "WallpaperEngine/Render/Planning/FixedShaders.h"
#include "WallpaperEngine/Render/Shaders/ShaderUnit.h"
#include "wallpaperengine/scene.h"

#include <algorithm>
#include <cstring>
#include <future>
#include <iostream>
#include <memory>
#include <stdexcept>
#include <string_view>
#include <vector>

using namespace WallpaperEngine::Render::Planning;

namespace {
void require (bool condition, std::string_view message) {
    if (!condition) {
	throw std::runtime_error (std::string (message));
    }
}

const nlohmann::json& connection (const ConvertedShader& converted, const char* storage, const char* name) {
    auto match = std::find_if (converted.connections.begin (), converted.connections.end (), [&] (const auto& entry) {
	return entry.at ("storage") == storage && entry.at ("name") == name;
    });
    if (match == converted.connections.end ()) {
	throw std::runtime_error (std::string ("missing ") + storage + " " + name);
    }
    return *match;
}

void fixedSource () {
    const auto converted = convertShader (textVertex, textFragment, false);
    require (converted.vertex == textVertex && converted.fragment == textFragment, "fixed GLSL changed");
    const auto& position = connection (converted, "attribute", "aPos");
    require (
	position.at ("gl_type") == 0x8B50 && position.at ("location") == 0,
	"text vertex position reflection differs from GLSL"
    );
    require (
	connection (converted, "vertex_output", "vUV").at ("gl_type") == 0x8B50
	    && connection (converted, "fragment_input", "vUV").at ("gl_type") == 0x8B50,
	"text varying type differs"
    );
    require (connection (converted, "uniform", "uMVP").at ("gl_type") == 0x8B5C, "text MVP is not a mat4");
    require (connection (converted, "uniform", "uTexture").at ("gl_type") == 0x8B5E, "text texture is not a sampler2D");
}

constexpr auto vertex = R"glsl(#version 330 core
in vec2 aPosition;
uniform vec3 points[4];
out vec3 vColor;
void main () {
    vColor = points[2];
    gl_Position = vec4(aPosition, 0.0, 1.0);
}
)glsl";
constexpr auto fragment = R"glsl(#version 330 core
in vec3 vColor;
out vec4 color;
void main () { color = vec4(vColor, 1.0); }
)glsl";

void parallelRoundtrip () {
    std::vector<std::future<ConvertedShader>> workers;
    for (int i = 0; i < 8; ++i) {
	workers.push_back (std::async (std::launch::async, [] { return convertShader (vertex, fragment, true); }));
    }
    const auto converted = workers.front ().get ();
    require (converted.vertex != vertex && converted.fragment != fragment, "roundtrip source was not converted");
    const auto& points = connection (converted, "uniform", "points[0]");
    require (
	points.at ("gl_type") == 0x8B51 && points.at ("array_size") == 3
	    && points.at ("array_dimensions") == nlohmann::json::array ({ 4 }),
	"uniform array reflection differs"
    );
    for (size_t i = 1; i < workers.size (); ++i) {
	const auto next = workers[i].get ();
	require (
	    next.vertex == converted.vertex && next.fragment == converted.fragment
		&& next.sourceId == converted.sourceId && next.connections == converted.connections
		&& next.connectionId == converted.connectionId,
	    "CPU workers produced different conversions of the same pair"
	);
    }
    require (!shaderCompilerIdentity ().empty (), "compiler identity is empty");
}

void simpleAudioBarsChannelMasks () {
    using namespace WallpaperEngine::Render::Shaders;
    const WallpaperEngine::Assets::AssetLocator assets (
	std::make_unique<WallpaperEngine::FileSystem::Container> ()
    );
    const ShaderUnit vertexUnit (
	GLSLContext::UnitType_Vertex, "effects/Simple_Audio_Bars", "void main () { gl_Position = vec4(0.0); }\n",
	assets, {}, {}, {}, {}, {}
    );
    for (const int antialias : { 0, 1 }) {
	const ComboMap combos { { "ANTIALIAS", antialias } };
	const ShaderUnit fragmentUnit (
	    GLSLContext::UnitType_Fragment, "workshop/fixture/effects/Simple_Audio_Bars", R"glsl(
uniform float position;
void main () {
    bool isLeftChannel = position < 0.49;
    bool isRightChannel = position > 0.51;
#if ANTIALIAS == 1
    float barLeft = smoothstep(0.0, 1.0, position);
    float barRight = smoothstep(0.0, 1.0, 1.0 - position);
#else
    int barLeft = step(0.5, position);
    int barRight = step(0.5, 1.0 - position);
#endif
    barLeft *= isLeftChannel; barRight *= isRightChannel;
    gl_FragColor = vec4(float(barLeft), float(barRight), 0.0, 1.0);
}
)glsl",
	    assets, {}, {}, {}, combos, {}
	);
	const auto converted = convertShader (
	    vertexUnit.prepareSource (fragmentUnit, combos, {}), fragmentUnit.prepareSource (vertexUnit, combos, {}),
	    true
	);
	require (connection (converted, "uniform", "position").at ("gl_type") == 0x1406, "bar input is not a float");
    }
}

void requireLinkError (const char* vertexSource, const char* fragmentSource) {
    try {
	(void)convertShader (vertexSource, fragmentSource, false);
    } catch (const std::runtime_error& error) {
	require (
	    std::string_view (error.what ()).starts_with ("GLSL interface link failed"),
	    "mismatch failed outside GLSL link"
	);
	return;
    }
    throw std::runtime_error ("mismatched varying passed CPU link");
}

void rejectMismatchedVarying () {
    constexpr auto badVector = R"glsl(#version 330 core
in vec2 vColor;
out vec4 color;
void main () { color = vec4(vColor, 0.0, 1.0); }
)glsl";
    requireLinkError (vertex, badVector);
    constexpr auto arrayVertex = R"glsl(#version 330 core
out vec3 vColor[2];
void main () { vColor[0] = vec3(1.0); gl_Position = vec4(0.0); }
)glsl";
    constexpr auto badArray = R"glsl(#version 330 core
in vec3 vColor[3];
out vec4 color;
void main () { color = vec4(vColor[0], 1.0); }
)glsl";
    requireLinkError (arrayVertex, badArray);
    requireLinkError ("#version 330 core\n", fragment);
}

void rejectInvalidSyntax () {
    try {
	(void)convertShader (vertex, "#version 330 core\nvoid main () { bad syntax; }\n", false);
    } catch (const std::runtime_error& error) {
	require (
	    std::string_view (error.what ()).starts_with ("GLSL fragment validation failed"),
	    "invalid fragment reached link"
	);
	return;
    }
    throw std::runtime_error ("invalid fragment passed CPU validation");
}

void codeChangePreservesConnectionIdentity () {
    constexpr auto darkFragment = R"glsl(#version 330 core
in vec3 vColor;
out vec4 color;
void main () { color = vec4(vColor * 0.5, 1.0); }
)glsl";
    const auto normal = convertShader (vertex, fragment, false);
    const auto dark = convertShader (vertex, darkFragment, false);
    require (normal.sourceId != dark.sourceId, "source hash missed changed shader code");
    require (normal.connectionId == dark.connectionId, "same interface has different connection hashes");
}

void check (lwe_status status) {
    if (status != LWE_OK) {
	std::vector<char> message (lwe_scene_error (nullptr, 0));
	lwe_scene_error (message.data (), message.size ());
	throw std::runtime_error (message.data ());
    }
}

void convertFixture (const char* project, const char* assets) {
    const lwe_scene_plan_options options {
	.struct_size = sizeof (lwe_scene_plan_options),
	.abi_version = LWE_SCENE_PLAN_VERSION,
	.generation = 1,
	.project_directory = { project, std::strlen (project) },
	.assets_directory = { assets, std::strlen (assets) },
    };
    lwe_scene_plan* raw = nullptr;
    check (lwe_scene_plan_create (&options, &raw));
    const auto destroy = [] (lwe_scene_plan* plan) { lwe_scene_plan_destroy (&plan); };
    const std::unique_ptr<lwe_scene_plan, decltype (destroy)> plan (raw, destroy);
    uint32_t count = 0;
    check (lwe_scene_plan_count (plan.get (), &count));
    for (uint32_t i = 0; i < count; ++i) {
	size_t size = 0;
	check (lwe_scene_plan_copy_variant (plan.get (), i, nullptr, 0, &size));
	std::vector<char> buffer (size);
	check (lwe_scene_plan_copy_variant (plan.get (), i, buffer.data (), buffer.size (), &size));
	const auto variant = nlohmann::json::parse (buffer.data ());
	try {
	    const auto converted
		= convertShader (variant.at ("vertex"), variant.at ("fragment"), variant.at ("roundtrip_required"));
	    require (!converted.connections.empty (), "no GLSL connection metadata");
	} catch (const std::exception& error) {
	    throw std::runtime_error (
		std::string (project) + ": " + variant.at ("pass_id").get<std::string> () + ": " + error.what ()
	    );
	}
    }
    std::cout << "Converted " << count << " program pairs from " << project << '\n';
}
}

int main (int argc, char** argv) try {
    fixedSource ();
    parallelRoundtrip ();
    simpleAudioBarsChannelMasks ();
    rejectMismatchedVarying ();
    rejectInvalidSyntax ();
    codeChangePreservesConnectionIdentity ();
    require ((argc - 1) % 2 == 0, "expected project and assets directory pairs");
    for (int i = 1; i < argc; i += 2) {
	convertFixture (argv[i], argv[i + 1]);
    }
    return 0;
} catch (const std::exception& error) {
    std::cerr << error.what () << '\n';
    return 1;
}
