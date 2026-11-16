#include "wallpaperengine/scene.h"

#include <cassert>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

namespace fs = std::filesystem;
using json = nlohmann::json;

namespace {
std::vector<json> createPlan (const fs::path& directory) {
    const auto path = directory.string ();
    const lwe_scene_plan_options options {
	.struct_size = sizeof (lwe_scene_plan_options),
	.abi_version = LWE_SCENE_PLAN_VERSION,
	.project_directory = { path.data (), path.size () },
	.assets_directory = { path.data (), path.size () },
    };
    lwe_scene_plan* plan = nullptr;
    const auto status = lwe_scene_plan_create (&options, &plan);
    if (status != LWE_OK) {
	char message[1024];
	lwe_scene_error (message, sizeof (message));
	std::cerr << message << '\n';
    }
    assert (status == LWE_OK);

    uint32_t count = 0;
    assert (lwe_scene_plan_count (plan, &count) == LWE_OK);
    std::vector<json> variants;
    for (uint32_t i = 0; i < count; ++i) {
	size_t required = 0;
	assert (lwe_scene_plan_copy_variant (plan, i, nullptr, 0, &required) == LWE_OK);
	std::string buffer (required, '\0');
	assert (lwe_scene_plan_copy_variant (plan, i, buffer.data (), buffer.size (), &required) == LWE_OK);
	variants.push_back (json::parse (buffer.c_str ()));
    }
    assert (lwe_scene_plan_destroy (&plan) == LWE_OK);
    return variants;
}

void writeScene (const fs::path& path, const json& scene) {
    std::ofstream stream (path);
    stream.exceptions (std::ios::badbit | std::ios::failbit);
    stream << scene.dump (2);
}
}

int main (int argc, char** argv) {
    assert (argc == 2);
    auto name = (fs::temp_directory_path () / "lwe-plan-text-XXXXXX").string ();
    const auto* directory = mkdtemp (name.data ());
    assert (directory);
    struct Cleanup {
	fs::path path;
	~Cleanup () {
	    std::error_code error;
	    fs::remove_all (path, error);
	}
    } cleanup { directory };

    // Keep the unavailable-font cases independent of the host's installed fonts.
    const auto fontConfig = cleanup.path / "fonts.conf";
    {
	std::ofstream config (fontConfig);
	config.exceptions (std::ios::badbit | std::ios::failbit);
	config << "<?xml version=\"1.0\"?><fontconfig/>";
    }
    assert (unsetenv ("FONTCONFIG_SYSROOT") == 0);
    assert (setenv ("FONTCONFIG_FILE", fontConfig.c_str (), 1) == 0);
    assert (setenv ("FONTCONFIG_PATH", cleanup.path.c_str (), 1) == 0);

    const auto project = cleanup.path / "project";
    fs::copy (fs::path (argv[1]) / "tests/rewrite/fixtures/parented-text", project, fs::copy_options::recursive);
    const auto scenePath = project / "scene.json";
    auto scene = [&] {
	std::ifstream stream (scenePath);
	return json::parse (stream);
    }();
    auto& objects = scene.at ("objects");
    objects.erase (2);
    auto& glyph = objects.at (1);
    writeScene (scenePath, scene);

    const auto nonempty = createPlan (project);
    assert (nonempty.size () == 2);
    assert (nonempty[0].at ("shader") == "blit");
    assert (nonempty[1].at ("shader") == "text");
    assert (nonempty[1].at ("roundtrip_required") == false);
    assert (nonempty[1].at ("vertex").get<std::string> ().find ("uniform mat4 uMVP;") != std::string::npos);

    glyph["text"] = "";
    writeScene (scenePath, scene);
    const auto empty = createPlan (project);
    assert (empty.size () == 1);
    assert (empty.front () == nonempty.front ());

    glyph["text"] = { { "value", "" }, { "script", "export function update() { return 'F'; }" } };
    writeScene (scenePath, scene);
    assert (createPlan (project) == nonempty);

    glyph["font"] = "materials/fonts/does-not-exist.ttf";
    writeScene (scenePath, scene);
    const auto missing = createPlan (project);

    // An unavailable embedded font uses the same system fallback as a systemfont_* reference.
    glyph["font"] = "systemfont_fixture";
    writeScene (scenePath, scene);
    assert (createPlan (project) == missing);
    assert (missing == empty);

    std::cout << "CPU shader plan: static, scripted and unavailable-font text verified\n";
}
