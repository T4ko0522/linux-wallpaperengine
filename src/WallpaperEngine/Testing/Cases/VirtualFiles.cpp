#include "WallpaperEngine/FileSystem/Adapters/Virtual.h"
#include "WallpaperEngine/FileSystem/Container.h"
#include <catch2/catch_test_macros.hpp>

TEST_CASE ("Every read of a virtual file starts at its first byte", "[virtual-files]") {
    WallpaperEngine::FileSystem::Container assets;
    assets.getVFS ().add ("shaders/copy.frag", "shader contents");

    auto reader = assets.read ("shaders/copy.frag");
    REQUIRE (reader->get () == 's');
    REQUIRE (assets.readString ("shaders/copy.frag") == "shader contents");
    REQUIRE (reader->get () == 'h');
    REQUIRE (assets.readString ("shaders/copy.frag") == "shader contents");
}
