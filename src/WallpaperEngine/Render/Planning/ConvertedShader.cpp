#include "ConvertedShader.h"
#include "VariantId.h"
#include "WallpaperEngine/Render/Shaders/GLSLContext.h"

#include <stdexcept>

namespace WallpaperEngine::Render::Planning {
ConvertedShader convertShader (const std::string& vertex, const std::string& fragment, bool roundtrip) {
    auto& compiler = Shaders::GLSLContext::get ();
    auto output = roundtrip ? compiler.toGlsl (vertex, fragment) : std::pair { vertex, fragment };
    if (output.first.empty () || output.second.empty ()) {
	throw std::runtime_error ("cannot convert scene GLSL source pair");
    }

    auto reflection = compiler.reflectGlsl (output.first, output.second);
    auto sourceId = variantId (output.first, output.second, false);
    auto connectionId = variantId ("lwe-connections-v1", reflection.dump (), false);
    return { std::move (output.first), std::move (output.second), std::move (sourceId), std::move (reflection),
	     std::move (connectionId) };
}

const std::string& shaderCompilerIdentity () {
    // Revise the pipeline version when changing conversion or reflection semantics.
    static const std::string identity = "lwe-glsl330-core-pipeline-v1/sha256:" LWE_SHADER_TOOLCHAIN_FINGERPRINT;
    return identity;
}
}
