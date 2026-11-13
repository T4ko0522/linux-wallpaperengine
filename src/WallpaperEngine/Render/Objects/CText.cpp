#include "CText.h"
#include "TextGeometry.h"
#include "WallpaperEngine/Render/Planning/BorrowedPrograms.h"
#include "WallpaperEngine/Render/Planning/FixedShaders.h"
#include "WallpaperEngine/Render/Planning/ScenePlan.h"
#include "WallpaperEngine/Render/Planning/TextPlan.h"

#include <utility>
#include <vector>

#include <ft2build.h>
#include FT_FREETYPE_H

#include <glm/gtc/matrix_transform.hpp>
#include <glm/gtc/type_ptr.hpp>

#include "WallpaperEngine/Data/Model/DynamicValue.h"
#include "WallpaperEngine/Data/Model/Object.h"
#include "WallpaperEngine/Data/Model/UserSetting.h"
#include "WallpaperEngine/Logging/Log.h"
#include "WallpaperEngine/Render/Camera.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"
#include "WallpaperEngine/Scripting/ScriptEngine.h"

using namespace WallpaperEngine::Render::Objects;

namespace {
GLuint compileShader (GLenum type, const char* source) {
    GLuint shader = glCreateShader (type);
    glShaderSource (shader, 1, &source, nullptr);
    glCompileShader (shader);

    GLint status = GL_FALSE;
    glGetShaderiv (shader, GL_COMPILE_STATUS, &status);
    if (status != GL_TRUE) {
	char log[1024];
	glGetShaderInfoLog (shader, sizeof (log), nullptr, log);
	sLog.error ("CText shader compile failed: ", log);
	glDeleteShader (shader);
	return 0;
    }
    return shader;
}
} // namespace

CText::CText (Wallpapers::CScene& scene, const Text& text) :
    CObject (scene, text), ScriptableObject (scene, text), m_text (text) {
    this->registerProperty ("color", *text.color->value);
    this->registerProperty ("alpha", *text.alpha->value);
    this->registerProperty ("origin", *text.origin->value);
    this->registerProperty ("scale", *text.scale->value);
    this->registerProperty ("visible", *text.visible->value);
    this->registerProperty ("pointSize", *text.pointSize->value);
    this->registerProperty ("text", *text.text->value);
    this->registerProperty ("pointSize", *text.pointSize->value);
}

CText::~CText () {
    if (m_layerHandle != Scripting::kInvalidLayerHandle) {
	this->getScene ().getScriptEngine ().destroyLayer (m_layerHandle);
	m_layerHandle = Scripting::kInvalidLayerHandle;
    }
    if (m_vbo != 0) {
	glDeleteBuffers (1, &m_vbo);
    }
    if (m_vao != 0) {
	glDeleteVertexArrays (1, &m_vao);
    }
    if (m_program != GL_NONE) {
	GLint current = GL_NONE;
	glGetIntegerv (GL_CURRENT_PROGRAM, &current);
	if (static_cast<GLuint> (current) == m_program) {
	    glUseProgram (GL_NONE);
	}
	if (!getScene ().getBorrowedPrograms ()) {
	    glDeleteProgram (m_program);
	}
    }
    if (m_texture != 0) {
	glDeleteTextures (1, &m_texture);
    }
}

void CText::setup () {
    const bool scripted = m_text.text->value->getScriptSource ().has_value ();
    const auto& text = m_text.text->value->getString ();

    auto* programs = getScene ().getBorrowedPrograms ();
    m_font
	= programs ? programs->plan ().takeTextFont (getId ()) : Planning::prepareTextFont (m_text, getAssetLocator ());
    if (!m_font) {
	return;
    }

    m_lastPixelSize = computeEffectivePixelSize (this->resolveTransform (m_text).scale);
    FT_Set_Pixel_Sizes (m_font->face (), 0, static_cast<FT_UInt> (m_lastPixelSize));

    if (programs) {
	m_program = programs->take ("object/" + std::to_string (getId ()) + "/text");
	if (glGetAttribLocation (m_program, "aPos") != 0 || glGetAttribLocation (m_program, "aUV") != 1) {
	    throw std::runtime_error ("prepared text program has incorrect attribute locations");
	}
    } else {
	compileProgram ();
    }
    if (m_program != GL_NONE) {
	m_uMVP = glGetUniformLocation (m_program, "uMVP");
	m_uColor = glGetUniformLocation (m_program, "uColor");
	m_uTexture = glGetUniformLocation (m_program, "uTexture");
    }
    if (programs) {
	if (m_uMVP < 0 || m_uColor < 0 || m_uTexture < 0) {
	    throw std::runtime_error ("prepared text program is missing required uniforms");
	}
	glGetUniformfv (m_program, m_uMVP, m_mvpDefault.data ());
	glGetUniformfv (m_program, m_uColor, m_colorDefault.data ());
	glGetUniformiv (m_program, m_uTexture, &m_samplerDefault);
    }
    // Scripted text may have an empty placeholder; use a single space so the
    // glyph texture has non-zero dimensions until the script produces a value.
    rebuildTextureFrom (text.empty () ? std::string (" ") : text);

    if (scripted) {
	initScriptLayer ();
    }

    m_valid = m_texture != 0 && m_program != 0 && m_vao != 0;
    if (programs && !m_valid) {
	throw std::runtime_error ("could not set up prepared text object " + std::to_string (getId ()));
    }
}

unsigned int CText::computeEffectivePixelSize (const glm::vec3& scale) const {
    // WE text objects often come with scale ~0.09 that, combined with a modest
    // pointsize, would rasterize glyphs to ~2px on screen (invisible). Rasterize
    // at higher resolution so that after the model scale is applied in render()
    // the on-screen size matches the intended pointsize.
    const float avgScale = (scale.x + scale.y) * 0.5f;
    const float compensate = (avgScale > 0.0f && avgScale < 1.0f) ? std::min (1.0f / avgScale, 32.0f) : 1.0f;
    return std::max<unsigned int> (1u, static_cast<unsigned int> (m_text.pointSize->value->getFloat () * compensate));
}

void CText::initScriptLayer () {
    const auto& script = m_text.text->value->getScriptSource ();

    if (!script.has_value ()) {
	return;
    }

    m_layerHandle = this->getScene ().getScriptEngine ().createLayerScript (
	*script, m_text.text->value->getProperties (), m_text.text->value->getString ()
    );

    if (m_layerHandle == Scripting::kInvalidLayerHandle) {
	sLog.error ("CText: createLayerScript failed for '", m_text.name, "'");
    }
}

void CText::rebuildTextureFrom (const std::string& text) {
    // Two-pass rasterization: first measure the bounding box, then rasterize
    // every glyph into a single grayscale bitmap. Phase 1 renders one line —
    // multi-line wrapping, alignment, and padding come with Phase 2.
    //
    // Safe to call repeatedly: GL handles (texture, VAO, VBO) are reused when
    // already allocated, so dynamic/scripted text can regenerate the glyph
    // bitmap every time the rendered string changes without leaking.
    const auto face = m_font->face ();
    FT_GlyphSlot slot = face->glyph;

    int penX = 0;
    int maxAscent = 0;
    int maxDescent = 0;

    for (unsigned char c : text) {
	if (FT_Load_Char (face, static_cast<FT_ULong> (c), FT_LOAD_RENDER) != 0) {
	    continue;
	}
	penX += slot->advance.x >> 6;
	maxAscent = std::max (maxAscent, slot->bitmap_top);
	maxDescent = std::max (maxDescent, static_cast<int> (slot->bitmap.rows) - slot->bitmap_top);
    }

    const int width = std::max (1, penX);
    const int height = std::max (1, maxAscent + maxDescent);
    std::vector<uint8_t> pixels (static_cast<size_t> (width) * height, 0);

    penX = 0;
    for (unsigned char c : text) {
	if (FT_Load_Char (face, static_cast<FT_ULong> (c), FT_LOAD_RENDER) != 0) {
	    continue;
	}

	const auto& bmp = slot->bitmap;
	const int originX = penX + slot->bitmap_left;
	const int originY = maxAscent - slot->bitmap_top;

	for (unsigned int row = 0; row < bmp.rows; ++row) {
	    for (unsigned int col = 0; col < bmp.width; ++col) {
		const int dstX = originX + static_cast<int> (col);
		const int dstY = originY + static_cast<int> (row);
		if (dstX < 0 || dstX >= width || dstY < 0 || dstY >= height) {
		    continue;
		}
		pixels[static_cast<size_t> (dstY) * width + dstX] = bmp.buffer[row * bmp.pitch + col];
	    }
	}

	penX += slot->advance.x >> 6;
    }

    const bool firstUpload = (m_texture == 0);
    if (firstUpload) {
	glGenTextures (1, &m_texture);
    }
    glBindTexture (GL_TEXTURE_2D, m_texture);
    glPixelStorei (GL_UNPACK_ALIGNMENT, 1);
    glTexImage2D (GL_TEXTURE_2D, 0, GL_RED, width, height, 0, GL_RED, GL_UNSIGNED_BYTE, pixels.data ());
    if (firstUpload) {
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    }

    m_textureSize = { width, height };
    m_quadSize = { static_cast<float> (width), static_cast<float> (height) };
    m_lastRenderedText = text;

    uploadQuadVertices ();
}

void CText::compileProgram () {
    GLuint vs = compileShader (GL_VERTEX_SHADER, Planning::textVertex);
    GLuint fs = compileShader (GL_FRAGMENT_SHADER, Planning::textFragment);
    if (vs == 0 || fs == 0) {
	if (vs) {
	    glDeleteShader (vs);
	}
	if (fs) {
	    glDeleteShader (fs);
	}
	return;
    }

    m_program = glCreateProgram ();
    glAttachShader (m_program, vs);
    glAttachShader (m_program, fs);
    glLinkProgram (m_program);
    glDeleteShader (vs);
    glDeleteShader (fs);

    GLint status = GL_FALSE;
    glGetProgramiv (m_program, GL_LINK_STATUS, &status);
    if (status != GL_TRUE) {
	char log[1024];
	glGetProgramInfoLog (m_program, sizeof (log), nullptr, log);
	sLog.error ("CText program link failed: ", log);
	glDeleteProgram (m_program);
	m_program = 0;
	return;
    }
}

void CText::uploadQuadVertices () {
    const auto vertices = textQuadVertices (m_quadSize);

    const bool firstUpload = (m_vao == 0);
    if (firstUpload) {
	glGenVertexArrays (1, &m_vao);
	glGenBuffers (1, &m_vbo);
    }
    glBindVertexArray (m_vao);
    glBindBuffer (GL_ARRAY_BUFFER, m_vbo);
    glBufferData (GL_ARRAY_BUFFER, vertices.size () * sizeof (float), vertices.data (), GL_DYNAMIC_DRAW);
    if (firstUpload) {
	glEnableVertexAttribArray (0);
	glVertexAttribPointer (0, 2, GL_FLOAT, GL_FALSE, 4 * sizeof (float), reinterpret_cast<void*> (0));
	glEnableVertexAttribArray (1);
	glVertexAttribPointer (
	    1, 2, GL_FLOAT, GL_FALSE, 4 * sizeof (float), reinterpret_cast<void*> (2 * sizeof (float))
	);
    }
    glBindVertexArray (0);
}

void CText::render () {
    if (!m_valid) {
	return;
    }
    const auto* evaluated = this->getScene ().evaluatedObject (m_text);
    if (!(evaluated ? evaluated->visible : m_text.visible->value->getBool ())) {
	return;
    }

#if !NDEBUG
    std::string str = "Text " + this->getObject ().name + " (" + std::to_string (this->getObject ().id) + ")";
    glPushDebugGroup (GL_DEBUG_SOURCE_APPLICATION, 0, -1, str.c_str ());
#endif /* DEBUG */
    std::string renderedText = m_lastRenderedText;
    if (m_layerHandle != Scripting::kInvalidLayerHandle) {
	auto& se = this->getScene ().getScriptEngine ();
	se.tickLayer (m_layerHandle);
	const std::string current = se.layerText (m_layerHandle);
	renderedText = current.empty () ? std::string (" ") : current;
	this->getScene ().refreshEvaluation ();
    } else if (getScene ().getBorrowedPrograms ()) {
	const auto& current = m_text.text->value->getString ();
	renderedText = current.empty () ? std::string (" ") : current;
    }

    const auto transform = this->resolveTransform (m_text);
    const unsigned int pixelSize = computeEffectivePixelSize (transform.scale);
    if (pixelSize != m_lastPixelSize) {
	m_lastPixelSize = pixelSize;
	FT_Set_Pixel_Sizes (m_font->face (), 0, static_cast<FT_UInt> (m_lastPixelSize));
	rebuildTextureFrom (renderedText);
    } else if (renderedText != m_lastRenderedText) {
	rebuildTextureFrom (renderedText);
    }

    const glm::vec4 color = m_text.color->value->getVec4 ();
    const float alpha = m_text.alpha->value->getFloat ();

    const auto& camera = getScene ().getCamera ();
    const auto model = textModelMatrix (
	transform.origin, transform.scale, transform.angle, { camera.getWidth (), camera.getHeight () }
    );
    const glm::mat4 mvp = camera.getProjection () * camera.getLookAt () * model;

    glEnable (GL_BLEND);
    glBlendFunc (GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);

    glUseProgram (m_program);
    glUniformMatrix4fv (m_uMVP, 1, GL_FALSE, glm::value_ptr (mvp));
    glUniform4f (m_uColor, color.r, color.g, color.b, color.a * alpha);

    glActiveTexture (GL_TEXTURE0);
    glBindTexture (GL_TEXTURE_2D, m_texture);
    glUniform1i (m_uTexture, 0);

    glBindVertexArray (m_vao);
    glDrawArrays (GL_TRIANGLES, 0, 6);
    if (getScene ().getBorrowedPrograms ()) {
	glUniformMatrix4fv (m_uMVP, 1, GL_FALSE, m_mvpDefault.data ());
	glUniform4fv (m_uColor, 1, m_colorDefault.data ());
	glUniform1i (m_uTexture, m_samplerDefault);
    }
    glBindVertexArray (0);
#if !NDEBUG
    glPopDebugGroup ();
#endif /* DEBUG */
}
