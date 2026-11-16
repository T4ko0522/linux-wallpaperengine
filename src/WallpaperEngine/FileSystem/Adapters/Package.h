#pragma once

#include <filesystem>
#include <optional>
#include <utility>

#include "Types.h"
#include "WallpaperEngine/Data/Assets/Package.h"
#include "WallpaperEngine/Data/Assets/Types.h"
#include "wallpaperengine/scene.h"

namespace WallpaperEngine::FileSystem::Adapters {
using namespace WallpaperEngine::Data::Assets;

struct PackageFactory final : Factory {
    PackageFactory () = default;

    [[nodiscard]] bool handlesMountpoint (const std::filesystem::path& path) const override;
    [[nodiscard]] AdapterSharedPtr create (const std::filesystem::path& path) const override;
};

struct PackageAdapter final : Adapter {
    explicit PackageAdapter (PackageUniquePtr package) : package (std::move (package)) { };

    [[nodiscard]] ReadStreamSharedPtr open (const std::filesystem::path& path) const override;
    [[nodiscard]] bool exists (const std::filesystem::path& path) const override;
    [[nodiscard]] std::filesystem::path physicalPath (const std::filesystem::path& path) const override;

    PackageUniquePtr package;
};

class HostPackageAdapter final : public Adapter {
public:
    HostPackageAdapter (const lwe_scene_package_source& source, uint32_t mount) :
	m_source (source), m_mount (mount) { }

    [[nodiscard]] ReadStreamSharedPtr open (const std::filesystem::path& path) const override;
    [[nodiscard]] bool exists (const std::filesystem::path& path) const override;
    [[nodiscard]] std::filesystem::path physicalPath (const std::filesystem::path& path) const override;

private:
    [[nodiscard]] std::optional<lwe_scene_package_entry> lookup (const std::filesystem::path& path) const;

    lwe_scene_package_source m_source;
    uint32_t m_mount;
};
}
