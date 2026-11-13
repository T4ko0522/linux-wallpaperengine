#pragma once

#include <nlohmann/json_fwd.hpp>
#include <string>
#include <utility>

namespace WallpaperEngine::Render::Shaders {
class GLSLContext {
public:
    /**
     * Types of shaders
     */
    enum UnitType { UnitType_Vertex = 0, UnitType_Fragment = 1 };

    GLSLContext (const GLSLContext&) = delete;
    GLSLContext& operator= (const GLSLContext&) = delete;

    [[nodiscard]] std::pair<std::string, std::string> toGlsl (const std::string& vertex, const std::string& fragment);
    [[nodiscard]] nlohmann::json reflectGlsl (const std::string& vertex, const std::string& fragment);

    [[nodiscard]] static GLSLContext& get ();

private:
    GLSLContext ();
    ~GLSLContext ();
};
} // namespace WallpaperEngine::Render::Shaders
