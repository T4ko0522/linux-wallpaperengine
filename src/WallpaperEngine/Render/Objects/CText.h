#pragma once

#include <array>
#include <memory>
#include <string>

#include <GL/glew.h>
#include <glm/vec2.hpp>
#include <glm/vec4.hpp>

#include "WallpaperEngine/Render/CObject.h"
#include "WallpaperEngine/Scripting/ScriptEngine.h"
#include "WallpaperEngine/Scripting/ScriptableObject.h"

namespace WallpaperEngine::Render::Planning {
class TextFont;
}

namespace WallpaperEngine::Render::Wallpapers {
class CScene;
}

namespace WallpaperEngine::Render::Objects {
using namespace WallpaperEngine::Data::Model;

// Rasterizes static or scripted text with FreeType and draws it on a textured quad.
class CText final : virtual public CObject, public Scripting::ScriptableObject {
public:
    CText (Wallpapers::CScene& scene, const Text& text);
    ~CText () override;

    void setup () override;
    void render () override;
    [[nodiscard]] bool isValid () const { return m_valid; }

private:
    // Rebuilds the glyph texture (and matching quad VBO) from the given string.
    // Reuses existing GL handles if already allocated, so this is safe to call
    // every time the rendered text changes.
    void rebuildTextureFrom (const std::string& text);
    void compileProgram ();
    void uploadQuadVertices ();

    // setup() helpers (kept small to keep the setup flow linear).
    unsigned int computeEffectivePixelSize (const glm::vec3& scale) const;
    void initScriptLayer ();

    const Text& m_text;
    std::string m_lastRenderedText;
    unsigned int m_lastPixelSize = 0;
    Scripting::ScriptLayerHandle m_layerHandle = Scripting::kInvalidLayerHandle;

    std::unique_ptr<Planning::TextFont> m_font;

    GLuint m_texture = 0;
    GLuint m_program = 0;
    GLuint m_vao = 0;
    GLuint m_vbo = 0;

    GLint m_uMVP = -1;
    GLint m_uColor = -1;
    GLint m_uTexture = -1;
    std::array<GLfloat, 16> m_mvpDefault {};
    std::array<GLfloat, 4> m_colorDefault {};
    GLint m_samplerDefault = 0;

    glm::ivec2 m_textureSize = { 0, 0 };
    glm::vec2 m_quadSize = { 0.0f, 0.0f };

    bool m_valid = false;
};
} // namespace WallpaperEngine::Render::Objects
