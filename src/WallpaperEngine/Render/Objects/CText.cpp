#include "CText.h"
#include "TextGeometry.h"
#include "WallpaperEngine/Render/Planning/BorrowedPrograms.h"
#include "WallpaperEngine/Render/Planning/FixedShaders.h"
#include "WallpaperEngine/Render/Planning/ScenePlan.h"
#include "WallpaperEngine/Render/Planning/TextPlan.h"

#include <algorithm>
#include <new>
#include <optional>
#include <unordered_map>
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

struct CText::Glyphs {
    struct Bitmap {
	FT_Pos advance;
	int left;
	int top;
	unsigned int width;
	unsigned int rows;
	int pitch;
	const uint8_t* buffer;
    };

    explicit Glyphs (FT_Face face) : face (face) { }

    void setPointSize (unsigned int size) {
	cache.clear ();
	retainedBytes = 0;
	cacheEnabled = FT_Set_Char_Size (face, 0, size, 300, 300) == 0;
	if (!cacheEnabled) {
	    throw std::runtime_error ("could not set Text point size");
	}
    }

    [[nodiscard]] std::optional<Bitmap> load (uint32_t codepoint, bool retain) {
	if (const auto found = cache.find (codepoint); found != cache.end ()) {
	    return found->second.bitmap;
	}
	if (FT_Load_Char (face, codepoint, FT_LOAD_RENDER) != 0) {
	    return std::nullopt;
	}
	const auto slot = face->glyph;
	const auto& image = slot->bitmap;
	const Bitmap bitmap { slot->advance.x >> 6, slot->bitmap_left, slot->bitmap_top, image.width,
			      image.rows,           image.pitch,       image.buffer };
	if (!retain || !cacheEnabled || cache.size () >= maxGlyphs) {
	    return bitmap;
	}

	size_t bytes = 0;
	if (image.width != 0 && image.rows != 0) {
	    if (image.pixel_mode != FT_PIXEL_MODE_GRAY || image.pitch <= 0
		|| static_cast<unsigned int> (image.pitch) < image.width || !image.buffer
		|| image.rows > (maxBytes - retainedBytes) / static_cast<size_t> (image.pitch)) {
		return bitmap;
	    }
	    bytes = static_cast<size_t> (image.pitch) * image.rows;
	}
	try {
	    std::vector<uint8_t> pixels;
	    if (bytes != 0) {
		// FreeType replaces slot storage on the next load.
		pixels.assign (image.buffer, image.buffer + bytes);
	    }
	    auto& saved = cache.emplace (codepoint, Cached { bitmap, std::move (pixels) }).first->second;
	    saved.bitmap.buffer = saved.pixels.data ();
	    retainedBytes += saved.pixels.size ();
	    return saved.bitmap;
	} catch (const std::bad_alloc&) {
	    cacheEnabled = false;
	    return bitmap;
	}
    }

private:
    struct Cached {
	Bitmap bitmap;
	std::vector<uint8_t> pixels;
    };

    static constexpr size_t maxGlyphs = 64;
    static constexpr size_t maxBytes = 64 * 1024;
    FT_Face face;
    std::unordered_map<uint32_t, Cached> cache;
    size_t retainedBytes = 0;
    bool cacheEnabled = false;
};

CText::CText (Wallpapers::CScene& scene, const Text& text) :
    CObject (scene, text), ScriptableObject (scene, text), m_text (text) {
    this->registerProperty ("color", *text.color);
    this->registerProperty ("alpha", *text.alpha);
    // The dedicated layer script updates the string before scene evaluation.
    this->registerProperty ("text", *text.text, false);
    this->registerProperty ("pointSize", *text.pointSize);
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

bool CText::acceptsEvaluation () const { return m_valid || !Planning::needsTextFont (m_text); }

void CText::setup () {
    const bool scripted = m_text.text->value->getScriptSource ().has_value ();
    const auto& text = m_text.text->value->getString ();

    auto* programs = getScene ().getBorrowedPrograms ();
    m_font
	= programs ? programs->plan ().takeTextFont (getId ()) : Planning::prepareTextFont (m_text, getAssetLocator ());
    if (!m_font) {
	return;
    }

    m_lastPointSize = pointSize26Dot6 ();
    m_glyphs = std::make_unique<Glyphs> (m_font->face ());
    m_glyphs->setPointSize (m_lastPointSize);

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
    rebuildTextureFrom (text.empty () ? std::string (" ") : text, scripted);
    setupQuad ();

    if (scripted) {
	initScriptLayer ();
    }

    m_valid = m_texture != 0 && m_program != 0 && m_vao != 0;
    if (programs && !m_valid) {
	throw std::runtime_error ("could not set up prepared text object " + std::to_string (getId ()));
    }
}

unsigned int CText::pointSize26Dot6 () const {
    // Wallpaper Engine passes a 26.6 point size to FreeType, independently of output DPI.
    const float size = m_text.pointSize->value->getFloat ();
    return static_cast<unsigned int> (std::min (256.0f, std::max (1.0f, size)) * 64.0f);
}

void CText::initScriptLayer () {
    const auto& script = m_text.text->value->getScriptSource ();

    if (!script.has_value ()) {
	return;
    }

    m_layerHandle = this->getScene ().getScriptEngine ().createLayerScript (
	*script, m_text.text->value->getProperties (), m_text.text->value->getString (), *this
    );

    if (m_layerHandle == Scripting::kInvalidLayerHandle) {
	sLog.error ("CText: createLayerScript failed for '", m_text.name, "'");
    }
}

void CText::rebuildTextureFrom (const std::string& text, bool retainGlyphs) {
    const auto previousSize = std::exchange (m_textureSize, glm::ivec2 { 0, 0 });
    const auto codepoints = Planning::textCodepoints (text);
    const auto& metrics = m_font->face ()->size->metrics;
    const int lineHeight = std::max (1, static_cast<int> (metrics.height >> 6));
    const int ascender = static_cast<int> (metrics.ascender >> 6);
    const int descender = static_cast<int> (metrics.descender >> 6);
    GLint limit = 0;
    glGetIntegerv (GL_MAX_TEXTURE_SIZE, &limit);

    struct Line {
	size_t begin;
	size_t end;
	int left = 0;
	int right = 0;
    };
    std::vector<Line> lines;
    int width = 1;
    int top = 0;
    int bottom = 0;
    int baseline = 0;
    for (size_t i = 0;;) {
	Line line { i, i };
	int pen = 0;
	for (; i < codepoints.size () && codepoints[i] != '\n' && codepoints[i] != '\r'; ++i) {
	    if (const auto glyph = m_glyphs->load (codepoints[i], retainGlyphs)) {
		line.left = std::min (line.left, pen + glyph->left);
		line.right = std::max (line.right, pen + glyph->left + static_cast<int> (glyph->width));
		top = std::min (top, baseline - glyph->top);
		bottom = std::max (bottom, baseline - glyph->top + static_cast<int> (glyph->rows));
		pen += glyph->advance;
		if (pen > limit || pen < -limit) {
		    throw std::runtime_error ("Text exceeds maximum texture width");
		}
	    }
	}
	line.end = i;
	line.right = std::max (line.right, pen);
	width = std::max (width, line.right - line.left);
	lines.push_back (line);
	if (i == codepoints.size ()) {
	    break;
	}
	if (codepoints[i++] == '\r' && i < codepoints.size () && codepoints[i] == '\n') {
	    ++i;
	}
	baseline += lineHeight;
	if (baseline > limit) {
	    throw std::runtime_error ("Text exceeds maximum texture height");
	}
    }

    const int height = std::max (1, bottom - top);
    if (width > limit || height > limit) {
	throw std::runtime_error ("Text exceeds maximum texture size");
    }
    // Anchor the line box so scripted text stays fixed as its ink bounds change.
    const float horizontal = m_text.alignment == "left" ? 0.0f : m_text.alignment == "right" ? 1.0f : 0.5f;
    const float firstBaseline = m_text.verticalalign == "top" ? ascender
	: m_text.verticalalign == "bottom"                    ? descender - baseline
							      : 0.5f * (ascender + descender - baseline);
    m_maskOffset = { (0.5f - horizontal) * width, firstBaseline + top };

    std::vector<uint8_t> pixels (static_cast<size_t> (width) * height, 0);
    baseline = 0;
    for (const auto& line : lines) {
	int pen = static_cast<int> (horizontal * (width - (line.right - line.left))) - line.left;
	for (size_t i = line.begin; i < line.end; ++i) {
	    const auto glyph = m_glyphs->load (codepoints[i], retainGlyphs);
	    if (!glyph) {
		continue;
	    }
	    const auto& bmp = *glyph;
	    const int originX = pen + bmp.left;
	    const int originY = baseline - top - bmp.top;
	    for (unsigned int row = 0; row < bmp.rows; ++row) {
		for (unsigned int col = 0; col < bmp.width; ++col) {
		    const int dstX = originX + static_cast<int> (col);
		    const int dstY = originY + static_cast<int> (row);
		    if (dstX < 0 || dstX >= width || dstY < 0 || dstY >= height) {
			continue;
		    }
		    auto& pixel = pixels[static_cast<size_t> (dstY) * width + dstX];
		    pixel = std::max (pixel, bmp.buffer[static_cast<ptrdiff_t> (row) * bmp.pitch + col]);
		}
	    }
	    pen += bmp.advance;
	}
	baseline += lineHeight;
    }

    const bool firstUpload = (m_texture == 0);
    if (firstUpload) {
	glGenTextures (1, &m_texture);
	if (m_texture == 0) {
	    throw std::runtime_error ("could not create Text mask texture");
	}
    }
    glBindTexture (GL_TEXTURE_2D, m_texture);
    if (firstUpload) {
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
	glTexParameteri (GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    }

    glPixelStorei (GL_UNPACK_ALIGNMENT, 1);
    const glm::ivec2 size { width, height };
    if (previousSize == size) {
	glTexSubImage2D (GL_TEXTURE_2D, 0, 0, 0, width, height, GL_RED, GL_UNSIGNED_BYTE, pixels.data ());
    } else {
	glTexImage2D (GL_TEXTURE_2D, 0, GL_RED, width, height, 0, GL_RED, GL_UNSIGNED_BYTE, pixels.data ());
	glm::ivec2 allocated { 0, 0 };
	glGetTexLevelParameteriv (GL_TEXTURE_2D, 0, GL_TEXTURE_WIDTH, &allocated.x);
	glGetTexLevelParameteriv (GL_TEXTURE_2D, 0, GL_TEXTURE_HEIGHT, &allocated.y);
	if (allocated != size) {
	    throw std::runtime_error ("could not allocate Text mask storage");
	}
    }

    m_lastRenderedText = text;
    m_textureSize = size;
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

void CText::setupQuad () {
    const auto vertices = textQuadVertices ({ 1.0f, 1.0f });

    glGenVertexArrays (1, &m_vao);
    glGenBuffers (1, &m_vbo);
    if (m_vao == 0 || m_vbo == 0) {
	throw std::runtime_error ("could not create Text quad");
    }
    glBindBuffer (GL_ARRAY_BUFFER, m_vbo);
    const auto bytes = static_cast<GLsizei> (vertices.size () * sizeof (float));
    glBufferData (GL_ARRAY_BUFFER, bytes, vertices.data (), GL_STATIC_DRAW);
    GLint allocated = 0;
    glGetBufferParameteriv (GL_ARRAY_BUFFER, GL_BUFFER_SIZE, &allocated);
    if (allocated != bytes) {
	throw std::runtime_error ("could not allocate Text quad storage");
    }
    glBindVertexArray (m_vao);
    glEnableVertexAttribArray (0);
    glVertexAttribPointer (0, 2, GL_FLOAT, GL_FALSE, 4 * sizeof (float), reinterpret_cast<void*> (0));
    glEnableVertexAttribArray (1);
    glVertexAttribPointer (1, 2, GL_FLOAT, GL_FALSE, 4 * sizeof (float), reinterpret_cast<void*> (2 * sizeof (float)));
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

    std::string renderedText = m_lastRenderedText;
    if (m_layerHandle != Scripting::kInvalidLayerHandle) {
	const std::string current = this->getScene ().getScriptEngine ().layerText (m_layerHandle);
	renderedText = current.empty () ? std::string (" ") : current;
    } else if (getScene ().getBorrowedPrograms ()) {
	const auto& current = m_text.text->value->getString ();
	renderedText = current.empty () ? std::string (" ") : current;
    }

    const auto transform = this->resolveTransform (m_text);
    const auto size = pointSize26Dot6 ();
    const bool sizeChanged = size != m_lastPointSize;
    if (sizeChanged) {
	m_glyphs->setPointSize (size);
	m_lastPointSize = size;
    }
    if (sizeChanged || m_textureSize.x == 0 || renderedText != m_lastRenderedText) {
	rebuildTextureFrom (renderedText, true);
    }

#if !NDEBUG
    std::string str = "Text " + this->getObject ().name + " (" + std::to_string (this->getObject ().id) + ")";
    glPushDebugGroup (GL_DEBUG_SOURCE_APPLICATION, 0, -1, str.c_str ());
#endif /* DEBUG */
    const glm::vec4 color = m_text.color->value->getVec4 ();
    const auto* current = getScene ().evaluatedObject (m_text);
    const float alpha = current ? current->alpha : m_text.alpha->value->getFloat ();

    const auto& camera = getScene ().getCamera ();
    const auto model = textModelMatrix (
	transform.origin, transform.scale, transform.angle, { camera.getWidth (), camera.getHeight () }
    );
    const glm::mat4 viewProjection = camera.getProjection () * camera.getLookAt ();
    const glm::mat4 mvp = glm::translate (viewProjection, this->parallaxOffset ())
	* glm::translate (model, glm::vec3 (m_maskOffset, 0.0f));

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
