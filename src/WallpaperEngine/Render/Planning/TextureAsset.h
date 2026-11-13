#pragma once
#include "WallpaperEngine/Assets/AssetLocator.h"
#include "WallpaperEngine/Data/Parsers/TextureParser.h"
#include <filesystem>
namespace WallpaperEngine::Render::Planning {
inline auto loadTextureAsset (const Assets::AssetLocator& locator, const std::string& filename) {
    auto contents = locator.texture (filename);
    auto stream = Data::Utils::BinaryReader (contents);
    return Data::Parsers::TextureParser::parse (stream, filename, [&locator] (const std::string& name) {
	return locator.readString (std::filesystem::path ("materials") / name);
    });
}
}
