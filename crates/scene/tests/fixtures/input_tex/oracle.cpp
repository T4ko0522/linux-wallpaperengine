// Compare TEX container output using the current C++ parser in isolation.
#include <filesystem>
#include <fstream>
#include <iostream>
#include <memory>

#include <nlohmann/json.hpp>

#include "WallpaperEngine/Data/Parsers/TextureParser.h"

using WallpaperEngine::Data::Assets::Mipmap;
using WallpaperEngine::Data::Assets::Texture;
using WallpaperEngine::Data::Parsers::TextureParser;
using WallpaperEngine::Data::Utils::BinaryReader;
using nlohmann::json;

namespace {
std::string hexBytes (const Mipmap& mip) {
    const char hex[] = "0123456789abcdef";
    std::string result;
    result.reserve (2 * mip.uncompressedSize);
    for (int i = 0; i < mip.uncompressedSize; ++i) {
        const auto byte = static_cast<unsigned char> (mip.uncompressedData[i]);
        result.push_back (hex[byte >> 4]);
        result.push_back (hex[byte & 15]);
    }
    return result;
}

json describeAnimation (const Texture& texture) {
    if (!texture.isAnimated ()) {
        return nullptr;
    }
    auto frames = json::array ();
    for (const auto& frame : texture.frames) {
        frames.push_back ({
            { "frame_number", frame->frameNumber },
            { "frametime", frame->frametime },
            { "x", frame->x },
            { "y", frame->y },
            { "width1", frame->width1 },
            { "width2", frame->width2 },
            { "height1", frame->height1 },
            { "height2", frame->height2 },
        });
    }
    return {
        { "version", static_cast<int> (texture.animatedVersion) },
        { "gif_width", texture.gifWidth },
        { "gif_height", texture.gifHeight },
        { "frames", std::move (frames) },
        { "spritesheet",
          {
              { "cols", texture.spritesheetCols },
              { "rows", texture.spritesheetRows },
              { "frames", texture.spritesheetFrames },
              { "duration", texture.spritesheetDuration },
          } },
    };
}

json describe (const Texture& texture) {
    auto images = json::array ();
    for (uint32_t index = 0; index < texture.imageCount; ++index) {
        auto mipmaps = json::array ();
        for (const auto& mip : texture.images.at (index)) {
            mipmaps.push_back ({
                { "width", mip->width },
                { "height", mip->height },
                { "compression", mip->compression },
                { "stored_size", mip->compressedSize },
                { "json", mip->json },
                { "data_hex", hexBytes (*mip) },
            });
        }
        images.push_back (std::move (mipmaps));
    }
    return {
        { "container", static_cast<int> (texture.containerVersion) },
        { "format", static_cast<uint32_t> (texture.format) },
        { "flags", texture.flags },
        { "width", texture.width },
        { "height", texture.height },
        { "texture_width", texture.textureWidth },
        { "texture_height", texture.textureHeight },
        { "fif", static_cast<int> (texture.freeImageFormat) },
        { "is_video_mp4", texture.isVideoMp4 },
        { "images", std::move (images) },
        { "animation", describeAnimation (texture) },
    };
}
} // namespace

int main (int argc, char** argv) {
    if (argc < 2) {
        std::cerr << "usage: oracle fixture.tex [fixture.tex ...]\n";
        return 1;
    }
    auto result = json::object ();
    for (int i = 1; i < argc; ++i) {
        try {
            auto file = std::make_shared<std::ifstream> ();
            file->exceptions (std::ios::failbit | std::ios::badbit);
            file->open (argv[i], std::ios::binary);
            auto texture = TextureParser::parse (BinaryReader (file));
            if (file->peek () != std::char_traits<char>::eof ()) {
                throw std::runtime_error ("unexpected bytes after the fixture");
            }
            const auto name = std::filesystem::path (argv[i]).filename ().string ();
            if (result.contains (name)) {
                throw std::runtime_error ("duplicate fixture name");
            }
            result[name] = describe (*texture);
        } catch (const std::exception& error) {
            std::cerr << argv[i] << ": " << error.what () << '\n';
            return 1;
        }
    }
    std::cout << result.dump (2) << '\n';
}
