#pragma once

#include <cstdint>
#include <memory>
#include <string>
#include <string_view>
#include <vector>

struct FT_LibraryRec_;
struct FT_FaceRec_;

namespace WallpaperEngine::Assets {
class AssetLocator;
}

namespace WallpaperEngine::Data::Model {
class Text;
}

namespace WallpaperEngine::Render::Planning {

// A memory face borrows font bytes. Keep both at a stable address while the face is in use.
class TextFont {
public:
    ~TextFont ();
    TextFont (const TextFont&) = delete;
    TextFont& operator= (const TextFont&) = delete;

    [[nodiscard]] FT_FaceRec_* face () const { return m_face; }

private:
    TextFont () = default;
    bool loadEmbeddedFont (const Data::Model::Text& text, const Assets::AssetLocator& locator);
    bool loadSystemFont (const Data::Model::Text& text);

    friend std::unique_ptr<TextFont> prepareTextFont (const Data::Model::Text&, const Assets::AssetLocator&);

    FT_LibraryRec_* m_library = nullptr;
    FT_FaceRec_* m_face = nullptr;
    std::string m_bytes;
};

[[nodiscard]] bool needsTextFont (const Data::Model::Text& text);
[[nodiscard]] std::vector<uint32_t> textCodepoints (std::string_view text);

// Empty static text and text without a usable font do not reach shader setup.
[[nodiscard]] std::unique_ptr<TextFont>
prepareTextFont (const Data::Model::Text& text, const Assets::AssetLocator& locator);

}
