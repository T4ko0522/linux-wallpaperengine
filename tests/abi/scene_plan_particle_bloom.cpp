#include "wallpaperengine/scene.h"

#include <array>
#include <cassert>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <string>
#include <string_view>
#include <vector>

#include <nlohmann/json.hpp>

namespace fs = std::filesystem;
using json = nlohmann::json;

namespace {
lwe_string slice (std::string_view value) { return { value.data (), value.size () }; }

json readJson (const fs::path& path) {
    std::ifstream stream (path);
    return json::parse (stream);
}

void write (const fs::path& path, const std::string& contents) {
    fs::create_directories (path.parent_path ());
    std::ofstream stream (path);
    stream.exceptions (std::ios::badbit | std::ios::failbit);
    stream << contents;
}

void writeJson (const fs::path& path, const json& contents) { write (path, contents.dump (2)); }

std::vector<json> createPlan (const fs::path& path, const lwe_plan_property* property = nullptr) {
    const auto directory = path.string ();
    const lwe_scene_plan_options options {
	.struct_size = sizeof (lwe_scene_plan_options),
	.abi_version = LWE_SCENE_PLAN_VERSION,
	.generation = 12,
	.project_directory = slice (directory),
	.assets_directory = slice (directory),
	.properties = property,
	.property_count = property ? 1u : 0u,
    };
    lwe_scene_plan* plan = nullptr;
    const auto status = lwe_scene_plan_create (&options, &plan);
    if (status != LWE_OK) {
	char message[1024];
	lwe_scene_error (message, sizeof (message));
	std::cerr << path << ": " << message << '\n';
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

void checkBlit (const json& variant) {
    assert (variant.at ("shader") == "blit");
    assert (variant.at ("roundtrip_required") == false);
    assert (variant.at ("vertex").get<std::string> ().find ("#version 330") != std::string::npos);
    assert (variant.at ("fragment").get<std::string> ().find ("texture (g_Texture0, v_TexCoord)") != std::string::npos);
}

void checkParticle (const json& variant, const char* shader, bool trail, bool spritesheet) {
    assert (variant.at ("shader") == shader);
    assert (variant.at ("roundtrip_required") == true);
    const auto source = variant.at ("vertex").get<std::string> ();
    assert (source.find ("#define THICKFORMAT 1\n") != std::string::npos);
    assert ((source.find ("#define TRAILRENDERER 1\n") != std::string::npos) == trail);
    assert ((source.find ("#define SPRITESHEET 1\n") != std::string::npos) == spritesheet);
}

void testParticles (const fs::path& root, const fs::path& directory) {
    fs::copy (root / "tests/abi/fixtures/particle", directory, fs::copy_options::recursive);
    fs::copy_file (
	root / "tests/rewrite/fixtures/authored-size/materials/rectangle.tex", directory / "materials/rectangle.tex"
    );
    fs::copy_file (directory / "shaders/particle.vert", directory / "shaders/genericropeparticle.vert");
    fs::copy_file (directory / "shaders/particle.frag", directory / "shaders/genericropeparticle.frag");

    auto scene = readJson (directory / "scene.json");
    auto& objects = scene.at ("objects");
    auto particle = objects.at (0);
    particle["particle"]["renderer"] = json::array ({ { { "name", "rope" } } });
    objects[0] = particle;
    writeJson (directory / "scene.json", scene);

    const auto plain = createPlan (directory);
    assert (plain.size () == 2);
    checkBlit (plain.at (0));
    checkParticle (plain.at (1), "genericropeparticle", false, false);

    particle["id"] = 2;
    particle["particle"]["renderer"][0]["name"] = "ropetrail";
    objects.push_back (particle);
    particle["id"] = 3;
    particle["particle"]["renderer"][0]["name"] = "spritetrail";
    objects.push_back (particle);
    writeJson (directory / "scene.json", scene);
    writeJson (
	directory / "materials/rectangle.tex-json",
	{ { "spritesheetsequences", json::array ({ { { "frames", 2 }, { "width", 4 }, { "height", 4 } } }) } }
    );

    const auto sheet = createPlan (directory);
    assert (sheet.size () == 4);
    checkParticle (sheet.at (1), "genericropeparticle", false, true);
    checkParticle (sheet.at (2), "genericropeparticle", true, true);
    checkParticle (sheet.at (3), "particle", true, true);
    assert (sheet.at (1).at ("pass_id") == plain.at (1).at ("pass_id"));
    auto material = readJson (directory / "materials/particle.json");
    material["passes"][0]["textures"][0] = "$mediaThumbnail";
    writeJson (directory / "materials/particle.json", material);
    const auto album = createPlan (directory);
    checkParticle (album.at (1), "genericropeparticle", false, true);
    checkParticle (album.at (2), "genericropeparticle", true, true);
}

void testBloom (const fs::path& root, const fs::path& directory) {
    fs::copy (root / "tests/rewrite/fixtures/authored-size", directory, fs::copy_options::recursive);
    auto project = readJson (directory / "project.json");
    project["general"]["properties"]["cameraBloom"] = { { "type", "bool" }, { "value", false } };
    writeJson (directory / "project.json", project);
    auto scene = readJson (directory / "scene.json");
    scene["general"]["bloom"] = { { "value", false }, { "user", "cameraBloom" } };
    writeJson (directory / "scene.json", scene);

    const auto disabled = createPlan (directory);
    assert (disabled.size () == 2);
    checkBlit (disabled.at (0));
    assert (disabled.at (1).at ("shader") == "rectangle");

    // The VFS supplies the bloom image and effect. Supply only the shader assets and effect materials.
    const std::array shaders { "genericimage2", "downsample_quarter_bloom", "downsample_eighth_blur_v", "blur_h_bloom",
			       "combine" };
    for (size_t i = 0; i < shaders.size (); ++i) {
	const std::string name = shaders[i];
	if (i != 0) {
	    writeJson (
		directory / "materials/util" / (name + ".json"),
		{ { "passes", json::array ({ { { "shader", name } } }) } }
	    );
	}
	fs::copy_file (directory / "shaders/rectangle.vert", directory / "shaders" / (name + ".vert"));
	write (
	    directory / "shaders" / (name + ".frag"),
	    "void main() { gl_FragColor = vec4(0." + std::to_string (i + 1) + "); }\n"
	);
    }

    const lwe_plan_property enable { slice ("cameraBloom"), slice ("true") };
    const auto enabled = createPlan (directory, &enable);
    assert (enabled.size () == 7);
    assert (enabled.at (0) == disabled.at (0));
    assert (enabled.at (1) == disabled.at (1));
    for (size_t i = 0; i < shaders.size (); ++i) {
	const auto& pass = enabled.at (i + 2);
	assert (pass.at ("shader") == shaders[i]);
	assert (pass.at ("roundtrip_required") == true);
	assert (
	    pass.at ("fragment").get<std::string> ().find ("vec4(0." + std::to_string (i + 1) + ")")
	    != std::string::npos
	);
    }
}
}

int main (int argc, char** argv) {
    assert (argc == 2);
    const fs::path root = argv[1];
    auto name = (fs::temp_directory_path () / "lwe-plan-particle-bloom-XXXXXX").string ();
    const auto* directory = mkdtemp (name.data ());
    assert (directory);
    struct Cleanup {
	fs::path path;
	~Cleanup () {
	    std::error_code error;
	    fs::remove_all (path, error);
	}
    } cleanup { directory };
    testParticles (root, cleanup.path / "particle");
    testBloom (root, cleanup.path / "bloom");
    std::cout << "CPU shader plan: particle rope, trail, spritesheet, blit and five bloom passes verified\n";
}
