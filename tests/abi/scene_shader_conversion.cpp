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

void simpleAudioBarsLegacyCoordinates () {
    using namespace WallpaperEngine::Render::Shaders;
    const WallpaperEngine::Assets::AssetLocator assets (std::make_unique<WallpaperEngine::FileSystem::Container> ());
    const ShaderUnit vertexUnit (
	GLSLContext::UnitType_Vertex, "workshop/3082978660/effects/Simple_Audio_Bars", R"glsl(
attribute vec2 aPosition;
varying vec2 v_TexCoord;
uniform float yFactor;
void main () {
    v_TexCoord = aPosition;
#if DEFORMITY == 2
    v_TexCoord.y += 0.5 - (0.5 * yFactor);
#endif

#endif

#if TRANSFORM
    v_TexCoord.x = 1.0 - v_TexCoord.x;
#endif
    gl_Position = vec4(aPosition, 0.0, 1.0);
}
)glsl",
	assets, {}, {}, {}, {}, {}
    );
    const ShaderUnit fragmentUnit (
	GLSLContext::UnitType_Fragment, "workshop/3082978660/effects/Simple_Audio_Bars",
	R"glsl(
varying vec2 v_TexCoord;
void main () {
    v_TexCoord.y = 1.0 - v_TexCoord.y;
    gl_FragColor = vec4(v_TexCoord, 0.0, 1.0);
}
)glsl",
	assets, {}, {}, {}, {}, {}
    );
    const ComboMap combos { { "DEFORMITY", 2 }, { "TRANSFORM", 1 } };
    const auto converted = convertShader (
	vertexUnit.prepareSource (fragmentUnit, combos, {}), fragmentUnit.prepareSource (vertexUnit, combos, {}), true
    );
    require (connection (converted, "uniform", "yFactor").at ("gl_type") == 0x1406, "bar scale became inactive");
    require (
	connection (converted, "fragment_input", "v_TexCoord").at ("gl_type") == 0x8B50,
	"bar coordinates lost the linked input"
    );
}

ConvertedShader convertWorkshopEffect (const char* name, const char* vertexSource, const char* fragmentSource) {
    using namespace WallpaperEngine::Render::Shaders;
    const WallpaperEngine::Assets::AssetLocator assets (std::make_unique<WallpaperEngine::FileSystem::Container> ());
    const ShaderUnit vertexUnit (GLSLContext::UnitType_Vertex, name, vertexSource, assets, {}, {}, {}, {}, {});
    const ShaderUnit fragmentUnit (GLSLContext::UnitType_Fragment, name, fragmentSource, assets, {}, {}, {}, {}, {});
    return convertShader (
	vertexUnit.prepareSource (fragmentUnit, {}, {}), fragmentUnit.prepareSource (vertexUnit, {}, {}), true
    );
}

void sharedHeaderCanUseLaterUniform () {
    using namespace WallpaperEngine::Render::Shaders;
    auto files = std::make_unique<WallpaperEngine::FileSystem::Container> ();
    files->getVFS ().add ("shaders/blur.h", "vec4 blur() { return texSample2D(g_Texture0, vec2(0.5)); }");
    const WallpaperEngine::Assets::AssetLocator assets (std::move (files));
    const ShaderUnit vertex (
	GLSLContext::UnitType_Vertex, "blur", "void main() { gl_Position = vec4(0.0); }\n", assets, {}, {}, {}, {}, {}
    );
    const ShaderUnit fragment (
	GLSLContext::UnitType_Fragment, "blur", R"glsl(
#include "blur.h"
#define BLUR_SOURCE g_Texture1
uniform sampler2D BLUR_SOURCE;
uniform sampler2D g_Texture0;
#if FIRST
void main() { gl_FragColor = blur() + texSample2D(g_Texture1, vec2(0.5)); }
#else
void main() { gl_FragColor = blur().bgra; }
#endif
)glsl",
	assets, {}, {}, {}, {}, {}
    );
    for (int first : { 0, 1 }) {
	const ComboMap combos { { "FIRST", first } };
	const auto converted = convertShader (
	    vertex.prepareSource (fragment, combos, {}), fragment.prepareSource (vertex, combos, {}), true
	);
	connection (converted, "uniform", "g_Texture0");
    }
}

void conditionalShaderIncludes () {
    using namespace WallpaperEngine::Render::Shaders;
    auto files = std::make_unique<WallpaperEngine::FileSystem::Container> ();
    files->getVFS ().add ("shaders/shared.h", "#define SAMPLE_DEPTH texSample2D");
    files->getVFS ().add ("shaders/blend.h", R"glsl(
vec4 blend() { return SAMPLE_DEPTH(SOFTBLEND_DEPTH_SAMPLER, vec2(0.5)); }
)glsl");
    const WallpaperEngine::Assets::AssetLocator assets (std::move (files));
    const ShaderUnit vertex (
	GLSLContext::UnitType_Vertex, "particle", "void main() { gl_Position = vec4(0.0); }\n", assets, {}, {}, {}, {},
	{}
    );
    const ShaderUnit fragment (
	GLSLContext::UnitType_Fragment, "particle", R"glsl(
#include "shared.h"
#if SOFTBLENDING
#define SOFTBLEND_DEPTH_SAMPLER g_Texture2
uniform sampler2D g_Texture2;
#include "blend.h"
#undef SOFTBLEND_DEPTH_SAMPLER
#endif
uniform float opacity;
void main() {
#if SOFTBLENDING
    gl_FragColor = blend() * opacity;
#else
    gl_FragColor = vec4(1.0);
#endif
}
)glsl",
	assets, {}, {}, {}, {}, {}
    );
    for (int enabled : { 0, 1 }) {
	const ComboMap combos { { "SOFTBLENDING", enabled } };
	const auto converted = convertShader (
	    vertex.prepareSource (fragment, combos, {}), fragment.prepareSource (vertex, combos, {}), true
	);
	if (enabled) {
	    connection (converted, "uniform", "g_Texture2");
	}
    }
}

void workshopGeometricTransformCanWriteLocalCoordinates () {
    const auto converted = convertWorkshopEffect (
	"workshop/3157623591/effects/geometric_transform", R"glsl(
attribute vec2 position;
varying vec2 v_TexCoord;
void main() { v_TexCoord = position; gl_Position = vec4(position, 0.0, 1.0); }
)glsl",
	R"glsl(
varying vec2 v_TexCoord;
uniform float strength;
void main() {
    v_TexCoord.y += strength;
    gl_FragColor = vec4(v_TexCoord, 0.0, 1.0);
}
)glsl"
    );
    require (
	connection (converted, "fragment_input", "v_TexCoord").at ("gl_type") == 0x8B50,
	"geometric transform lost the linked texture coordinates"
    );
}

void workshopEffectsUseTheAuthoredCoordinateComponents () {
    const auto constellation = convertWorkshopEffect (
	"workshop/2440553694/effects/constellation", R"glsl(
attribute vec2 position;
varying vec4 v_TexCoord;
void main () { v_TexCoord = position.xyxy; gl_Position = vec4(position, 0.0, 1.0); }
)glsl",
	R"glsl(
varying vec4 v_TexCoord;
uniform vec4 g_Texture0Resolution;
void main () {
    vec2 uv = (v_TexCoord *g_Texture0Resolution.xy) / g_Texture0Resolution.y;
    gl_FragColor = vec4(uv, 0.0, 1.0);
}
)glsl"
    );
    require (
	connection (constellation, "fragment_input", "v_TexCoord").at ("gl_type") == 0x8B52,
	"constellation lost the vec4 stage interface"
    );
    const auto iris = convertWorkshopEffect (
	"workshop/2973943998/effects/iris_follow_cursor", R"glsl(
attribute vec2 position;
uniform vec2 g_Scale;
uniform float g_Scale_FollowCursor_Multiplier;
varying vec4 v_PointerUV;
varying vec2 computedUV;
void main () {
    v_PointerUV = position.xyxy;
    vec2 da = v_PointerUV * (g_Scale * g_Scale_FollowCursor_Multiplier) * 0.001;
    computedUV = da;
    gl_Position = vec4(position, 0.0, 1.0);
}
)glsl",
	"varying vec2 computedUV;\nvoid main () { gl_FragColor = vec4(computedUV, 0.0, 1.0); }\n"
    );
    require (connection (iris, "uniform", "g_Scale").at ("gl_type") == 0x8B50, "iris lost its 2D scale");
}

void workshopLensPreservesItsRatio () {
    const auto lens = convertWorkshopEffect (
	"workshop/2811235087/effects/lens_distorsion", "void main () { gl_Position = vec4(0.0); }\n",
	R"glsl(
uniform vec4 g_Texture0Resolution;
uniform float g_ratio;
#if g_Texture0Resolution.x < g_Texture0Resolution.y
#define ratioDiff (vec2(g_ratio, 1.0))
#else
#define ratioDiff (vec2(g_ratio, 1.0))
#endif
void main () { gl_FragColor = vec4(ratioDiff, 0.0, 1.0); }
)glsl"
    );
    require (connection (lens, "uniform", "g_ratio").at ("gl_type") == 0x1406, "lens lost its ratio setting");
}

void workshopGradientAudioBarAcceptsSampleCounts () {
    constexpr auto fragmentSource = R"glsl(
uniform float samples32[32];
uniform float samples64[64];
uniform float position;
void main () {
#if AUDIOSAMPLES == 16
    float left[AUDIOSAMPLES];
#elif AUDIOSAMPLES == 32;
    float left[AUDIOSAMPLES] = samples32;
#elif AUDIOSAMPLES == 64;
    float left[AUDIOSAMPLES] = samples64;
#endif
    float i = floor(position * AUDIOSAMPLES);
    gl_FragColor = vec4(left[i]);
}
)glsl";
    for (const auto* sampleCount : { "32", "64" }) {
	const auto source = std::string ("#define AUDIOSAMPLES ") + sampleCount + '\n' + fragmentSource;
	const auto converted = convertWorkshopEffect (
	    "workshop/3403631383/effects/simple_gradient_audio_bar", "void main () { gl_Position = vec4(0.0); }\n",
	    source.c_str ()
	);
	const auto uniform = std::string ("samples") + sampleCount + "[0]";
	require (
	    connection (converted, "uniform", uniform.c_str ()).at ("gl_type") == 0x1406,
	    "gradient audio bar lost the selected spectrum"
	);
    }
}

void workshopAudioEffectUsesScalarSpectrum () {
    const auto audio = convertWorkshopEffect (
	"workshop/3605510527/effects/video", "void main () { gl_Position = vec4(0.0); }\n",
	R"glsl(
uniform float g_AudioSpectrum64Left[64];
uniform vec3 u_userNewColor;
float volumNum(float barID) {
    return clamp(0. , 1., g_AudioSpectrum64Left[barID / 4][barID % 4]);
}
vec3 drawSence(vec2 uv) {
    vec4 col = vec4(0.0);
    for (float i = 0.0; i < 64.0; ++i) {
        float sence = volumNum(i) * uv.x;
        col = vec4(mix(u_userNewColor, col, step(0., sence)), 1.);
    }
    return col;
}
void main () { gl_FragColor = vec4(drawSence(vec2(1.0)), 1.0); }
)glsl"
    );
    const auto& spectrum = connection (audio, "uniform", "g_AudioSpectrum64Left[0]");
    require (
	spectrum.at ("gl_type") == 0x1406 && spectrum.at ("array_dimensions") == nlohmann::json::array ({ 64 }),
	"audio effect lost its 64 scalar spectrum samples"
    );
}

void workshopEffectsPreserveScalarMath () {
    constexpr auto vertexSource = "void main () { gl_Position = vec4(0.0); }\n";
    const auto sway = convertWorkshopEffect (
	"workshop/3212726160/effects/auto_sway", R"glsl(
attribute vec2 position;
varying vec4 v_TexCoord;
void main () { v_TexCoord = position.xyxy; gl_Position = vec4(position, 0.0, 1.0); }
)glsl",
	R"glsl(
#define M_PI_D2 1.5707963267948966
varying vec4 v_TexCoord;
uniform float wind;
float sineStep(float x) { return sin((saturate(x) * M_PI) / 2); }
#define M_PI 3.14159265359
void sway(inout vec4 coord) { coord.x += sineStep(wind); }
#if 0
void main () { gl_FragColor = v_TexCoord; }
#else
void main () { sway(v_TexCoord); gl_FragColor = v_TexCoord; }
#endif
)glsl"
    );
    require (connection (sway, "uniform", "wind").at ("gl_type") == 0x1406, "sway lost its wind input");
    const auto hue = convertWorkshopEffect ("workshop/2795521260/effects/color_grading", vertexSource, R"glsl(
uniform float u_hueShift;
void main () {
    const float cosAngle = cos(radians(u_hueShift));
    gl_FragColor = vec4(cosAngle);
}
)glsl");
    require (connection (hue, "uniform", "u_hueShift").at ("gl_type") == 0x1406, "grading lost its hue input");
    const auto frame
	= convertWorkshopEffect ("workshop/3573886911/effects/frame_builder_by_gariam", vertexSource, R"glsl(
uniform float side;
void main () {
    float outside = step(0.5, side);
    vec4 inSmooth = vec4(1.0), outSmooth = vec4(0.0);
    vec4 final = outside ? inSmooth : outSmooth;
    gl_FragColor = final;
}
)glsl");
    require (connection (frame, "uniform", "side").at ("gl_type") == 0x1406, "frame lost its side selector");
}

void workshopUserTextureHasAValidLocalIdentifier () {
    const auto texture = convertWorkshopEffect (
	"workshop/3573886911/effects/custom_user_texture", "void main () { gl_Position = vec4(0.0); }\n",
	R"glsl(
uniform vec4 tint;
vec4 performBlend(vec4 albedo) {
    vec4 input = albedo;
    return vec4(input.rgb * 0.5, input.a);
}
void main () { gl_FragColor = performBlend(tint); }
)glsl"
    );
    require (connection (texture, "uniform", "tint").at ("gl_type") == 0x8B52, "texture blend lost its color");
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

void reportInvalidRoundtripSyntax () {
    try {
	(void)convertShader (vertex, "#version 330 core\nvoid main () { bad syntax; }\n", true);
    } catch (const std::runtime_error& error) {
	const std::string_view message (error.what ());
	require (
	    message.starts_with ("GLSL fragment conversion failed") && message.find ("ERROR: 0:2:") != message.npos,
	    "roundtrip discarded the shader stage and compiler's line diagnostic"
	);
	return;
    }
    throw std::runtime_error ("invalid fragment passed GLSL roundtrip");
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
    simpleAudioBarsLegacyCoordinates ();
    conditionalShaderIncludes ();
    sharedHeaderCanUseLaterUniform ();
    workshopGeometricTransformCanWriteLocalCoordinates ();
    workshopEffectsUseTheAuthoredCoordinateComponents ();
    workshopLensPreservesItsRatio ();
    workshopGradientAudioBarAcceptsSampleCounts ();
    workshopAudioEffectUsesScalarSpectrum ();
    workshopEffectsPreserveScalarMath ();
    workshopUserTextureHasAValidLocalIdentifier ();
    rejectMismatchedVarying ();
    rejectInvalidSyntax ();
    reportInvalidRoundtripSyntax ();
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
