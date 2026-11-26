#include "wallpaperengine/scene.h"
#include <array>
#include <cassert>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <future>
#include <iostream>
#include <nlohmann/json.hpp>
#include <unistd.h>
using json = nlohmann::json;
namespace fs = std::filesystem;
static lwe_string slice (const std::string& s) { return { s.data (), s.size () }; }
static json read (const fs::path& path) {
    std::ifstream in (path);
    return json::parse (in);
}
static void write (const fs::path& path, const json& value) {
    fs::create_directories (path.parent_path ());
    std::ofstream (path) << value.dump (2);
}
static void addTextures (const fs::path& path, uint8_t version) {
    const auto directory = path.string ();
    lwe_scene_plan_options options {};
    options.struct_size = sizeof (options);
    options.abi_version = LWE_SCENE_PLAN_VERSION;
    options.generation = 5;
    options.project_directory = slice (directory);
    options.assets_directory = slice (directory);
    lwe_scene_plan* value = nullptr;
    assert (lwe_scene_plan_create (&options, &value) == LWE_OK);
    const std::string name = "fallback/second";
    const bool multiImage = version == 15;
    const bool deferred = version == 19;
    std::vector<uint8_t> packet { 'L', 'W', 'M', 'P', version, 0, 0, 1 };
    const auto append = [&packet] (uint64_t value, size_t length = 4) {
	for (size_t i = 0; i < length; ++i) {
	    packet.push_back (static_cast<uint8_t> (value >> (i * 8)));
	}
    };
    const size_t packetSize = (multiImage ? 112 : deferred ? 100 : 88) + name.size ();
    append (packetSize, 8);
    append (5, 8);
    for (const auto word : { 0u, 0u, 1u, static_cast<uint32_t> (name.size ()) }) {
	append (word);
    }
    packet.insert (packet.end (), name.begin (), name.end ());
    const uint32_t embedded = deferred ? (1u << 30) | 13u : UINT32_MAX;
    for (const auto word : { 0u, 0u, 1u, 1u, 1u, 1u, embedded }) {
	append (word);
    }
    if (multiImage) {
	append (2);
    } else if (deferred) {
	append (1);
    }
    const size_t mipStart = packet.size ();
    for (int i = 0; i < (multiImage ? 2 : 1); ++i) {
	for (const auto word : { 1u, 1u, 1u }) {
	    append (word);
	}
	if (deferred) {
	    append (1);
	    append (1);
	}
	append (4);
	append (0xff204080u);
    }
    assert (packet.size () == packetSize);
    if (deferred) {
	// Reject zero-sized data, or a declared 32,768 × 1,024 RGBA image.
	packet[mipStart + 20] = 0;
	assert (lwe_scene_plan_add_textures_v1 (value, packet.data (), packet.size ()) != LWE_OK);
	packet[mipStart + 20] = 4;
	packet[mipStart + 12] = 0;
	packet[mipStart + 13] = 128;
	packet[mipStart + 16] = 0;
	packet[mipStart + 17] = 4;
	assert (lwe_scene_plan_add_textures_v1 (value, packet.data (), packet.size ()) != LWE_OK);
	packet[mipStart + 12] = packet[mipStart + 16] = 1;
	packet[mipStart + 13] = packet[mipStart + 17] = 0;
    }
    packet[16] = 6;
    assert (lwe_scene_plan_add_textures_v1 (value, packet.data (), packet.size ()) != LWE_OK);
    packet[16] = 5;
    assert (lwe_scene_plan_add_textures_v1 (value, packet.data (), packet.size () - 1) != LWE_OK);
    assert (lwe_scene_plan_add_textures_v1 (value, packet.data (), packet.size ()) == LWE_OK);

    // The new row sorts before the duplicate. A failed merge must leave both the old
    // row and the new name available in their original states.
    const auto rowStart = 36;
    const auto nameStart = rowStart + 4;
    const auto replaceName = [&] (std::vector<uint8_t>& bytes, const std::string& replacement) {
	assert (replacement.size () == name.size ());
	std::memcpy (bytes.data () + nameStart, replacement.data (), replacement.size ());
    };
    auto newPacket = packet;
    replaceName (newPacket, "fallback/first_");
    auto duplicateBatch = newPacket;
    duplicateBatch.insert (duplicateBatch.end (), packet.begin () + rowStart, packet.end ());
    duplicateBatch[32] = 2;
    for (size_t i = 0; i < 8; ++i) {
	duplicateBatch[8 + i] = static_cast<uint8_t> (static_cast<uint64_t> (duplicateBatch.size ()) >> (i * 8));
    }
    assert (lwe_scene_plan_add_textures_v1 (value, duplicateBatch.data (), duplicateBatch.size ()) != LWE_OK);
    char error[128];
    lwe_scene_error (error, sizeof (error));
    assert (std::strstr (error, "duplicate imported TEX: fallback/second"));
    assert (lwe_scene_plan_add_textures_v1 (value, packet.data (), packet.size ()) != LWE_OK);
    assert (lwe_scene_plan_add_textures_v1 (value, newPacket.data (), newPacket.size ()) == LWE_OK);
    assert (lwe_scene_plan_add_textures_v1 (value, newPacket.data (), newPacket.size ()) != LWE_OK);
    replaceName (newPacket, "fallback/third_");
    assert (lwe_scene_plan_add_textures_v1 (value, newPacket.data (), newPacket.size ()) == LWE_OK);
    assert (lwe_scene_plan_destroy (&value) == LWE_OK);
}
static void addTextureSegments (const fs::path& path) {
    const auto directory = path.string ();
    lwe_scene_plan_options options {};
    options.struct_size = sizeof (options);
    options.abi_version = LWE_SCENE_PLAN_VERSION;
    options.generation = 5;
    options.project_directory = slice (directory);
    options.assets_directory = slice (directory);
    lwe_scene_plan* value = nullptr;
    assert (lwe_scene_plan_create (&options, &value) == LWE_OK);

    const auto metadata = [] (
	const std::string& name, uint32_t width, uint32_t height, uint32_t mipCount = 1,
	uint32_t format = 0, uint32_t pixelBytes = 4
    ) {
	std::vector<uint8_t> packet { 'L', 'W', 'M', 'P', 2, 0, 0, 1 };
	const auto append = [&packet] (uint64_t word, size_t length = 4) {
	    for (size_t byte = 0; byte < length; ++byte) {
		packet.push_back (static_cast<uint8_t> (word >> (byte * 8)));
	    }
	};
	const auto packetSize = 72 + name.size () + 12 * mipCount;
	append (packetSize, 8);
	append (5, 8);
	for (const auto word : { 0u, 0u, 1u, static_cast<uint32_t> (name.size ()) }) {
	    append (word);
	}
	packet.insert (packet.end (), name.begin (), name.end ());
	for (const auto word : { format, 0u, width, height, width, height, UINT32_MAX, mipCount }) {
	    append (word);
	}
	for (uint32_t mip = 0; mip < mipCount; ++mip) {
	    append (width);
	    append (height);
	    append (width * height * pixelBytes);
	}
	assert (packet.size () == packetSize);
	return packet;
    };
    auto small = metadata ("fallback/small", 1, 1);
    const std::array<uint8_t, 4> pixel { 128, 64, 32, 255 };
    const lwe_byte_slice mip { pixel.data (), pixel.size () };
    const auto addSmall = [&] (const lwe_byte_slice* segments, size_t count) {
	return lwe_scene_plan_add_texture_segments_v1 (value, small.data (), small.size (), segments, count);
    };
    const lwe_byte_slice tooShort { pixel.data (), pixel.size () - 1 };
    const lwe_byte_slice nullData { nullptr, pixel.size () };
    const lwe_byte_slice extra[] { mip, mip };
    assert (addSmall (&tooShort, 1) != LWE_OK);
    assert (addSmall (&nullData, 1) != LWE_OK);
    assert (addSmall (extra, 2) != LWE_OK);
    assert (addSmall (nullptr, 0) != LWE_OK);
    small[16] = 6;
    assert (addSmall (&mip, 1) != LWE_OK);
    small[16] = 5;
    assert (lwe_scene_plan_add_textures_v1 (value, small.data (), small.size ()) != LWE_OK);
    assert (addSmall (&mip, 1) == LWE_OK);
    assert (addSmall (&mip, 1) != LWE_OK);

    const auto twoMips = metadata ("fallback/two-mips", 1, 1, 2);
    assert (lwe_scene_plan_add_texture_segments_v1 (value, twoMips.data (), twoMips.size (), &mip, 1) != LWE_OK);
    assert (lwe_scene_plan_add_texture_segments_v1 (value, twoMips.data (), twoMips.size (), extra, 2) == LWE_OK);

    const std::array<uint8_t, 24> rawPixels {};
    for (const auto& [format, pixelBytes] : {
	std::pair { 1u, 3u }, { 2u, 2u }, { 10u, 4u }, { 11u, 2u }, { 14u, 8u }, { 15u, 6u }
    }) {
	const auto raw = metadata ("raw/" + std::to_string (format), 3, 1, 1, format, pixelBytes);
	const lwe_byte_slice mip { rawPixels.data (), 3u * pixelBytes };
	const auto invalid = metadata ("raw/" + std::to_string (format), 3, 1, 1, format, pixelBytes - 1);
	const lwe_byte_slice shortMip { rawPixels.data (), 3u * (pixelBytes - 1) };
	assert (lwe_scene_plan_add_texture_segments_v1 (value, invalid.data (), invalid.size (), &shortMip, 1) != LWE_OK);
	assert (lwe_scene_plan_add_texture_segments_v1 (value, raw.data (), raw.size (), &mip, 1) == LWE_OK);
    }

    constexpr uint32_t width = 8192;
    constexpr uint32_t height = 4097;
    const auto large = metadata ("fallback/large", width, height);
    const std::vector<uint8_t> pixels (width * height * 4, 0xff);
    const lwe_byte_slice largeSlice { pixels.data (), pixels.size () };
    const auto oversized = metadata ("fallback/oversized", width, height, 8);
    const std::vector<lwe_byte_slice> overLimit (8, largeSlice);
    assert (lwe_scene_plan_add_texture_segments_v1 (
        value, oversized.data (), oversized.size (), overLimit.data (), overLimit.size ()) == LWE_INVALID_ARGUMENT);
    const auto largeMips = metadata ("fallback/large-mips", width, height, 2);
    const lwe_byte_slice both[] { largeSlice, largeSlice };
    assert (lwe_scene_plan_add_texture_segments_v1 (value, largeMips.data (), largeMips.size (), both, 2) == LWE_OK);
    assert (lwe_scene_plan_add_texture_segments_v1 (value, large.data (), large.size (), &largeSlice, 1) == LWE_OK);
    assert (lwe_scene_plan_destroy (&value) == LWE_OK);
}
static json plan (
    const fs::path& path, const std::vector<std::pair<std::string, std::string>>& properties = {},
    lwe_scene_debug_options debug = {}
) {
    auto directory = path.string ();
    lwe_scene_plan_options options {};
    options.struct_size = sizeof (options);
    options.abi_version = LWE_SCENE_PLAN_VERSION;
    options.project_directory = slice (directory);
    options.assets_directory = slice (directory);
    std::vector<lwe_plan_property> snapshot;
    for (auto& [name, value] : properties) {
	snapshot.push_back ({ slice (name), slice (value) });
    }
    options.properties = snapshot.data ();
    options.property_count = snapshot.size ();
    options.debug = debug;
    lwe_scene_plan* value = nullptr;
    auto status = lwe_scene_plan_create (&options, &value);
    if (status != LWE_OK) {
	char error[1024];
	lwe_scene_error (error, sizeof (error));
	std::cerr << error << '\n';
    }
    assert (status == LWE_OK);
    uint32_t count;
    assert (lwe_scene_plan_count (value, &count) == LWE_OK);
    json variants = json::array ();
    for (uint32_t i = 0; i < count; ++i) {
	size_t size = 0;
	assert (lwe_scene_plan_copy_variant (value, i, nullptr, 0, &size) == LWE_OK);
	std::string buffer (size, '\0');
	assert (lwe_scene_plan_copy_variant (value, i, buffer.data (), size, &size) == LWE_OK);
	variants.push_back (json::parse (buffer.c_str ()));
    }
    assert (lwe_scene_plan_destroy (&value) == LWE_OK);
    return variants;
}
int main (int argc, char** argv) {
    assert (argc == 2);
    const fs::path root = argv[1];
    auto directory = fs::temp_directory_path () / ("lwe-plan-" + std::to_string (getpid ()));
    struct Cleanup {
	fs::path path;
	~Cleanup () { fs::remove_all (path); }
    } cleanup { directory };
    fs::copy (root / "tests/rewrite/fixtures/authored-size", directory, fs::copy_options::recursive);
    auto base = plan (directory);
    assert (base.size () == 2);
    std::vector<std::future<json>> workers;
    for (int i = 0; i < 8; ++i) {
	workers.push_back (std::async (std::launch::async, [&] { return plan (directory); }));
    }
    for (auto& worker : workers) {
	assert (worker.get () == base);
    }
    bool position = false;
    for (const auto& connection : base[1]["declared_connections"]) {
	if (connection["stage"] == "vertex" && connection["storage"] == "in" && connection["name"] == "a_Position") {
	    position = true;
	}
    }
    assert (position);
    const auto fragmentPath = directory / "shaders/rectangle.frag";
    const auto vertexPath = directory / "shaders/rectangle.vert";
    std::ifstream originalFragment (fragmentPath);
    const std::string fragmentSource ((std::istreambuf_iterator<char> (originalFragment)), {});
    originalFragment.close ();
    std::ifstream originalVertex (vertexPath);
    const std::string vertexSource ((std::istreambuf_iterator<char> (originalVertex)), {});
    originalVertex.close ();
    std::ofstream (directory / "shaders/default-texture.h")
	<< "uniform sampler2D g_Texture3; // {\"default\":\"fallback/first\"}\n";
    std::ofstream (vertexPath) << "#include \"default-texture.h\"\n" << vertexSource;
    std::ofstream (fragmentPath)
	<< "uniform sampler2D g_Texture1; // {\"default\":\"fallback/second\"}\n"
	<< "uniform sampler2D g_Texture2; // {\"default\":\"fallback/second\"}\n"
	<< "uniform sampler2D g_Texture4; // {\"default\":\"_rt_FullFrameBuffer\"}\n"
	<< fragmentSource;
    const auto defaults = plan (directory);
    assert (defaults[0].at ("default_texture_files") == json::array ());
    assert (defaults[1].at ("default_texture_files") == json::array ({ "fallback/first", "fallback/second" }));
    addTextures (directory, 2);
    addTextures (directory, 15);
    addTextures (directory, 19);
    addTextureSegments (directory);
    std::ofstream (fragmentPath) << fragmentSource;
    std::ofstream (vertexPath) << vertexSource;
    auto scene = read (directory / "scene.json");
    auto project = read (directory / "project.json");
    project["general"]["properties"] = { { "blend", { { "type", "slider" }, { "value", 0 } } },
					 { "visible", { { "type", "bool" }, { "value", true } } },
					 { "tint", { { "type", "color" }, { "value", "0.8 0.1 0.8" } } },
					 { "alpha", { { "type", "slider" }, { "value", 1 } } } };
    scene["objects"][0]["colorBlendMode"] = { { "value", 0 }, { "user", "blend" } };
    scene["objects"][0]["alpha"] = { { "value", 1.0 }, { "user", "alpha" } };
    auto effectMaterial = json { { "passes", json::array ({ { { "shader", "rectangle" } } }) } };
    write (directory / "materials/util/effectpassthrough.json", effectMaterial);
    write (directory / "materials/effects/tint.json", effectMaterial);
    write (directory / "project.json", project);
    write (directory / "scene.json", scene);
    auto blend = plan (directory, { { "blend", "2" } });
    assert (blend.size () == 3);
    assert (blend.back ()["fragment"].get<std::string> ().find ("#define BLENDMODE 2") != std::string::npos);
    assert (plan (directory, { { "alpha", "0.5" } }) == plan (directory));
    write (
	directory / "effects/test.json",
	{ { "passes",
	    json::array (
		{ { { "material", "materials/rectangle.json" } },
		  { { "command", "copy" }, { "source", "_rt_FullFrameBuffer" }, { "target", "_rt_FullFrameBuffer" } } }
	    ) } }
    );
    scene["objects"][0]["effects"] = json::parse (R"([
      {"id":7,"file":"effects/test.json","visible":{"value":true,"user":"visible"},
       "passes":[{"combos":{"COMPOSITE":2},"constantshadervalues":{
         "compositecolor":{"value":"0.8 0.1 0.8","user":"tint"}}}]}
    ])");
    write (directory / "scene.json", scene);
    auto effects = plan (directory);
    assert (effects.size () == 5);
    lwe_scene_debug_options baseOnly {};
    baseOnly.flags = LWE_DEBUG_BASE_ONLY;
    assert (plan (directory, {}, baseOnly).size () == 2);
    const int32_t skippedEffect = 7;
    lwe_scene_debug_options skipEffect {};
    skipEffect.skip_effects = &skippedEffect;
    skipEffect.skip_effect_count = 1;
    assert (plan (directory, {}, skipEffect).size () == 2);
    assert (effects[3]["shader"] == "commands/copy");
    assert (plan (directory, { { "visible", "false" } }).size () == 2);
    assert (plan (directory, { { "tint", "0.0 0.5 0.0" } }).size () == 4);
    auto puppet = plan (root / "tests/rewrite/fixtures/puppet-effects");
    assert (puppet.size () == 7);
    assert (puppet[3]["fragment"].get<std::string> ().find ("#define TRANSFORM 1") != std::string::npos);
    assert (plan (root / "tests/rewrite/fixtures/parented-text").size () > 2);
    // Same format loader as TextureCache: format changes must alter the prepared source.
    scene["objects"][0].erase ("effects");
    write (directory / "scene.json", scene);
    std::fstream texture (directory / "materials/rectangle.tex", std::ios::in | std::ios::out | std::ios::binary);
    texture.seekp (18);
    uint32_t rg = 8;
    texture.write (reinterpret_cast<char*> (&rg), 4);
    texture.close ();
    auto format = plan (directory);
    assert (format[1]["fragment"].get<std::string> ().find ("#define TEX0FORMAT 8") != std::string::npos);
    texture.open (directory / "materials/rectangle.tex", std::ios::in | std::ios::out | std::ios::binary);
    texture.seekp (18);
    uint32_t r = 9;
    texture.write (reinterpret_cast<char*> (&r), 4);
    texture.close ();
    assert (plan (directory)[1]["fragment"].get<std::string> ().find ("#define TEX0FORMAT 9") != std::string::npos);
    // Preserve the old preprocessor distinction: material usertextures select COMBOs,
    // effect override usertextures only affect runtime binding.
    std::ifstream original (directory / "shaders/rectangle.frag");
    std::string fragment ((std::istreambuf_iterator<char> (original)), {});
    original.close ();
    std::ofstream (directory / "shaders/rectangle.frag")
	<< "uniform sampler2D g_Texture1; // {\"material\":\"extra\",\"combo\":\"EXTRA\"}\n"
	<< fragment;
    auto materialForTexture = read (directory / "materials/rectangle.json");
    materialForTexture["passes"][0]["usertextures"] = json::array ({ nullptr, "rectangle" });
    write (directory / "materials/rectangle.json", materialForTexture);
    assert (plan (directory)[1]["fragment"].get<std::string> ().find ("#define EXTRA 1") != std::string::npos);
    materialForTexture["passes"][0].erase ("usertextures");
    write (directory / "materials/rectangle.json", materialForTexture);
    scene["objects"][0]["effects"]
	= json::parse (R"([{"id":7,"file":"effects/test.json","passes":[{"usertextures":[null,"rectangle"]}]}])");
    write (directory / "scene.json", scene);
    assert (plan (directory)[2]["fragment"].get<std::string> ().find ("#define EXTRA 1") == std::string::npos);
    scene["objects"][0].erase ("effects");
    write (directory / "scene.json", scene);
    // Enumeration intentionally does not invoke glslang; a syntax error is deferred to conversion.
    std::ofstream (directory / "shaders/rectangle.frag") << "void main() { this is not a valid shader; }\n";
    assert (plan (directory).size () == 2);
    // The aggregate boundary is enforced before input copying or applying properties.
    project["general"]["properties"]["s"] = { { "type", "textinput" }, { "value", "" } };
    write (directory / "project.json", project);
    std::vector<std::pair<std::string, std::string>> large (8, { "s", std::string (1024 * 1024, 'x') });
    large.back ().second.resize (1024 * 1024 - 8 - 2 * directory.string ().size ());
    assert (plan (directory, large).size () == 2); // exactly 8 MiB, including both paths and names
    large.back ().second.push_back ('x');
    const auto inputPath = directory.string ();
    lwe_scene_plan_options oversized {};
    oversized.struct_size = sizeof (oversized);
    oversized.abi_version = LWE_SCENE_PLAN_VERSION;
    oversized.project_directory = slice (inputPath);
    oversized.assets_directory = slice (inputPath);
    std::vector<lwe_plan_property> oversizedProperties;
    for (const auto& [name, value] : large) {
	oversizedProperties.push_back ({ slice (name), slice (value) });
    }
    oversized.properties = oversizedProperties.data ();
    oversized.property_count = oversizedProperties.size ();
    lwe_scene_plan* oversizedPlan = nullptr;
    assert (lwe_scene_plan_create (&oversized, &oversizedPlan) == LWE_INVALID_ARGUMENT && !oversizedPlan);
    char message[1024];
    lwe_scene_error (message, sizeof (message));
    assert (std::string (message).find ("total plan input exceeds") != std::string::npos);
    auto material = read (directory / "materials/rectangle.json");
    material["passes"][0]["shader"] = "missing-plan-shader";
    write (directory / "materials/rectangle.json", material);
    const auto path = directory.string ();
    lwe_scene_plan_options options {};
    options.struct_size = sizeof (options);
    options.abi_version = LWE_SCENE_PLAN_VERSION;
    options.project_directory = slice (path);
    options.assets_directory = slice (path);
    lwe_scene_plan* failed = nullptr;
    assert (lwe_scene_plan_create (&options, &failed) == LWE_FAILED && failed == nullptr);
    assert (lwe_scene_plan_destroy (&failed) == LWE_OK);
    std::cout << "CPU variant plans: base/effect/copy/tint/blend/puppet/text/format and property snapshots passed\n";
}
