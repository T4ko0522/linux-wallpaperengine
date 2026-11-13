#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Parsers/MaterialParser.h"
#include "WallpaperEngine/Data/Parsers/ShaderConstantParser.h"
#include "WallpaperEngine/Data/Parsers/TextureParser.h"

#include <iostream>

using namespace WallpaperEngine::Data::Model;
using namespace WallpaperEngine::Data::Parsers;

#include "oracle-parser.inc"

namespace {
JSON setting (const UserSetting& s) {
    auto& value = *s.value;
    JSON data;
    switch (value.getType ()) {
    case DynamicValue::Null: data = nullptr; break;
    case DynamicValue::Boolean: data = value.getBool (); break;
    case DynamicValue::Int: data = value.getInt (); break;
    case DynamicValue::Float: data = value.getFloat (); break;
    case DynamicValue::String: data = value.getString (); break;
    case DynamicValue::Vec2: {
        auto v = value.getVec2 ();
        data = { v.x, v.y };
        break;
    }
    case DynamicValue::Vec3: {
        auto v = value.getVec3 ();
        data = { v.x, v.y, v.z };
        break;
    }
    case DynamicValue::Vec4: {
        auto v = value.getVec4 ();
        data = { v.x, v.y, v.z, v.w };
        break;
    }
    }

    JSON properties = JSON::object ();
    for (const auto& [key, property] : value.getProperties ()) {
        properties[key] = setting (*property);
    }
    return {
        { "type", value.getType () },
        { "value", data },
        { "script", value.getScriptSource () ? JSON (*value.getScriptSource ()) : JSON (nullptr) },
        { "properties", properties },
        { "condition", s.condition ? JSON { { "name", s.condition->name }, { "condition", s.condition->condition } }
                                   : JSON (nullptr) },
    };
}

JSON textures (const TextureMap& map) {
    JSON result = JSON::object ();
    for (const auto& [index, name] : map) {
        result[std::to_string (index)] = name;
    }
    return result;
}

JSON metadata (const Material& material) {
    JSON passes = JSON::array ();
    for (const auto& pass : material.passes) {
        JSON constants = JSON::object ();
        for (const auto& [key, constant] : pass->constants) {
            constants[key] = setting (*constant);
        }
        passes.push_back ({
            { "blending", pass->blending },
            { "cullmode", pass->cullmode },
            { "depthtest", pass->depthtest },
            { "depthwrite", pass->depthwrite },
            { "shader", pass->shader },
            { "textures", textures (pass->textures) },
            { "usertextures", textures (pass->usertextures) },
            { "combos", pass->combos },
            { "constantshadervalues", constants },
        });
    }
    return { { "passes", passes } };
}
} // namespace

int main () {
    sLog.addError (&std::cerr);
    JSON input;
    std::cin >> input;
    const Project project {};
    MaterialUniquePtr material;
    try {
        material = MaterialParser::parse (input, "caller-supplied.json", project);
    } catch (const std::exception& error) {
        std::cerr << error.what () << '\n';
        std::cout << R"("rejected")";
        return 0;
    }
    std::cout << metadata (*material).dump ();
}
