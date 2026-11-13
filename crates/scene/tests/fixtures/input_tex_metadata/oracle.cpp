#include "WallpaperEngine/Data/Parsers/TextureParser.h"

#include <cmath>
#include <iostream>
#include <iterator>

using namespace WallpaperEngine::Data::Parsers;

#include "oracle-parser.inc"

namespace {
struct MetadataParserAccess {
    using Signature = void (*) (Texture&, const std::string&, std::function<std::string (const std::string&)>);
    friend Signature metadataParser (MetadataParserAccess);
};
template <MetadataParserAccess::Signature parse> struct ExposeMetadataParser {
    friend MetadataParserAccess::Signature metadataParser (MetadataParserAccess) { return parse; }
};
template struct ExposeMetadataParser<&TextureParser::parseSpritesheetMetadata>;

JSON fields (const Texture& texture) {
    return {
        { "columns", texture.spritesheetCols },
        { "rows", texture.spritesheetRows },
        { "frames", texture.spritesheetFrames },
        { "duration", texture.spritesheetDuration },
    };
}
} // namespace

int main (int argc, char** argv) {
    if (argc != 3) {
        return 2;
    }
    // Use unrelated, nonzero values to observe the no-update branch.
    Texture texture;
    texture.width = static_cast<uint32_t> (std::stoull (argv[1]));
    texture.height = static_cast<uint32_t> (std::stoull (argv[2]));
    texture.spritesheetCols = 4294967295u;
    texture.spritesheetRows = 4294967295u;
    texture.spritesheetFrames = 4294967295u;
    texture.spritesheetDuration = 512.25f;
    const auto initial = fields (texture);
    const std::string fixture ((std::istreambuf_iterator<char> (std::cin)), std::istreambuf_iterator<char> ());
    std::vector<std::string> requested;
    metadataParser (MetadataParserAccess {}) (
        texture, "materials/fixture",
        [&] (const std::string& filename) {
            requested.push_back (filename);
            return fixture;
        }
    );
    if (requested != std::vector<std::string> { "materials/fixture.tex-json" }) {
        std::cerr << "Unexpected metadata loader request";
        return 3;
    }

    const auto result = fields (texture);
    if (result == initial) {
        std::cout << "null";
        return 0;
    }
    for (auto it = result.begin (); it != result.end (); ++it) {
        if (it.value () == initial[it.key ()]) {
            std::cerr << "Incomplete metadata update";
            return 4;
        }
    }
    std::cout << result.dump ();
}
