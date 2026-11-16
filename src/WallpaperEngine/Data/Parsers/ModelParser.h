#pragma once

#include "WallpaperEngine/Data/JSON.h"
#include "WallpaperEngine/Data/Model/Types.h"
#include <cstdint>
#include <optional>

namespace WallpaperEngine::Data::Parsers {
using JSON = WallpaperEngine::Data::JSON::JSON;
using namespace WallpaperEngine::Data::Model;

struct ImportedImageModel {
    uint32_t slot;
    std::string filename;
    std::string material;
    std::optional<std::string> puppet;
    std::optional<int32_t> width;
    std::optional<int32_t> height;
    glm::vec2 cropoffset;
    uint32_t flags;
};

class ModelParser {
public:
    static ModelUniquePtr load (const Project& project, const std::string& filename);
    static ModelUniquePtr parse (const JSON& file, const Project& project, const std::string& filename);
    static ModelUniquePtr import (const ImportedImageModel& model, const Project& project, const std::string& filename);
};
} // namespace WallpaperEngine::Data::Parsers
