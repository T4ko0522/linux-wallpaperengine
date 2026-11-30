#include "ShaderUnit.h"

#include "WallpaperEngine/Logging/Log.h"
#include <algorithm>
#include <cctype>
#include <cstring>
#include <exception>
#include <filesystem>
#include <iterator>
#include <regex>
#include <set>
#include <stack>
#include <string>
#include <string_view>
#include <utility>

#include "GLSLContext.h"
#include "WallpaperEngine/Assets/AssetLoadException.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariable.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariableFloat.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariableInteger.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariableVector2.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariableVector3.h"
#include "WallpaperEngine/Render/Shaders/Variables/ShaderVariableVector4.h"

#include "WallpaperEngine/Data/Builders/VectorBuilder.h"
#include "WallpaperEngine/Data/Model/UserSetting.h"
#include "WallpaperEngine/FileSystem/Container.h"

#define SHADER_HEADER(filename)                                                                                        \
    "#version 330\n"                                                                                                   \
    "// ======================================================\n"                                                      \
    "// Processed shader "                                                                                             \
	+ filename                                                                                                     \
	+ "\n"                                                                                                         \
	  "// ======================================================\n"                                                \
	  "precision highp float;\n"                                                                                   \
	  "#define mul(x, y) ((y) * (x))\n"                                                                            \
	  "#define max(x, y) max (y, x)\n"                                                                             \
	  "#define lerp mix\n"                                                                                         \
	  "#define frac fract\n"                                                                                       \
	  "#define CAST2(x) (vec2(x))\n"                                                                               \
	  "#define CAST3(x) (vec3(x))\n"                                                                               \
	  "#define CAST4(x) (vec4(x))\n"                                                                               \
	  "#define CAST3X3(x) (mat3(x))\n"                                                                             \
	  "#define float2 vec2\n"                                                                                      \
	  "#define float3 vec3\n"                                                                                      \
	  "#define float4 vec4\n"                                                                                      \
	  "#define int2 ivec2\n"                                                                                       \
	  "#define int3 ivec3\n"                                                                                       \
	  "#define int4 ivec4\n"                                                                                       \
	  "#define saturate(x) (clamp(x, 0.0, 1.0))\n"                                                                 \
	  "#define texSample2D texture\n"                                                                              \
	  "#define texSample2DLod textureLod\n"                                                                        \
	  "#define log10(x) (log2(x) * 0.301029995663981)\n"                                                           \
	  "#define atan2 atan\n"                                                                                       \
	  "#define fmod(x, y) ((x)-(y)*trunc((x)/(y)))\n"                                                              \
	  "#define ddx dFdx\n"                                                                                         \
	  "#define ddy(x) dFdy(-(x))\n"                                                                                \
	  "#define GLSL 1\n\n";
#define FRAGMENT_SHADER_DEFINES                                                                                        \
    "out vec4 out_FragColor;\n"                                                                                        \
    "#define varying in\n"
#define VERTEX_SHADER_DEFINES                                                                                          \
    "#define attribute in\n"                                                                                           \
    "#define varying out\n"
#define DEFINE_COMBO(name, value) "#define " + name + " " + std::to_string (value) + "\n";

using namespace WallpaperEngine::Render;
using namespace WallpaperEngine::Data::Builders;
using namespace WallpaperEngine::Render::Shaders;

namespace {
constexpr size_t MaxShaderSourceBytes = 4 * 1024 * 1024;
constexpr size_t MaxIncludeExpansions = 1024;
constexpr size_t MaxShaderLineBytes = 4096;
constexpr size_t MaxShaderWhitespaceBytes = 1024;
constexpr size_t MaxShaderIdentifierBytes = 1024;

void checkShaderSourceSize (size_t size, const std::string& file) {
    if (size > MaxShaderSourceBytes) {
	sLog.exception ("Exceeded 4 MiB shader source limit: ", file);
    }
}

bool shaderWordCharacter (unsigned char ch) { return std::isalnum (ch) || ch == '_'; }

// Bound the repeated matches in the compatibility regexes and the literal
// identifier inserted into the vertex assignment pattern.
void checkShaderSourceShape (std::string_view source, const std::string& file) {
    size_t line = 0;
    size_t whitespace = 0;
    size_t identifier = 0;
    for (const unsigned char ch : source) {
	line = ch == '\n' ? 0 : line + 1;
	whitespace = std::isspace (ch) ? whitespace + 1 : 0;
	identifier = shaderWordCharacter (ch) ? identifier + 1 : 0;
	if (line > MaxShaderLineBytes) {
	    sLog.exception ("Exceeded shader line length limit (", MaxShaderLineBytes, " bytes): ", file);
	}
	if (whitespace > MaxShaderWhitespaceBytes) {
	    sLog.exception (
		"Exceeded shader consecutive whitespace limit (", MaxShaderWhitespaceBytes, " bytes): ", file
	    );
	}
	if (identifier > MaxShaderIdentifierBytes) {
	    sLog.exception ("Exceeded shader identifier length limit (", MaxShaderIdentifierBytes, " bytes): ", file);
	}
    }
}

// The CAST2 operand can span multiple lines. Find its closing parenthesis
// directly so the matcher does not recurse over the operand.
std::string fixCast2BeforeTexCoord (std::string_view source, const std::string& file) {
    constexpr std::string_view Cast = "CAST2";
    constexpr std::string_view TexCoord = "v_TexCoord";
    constexpr std::string_view Whitespace = " \t\n\r\f\v";
    std::string corrected;
    size_t close = 0;
    size_t copied = 0;
    size_t search = 0;
    while (true) {
	const auto cast = source.find (Cast, search);
	if (cast == std::string_view::npos) {
	    break;
	}
	search = cast + Cast.size ();
	const auto open = source.find_first_not_of (Whitespace, search);
	if (open == std::string_view::npos || source[open] != '(') {
	    continue;
	}
	if (close <= open) {
	    close = source.find (')', open + 1);
	    if (close == std::string_view::npos) {
		break;
	    }
	}
	if (close == open + 1) {
	    continue;
	}
	const auto op = source.find_first_not_of (Whitespace, close + 1);
	if (op == std::string_view::npos || std::string_view ("-+*/").find (source[op]) == std::string_view::npos) {
	    continue;
	}
	const auto coord = source.find_first_not_of (Whitespace, op + 1);
	if (coord == std::string_view::npos || !source.substr (coord).starts_with (TexCoord)) {
	    continue;
	}
	const auto end = coord + TexCoord.size ();
	if (end < source.size () && shaderWordCharacter (source[end])) {
	    continue;
	}
	checkShaderSourceSize (source.size () + corrected.size () - copied + 3, file);
	corrected.append (source.substr (copied, end - copied));
	corrected += ".xy";
	copied = end;
	search = end;
    }
    if (copied != 0) {
	corrected.append (source.substr (copied));
    }
    return corrected;
}

bool unconditionalDeclaration (const std::string& source, const std::smatch& declaration) {
    static const std::regex directive (R"((^|\n)[ \t]*#[ \t]*(if|ifdef|ifndef|endif)\b)");
    const auto offset = static_cast<size_t> (declaration.position (2));
    const auto comment = source.rfind ("/*", offset);
    const auto commentEnd = source.rfind ("*/", offset);
    if (comment != std::string::npos && (commentEnd == std::string::npos || comment > commentEnd)) {
	return false;
    }
    size_t depth = 0;
    for (auto it = std::sregex_iterator (source.cbegin (), declaration[2].first, directive);
	 it != std::sregex_iterator (); ++it) {
	if ((*it)[2] == "endif") {
	    if (depth == 0) {
		return false;
	    }
	    --depth;
	} else {
	    ++depth;
	}
    }
    return depth == 0;
}

void repairSimpleAudioBarsVertex (std::string& source) {
    // This published vertex shader has one extra, standalone #endif. Only
    // repair simple directive lines where the conditional nesting is unambiguous.
    if (source.find ("/*") != std::string::npos || source.find ("\\\n") != std::string::npos
	|| source.find ("\\\r\n") != std::string::npos) {
	return;
    }
    static const std::regex directive (R"((^|\n)[ \t]*(#[ \t]*(ifdef|ifndef|if|endif)\b([^\r\n]*)))");
    size_t depth = 0;
    std::smatch extra;
    for (auto it = std::sregex_iterator (source.begin (), source.end (), directive); it != std::sregex_iterator ();
	 ++it) {
	if ((*it)[3] != "endif") {
	    ++depth;
	} else if (depth != 0) {
	    --depth;
	} else if (extra.empty () && (*it)[4].str ().find_first_not_of (" \t") == std::string::npos) {
	    extra = *it;
	} else {
	    return;
	}
    }
    if (depth == 0 && !extra.empty ()) {
	// Preserve the following lines' locations in compiler diagnostics.
	source.replace (extra.position (2), extra.length (2), extra.length (2), ' ');
    }
}

// Keep the linked varying. Each COMBO branch that defines main gets a local
// copy because these effects modify the varying or pass it to an inout parameter.
void makeFragmentTexCoordWritable (std::string& source) {
    static const std::regex entry (R"((^|\n)([ \t]*void[ \t]+main[ \t]*\([ \t]*\)[ \t\r\n]*\{))");
    static const std::regex input (R"((^|\n)[ \t]*varying[ \t]+(vec[24])[ \t]+v_TexCoord[ \t]*;)");
    static const std::regex local (R"((^|\n)[ \t]*vec[24][ \t]+v_TexCoord\b)");
    std::smatch declaration;
    if (!std::regex_search (source, declaration, input)
	|| std::regex_search (declaration.suffix ().first, source.cend (), input) || std::regex_search (source, local)
	|| source.find ("lweFragmentTexCoord") != std::string::npos) {
	return;
    }
    const auto type = declaration[2].str ();
    source = std::regex_replace (
	source, entry,
	"$1$2 " + type + " lweFragmentTexCoord = v_TexCoord; " + type + " v_TexCoord = lweFragmentTexCoord;"
    );
}

void repairWorkshopEffect (std::string& source, GLSLContext::UnitType stage, const std::string& filename) {
    constexpr auto first = std::regex_constants::format_first_only;
    if (stage == GLSLContext::UnitType_Fragment
	&& (filename == "workshop/3082978660/effects/Simple_Audio_Bars"
	    || filename == "workshop/3157623591/effects/geometric_transform")) {
	makeFragmentTexCoordWritable (source);
    } else if (stage == GLSLContext::UnitType_Fragment && filename == "workshop/2440553694/effects/constellation") {
	// The arithmetic uses the same XY texture coordinates as the sample above it.
	static const std::regex operand (R"(\bv_TexCoord([ \t]*\*[ \t]*g_Texture0Resolution\.xy\b))");
	source = std::regex_replace (source, operand, "v_TexCoord.xy$1", first);
    } else if (stage == GLSLContext::UnitType_Vertex && filename == "workshop/2973943998/effects/iris_follow_cursor") {
	// The projected pointer keeps Z for perspective division. Its XY coordinates
	// alone are scaled before passing the resulting vec2 to the fragment stage.
	static const std::regex operand (
	    R"(\bv_PointerUV([ \t]*\*[ \t]*\(g_Scale[ \t]*\*[ \t]*g_Scale_FollowCursor_Multiplier\)))"
	);
	source = std::regex_replace (source, operand, "v_PointerUV.xy$1", first);
    } else if (stage == GLSLContext::UnitType_Fragment && filename == "workshop/2811235087/effects/lens_distorsion") {
	// Both branches define the same expression. A preprocessor condition cannot use a uniform.
	static const std::regex duplicateBranches (
	    R"((^|\n)#if g_Texture0Resolution\.x < g_Texture0Resolution\.y(\r?\n))"
	    R"((#define ratioDiff \(vec2\(g_ratio, 1\.0\)\))\r?\n#else\r?\n\3\r?\n#endif(?=\r?\n|$))"
	);
	source = std::regex_replace (source, duplicateBranches, "$1$2$3$2$2$2", first);
    } else if (stage == GLSLContext::UnitType_Fragment
	       && filename == "workshop/3403631383/effects/simple_gradient_audio_bar") {
	// GLSL directives end at the newline, and spectrum array indices must be integers.
	static const std::regex sampleBranch (
	    R"((^|\n)([ \t]*#elif[ \t]+AUDIOSAMPLES[ \t]*==[ \t]*(?:32|64));(?=[ \t]*(?://|\r?\n|$)))"
	);
	static const std::regex sampleIndex (R"(\b(left|right)\[i\])");
	source = std::regex_replace (source, sampleBranch, "$1$2");
	source = std::regex_replace (source, sampleIndex, "$1[int(i)]");
    } else if (stage == GLSLContext::UnitType_Fragment && filename == "workshop/3605510527/effects/video") {
	// GLSL receives 64 scalar samples. The source accesses them as sixteen groups of four.
	static const std::regex scalarSpectrum (R"(\buniform[ \t]+float[ \t]+g_AudioSpectrum64Left\[64\][ \t]*;)");
	static const std::regex packedIndex (
	    R"(\bg_AudioSpectrum64Left\[barID[ \t]*/[ \t]*4\]\[barID[ \t]*%[ \t]*4\])"
	);
	if (std::regex_search (source, scalarSpectrum) && std::regex_search (source, packedIndex)) {
	    source = std::regex_replace (source, packedIndex, "g_AudioSpectrum64Left[int(barID)]", first);
	    // The accumulator contains alpha, but the color mix and drawSence result use RGB.
	    static const std::regex mixColor (R"(\bmix\(u_userNewColor,[ \t]*col,)");
	    static const std::regex returnColor (R"(\breturn[ \t]+col;)");
	    source = std::regex_replace (source, mixColor, "mix(u_userNewColor, col.rgb,", first);
	    source = std::regex_replace (source, returnColor, "return col.rgb;", first);
	}
    } else if (stage == GLSLContext::UnitType_Fragment && filename == "workshop/3212726160/effects/auto_sway") {
	// The fragment already defines pi divided by two before sineStep.
	if (source.find ("#define M_PI_D2 ") != std::string::npos) {
	    static const std::regex halfTurn (R"(\*[ \t]*M_PI\)[ \t]*/[ \t]*2(?=\);))");
	    source = std::regex_replace (source, halfTurn, "* M_PI_D2)", first);
	}
	makeFragmentTexCoordWritable (source);
    } else if (stage == GLSLContext::UnitType_Fragment && filename == "workshop/2795521260/effects/color_grading") {
	// The angle is recalculated from a uniform for every invocation.
	static const std::regex angle (R"(\bconst[ \t]+(float cosAngle = cos\(radians\(u_hueShift\)\);))");
	source = std::regex_replace (source, angle, "$1", first);
    } else if (
	stage == GLSLContext::UnitType_Fragment && filename == "workshop/3573886911/effects/frame_builder_by_gariam"
    ) {
	// The outside mask is a float. GLSL requires a bool for the ternary condition.
	static const std::regex selector (R"(\boutside([ \t]*\?[ \t]*inSmooth[ \t]*:[ \t]*outSmooth\b))");
	source = std::regex_replace (source, selector, "(outside != 0.0)$1", first);
    } else if (
	stage == GLSLContext::UnitType_Fragment && filename == "workshop/3573886911/effects/custom_user_texture"
    ) {
	// input is reserved in GLSL.
	static const std::regex blendInput (R"(\bvec4[ \t]+input[ \t]*=[ \t]*albedo;)");
	if (std::regex_search (source, blendInput) && source.find ("sourceAlbedo") == std::string::npos) {
	    static const std::regex reserved (R"(\binput\b)");
	    source = std::regex_replace (source, reserved, "sourceAlbedo");
	}
    }
}
}

struct ShaderUnit::PreprocessInputs {
    const AssetLocator& assetLocator;
    const ShaderConstantMap& constants;
    const TextureMap& passTextures;
    const TextureMap& overrideTextures;
    const ComboMap& combos;
    const ComboMap& overrideCombos;
};

ShaderUnit::ShaderUnit (
    const GLSLContext::UnitType type, std::string file, std::string content, const AssetLocator& assetLocator,
    const ShaderConstantMap& constants, const TextureMap& passTextures, const TextureMap& overrideTextures,
    const ComboMap& combos, const ComboMap& overrideCombos
) : m_type (type), m_file (std::move (file)), m_preprocessed (std::move (content)) {
    this->preprocess ({ assetLocator, constants, passTextures, overrideTextures, combos, overrideCombos });
}

void ShaderUnit::preprocess (const PreprocessInputs& inputs) {
    checkShaderSourceSize (this->m_preprocessed.size (), this->m_file);
    if (this->m_type == GLSLContext::UnitType_Vertex
	&& this->m_file == "workshop/3082978660/effects/Simple_Audio_Bars") {
	checkShaderSourceShape (this->m_preprocessed, this->m_file);
	repairSimpleAudioBarsVertex (this->m_preprocessed);
    }
    this->preprocessIncludes (inputs.assetLocator);
    this->preprocessRequires ();
    this->preprocessVariables (inputs);

    if (this->m_type == GLSLContext::UnitType_Fragment
	&& std::filesystem::path (this->m_file).filename () == "Simple_Audio_Bars") {
	// The center modes multiply by bool channel masks. Make the 0/1 conversion
	// explicit so the integer (AA off) and float (AA on) bars keep their types.
	constexpr std::string_view masks = "barLeft *= isLeftChannel; barRight *= isRightChannel;";
	const auto position = this->m_preprocessed.find (masks);
	if (position != std::string::npos) {
	    this->m_preprocessed.replace (
		position, masks.size (), "barLeft *= int(isLeftChannel); barRight *= int(isRightChannel);"
	    );
	}
    }

    // replace gl_FragColor with the equivalent
    const std::string from = "gl_FragColor";
    const std::string to = "out_FragColor";

    size_t start_pos = 0;
    while ((start_pos = this->m_preprocessed.find (from, start_pos)) != std::string::npos) {
	this->m_preprocessed.replace (start_pos, from.length (), to);
	start_pos += to.length (); // Handles case where 'to' is a substring of 'from'
    }
    checkShaderSourceSize (this->m_preprocessed.size (), this->m_file);
    checkShaderSourceShape (this->m_preprocessed, this->m_file);
    repairWorkshopEffect (this->m_preprocessed, this->m_type, this->m_file);
    checkShaderSourceSize (this->m_preprocessed.size (), this->m_file);
}

void ShaderUnit::preprocessVariables (const PreprocessInputs& inputs) {
    size_t start = 0, end = 0;
    while ((end = this->m_preprocessed.find ('\n', start)) != std::string::npos) {
	// Extract a line from the string
	std::string line = this->m_preprocessed.substr (start, end - start);
	const size_t combo = line.find ("// [COMBO] ");
	const size_t uniform = line.find ("uniform ");
	const size_t comment = line.find ("// ");
	const size_t semicolon = line.find (';');

	if (combo != std::string::npos) {
	    this->parseComboConfiguration (line.substr (combo + strlen ("// [COMBO] ")), inputs);
	} else if (
	    uniform != std::string::npos && comment != std::string::npos && semicolon != std::string::npos &&
	    // this check ensures that the comment is after the semicolon (so it's not a commented-out line)
	    // this needs further refining as it's not taking into account block comments
	    semicolon < comment
	) {
	    // uniforms with comments should never have a value assigned, use this fact to detect the required parts
	    const size_t last_space = line.find_last_of (' ', semicolon);

	    if (last_space != std::string::npos) {
		const size_t previous_space = line.find_last_of (' ', last_space - 1);

		if (previous_space != std::string::npos) {
		    // extract type and name
		    std::string type = line.substr (previous_space + 1, last_space - previous_space - 1);
		    std::string name = line.substr (last_space + 1, semicolon - last_space - 1);
		    std::string json = line.substr (comment + 2);

		    this->parseParameterConfiguration (type, name, json, inputs);
		}
	    }
	}

	// Move to the next line
	start = end + 1;
    }
}

void ShaderUnit::preprocessIncludes (const AssetLocator& assetLocator) {
    std::string includes;
    size_t expansions = 0;
    const auto countExpansion = [&] {
	if (++expansions > MaxIncludeExpansions) {
	    sLog.exception ("Exceeded shader include expansion limit (", MaxIncludeExpansions, "): ", this->m_file);
	}
    };

    size_t start = 0, end = 0;
    // prepare the include content
    while ((start = this->m_preprocessed.find ("#include", end)) != std::string::npos) {
	countExpansion ();
	// TODO: CHECK FOR ERRORS HERE, MALFORMED INCLUDES WILL NOT BE PROPERLY HANDLED
	const size_t quoteStart = this->m_preprocessed.find_first_of ('"', start) + 1;
	const size_t quoteEnd = this->m_preprocessed.find_first_of ('"', quoteStart);
	const std::string filename = this->m_preprocessed.substr (quoteStart, quoteEnd - quoteStart);

	// some includes might not be present
	// and that should not be treated as an error mainly because these could come from
	// commented out content
	std::string content;

	try {
	    content += "// begin of include from file ";
	    content += filename;
	    content += "\n";
	    content += assetLocator.includeShader (filename);
	    content += "\n// end of included from file ";
	    content += filename;
	    content += "\n";
	} catch (AssetLoadException&) {
	    content += "// tried including file ";
	    content += filename;
	    content += " but was not found\n";
	}

	// replace the first two letters with a comment so the filelength doesn't change
	this->m_preprocessed = this->m_preprocessed.replace (start, 2, "//");

	checkShaderSourceSize (this->m_preprocessed.size () + includes.size () + content.size () + 1, this->m_file);
	includes += content;

	// go to the end of the line
	end = start;
    }

    // Expand nested includes in place using the same budget as the top-level includes.
    end = 0;
    while ((start = includes.find ("#include", end)) != std::string::npos) {
	countExpansion ();
	const size_t lineEnd = std::min (includes.find_first_of ('\n', start), includes.size ());
	// TODO: CHECK FOR ERRORS HERE, MALFORMED INCLUDES WILL NOT BE PROPERLY HANDLED
	const size_t quoteStart = includes.find_first_of ('"', start) + 1;
	const size_t quoteEnd = includes.find_first_of ('"', quoteStart);
	const std::string filename = includes.substr (quoteStart, quoteEnd - quoteStart);

	// some includes might not be present
	// and that should not be treated as an error mainly because these could come from
	// commented out content
	std::string content;

	try {
	    content = "// begin of include from file ";
	    content += filename;
	    content += "\n";
	    content += assetLocator.includeShader (filename);
	    content += "\n// end of included from file ";
	    content += filename;
	    content += "\n";
	} catch (AssetLoadException&) {
	    content = "// tried including file ";
	    content += filename;
	    content += " but was not found\n";
	}

	// file contents ready, replace things
	const size_t replaced = lineEnd - start;
	checkShaderSourceSize (
	    this->m_preprocessed.size () + includes.size () - replaced + content.size () + 1, this->m_file
	);
	includes.replace (start, replaced, content);

	// go back to the beginning of the line to properly continue detecting things
	end = start;
    }

    // search for the main function and add the includes before that for now
    end = 0;
    bool includesAdded = false;

    // finally, try to place the include contents before the main function
    while ((start = this->m_preprocessed.find (" main", end)) != std::string::npos) {
	char value = this->m_preprocessed.at (start + 5);

	end = start + 5;

	if (value != ' ' && value != '(') {
	    continue;
	}

	// main located, search for uniforms and find the latest one available
	size_t lastAttribute = this->m_preprocessed.rfind ("attribute", start);
	size_t lastVarying = this->m_preprocessed.rfind ("varying", start);
	size_t lastUniform = this->m_preprocessed.rfind ("uniform", start);
	size_t latest = lastAttribute;

	if (latest == std::string::npos) {
	    latest = lastVarying;
	} else if (latest < lastVarying && lastVarying != std::string::npos) {
	    latest = lastVarying;
	}

	if (latest == std::string::npos) {
	    latest = lastUniform;
	} else if (latest < lastUniform && lastUniform != std::string::npos) {
	    latest = lastUniform;
	}

	if (latest < start) {
	    // find the end of the current line
	    latest = this->m_preprocessed.find ('\n', latest);
	} else {
	    // find the end of the previous line
	    latest = this->m_preprocessed.rfind ('\n', start);
	}

	// update the function start to point to the end of the previous line
	// as this will be used to determine the position of the includes
	start = this->m_preprocessed.rfind ('\n', start);

	// keeps track of the start and end of ifdefs to look for the right
	// place to put the includes in
	std::stack<size_t> ifdefStack;

	// start looking for #if and #endif results and add to the stack so we find the start of the current chain of
	// ifdefs and use that as point

	// for this we'll use regex
	const std::regex ifdef (R"((#if|#endif))");
	std::smatch match;
	size_t current = 0;

	while (
	    std::regex_search (this->m_preprocessed.cbegin () + current, this->m_preprocessed.cend (), match, ifdef)) {
	    current += match.position ();

	    // if it's opening an #ifdef keep track of the start of the block
	    // and that's it
	    if (this->m_preprocessed.substr (current, 3) == "#if") {
		// go to the next character so the regex doesn't match with the same thing again
		ifdefStack.push (current++);
		continue;
	    }

	    // go to the next character so the regex doesn't match with the same thing again
	    current++;

	    // most likely a syntax error, but we'll ignore it for now...
	    if (ifdefStack.empty ()) {
		continue;
	    }

	    size_t stackStart = ifdefStack.top ();
	    ifdefStack.pop ();

	    if (latest > stackStart && latest <= current) {
		// The insertion point is inside a conditional block.
		// Move to BEFORE the #if so includes are available to all branches
		// (e.g. genericropeparticle.vert has #if GS_ENABLED wrapping two main() functions).
		size_t beforeIfdef = this->m_preprocessed.rfind ('\n', stackStart);
		latest = (beforeIfdef != std::string::npos) ? beforeIfdef : 0;
	    }
	}

	// no more matches, get the one that happens the earliest
	// TODO: IS THIS GOOD ENOUGH? MAYBE WE SHOULD BE GETTING THE FIRST #IF BLOCK INSTEAD?
	latest = std::min (latest, start);

	// finally insert it there
	checkShaderSourceSize (this->m_preprocessed.size () + includes.size () + 1, this->m_file);
	this->m_preprocessed.insert (latest + 1, includes + '\n');
	includesAdded = true;
	break;
    }

    if (!includesAdded) {
	sLog.exception ("Could not find where to place includes for shader unit ", this->m_file);
    }
}

void ShaderUnit::preprocessRequires () {
    size_t start = 0, end = 0;

    while ((start = this->m_preprocessed.find ("#require", end)) != std::string::npos) {
	const size_t lineEnd = this->m_preprocessed.find_first_of ('\n', start);

	const size_t nameStart = start + std::string ("#require ").length ();

	if (nameStart >= lineEnd) {
	    sLog.error ("Malformed #require directive (no module name) in shader ", this->m_file);
	    end = lineEnd;
	    continue;
	}

	std::string moduleName = this->m_preprocessed.substr (nameStart, lineEnd - nameStart);

	while (!moduleName.empty () && (moduleName.back () == ' ' || moduleName.back () == '\r')) {
	    moduleName.pop_back ();
	}

	if (moduleName.empty ()) {
	    sLog.error ("Malformed #require directive (empty module name) in shader ", this->m_file);
	    end = lineEnd;
	    continue;
	}

	sLog.out ("Resolving require module: ", moduleName, " in shader ", this->m_file);

	std::string moduleCode = this->resolveRequireModule (moduleName);

	// comment out the #require directive
	this->m_preprocessed = this->m_preprocessed.replace (start, 2, "//");

	if (!moduleCode.empty ()) {
	    checkShaderSourceSize (this->m_preprocessed.size () + moduleCode.size (), this->m_file);
	    this->m_preprocessed.insert (start, moduleCode);
	    end = start + moduleCode.length ();
	} else {
	    end = lineEnd;
	}
    }
}

std::string ShaderUnit::resolveRequireModule (const std::string& moduleName) const {
    if (moduleName == "LightingV1") {
	return this->generateLightingV1 ();
    }

    sLog.error ("Unknown #require module: ", moduleName, " in shader ", this->m_file);
    return "";
}

std::string ShaderUnit::generateLightingV1 () const {
    // PerformLighting_V1 is dynamically generated by Wallpaper Engine based on the scene's
    // light sources. Since linux-wallpaperengine does not yet support light objects, we
    // generate a stub that returns no dynamic light contribution.
    return "// begin of generated module LightingV1\n"
	   "vec3 PerformLighting_V1(vec3 worldPos, vec3 albedo, vec3 normal, vec3 viewDir,\n"
	   "    vec3 specularTint, vec3 baseReflectance, float roughness, float metallic)\n"
	   "{\n"
	   "    return vec3(0.0);\n"
	   "}\n"
	   "// end of generated module LightingV1\n";
}

std::string ShaderUnit::applyLinkedVaryingCompatibility (std::string source, const ShaderUnit& linked) const {
    if (this->m_type == GLSLContext::UnitType_Fragment) {
	static const std::regex declaration (R"((^|\n)[ \t]*varying[ \t]+vec([234])[ \t]+v_TexCoord[ \t]*;)");
	static const std::regex otherUse (
	    R"((^|\n)[ \t]*#[^\n]*\bv_TexCoord\b|\.[ \t]*v_TexCoord\b|\b(in|out)[ \t]+(?:\w+[ \t]+)?vec[234][ \t]+v_TexCoord\b)"
	);
	static const std::regex vectorName (R"(\b[biud]?vec[234][ \t\n]+v_TexCoord\b)");
	std::smatch fragment;
	std::smatch vertex;
	const auto& producer = linked.m_preprocessed;
	if (std::regex_search (source, fragment, declaration) && fragment[2] == "2"
	    && !std::regex_search (fragment.suffix ().first, source.cend (), declaration)
	    && !std::regex_search (fragment.suffix ().first, source.cend (), vectorName)
	    && !std::regex_search (source.cbegin (), fragment.prefix ().second, vectorName)
	    && !std::regex_search (source, otherUse) && !std::regex_search (producer, otherUse)
	    && std::regex_search (producer, vertex, declaration) && vertex[2] == "4"
	    && !std::regex_search (vertex.suffix ().first, producer.cend (), declaration)
	    && unconditionalDeclaration (source, fragment) && unconditionalDeclaration (producer, vertex)) {
	    // Keep the linked vec4 interface while fragment expressions continue
	    // to see the authored vec2. A macro is expanded only once per use.
	    constexpr std::string_view narrow = "\n#define v_TexCoord (v_TexCoord.xy)\n";
	    checkShaderSourceSize (source.size () + narrow.size (), this->m_file);
	    source[fragment.position (2)] = '4';
	    source.insert (fragment.position () + fragment.length (), narrow);
	}
	return source;
    }
    if (this->m_type != GLSLContext::UnitType_Vertex) {
	return source;
    }

    std::regex fragmentVec4Varying (R"(\bvarying\s+vec4\s+([A-Za-z_][A-Za-z0-9_]*)\s*;)");
    std::smatch varyingMatch;
    const auto& fragment = linked.m_preprocessed;
    size_t linkedOffset = 0;

    while (std::regex_search (fragment.cbegin () + linkedOffset, fragment.cend (), varyingMatch, fragmentVec4Varying)) {
	const std::string name = varyingMatch[1].str ();
	linkedOffset += varyingMatch.position () + varyingMatch.length ();

	const std::regex vertexVec2Decl ("\\bvarying\\s+vec2\\s+" + name + "\\s*;");
	if (!std::regex_search (source, vertexVec2Decl)) {
	    continue;
	}

	source = std::regex_replace (source, vertexVec2Decl, "varying vec4 " + name + ";");

	const std::regex assignment ("(^|\\n)([ \\t]*)" + name + "\\s*=\\s*([^;\\n]+);");
	std::smatch assignmentMatch;
	size_t offset = 0;
	while (std::regex_search (source.cbegin () + offset, source.cend (), assignmentMatch, assignment)) {
	    const std::string prefix = assignmentMatch[1].str ();
	    const std::string indent = assignmentMatch[2].str ();
	    const std::string expression = assignmentMatch[3].str ();
	    const std::string replacement = prefix + indent + name + " = vec4(" + expression + ", 0.0, 1.0);";
	    const size_t position = offset + assignmentMatch.position ();
	    checkShaderSourceSize (source.size () - assignmentMatch.length () + replacement.size (), this->m_file);
	    source.replace (position, assignmentMatch.length (), replacement);
	    offset = position + replacement.length ();
	}
    }

    return source;
}

std::string ShaderUnit::applyFragmentTexCoordCompatibility (std::string source) const {
    if (this->m_type != GLSLContext::UnitType_Fragment) {
	return source;
    }

    const std::regex texCoordBeforeCast2 (R"(\bv_TexCoord\b(\s*[-+*/]\s*CAST2\s*\())");
    const std::regex wideTexCoordDecl (R"(\bvarying\s+vec[34]\s+v_TexCoord\s*;)");

    if (!std::regex_search (source, wideTexCoordDecl)) {
	return source;
    }

    const bool texCoordFirst = std::regex_search (source, texCoordBeforeCast2);
    if (texCoordFirst) {
	source = std::regex_replace (source, texCoordBeforeCast2, "v_TexCoord.xy$1");
	checkShaderSourceSize (source.size (), this->m_file);
    }
    auto corrected = fixCast2BeforeTexCoord (source, this->m_file);
    if (texCoordFirst || !corrected.empty ()) {
	sLog.out ("Applied fragment TexCoord vec2 compatibility in ", this->m_file);
    }
    if (!corrected.empty ()) {
	return corrected;
    }

    return source;
}

void ShaderUnit::parseComboConfiguration (const std::string& content, const PreprocessInputs& inputs) {
    // TODO: SUPPORT REQUIRES SO WE PROPERLY FOLLOW THE REQUIRED CHAIN
    JSON data;
    try {
	data = JSON::parse (content);
    } catch (const std::exception& e) {
	sLog.error ("Cannot parse combo metadata in shader ", this->m_file, ": ", e.what ());
	return;
    }
    const auto combo = data.require<std::string> ("combo", "cannot parse combo information");
    // ignore type as it seems to be used only on the editor
    // const auto type = data.find ("type");
    const auto defvalue = data.find ("default");

    // check the combos
    const auto entry = inputs.combos.find (combo);
    const auto entryOverride = inputs.overrideCombos.find (combo);

    // if the combo was not found in the predefined values this means that the default value in the JSON data can be
    // used so only define the ones that are not already defined
    if (entry == inputs.combos.end () && entryOverride == inputs.overrideCombos.end ()) {
	// if no combo is defined just load the default settings
	if (defvalue == data.end ()) {
	    // TODO: PROPERLY SUPPORT EMPTY COMBOS
	    this->m_discoveredCombos.emplace (combo, 0);
	} else if (defvalue->is_number_float ()) {
	    sLog.exception ("float combos are not supported in shader ", this->m_file, ". ", combo);
	} else if (defvalue->is_number_integer ()) {
	    this->m_discoveredCombos.emplace (combo, defvalue->get<int> ());
	} else if (defvalue->is_string ()) {
	    sLog.exception ("string combos are not supported in shader ", this->m_file, ". ", combo);
	} else {
	    sLog.exception ("cannot parse combo information ", combo, ". unknown type for ", defvalue->dump ());
	}
    }
}

void ShaderUnit::parseParameterConfiguration (
    const std::string& type, const std::string& name, const std::string& content, const PreprocessInputs& inputs
) {
    JSON data;
    try {
	data = JSON::parse (content);
    } catch (const std::exception& e) {
	sLog.error ("Cannot parse parameter metadata for ", name, " in shader ", this->m_file, ": ", e.what ());
	return;
    }
    const auto material = data.optional ("material");
    const auto defvalue = data.optional ("default");
    // auto range = data.find ("range");
    const auto combo = data.find ("combo");

    const auto constant = material ? inputs.constants.find (*material) : inputs.constants.end ();
    const auto* materialValue
	= constant != inputs.constants.end () && constant->second ? constant->second->value.get () : nullptr;
    if (!defvalue && materialValue == nullptr && type != "sampler2D") {
	sLog.exception ("Cannot parse parameter data for ", name, " in shader ", this->m_file);
    }

    std::unique_ptr<Variables::ShaderVariable> parameter;

    if (type == "vec4") {
	parameter = std::make_unique<Variables::ShaderVariableVector4> (
	    defvalue ? VectorBuilder::parse<glm::vec4> (defvalue->get<std::string> ()) : materialValue->getVec4 ()
	);
    } else if (type == "vec3") {
	parameter = std::make_unique<Variables::ShaderVariableVector3> (
	    defvalue ? VectorBuilder::parse<glm::vec3> (*defvalue) : materialValue->getVec3 ()
	);
    } else if (type == "vec2") {
	parameter = std::make_unique<Variables::ShaderVariableVector2> (
	    defvalue ? VectorBuilder::parse<glm::vec2> (*defvalue) : materialValue->getVec2 ()
	);
    } else if (type == "float") {
	if (!defvalue) {
	    parameter = std::make_unique<Variables::ShaderVariableFloat> (materialValue->getFloat ());
	} else if (defvalue->is_string ()) {
	    parameter = std::make_unique<Variables::ShaderVariableFloat> (std::stoi (defvalue->get<std::string> ()));
	} else {
	    parameter = std::make_unique<Variables::ShaderVariableFloat> (defvalue->get<float> ());
	}
    } else if (type == "int") {
	if (!defvalue) {
	    parameter = std::make_unique<Variables::ShaderVariableInteger> (materialValue->getInt ());
	} else if (defvalue->is_string ()) {
	    parameter = std::make_unique<Variables::ShaderVariableInteger> (std::stoi (defvalue->get<std::string> ()));
	} else {
	    parameter = std::make_unique<Variables::ShaderVariableInteger> (defvalue->get<int> ());
	}
    } else if (type == "sampler2D" || type == "sampler2DComparison") {
	// samplers can have special requirements, check what sampler we're working with and create definitions
	// if needed
	const auto textureName = data.find ("default");
	// TODO: CREATE TEXTURE WITH THE GIVEN COLOR
	// extract the texture number from the name
	const char value = name.at (std::string ("g_Texture").length ());
	const auto requireany = data.find ("requireany");
	const auto require = data.find ("require");
	// now convert it to integer
	// TODO: BETTER CONVERSION HERE
	size_t index = value - '0';
	// TODO: SUPPORT USER TEXTURES!!

	if (combo != data.end ()) {
	    // TODO: CLEANUP HOW THIS IS DETERMINED FIRST
	    // if the texture exists (and is not null), add to the combo
	    const auto textureSlotUsed
		= inputs.passTextures.contains (index) || inputs.overrideTextures.contains (index);
	    bool isRequired = false;
	    int comboValue = 1;

	    if (textureSlotUsed) {
		// nothing extra to do, the texture exists, the combo must be set
		// these tend to not have default value
		isRequired = true;
	    } else if (require != data.end ()) {
		// this is required based on certain conditions
		if (requireany != data.end () && requireany->get<bool> ()) {
		    // any of the values set are valid, check for them
		    for (const auto& item : require->items ()) {
			const std::string& macro = item.key ();
			const auto it = inputs.combos.find (macro);

			// if any of the values matched, this option is required
			if (it == inputs.combos.end () || inputs.overrideCombos.contains (macro)
			    || it->second != item.value ()) {
			    isRequired = true;
			    break;
			}
		    }
		} else {
		    isRequired = true;

		    // all values must match for it to be required
		    for (const auto& item : require->items ()) {
			const std::string& macro = item.key ();
			const auto& source = inputs.combos.contains (macro) ? inputs.combos : inputs.overrideCombos;
			if (const auto it = source.find (macro); it != source.end () && it->second == item.value ()) {
			    isRequired = false;
			    break;
			}
		    }
		}
	    }

	    if (isRequired && !textureSlotUsed) {
		if (!defvalue.has_value ()) {
		    isRequired = false;
		} else {
		    // is the combo registered already?
		    // if not, add it with the default value
		    // there's already a combo providing this value, so it doesn't need to be added
		    if (inputs.combos.contains (*combo) || inputs.overrideCombos.contains (*combo)) {
			isRequired = false;
			// otherwise a default value must be used
		    } else if (defvalue->is_string ()) {
			comboValue = std::stoi (defvalue->get<std::string> ().c_str ());
		    } else if (defvalue->is_number ()) {
			comboValue = *defvalue;
		    } else {
			sLog.exception (
			    "Cannot determine default value for combo ", combo->get<std::string> (),
			    " because it's not specified by the shader and is not given a default value: ", this->m_file
			);
		    }
		}
	    }

	    if (isRequired) {
		// add the new combo to the list
		this->m_discoveredCombos.emplace (*combo, comboValue);
	    }
	}

	if (textureName != data.end ()) {
	    this->m_defaultTextures.emplace (index, *textureName);
	}

	// samplers are not saved, we can ignore them for now
	return;
    } else {
	sLog.error ("Unknown parameter type: ", type, " for ", name, " in shader ", this->m_file);
	return;
    }

    if (material.has_value () && parameter != nullptr) {
	parameter->setIdentifierName (*material);
	parameter->setName (name);

	this->m_parameters.push_back (std::move (parameter));
    }
}

std::string
ShaderUnit::prepareSource (const ShaderUnit& linked, const ComboMap& combos, const ComboMap& overrideCombos) const {
    std::string source = SHADER_HEADER (this->m_file);
    if (this->m_type == GLSLContext::UnitType_Fragment) {
	source += FRAGMENT_SHADER_DEFINES;
    } else {
	source += VERTEX_SHADER_DEFINES;
    }

    std::set<std::string> addedCombos;
    const auto appendCombos = [&] (const ComboMap& entries) {
	for (const auto& [name, value] : entries) {
	    std::string uppercase;
	    std::ranges::transform (name, std::back_inserter (uppercase), [] (unsigned char ch) {
		return static_cast<char> (std::toupper (ch));
	    });
	    if (addedCombos.insert (uppercase).second) {
		source += DEFINE_COMBO (uppercase, value);
		checkShaderSourceSize (source.size (), this->m_file);
	    }
	}
    };
    appendCombos (overrideCombos);
    appendCombos (combos);
    appendCombos (this->m_discoveredCombos);
    appendCombos (linked.m_discoveredCombos);

    const auto body = this->applyLinkedVaryingCompatibility (
	this->applyFragmentTexCoordCompatibility (this->m_preprocessed), linked
    );
    checkShaderSourceSize (source.size () + body.size (), this->m_file);
    source += body;
    return source;
}

const std::vector<std::unique_ptr<Variables::ShaderVariable>>& ShaderUnit::getParameters () const {
    return this->m_parameters;
}
const TextureMap& ShaderUnit::getTextures () const { return this->m_defaultTextures; }
