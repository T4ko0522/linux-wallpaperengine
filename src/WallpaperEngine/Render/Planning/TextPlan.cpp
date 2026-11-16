#include "TextPlan.h"

#include <algorithm>
#include <limits>
#include <string_view>

#include <fontconfig/fontconfig.h>
#include <ft2build.h>
#include FT_FREETYPE_H

#include "WallpaperEngine/Assets/AssetLocator.h"
#include "WallpaperEngine/Data/Model/Object.h"
#include "WallpaperEngine/Logging/Log.h"

namespace WallpaperEngine::Render::Planning {
namespace {
    constexpr std::string_view systemFontPrefix = "systemfont_";

    const char* systemFamily (const std::string& font) {
	if (!font.starts_with (systemFontPrefix) || font.size () == systemFontPrefix.size ()) {
	    return "sans-serif";
	}
	if (font == "systemfont_comicsans") {
	    return "Comic Sans MS";
	}
	return font.c_str () + systemFontPrefix.size ();
    }
}

std::vector<uint32_t> textCodepoints (std::string_view text) {
    std::vector<uint32_t> codepoints;
    while (!text.empty ()) {
	FcChar32 codepoint = 0;
	const auto available = static_cast<int> (std::min (text.size (), size_t { 4 }));
	const auto consumed = FcUtf8ToUcs4 (reinterpret_cast<const FcChar8*> (text.data ()), &codepoint, available);
	if (consumed <= 0) {
	    codepoints.push_back (0xfffd);
	    text.remove_prefix (1);
	} else {
	    codepoints.push_back (codepoint);
	    text.remove_prefix (static_cast<size_t> (consumed));
	}
    }
    return codepoints;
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
    if (text.font.empty () || text.font.starts_with (systemFontPrefix)) {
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

bool TextFont::loadSystemFont (const Data::Model::Text& text) {
    const auto* family = systemFamily (text.font);
    const std::unique_ptr<FcPattern, decltype (&FcPatternDestroy)> request (FcPatternCreate (), FcPatternDestroy);
    const std::unique_ptr<FcCharSet, decltype (&FcCharSetDestroy)> characters (FcCharSetCreate (), FcCharSetDestroy);
    if (!characters) {
	return false;
    }
    for (auto codepoint : textCodepoints (text.text->value->getString ())) {
	if (codepoint >= 0x20 && codepoint != 0x7f && !FcCharSetAddChar (characters.get (), codepoint)) {
	    return false;
	}
    }
    if (!request
	|| !FcPatternAddString (request.get (), FC_FAMILY, reinterpret_cast<const FcChar8*> (family))
	|| !FcPatternAddBool (request.get (), FC_SCALABLE, FcTrue)
	|| !FcPatternAddCharSet (request.get (), FC_CHARSET, characters.get ())
	|| !FcConfigSubstitute (nullptr, request.get (), FcMatchPattern)) {
	sLog.error ("CText: could not create system font request for '", family, "'");
	return false;
    }
    FcDefaultSubstitute (request.get ());

    FcResult result {};
    const std::unique_ptr<FcPattern, decltype (&FcPatternDestroy)> match (
	FcFontMatch (nullptr, request.get (), &result), FcPatternDestroy
    );
    FcChar8* file = nullptr;
    int index = 0;
    if (!match || FcPatternGetString (match.get (), FC_FILE, 0, &file) != FcResultMatch
	|| FcPatternGetInteger (match.get (), FC_INDEX, 0, &index) != FcResultMatch) {
	sLog.error ("CText: no usable system font found for '", family, "'");
	return false;
    }
    const auto* path = reinterpret_cast<const char*> (file);
    if (FT_New_Face (m_library, path, index, &m_face) != 0) {
	sLog.error ("CText: FT_New_Face failed for ", path, " at index ", index);
	return false;
    }
    return true;
}

bool needsTextFont (const Data::Model::Text& text) {
    const auto& value = *text.text->value;
    return !value.getString ().empty () || value.getScriptSource ().has_value ();
}

std::unique_ptr<TextFont> prepareTextFont (const Data::Model::Text& text, const Assets::AssetLocator& locator) {
    if (!needsTextFont (text)) {
	return nullptr;
    }

    auto font = std::unique_ptr<TextFont> (new TextFont ());
    if (FT_Init_FreeType (&font->m_library) != 0) {
	sLog.error ("CText: FT_Init_FreeType failed for object ", text.name);
	return nullptr;
    }
    if (!font->loadEmbeddedFont (text, locator) && !font->loadSystemFont (text)) {
	return nullptr;
    }
    return font;
}
}
