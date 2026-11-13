#pragma once

#include <nlohmann/json.hpp>
#include <string>

namespace WallpaperEngine::Render::Planning {
struct ConvertedShader {
    std::string vertex;
    std::string fragment;
    std::string sourceId;
    nlohmann::json connections;
    std::string connectionId;
};

// Safe on CPU workers without a current GL context. Driver reflection may omit
// connections optimized out after this compiler's GLSL link.
[[nodiscard]] ConvertedShader convertShader (const std::string& vertex, const std::string& fragment, bool roundtrip);
[[nodiscard]] const std::string& shaderCompilerIdentity ();
}
