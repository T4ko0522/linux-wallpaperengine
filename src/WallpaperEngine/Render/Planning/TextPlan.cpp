#include "TextPlan.h"

#include <filesystem>
#include <limits>

#include <ft2build.h>
#include FT_FREETYPE_H

#include "WallpaperEngine/Assets/AssetLocator.h"
#include "WallpaperEngine/Data/Model/Object.h"
#include "WallpaperEngine/Logging/Log.h"

namespace WallpaperEngine::Render::Planning {
namespace {
    constexpr const char* systemFonts[] = {
	"/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
	"/usr/share/fonts/TTF/DejaVuSans.ttf",
	"/usr/share/fonts/dejavu/DejaVuSans.ttf",
	"/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    };
}

TextFont::~TextFont () {
    if (m_face) {
	FT_Done_Face (m_face);
    }
    if (m_library) {
	FT_Done_FreeType (m_library);
    }
}

bool TextFont::loadEmbeddedFont (const Data::Model::Text& text, const Assets::AssetLocator& locator) {
    if (text.font.empty () || text.font.starts_with ("systemfont_")) {
	return false;
    }

    try {
	// The locator can read fonts packed in .pkg files, which have no physical path.
	m_bytes = locator.readString (text.font);
	if (!m_bytes.empty () && m_bytes.size () <= static_cast<size_t> (std::numeric_limits<FT_Long>::max ())
	    && FT_New_Memory_Face (
		   m_library, reinterpret_cast<const FT_Byte*> (m_bytes.data ()),
		   static_cast<FT_Long> (m_bytes.size ()), 0, &m_face
	       ) == 0) {
	    return true;
	}
	sLog.error ("CText: FT_New_Memory_Face failed for '", text.font, "', falling back to system font");
    } catch (const std::exception& error) {
	sLog.error ("CText: cannot read font '", text.font, "': ", error.what (), ", falling back to system font");
    }

    m_bytes.clear ();
    return false;
}

bool TextFont::loadSystemFont () {
    for (const auto* candidate : systemFonts) {
	if (!std::filesystem::exists (candidate)) {
	    continue;
	}
	if (FT_New_Face (m_library, candidate, 0, &m_face) == 0) {
	    return true;
	}
	sLog.error ("CText: FT_New_Face failed for ", candidate);
	return false;
    }
    sLog.error ("CText: no usable system font found");
    return false;
}

std::unique_ptr<TextFont> prepareTextFont (const Data::Model::Text& text, const Assets::AssetLocator& locator) {
    const auto& value = *text.text->value;
    if (value.getString ().empty () && !value.getScriptSource ()) {
	return nullptr;
    }

    auto font = std::unique_ptr<TextFont> (new TextFont ());
    if (FT_Init_FreeType (&font->m_library) != 0) {
	sLog.error ("CText: FT_Init_FreeType failed for object ", text.name);
	return nullptr;
    }
    if (!font->loadEmbeddedFont (text, locator) && !font->loadSystemFont ()) {
	return nullptr;
    }
    return font;
}
}
