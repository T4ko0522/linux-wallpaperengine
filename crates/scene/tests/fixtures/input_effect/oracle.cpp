#include "WallpaperEngine/Data/Model/Effect.h"
#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Parsers/EffectParser.h"
#include "WallpaperEngine/Data/Parsers/MaterialParser.h"

#include <iostream>
#include <limits>

using namespace WallpaperEngine::Data::Model;
using namespace WallpaperEngine::Data::Parsers;

#include "oracle-parser.inc"

namespace {
// Explicit instantiation may name a private member. Call the parser without
// changing its declaration or invoking EffectParser's filesystem loader.
struct EffectParserAccess {
    using Signature = EffectUniquePtr (*) (const JSON&, const Project&);
    friend Signature effectParser (EffectParserAccess);
};
template <EffectParserAccess::Signature parse> struct ExposeEffectParser {
    friend EffectParserAccess::Signature effectParser (EffectParserAccess) { return parse; }
};
template struct ExposeEffectParser<&EffectParser::parse>;

JSON metadata (const Effect& effect) {
    JSON passes = JSON::array ();
    for (const auto& pass : effect.passes) {
        JSON binds = JSON::object ();
        for (const auto& [index, name] : pass->binds) {
            binds[std::to_string (index)] = name;
        }
        JSON command = nullptr;
        if (pass->command) {
            switch (*pass->command) {
            case Command_Copy: command = "copy"; break;
            case Command_Swap: command = "swap"; break;
            default: throw std::logic_error ("Unexpected effect command enum");
            }
        }
        passes.push_back ({
            { "material", pass->material ? JSON ((*pass->material)->filename) : JSON (nullptr) },
            { "bind", binds },
            { "command", command },
            { "source", pass->source ? JSON (*pass->source) : JSON (nullptr) },
            { "target", pass->target ? JSON (*pass->target) : JSON (nullptr) },
        });
    }

    JSON fbos = JSON::array ();
    for (const auto& fbo : effect.fbos) {
        fbos.push_back ({
            { "name", fbo->name }, { "format", fbo->format },
            { "scale", fbo->scale }, { "unique", fbo->unique },
        });
        if (fbo->fit) {
            fbos.back ()["fit"] = *fbo->fit;
        }
        if (fbo->extent) {
            const auto [width, height] = *fbo->extent;
            fbos.back ()["width"] = width;
            fbos.back ()["height"] = height;
        }
    }

    return {
        { "name", effect.name },
        { "description", effect.description },
        { "group", effect.group },
        { "preview", effect.preview },
        { "dependencies", effect.dependencies },
        { "passes", passes },
        { "fbos", fbos },
    };
}
} // namespace

MaterialUniquePtr MaterialParser::load (const Project&, const std::string& filename) {
    // Record the filename argument at the filesystem boundary.
    return std::make_unique<Material> (Material { .filename = filename, .passes = {} });
}

int main () {
    sLog.addError (&std::cerr);
    JSON input;
    std::cin >> input;
    const Project project {};
    EffectUniquePtr effect;
    try {
        effect = effectParser (EffectParserAccess {}) (input, project);
    } catch (const std::exception& error) {
        std::cerr << error.what () << '\n';
        std::cout << R"("rejected")";
        return 0;
    }
    std::cout << metadata (*effect).dump ();
}
