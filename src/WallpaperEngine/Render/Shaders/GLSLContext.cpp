#include "GLSLContext.h"
#include "WallpaperEngine/Logging/Log.h"

#include <algorithm>
#include <map>
#include <nlohmann/json.hpp>
#include <stdexcept>
#include <string_view>
#include <tuple>
#include <vector>

#include "SPIRV/GlslangToSpv.h"
#include "glslang/Include/ResourceLimits.h"
#include "glslang/MachineIndependent/localintermediate.h"
#include "glslang/MachineIndependent/reflection.h"
#include "glslang/Public/ShaderLang.h"
#include "spirv_glsl.hpp"

using namespace WallpaperEngine::Render::Shaders;

static constexpr TBuiltInResource BuiltInResource = { .maxLights = 32,
						      .maxClipPlanes = 6,
						      .maxTextureUnits = 32,
						      .maxTextureCoords = 32,
						      .maxVertexAttribs = 64,
						      .maxVertexUniformComponents = 4096,
						      .maxVaryingFloats = 64,
						      .maxVertexTextureImageUnits = 32,
						      .maxCombinedTextureImageUnits = 80,
						      .maxTextureImageUnits = 32,
						      .maxFragmentUniformComponents = 4096,
						      .maxDrawBuffers = 32,
						      .maxVertexUniformVectors = 128,
						      .maxVaryingVectors = 8,
						      .maxFragmentUniformVectors = 16,
						      .maxVertexOutputVectors = 16,
						      .maxFragmentInputVectors = 15,
						      .minProgramTexelOffset = -8,
						      .maxProgramTexelOffset = 7,
						      .maxClipDistances = 8,
						      .maxComputeWorkGroupCountX = 65535,
						      .maxComputeWorkGroupCountY = 65535,
						      .maxComputeWorkGroupCountZ = 65535,
						      .maxComputeWorkGroupSizeX = 1024,
						      .maxComputeWorkGroupSizeY = 1024,
						      .maxComputeWorkGroupSizeZ = 64,
						      .maxComputeUniformComponents = 1024,
						      .maxComputeTextureImageUnits = 16,
						      .maxComputeImageUniforms = 8,
						      .maxComputeAtomicCounters = 8,
						      .maxComputeAtomicCounterBuffers = 1,
						      .maxVaryingComponents = 60,
						      .maxVertexOutputComponents = 64,
						      .maxGeometryInputComponents = 64,
						      .maxGeometryOutputComponents = 128,
						      .maxFragmentInputComponents = 128,
						      .maxImageUnits = 8,
						      .maxCombinedImageUnitsAndFragmentOutputs = 8,
						      .maxCombinedShaderOutputResources = 8,
						      .maxImageSamples = 0,
						      .maxVertexImageUniforms = 0,
						      .maxTessControlImageUniforms = 0,
						      .maxTessEvaluationImageUniforms = 0,
						      .maxGeometryImageUniforms = 0,
						      .maxFragmentImageUniforms = 8,
						      .maxCombinedImageUniforms = 8,
						      .maxGeometryTextureImageUnits = 16,
						      .maxGeometryOutputVertices = 256,
						      .maxGeometryTotalOutputComponents = 1024,
						      .maxGeometryUniformComponents = 1024,
						      .maxGeometryVaryingComponents = 64,
						      .maxTessControlInputComponents = 128,
						      .maxTessControlOutputComponents = 128,
						      .maxTessControlTextureImageUnits = 16,
						      .maxTessControlUniformComponents = 1024,
						      .maxTessControlTotalOutputComponents = 4096,
						      .maxTessEvaluationInputComponents = 128,
						      .maxTessEvaluationOutputComponents = 128,
						      .maxTessEvaluationTextureImageUnits = 16,
						      .maxTessEvaluationUniformComponents = 1024,
						      .maxTessPatchComponents = 120,
						      .maxPatchVertices = 32,
						      .maxTessGenLevel = 64,
						      .maxViewports = 16,
						      .maxVertexAtomicCounters = 0,
						      .maxTessControlAtomicCounters = 0,
						      .maxTessEvaluationAtomicCounters = 0,
						      .maxGeometryAtomicCounters = 0,
						      .maxFragmentAtomicCounters = 8,
						      .maxCombinedAtomicCounters = 8,
						      .maxAtomicCounterBindings = 1,
						      .maxVertexAtomicCounterBuffers = 0,
						      .maxTessControlAtomicCounterBuffers = 0,
						      .maxTessEvaluationAtomicCounterBuffers = 0,
						      .maxGeometryAtomicCounterBuffers = 0,
						      .maxFragmentAtomicCounterBuffers = 1,
						      .maxCombinedAtomicCounterBuffers = 1,
						      .maxAtomicCounterBufferSize = 16384,
						      .maxTransformFeedbackBuffers = 4,
						      .maxTransformFeedbackInterleavedComponents = 64,
						      .maxCullDistances = 8,
						      .maxCombinedClipAndCullDistances = 8,
						      .maxSamples = 4,
						      .maxMeshOutputVerticesNV = 256,
						      .maxMeshOutputPrimitivesNV = 512,
						      .maxMeshWorkGroupSizeX_NV = 32,
						      .maxMeshWorkGroupSizeY_NV = 1,
						      .maxMeshWorkGroupSizeZ_NV = 1,
						      .maxTaskWorkGroupSizeX_NV = 32,
						      .maxTaskWorkGroupSizeY_NV = 1,
						      .maxTaskWorkGroupSizeZ_NV = 1,
						      .maxMeshViewCountNV = 4,
						      .limits = {
							  .nonInductiveForLoops = true,
							  .whileLoops = true,
							  .doWhileLoops = true,
							  .generalUniformIndexing = true,
							  .generalAttributeMatrixVectorIndexing = true,
							  .generalVaryingIndexing = true,
							  .generalSamplerIndexing = true,
							  .generalVariableIndexing = true,
							  .generalConstantMatrixVectorIndexing = true,
						      } };

GLSLContext::GLSLContext () { glslang::InitializeProcess (); }

GLSLContext::~GLSLContext () { glslang::FinalizeProcess (); }

GLSLContext& GLSLContext::get () {
    static GLSLContext instance;
    return instance;
}

std::pair<std::string, std::string> GLSLContext::toGlsl (const std::string& vertex, const std::string& fragment) {
    glslang::TShader vertexShader (EShLangVertex);

    const char* vertexSource = vertex.c_str ();
    vertexShader.setStrings (&vertexSource, 1);
    vertexShader.setEntryPoint ("main");
    vertexShader.setEnvInput (glslang::EShSourceGlsl, EShLangVertex, glslang::EShClientOpenGL, 330);
    vertexShader.setEnvClient (glslang::EShClientOpenGL, glslang::EShTargetOpenGL_450);
    vertexShader.setEnvTarget (glslang::EShTargetSpv, glslang::EShTargetSpv_1_5);
    vertexShader.setAutoMapLocations (true);
    vertexShader.setAutoMapBindings (true);

    if (!vertexShader.parse (&BuiltInResource, 100, false, EShMsgDefault)) {
	sLog.error ("GLSL vertex unit parsing Failed: ", vertexShader.getInfoLog ());
	return { "", "" };
    }
    glslang::TShader fragmentShader (EShLangFragment);

    const char* fragmentSource = fragment.c_str ();
    fragmentShader.setStrings (&fragmentSource, 1);
    fragmentShader.setEntryPoint ("main");
    fragmentShader.setEnvInput (glslang::EShSourceGlsl, EShLangFragment, glslang::EShClientOpenGL, 330);
    fragmentShader.setEnvClient (glslang::EShClientOpenGL, glslang::EShTargetOpenGL_450);
    fragmentShader.setEnvTarget (glslang::EShTargetSpv, glslang::EShTargetSpv_1_5);
    fragmentShader.setAutoMapLocations (true);
    fragmentShader.setAutoMapBindings (true);

    if (!fragmentShader.parse (&BuiltInResource, 100, false, EShMsgDefault)) {
	sLog.error ("GLSL fragment unit parsing Failed: ", fragmentShader.getInfoLog ());
	return { "", "" };
    }
    glslang::TProgram program;
    program.addShader (&vertexShader);
    program.addShader (&fragmentShader);

    if (!program.link (EShMsgDefault)) {
	sLog.error ("Program Linking Failed: ", program.getInfoLog ());
	return { "", "" };
    }

    std::vector<uint32_t> spirv;
    glslang::GlslangToSpv (*program.getIntermediate (EShLangVertex), spirv);

    spirv_cross::CompilerGLSL vertexCompiler (spirv);
    spirv_cross::CompilerGLSL::Options options;
    options.version = 330;
    options.es = false;
    vertexCompiler.set_common_options (options);

    spirv.clear ();
    glslang::GlslangToSpv (*program.getIntermediate (EShLangFragment), spirv);

    spirv_cross::CompilerGLSL fragmentCompiler (spirv);
    options.version = 330;
    options.es = false;
    fragmentCompiler.set_common_options (options);

    return { vertexCompiler.compile () + "#if 0\n" + vertex + "\n#endif",
	     fragmentCompiler.compile () + "#if 0\n" + fragment + "\n#endif" };
}

namespace {
void validateDriverTypes (const glslang::TIntermediate& vertex, const glslang::TIntermediate& fragment) {
    using namespace glslang;
    using Location = std::pair<unsigned, unsigned>;
    const auto location = [] (const TQualifier& qualifier) -> Location {
	return { qualifier.layoutLocation, qualifier.hasComponent () ? qualifier.layoutComponent : 0u };
    };
    const auto name = [] (const TIntermSymbol& symbol) -> std::string_view {
	return symbol.getBasicType () == EbtBlock ? symbol.getType ().getTypeName ().c_str ()
						  : symbol.getName ().c_str ();
    };

    std::map<std::string_view, const TType*> uniforms, varyingNames;
    std::map<Location, const TType*> varyingLocations;
    for (const auto* node : vertex.findLinkerObjects ()->getSequence ()) {
	const auto& symbol = *node->getAsSymbolNode ();
	const auto& type = symbol.getType ();
	const auto& qualifier = type.getQualifier ();
	if (type.isBuiltIn () || name (symbol).starts_with ("gl_")) {
	    continue;
	}
	if (qualifier.storage == EvqUniform) {
	    uniforms.emplace (name (symbol), &type);
	} else if (qualifier.storage == EvqVaryingOut) {
	    varyingNames.emplace (name (symbol), &type);
	    if (qualifier.hasLocation ()) {
		varyingLocations.emplace (location (qualifier), &type);
	    }
	}
    }

    for (const auto* node : fragment.findLinkerObjects ()->getSequence ()) {
	const auto& symbol = *node->getAsSymbolNode ();
	const auto& type = symbol.getType ();
	const auto& qualifier = type.getQualifier ();
	if (type.isBuiltIn () || name (symbol).starts_with ("gl_")) {
	    continue;
	}
	const TType* expected = nullptr;
	if (qualifier.storage == EvqUniform) {
	    if (const auto match = uniforms.find (name (symbol)); match != uniforms.end ()) {
		expected = match->second;
	    }
	} else if (qualifier.storage == EvqVaryingIn) {
	    if (const auto match = varyingNames.find (name (symbol)); match != varyingNames.end ()) {
		expected = match->second;
	    }
	    if (qualifier.hasLocation ()) {
		if (const auto match = varyingLocations.find (location (qualifier)); match != varyingLocations.end ()) {
		    expected = match->second;
		} else if (expected && expected->getQualifier ().hasLocation ()) {
		    expected = nullptr;
		}
	    }
	}
	if (expected) {
	    const auto inferredArraySize = type.isArray () && expected->isArray ()
		&& (!type.isSizedArray () || !expected->isSizedArray ()) && type.sameInnerArrayness (*expected);
	    // The Wallpaper Engine glslang fork promotes unlike vector widths during
	    // link. The driver consumes these GLSL strings unchanged and cannot do so.
	    if (!expected->sameElementType (type) || (!type.sameArrayness (*expected) && !inferredArraySize)) {
		throw std::runtime_error (
		    "GLSL interface link failed: incompatible types for " + std::string (name (symbol))
		);
	    }
	}
    }
}
}

nlohmann::json GLSLContext::reflectGlsl (const std::string& vertex, const std::string& fragment) {
    const auto* vertexText = vertex.c_str ();
    const auto* fragmentText = fragment.c_str ();
    const auto parse = [] (glslang::TShader& shader, const char* const* source, const char* stage) {
	shader.setStrings (source, 1);
	// No SPIR-V target: parse the actual driver input under OpenGL GLSL rules.
	if (!shader.parse (&BuiltInResource, 330, false, EShMsgDefault)) {
	    throw std::runtime_error (std::string ("GLSL ") + stage + " validation failed: " + shader.getInfoLog ());
	}
	const auto& ast = *shader.getIntermediate ();
	if (ast.getVersion () != 330 || ast.getProfile () != ECoreProfile) {
	    throw std::runtime_error ("converted shader is not GLSL 330 core");
	}
    };

    glslang::TShader vertexShader (EShLangVertex), fragmentShader (EShLangFragment);
    parse (vertexShader, &vertexText, "vertex");
    parse (fragmentShader, &fragmentText, "fragment");
    const auto& vertexAst = *vertexShader.getIntermediate ();
    const auto& fragmentAst = *fragmentShader.getIntermediate ();
    if (!vertexAst.getTreeRoot () || !fragmentAst.getTreeRoot () || vertexAst.getNumEntryPoints () != 1
	|| fragmentAst.getNumEntryPoints () != 1) {
	throw std::runtime_error ("GLSL interface link failed: missing vertex or fragment entry point");
    }
    validateDriverTypes (vertexAst, fragmentAst);
    glslang::TProgram program;
    program.addShader (&vertexShader);
    program.addShader (&fragmentShader);
    if (!program.link (EShMsgDefault)) {
	throw std::runtime_error (std::string ("GLSL interface link failed: ") + program.getInfoLog ());
    }

    constexpr auto options
	= static_cast<EShReflectionOptions> (EShReflectionBasicArraySuffix | EShReflectionUnwrapIOBlocks);
    if (!program.buildReflection (options)) {
	throw std::runtime_error ("GLSL program reflection failed");
    }
    // The public pair reflection only exposes the two external endpoints. Use
    // the compiler's same reflection traversal on the linked AST for varyings.
    glslang::TReflection vertexInterface (options, EShLangVertex, EShLangVertex);
    glslang::TReflection fragmentInterface (options, EShLangFragment, EShLangFragment);
    if (!vertexInterface.addStage (EShLangVertex, *program.getIntermediate (EShLangVertex))
	|| !fragmentInterface.addStage (EShLangFragment, *program.getIntermediate (EShLangFragment))) {
	throw std::runtime_error ("GLSL varying reflection failed");
    }

    auto result = nlohmann::json::array ();
    const auto append = [&] (const char* storage, const glslang::TObjectReflection& object) {
	if (object.name.starts_with ("gl_")) {
	    return;
	}
	if (result.size () >= 16384 || object.name.size () > 1024) {
	    throw std::runtime_error ("shader reflection exceeds connection limit");
	}
	const auto* type = object.getType ();
	const auto& qualifier = type->getQualifier ();
	auto dimensions = nlohmann::json::array ();
	if (const auto* sizes = type->getArraySizes ()) {
	    for (int i = 0; i < sizes->getNumDims (); ++i) {
		dimensions.push_back (sizes->getDimSize (i));
	    }
	}
	result.push_back (
	    { { "storage", storage },
	      { "name", object.name },
	      { "gl_type", object.glDefineType },
	      { "array_size", std::max (1, object.size) },
	      { "array_dimensions", std::move (dimensions) },
	      { "location", qualifier.hasLocation () ? static_cast<int> (qualifier.layoutLocation) : -1 } }
	);
    };

    for (int i = 0; i < program.getNumUniformVariables (); ++i) {
	append ("uniform", program.getUniform (i));
    }
    for (int i = 0; i < program.getNumPipeInputs (); ++i) {
	append ("attribute", program.getPipeInput (i));
    }
    for (int i = 0; i < vertexInterface.getNumPipeOutputs (); ++i) {
	append ("vertex_output", vertexInterface.getPipeOutput (i));
    }
    for (int i = 0; i < fragmentInterface.getNumPipeInputs (); ++i) {
	append ("fragment_input", fragmentInterface.getPipeInput (i));
    }
    for (int i = 0; i < program.getNumPipeOutputs (); ++i) {
	append ("fragment_output", program.getPipeOutput (i));
    }
    std::sort (result.begin (), result.end (), [] (const auto& left, const auto& right) {
	return std::tie (left.at ("storage"), left.at ("name")) < std::tie (right.at ("storage"), right.at ("name"));
    });
    return result;
}
