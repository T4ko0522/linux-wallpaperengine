#pragma once

#include "WallpaperEngine/Data/Model/Puppet.h"

#include <string_view>

namespace WallpaperEngine::Data::Parsers {
/** Reads an MDLV mesh and the supported skeleton and animation sections. */
[[nodiscard]] Model::PuppetModel parsePuppet (std::string_view data);
}
