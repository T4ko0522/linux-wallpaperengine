#include "WallpaperEngine/Data/Parsers/PuppetParser.h"
#include <nlohmann/json.hpp>
#include <fstream>
#include <iostream>
#include <iterator>
#include <stdexcept>
#include <string>

using nlohmann::json;
using WallpaperEngine::Data::Parsers::parsePuppet;

static json matrix(const glm::mat4& m) {
    auto out = json::array();
    for (int c = 0; c < 4; ++c)
        for (int r = 0; r < 4; ++r)
            out.push_back(m[c][r]);
    return out;
}
static json vec3(const glm::vec3& v) { return json::array({v.x, v.y, v.z}); }
static json vec4(const glm::vec4& v) { return json::array({v.x, v.y, v.z, v.w}); }
int main(int argc, char** argv) {
    if (argc != 2) return 2;
    std::ifstream f(argv[1], std::ios::binary);
    if (!f) return 2;
    std::string bytes((std::istreambuf_iterator<char>(f)), {});
    try {
        auto model = parsePuppet(bytes);
        json out = {{"vertices", json::array()}, {"indices", model.indices}, {"bones", json::array()}, {"clips", json::array()}};
        for (const auto& v : model.vertices)
            out["vertices"].push_back({{"position", vec3(v.position)}, {"uv", json::array({v.uv.x, v.uv.y})},
                                       {"bones", json::array({v.bones.x, v.bones.y, v.bones.z, v.bones.w})}, {"weights", vec4(v.weights)}});
        for (const auto& b : model.bones)
            out["bones"].push_back({{"parent", b.parent}, {"bind_local", matrix(b.bindLocal)}, {"inverse_bind_world", matrix(b.inverseBindWorld)}});
        for (const auto& clip : model.clips) {
            json c = {{"id", clip.id}, {"fps", clip.fps}, {"loop", clip.loop}, {"tracks", json::array()}};
            for (const auto& track : clip.tracks) {
                auto frames = json::array();
                for (const auto& frame : track)
                    frames.push_back({{"position", vec3(frame.position)}, {"rotation", vec3(frame.rotation)}, {"scale", vec3(frame.scale)}});
                c["tracks"].push_back(frames);
            }
            out["clips"].push_back(c);
        }
        std::cout << out.dump(2) << '\n';
    } catch (const std::runtime_error& e) {
        std::cerr << e.what() << '\n';
        return 1;
    }
}
