#include "WallpaperEngine/Data/Parsers/PuppetParser.h"
#include "WallpaperEngine/Render/Objects/PuppetAnimation.h"

#include <fstream>
#include <iostream>
#include <iterator>
#include <limits>
#include <nlohmann/json.hpp>

using WallpaperEngine::Data::Parsers::parsePuppet;
using WallpaperEngine::Render::Objects::PuppetLayer;
using WallpaperEngine::Render::Objects::skinPuppet;
using nlohmann::json;

namespace {
float scalar (const json& value) {
    if (value == "nan") {
        return std::numeric_limits<float>::quiet_NaN ();
    }
    if (value == "inf") {
        return std::numeric_limits<float>::infinity ();
    }
    return value.get<float> ();
}
} // namespace

int main () {
    json input;
    std::cin >> input;
    const auto path = input.at ("mdl").get<std::string> ();
    std::ifstream file (path, std::ios::binary);
    if (!file) {
        return 2;
    }
    const std::string bytes ((std::istreambuf_iterator<char> (file)), std::istreambuf_iterator<char> ());
    const auto model = parsePuppet (bytes);

    std::vector<PuppetLayer> layers;
    for (const auto& layer : input.at ("layers")) {
        layers.push_back ({
            .animationId = layer.at ("animation_id").get<uint32_t> (),
            .rate = scalar (layer.at ("rate")),
            .blend = scalar (layer.at ("blend")),
            .visible = layer.at ("visible").get<bool> (),
            .additive = layer.at ("additive").get<bool> (),
        });
    }

    std::vector<glm::vec3> positions;
    skinPuppet (model, layers, scalar (input.at ("time")), positions);
    auto vertices = json::array ();
    for (const auto& value : positions) {
        vertices.push_back ({ value.x, value.y, value.z });
    }
    std::cout << vertices.dump ();
}
