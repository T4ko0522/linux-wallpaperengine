#include "wallpaperengine/scene.h"
#include "WallpaperEngine/Assets/SceneAssets.h"
#include "WallpaperEngine/Data/Parsers/ProjectParser.h"
#include "WallpaperEngine/Media/MediaSource.h"
#include "WallpaperEngine/Render/Planning/BloomPlan.h"

#include <array>
#include <bit>
#include <cassert>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <string>
#include <string_view>
#include <utility>
#include <vector>
#include <span>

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

std::vector<json> createPlan (
    const fs::path& path, const lwe_plan_property* property = nullptr, std::span<const uint8_t> packet = {}
) {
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
    const auto status = packet.empty () ? lwe_scene_plan_create (&options, &plan)
	: lwe_scene_plan_create_with_meshes_v1 (&options, packet.data (), packet.size (), &plan);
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

void checkChildParticleSheet (const fs::path& directory, json scene) {
    auto& particle = scene["objects"][0]["particle"];
    writeJson (directory / "child.json", particle);
    particle["children"] = json::array ({
	{ { "name", "child.json" }, { "type", "unknown" } },
	{ { "name", "child.json" }, { "type", "eventspawn" } },
    });
    writeJson (directory / "scene.json", scene);
    // LWMP v2: authored object 1, followed by a child sheet for authored index 1.
    std::vector<uint8_t> packet { 'L', 'W', 'M', 'P', 2, 0, 4, 0 };
    for (const uint32_t word : { 76u, 0u, 12u, 0u, 0u, 1u, 1u, 0u, 0u,
				 1u, 0u, 1u, 1u, 2u, 1u, 2u, 0x3f800000u }) {
	for (unsigned shift = 0; shift < 32; shift += 8) {
	    packet.push_back (static_cast<uint8_t> (word >> shift));
	}
    }
    const auto variants = createPlan (directory, nullptr, packet);
    assert (variants.size () == 3);
    checkParticle (variants[1], "genericropeparticle", false, false);
    checkParticle (variants[2], "genericropeparticle", false, true);
    assert (variants[2].at ("pass_id") == "object/1/child/1/particle");

    const auto path = directory.string ();
    const lwe_scene_plan_options options {
	.struct_size = sizeof (lwe_scene_plan_options),
	.abi_version = LWE_SCENE_PLAN_VERSION,
	.generation = 12,
	.project_directory = slice (path),
	.assets_directory = slice (path),
    };
    packet[56] = 0; // This authored slot has an unsupported child kind.
    lwe_scene_plan* plan = nullptr;
    assert (lwe_scene_plan_create_with_meshes_v1 (&options, packet.data (), packet.size (), &plan) == LWE_FAILED);
    assert (plan == nullptr);
    char message[1024];
    lwe_scene_error (message, sizeof message);
    assert (std::string_view (message).find ("missing child") != std::string_view::npos);
}

void checkImportedImageModel (const fs::path& directory) {
    const auto modelPath = directory / "models/rectangle.json";
    const auto absentPath = directory / "models/unread.json";
    const auto model = readJson (modelPath);
    const std::string filename = "models/rectangle.json";
    const std::string material = model.at ("material");
    const auto bytes = static_cast<uint32_t> (84 + filename.size () + material.size ());
    std::vector<uint8_t> packet { 'L', 'W', 'M', 'P', 2, 0, 8, 0 };
    for (const uint32_t word : {
	     bytes, 0u, 12u, 0u, 0u, 1u, 1u, 0u, 0u, 1u,
	     0u, 96u, 24u, 16u, std::bit_cast<uint32_t> (8.0f), 0u,
	     static_cast<uint32_t> (filename.size ()), static_cast<uint32_t> (material.size ()), 0u,
	 }) {
	for (unsigned shift = 0; shift < 32; shift += 8) {
	    packet.push_back (static_cast<uint8_t> (word >> shift));
	}
    }
    packet.insert (packet.end (), filename.begin (), filename.end ());
    packet.insert (packet.end (), material.begin (), material.end ());
    assert (packet.size () == bytes);
    fs::rename (modelPath, absentPath);
    const auto plan = createPlan (directory, nullptr, packet);
    assert (plan.size () == 2);
    assert (plan[1].at ("shader") == "rectangle");
    fs::rename (absentPath, modelPath);

    const auto path = directory.string ();
    const lwe_scene_plan_options options {
	.struct_size = sizeof (lwe_scene_plan_options),
	.abi_version = LWE_SCENE_PLAN_VERSION,
	.generation = 12,
	.project_directory = slice (path),
	.assets_directory = slice (path),
    };
    auto legacyPacket = packet;
    legacyPacket.resize (44); // Preserve the scene order and omit the imported Model section.
    legacyPacket[6] = 0;
    legacyPacket[8] = 44;
    fs::rename (modelPath, absentPath);
    lwe_scene_plan* rejected = nullptr;
    assert (lwe_scene_plan_create_with_meshes_v1 (
	&options, legacyPacket.data (), legacyPacket.size (), &rejected
    ) == LWE_FAILED);
    assert (rejected == nullptr);
    fs::rename (absentPath, modelPath);

    packet[84] = 'n';
    assert (lwe_scene_plan_create_with_meshes_v1 (&options, packet.data (), packet.size (), &rejected) == LWE_FAILED);
    assert (rejected == nullptr);
    char message[1024];
    lwe_scene_error (message, sizeof message);
    assert (std::string_view (message).find ("differs from authored model") != std::string_view::npos);
}

void checkFileBackedTextureFormat (const fs::path& directory) {
    const auto texture = directory / "materials/rectangle.tex";
    const auto moved = directory / "materials/rectangle.unavailable";
    const std::string name = "rectangle";
    std::vector<uint8_t> packet { 'L', 'W', 'M', 'P', 18, 0, 0, 8 };
    const auto word = [&] (uint32_t value) {
	for (unsigned shift = 0; shift < 32; shift += 8) {
	    packet.push_back (static_cast<uint8_t> (value >> shift));
	}
    };
    word (static_cast<uint32_t> (56 + name.size ()));
    for (const uint32_t value : { 0u, 12u, 0u, 0u, 1u, 1u, 0u, 0u, 1u }) {
	word (value);
    }
    word (static_cast<uint32_t> (name.size ()));
    packet.insert (packet.end (), name.begin (), name.end ());
    word (UINT32_MAX); // TEX header format Unknown.
    fs::rename (texture, moved);
    const auto plan = createPlan (directory, nullptr, packet);
    fs::rename (moved, texture);
    assert (plan.size () == 2);
    assert (plan[1].at ("shader") == "rectangle");
}

void checkImportedMaterial (const fs::path& directory) {
    const auto materialPath = directory / "materials/rectangle.json";
    const auto absentPath = directory / "materials/unread.json";
    std::vector<uint8_t> packet { 'L', 'W', 'M', 'P', 2, 0, 16, 0 };
    const auto word = [&packet] (uint32_t value) {
	for (unsigned shift = 0; shift < 32; shift += 8) {
	    packet.push_back (static_cast<uint8_t> (value >> shift));
	}
    };
    const auto name = [&packet, &word] (std::string_view value) {
	word (value.size ());
	packet.insert (packet.end (), value.begin (), value.end ());
    };
    for (uint32_t value : { 0, 0, 12, 0, 0, 1, 1, 0, 0, 1 }) {
	word (value);
    }
    name ("materials/rectangle.json");
    word (1);
    const auto mode = packet.size ();
    word (3); // Alpha-to-coverage.
    name ("rectangle");
    word (1);
    word (0);
    name ("rectangle");
    word (0);
    word (1);
    name ("TEST");
    word (3);
    name (R"({"tint":{"value":0.0,"user":"tint"}})");
    const auto bytes = static_cast<uint32_t> (packet.size ());
    for (unsigned shift = 0; shift < 32; shift += 8) {
	packet[8 + shift / 8] = static_cast<uint8_t> (bytes >> shift);
    }
    fs::rename (materialPath, absentPath);
    const auto plan = createPlan (directory, nullptr, packet);
    assert (plan.size () == 2);
    assert (plan[1].at ("vertex").get<std::string> ().find ("#define TEST 3\n") != std::string::npos);
    fs::rename (absentPath, materialPath);

    const auto path = directory.string ();
    const lwe_scene_plan_options options {
	.struct_size = sizeof (lwe_scene_plan_options),
	.abi_version = LWE_SCENE_PLAN_VERSION,
	.generation = 12,
	.project_directory = slice (path),
	.assets_directory = slice (path),
    };
    packet[mode] = 32; // Unknown mode bit.
    lwe_scene_plan* rejected = nullptr;
    assert (lwe_scene_plan_create_with_meshes_v1 (&options, packet.data (), packet.size (), &rejected) == LWE_FAILED);
    assert (rejected == nullptr);
    char message[1024];
    lwe_scene_error (message, sizeof message);
    assert (std::string_view (message).find ("invalid imported Material modes") != std::string_view::npos);
}

void checkImportedEffect (const fs::path& directory) {
    auto scene = readJson (directory / "scene.json");
    scene["objects"][0]["effects"] = json::array ({
	{ { "id", 1 }, { "file", "effects/transport.json" }, { "visible", true } },
    });
    writeJson (directory / "scene.json", scene);
    std::vector<uint8_t> packet { 'L', 'W', 'M', 'P', 2, 0, 32, 0 };
    const auto word = [&packet] (uint32_t value) {
	for (unsigned shift = 0; shift < 32; shift += 8) {
	    packet.push_back (static_cast<uint8_t> (value >> shift));
	}
    };
    const auto name = [&packet, &word] (std::string_view value) {
	word (value.size ());
	packet.insert (packet.end (), value.begin (), value.end ());
    };
    for (uint32_t value : { 0, 0, 12, 0, 0, 1, 1, 0, 0, 1 }) {
	word (value);
    }
    name ("effects/transport.json");
    name ("copy through FBO");
    name ("");
    name ("");
    name ("");
    word (0);
    word (1);
    name ("history");
    name ("rgba8888");
    word (std::bit_cast<uint32_t> (0.5f));
    word (1);
    const auto fitOffset = packet.size ();
    word (1);
    const auto route = packet.size ();
    word (25); // Copy with both endpoints.
    name ("_rt_FullFrameBuffer");
    name ("history");
    word (0);
    const auto setSize = [] (std::vector<uint8_t>& data) {
	for (unsigned shift = 0; shift < 32; shift += 8) {
	    data[8 + shift / 8] = static_cast<uint8_t> (data.size () >> shift);
	}
    };
    setSize (packet);
    const auto plan = createPlan (directory, nullptr, packet);
    assert (plan.size () == 3);
    assert (plan[2].at ("shader") == "commands/copy");

    auto fitted = packet;
    fitted[7] |= 1 << 6; // FBO fit entries.
    fitted.insert (fitted.begin () + fitOffset, { 0, 2, 0, 0 }); // fit: 512.
    setSize (fitted);
    assert (createPlan (directory, nullptr, fitted) == plan);

    auto fixed = fitted;
    fixed[7] |= 1 << 7; // Explicit FBO dimensions.
    fixed.insert (fixed.begin () + fitOffset + 4, { 13, 0, 0, 0, 7, 0, 0, 0 });
    setSize (fixed);
    assert (createPlan (directory, nullptr, fixed) == plan);

    const auto directoryName = directory.string ();
    const lwe_scene_plan_options options {
	.struct_size = sizeof (lwe_scene_plan_options),
	.abi_version = LWE_SCENE_PLAN_VERSION,
	.generation = 12,
	.project_directory = slice (directoryName),
	.assets_directory = slice (directoryName),
    };
    packet[route] = 9; // Copy without a target.
    lwe_scene_plan* rejected = nullptr;
    assert (lwe_scene_plan_create_with_meshes_v1 (&options, packet.data (), packet.size (), &rejected) == LWE_FAILED);
    assert (rejected == nullptr);
    char message[1024];
    lwe_scene_error (message, sizeof message);
    assert (std::string_view (message).find ("invalid imported Effect route") != std::string_view::npos);

    fitted[fitOffset + 3] = 0x80;
    assert (lwe_scene_plan_create_with_meshes_v1 (&options, fitted.data (), fitted.size (), &rejected) == LWE_FAILED);
    assert (rejected == nullptr);
    lwe_scene_error (message, sizeof message);
    assert (std::string_view (message).find ("invalid imported Effect FBO") != std::string_view::npos);

    fixed[fitOffset + 8] = 0; // An extent cannot have just one non-zero axis.
    assert (lwe_scene_plan_create_with_meshes_v1 (&options, fixed.data (), fixed.size (), &rejected) == LWE_FAILED);
    assert (rejected == nullptr);
    lwe_scene_error (message, sizeof message);
    assert (std::string_view (message).find ("invalid imported Effect FBO") != std::string_view::npos);
    scene["objects"][0].erase ("effects");
    writeJson (directory / "scene.json", scene);
}

void checkImportedProject (const fs::path& directory) {
    auto scene = readJson (directory / "scene.json");
    const auto sceneName = "alternate-scene.json";
    scene.erase ("camera");
    scene.erase ("general");
    writeJson (directory / sceneName, scene);
    const auto projectPath = directory / "project.json";
    const auto absent = directory / "unread.json";
    std::vector<uint8_t> packet { 'L', 'W', 'M', 'P', 2, 0, 192, 0 };
    const auto word = [&packet] (uint32_t value) {
	for (unsigned shift = 0; shift < 32; shift += 8) {
	    packet.push_back (static_cast<uint8_t> (value >> shift));
	}
    };
    const auto name = [&packet, &word] (std::string_view value) {
	word (value.size ());
	packet.insert (packet.end (), value.begin (), value.end ());
    };
    for (uint32_t value : { 0, 0, 12, 0, 0, 1, 1, 0, 0, 3 }) {
	word (value);
    }
    name ("Imported project");
    name (sceneName);
    name ("workshop");
    word (2);
    name ("enabled");
    name ("Enabled");
    word (0);
    word (1);
    name ("tint");
    name ("Tint");
    const auto propertyType = packet.size ();
    word (2);
    for (const float channel : { 0.25f, 0.5f, 0.75f, 1.0f }) {
	word (std::bit_cast<uint32_t> (channel));
    }
    for (const float axis : { 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 1.0f, 0.0f, 1.0f, 0.0f }) {
	word (std::bit_cast<uint32_t> (axis));
    }
    word (0);
    word (160);
    word (96);
    const auto sceneSetting = packet.size ();
    for (size_t setting = 0; setting < 18; ++setting) {
	word (0); // Null settings suffice for this planning fixture.
    }
    const auto bytes = static_cast<uint32_t> (packet.size ());
    for (unsigned shift = 0; shift < 32; shift += 8) {
	packet[8 + shift / 8] = static_cast<uint8_t> (bytes >> shift);
    }
    fs::rename (projectPath, absent);
    const lwe_plan_property tint { slice ("tint"), slice ("#ff0000") };
    assert (createPlan (directory, &tint, packet).size () == 2);
    fs::rename (absent, projectPath);

    const auto path = directory.string ();
    const lwe_scene_plan_options options {
	.struct_size = sizeof (lwe_scene_plan_options),
	.abi_version = LWE_SCENE_PLAN_VERSION,
	.generation = 12,
	.project_directory = slice (path),
	.assets_directory = slice (path),
    };
    packet[propertyType] = 8;
    lwe_scene_plan* rejected = nullptr;
    assert (lwe_scene_plan_create_with_meshes_v1 (&options, packet.data (), packet.size (), &rejected) == LWE_FAILED);
    assert (rejected == nullptr);
    char message[1024];
    lwe_scene_error (message, sizeof message);
    assert (std::string_view (message).find ("invalid imported Project property type") != std::string_view::npos);
    packet[propertyType] = 2;
    packet[sceneSetting] = 15;
    assert (lwe_scene_plan_create_with_meshes_v1 (&options, packet.data (), packet.size (), &rejected) == LWE_FAILED);
    lwe_scene_error (message, sizeof message);
    assert (std::string_view (message).find ("invalid imported Scene setting type") != std::string_view::npos);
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
    checkChildParticleSheet (directory, scene);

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
    checkFileBackedTextureFormat (directory);
    checkImportedImageModel (directory);
    checkImportedMaterial (directory);
    checkImportedEffect (directory);
    checkImportedProject (directory);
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

    struct StaticMedia final : WallpaperEngine::Media::MediaSource {
	void update () override { }
    } media;
    using WallpaperEngine::Data::Model::Image;
    using WallpaperEngine::Data::Model::Scene;
    auto locator = WallpaperEngine::Assets::createSceneAssets (directory, directory, media);
    const auto model = WallpaperEngine::Data::Parsers::ProjectParser::parse (project, std::move (locator));
    constexpr float width = 0.00000125f;
    constexpr float height = 0.00000375f;
    const auto bloom = WallpaperEngine::Render::Planning::bloomObject (*model->wallpaper->as<Scene> (), width, height);
    assert (bloom->as<Image> ()->size == glm::vec2 (width, height));
    assert (bloom->origin->value->getVec3 () == glm::vec3 (width / 2, height / 2, 0));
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
