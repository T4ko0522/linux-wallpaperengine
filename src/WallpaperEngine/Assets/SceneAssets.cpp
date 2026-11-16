#include "SceneAssets.h"
#include "WallpaperEngine/Assets/BloomAssets.generated.h"
#include "WallpaperEngine/FileSystem/Adapters/Directory.h"
#include "WallpaperEngine/FileSystem/Adapters/MediaCover.h"
#include "WallpaperEngine/FileSystem/Adapters/Package.h"
#include "WallpaperEngine/Logging/Log.h"
using namespace WallpaperEngine::Assets;
using namespace WallpaperEngine::FileSystem;
AssetLocatorUniquePtr WallpaperEngine::Assets::createSceneAssets (
    const std::filesystem::path& path, const std::filesystem::path& assetsPath, Media::MediaSource& mediaSource,
    const lwe_scene_package_source* packages
) {
    auto container = std::make_unique<Container> ();

    container->registerAdapterFactory (std::make_unique<MediaCoverFactory> (mediaSource));
    container->mount ("$mediaThumbnail", "$mediaThumbnail");
    const auto mountPackage = [&] (uint32_t mount) {
	if ((packages->mount_mask & (1u << mount)) == 0) {
	    return false;
	}
	container->mountAdapter (std::make_shared<Adapters::HostPackageAdapter> (*packages, mount), "/");
	return true;
    };
    const auto mountRoot = [&] (const std::filesystem::path& root, uint32_t mount) {
	if (!packages) {
	    container->mount (root, "/");
	} else if (!mountPackage (mount)) {
	    container->mountAdapter (Adapters::DirectoryFactory {}.create (root), "/");
	}
    };
    mountRoot (path, LWE_SCENE_PACKAGE_PROJECT);

    for (const auto& [filename, mount] : {
	     std::pair { "scene.pkg", LWE_SCENE_PACKAGE_SCENE },
	     std::pair { "gifscene.pkg", LWE_SCENE_PACKAGE_GIFSCENE },
	 }) {
	try {
	    mountRoot (path / filename, mount);
	} catch (std::runtime_error&) { }
    }

    try {
	mountRoot (assetsPath, LWE_SCENE_PACKAGE_COMMON);
    } catch (std::runtime_error&) {
	sLog.exception ("Cannot find a valid assets folder, resolved to ", assetsPath);
    }

    // mount the current directory as root
    try {
	container->mount (std::filesystem::current_path (), "/");
    } catch (std::runtime_error&) { }

    auto& vfs = container->getVFS ();

    vfs.add ("effects/wpenginelinux/bloomeffect.json", BloomAssets::effect);
    vfs.add ("models/wpenginelinux.json", BloomAssets::model);
    vfs.add ("materials/wpenginelinux.json", BloomAssets::material);

    vfs.add (
	"shaders/commands/copy.frag",
	"uniform sampler2D g_Texture0;\n"
	"in vec2 v_TexCoord;\n"
	"void main () {\n"
	"out_FragColor = texture (g_Texture0, v_TexCoord);\n"
	"}"
    );
    vfs.add (
	"shaders/commands/copy.vert",
	"in vec3 a_Position;\n"
	"in vec2 a_TexCoord;\n"
	"out vec2 v_TexCoord;\n"
	"void main () {\n"
	"gl_Position = vec4 (a_Position, 1.0);\n"
	"v_TexCoord = a_TexCoord;\n"
	"}"
    );

    return std::make_unique<AssetLocator> (std::move (container));
}
