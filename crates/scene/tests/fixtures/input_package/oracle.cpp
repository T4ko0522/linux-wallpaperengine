// Only run this legacy parser on the well-formed repository-authored fixture.
#include "WallpaperEngine/Data/Parsers/PackageParser.h"
#include "WallpaperEngine/Data/Assets/Package.h"
#include "WallpaperEngine/FileSystem/Adapters/Package.h"
#include <fstream>
#include <iomanip>
#include <iostream>
int main(int argc, char** argv) {
    if (argc != 2 && argc != 3) return 2;
    auto stream = std::make_shared<std::ifstream>(argv[1], std::ios::binary);
    auto package = WallpaperEngine::Data::Parsers::PackageParser::parse(stream);
    if (argc == 2) {
    std::cout << "base " << package->baseOffset << '\n';
    for (const auto& entry : package->files) {
        std::cout << entry->filename << ' ' << package->baseOffset + entry->offset << ' ' << entry->length << ' ';
        package->file->base().seekg(package->baseOffset + entry->offset);
        for (uint32_t i = 0; i < entry->length; ++i) {
            std::cout << std::hex << std::setfill('0') << std::setw(2)
                      << static_cast<unsigned>(static_cast<unsigned char>(package->file->next()));
        }
        std::cout << std::dec << '\n';
    }
    }
    WallpaperEngine::FileSystem::Adapters::PackageAdapter adapter(std::move(package));
    auto first = adapter.open("a");
    std::cout << "lookup a ";
    for (int c; (c = first->get()) != EOF;) {
        std::cout << std::hex << std::setfill('0') << std::setw(2) << c;
    }
    std::cout << '\n';
}
