#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"

#include <algorithm>
#include <bit>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <limits>
#include <string_view>
#include <tuple>

#include <iostream>
#include <nlohmann/json.hpp>
#include <stdexcept>

namespace {
using namespace WallpaperEngine::Render::Evaluation;

constexpr std::array<uint8_t, 36> emptyLayout {
    'L', 'W', 'E', 'T', 1, 0, 1, 0, 36, 0, 0, 0, 0, 0, 0, 0, 17, 0,
    0,   0,   0,   0,   0, 0, 5, 0, 0,  0, 0, 0, 0, 0, 0, 0, 0,  0,
};
constexpr Sha256Digest emptyDigest {
    0x44, 0x29, 0x9b, 0x16, 0x4c, 0x42, 0x06, 0x1e, 0x1c, 0xcb, 0xb5, 0xc4, 0x22, 0x03, 0x74, 0x43,
    0x66, 0x44, 0xae, 0x42, 0x31, 0x47, 0x9b, 0x3b, 0x14, 0x74, 0xe0, 0x36, 0xd6, 0x40, 0x21, 0x60,
};

constexpr std::string_view fixedLayoutHex
    = "4c574554010001008e000000000000008070605040302010112233445566778802000000f9ffffff01010100"
      "0200000002000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f00000000"
      "0100000000000400000000000000000000000000000000000000000000000000000000000000000000000000"
      "00000000000000000000";

constexpr std::string_view fixedFrameHex
    = "4c57455401000200c4000000000000008070605040302010112233445566778800efbeadde00000088776655"
      "44332211fdbf4523427ed36de92cde87426401befbbd347c806cbfa1a0e3eec3be1ecf780200000000000000"
      "f9ffffff0000a03f000000c00000404000000000000080bf00000040000000bf0001000002000000000000c0"
      "0000803f0000000000004040000080400000008001000000000000000000000000000000000000000000803f"
      "0000803f0000803f000000000100000000000000";

constexpr FrameKey fixedKey { { 0x1020304050607080, 0x8877665544332211 }, 0xdeadbeef00, 0x1122334455667788 };

constexpr std::string_view meshPacketHex
    = "4c574d50010000007a000000000000002a000000000000000100000000000000f9ffffff0c00000003000000"
      "03000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f726967732fe9abaa"
      "2e6d646c00000000000000000000803f000000000000003f0000803f000002000100";

std::vector<uint8_t> unhex (std::string_view value) {
    std::vector<uint8_t> result;
    for (size_t i = 0; i < value.size (); i += 2) {
	result.push_back (static_cast<uint8_t> (std::stoul (std::string (value.substr (i, 2)), nullptr, 16)));
    }
    return result;
}

void require (bool result, const char* message) {
    if (!result) {
	throw std::runtime_error (message);
    }
}

void checkEmptyLayout () {
    const auto layout = decodeAssetLayout (emptyLayout);
    require (layout.identity () == SceneIdentity { 17, 5 }, "layout identity");
    require (layout.objects ().empty (), "empty layout");
    require (layout.digest () == emptyDigest, "canonical layout SHA-256");
}

void checkImportedPuppetMeshes () {
    auto packet = unhex (meshPacketHex);
    const auto meshes = decodePuppetMeshes (packet, 42);
    std::ranges::fill (packet, 0);
    require (meshes.size () == 1, "imported puppet mesh count");
    const auto& mesh = meshes.front ();
    require (mesh.id == -7 && mesh.name == "rigs/髪.mdl", "owned imported puppet identity");
    require (mesh.sourceDigest.front () == 0 && mesh.sourceDigest.back () == 31, "owned source digest");
    require (mesh.texcoords == std::vector<glm::vec2> { { 0, 0 }, { 1, 0 }, { 0.5f, 1 } }, "owned puppet UVs");
    require (mesh.indices == std::vector<uint16_t> { 0, 2, 1 }, "owned puppet indices");
}

void checkEmptyFrame () {
    constexpr std::string_view packetHex
	= "4c57455401000200540000000000000011000000000000000500000000000000060000000000000002000000"
	  "0000000044299b164c42061e1ccbb5c4220374436644ae4231479b3b1474e036d640216000000000";
    constexpr FrameKey key { { 17, 5 }, 6, 2 };
    const auto frame = decodeFrame (unhex (packetHex), decodeAssetLayout (emptyLayout), key);
    require (frame.key == key, "frame key");
    require (frame.objects.empty (), "empty frame");
}

void checkEmptyInput () {
    constexpr std::string_view expectedHex
	= "4c57455401000300580000000000000011000000000000000500000000000000060000000000000002000000"
	  "0000000044299b164c42061e1ccbb5c4220374436644ae4231479b3b1474e036d64021600000204000000000";
    const auto layout = decodeAssetLayout (emptyLayout);
    const auto packet = encodeInputSnapshot (layout, { { 17, 5 }, 6, 2 }, 2.5f, {});
    require (packet == unhex (expectedHex), "empty input packet bytes");
}
template <typename Function> void expectRejected (Function function, std::string_view expected) {
    try {
	function ();
    } catch (const std::runtime_error& error) {
	if (std::string_view (error.what ()).find (expected) != std::string_view::npos) {
	    return;
	}
	throw;
    }
    throw std::runtime_error ("accepted invalid evaluation packet: " + std::string (expected));
}

void checkOwnedPuppetFrame () {
    auto descriptor = unhex (fixedLayoutHex);
    auto packet = unhex (fixedFrameHex);
    const auto layout = decodeAssetLayout (descriptor);
    const auto frame = decodeFrame (packet, layout, fixedKey);
    std::ranges::fill (descriptor, 0);
    std::ranges::fill (packet, 0);

    require (layout.identity () == fixedKey.scene, "wide identity fields");
    require (layout.objects ().size () == 2, "layout slot count");
    require (frame.key == fixedKey && frame.objects.size () == 2, "frame identity and slots");
    require (frameEncodedSize (layout) == packet.size (), "descriptor-derived frame capacity");
    const auto& image = layout.objects ()[0];
    const auto& text = layout.objects ()[1];
    require (image.id == -7 && image.kind == ObjectKind::Image && image.parent == 0, "image layout");
    require (image.layerAdditive == std::vector<bool> { true, false }, "authored layer flags");
    require (image.puppet && image.puppet->vertexCount == 2, "puppet shape");
    for (size_t i = 0; i < image.puppet->mdlSha256.size (); ++i) {
	require (image.puppet->mdlSha256[i] == i, "owned MDL digest");
    }
    require (text.id == 0 && text.kind == ObjectKind::Text && !text.parent && !text.puppet, "text layout");
    const auto& imageResult = frame.objects[0];
    require (imageResult.id == -7 && !imageResult.visible && imageResult.angle == -0.5f, "image result");
    require (imageResult.origin == glm::vec3 (1.25f, -2, 3), "image origin");
    require (imageResult.scale == glm::vec3 (0, -1, 2), "image scale");
    require (
	imageResult.positions == std::vector<glm::vec3> { { -2, 1, 0 }, { 3, 4, 0 } }
	    && std::bit_cast<uint32_t> (imageResult.positions[1].z) == 0x80000000u,
	"owned positions preserve negative zero"
    );
    require (
	frame.objects[1].id == 0 && frame.objects[1].visible && frame.objects[1].positions.empty (), "text result"
    );
}

void checkRejectedLayouts () {
    const auto layout = unhex (fixedLayoutHex);
    const std::array invalidFields {
	std::tuple { 0, 0, "magic" },      std::tuple { 4, 2, "version" },    std::tuple { 6, 2, "kind" },
	std::tuple { 8, 0, "length" },     std::tuple { 40, 7, "at slot 0" }, std::tuple { 41, 2, "at slot 0" },
	std::tuple { 42, 2, "at slot 0" }, std::tuple { 43, 1, "at slot 0" }, std::tuple { 44, 255, "truncated" },
	std::tuple { 48, 0, "at slot 0" }, std::tuple { 88, 2, "at slot 0" }, std::tuple { 138, 1, "at slot 1" },
    };
    for (const auto& [offset, value, error] : invalidFields) {
	auto invalid = layout;
	invalid[offset] = static_cast<uint8_t> (value);
	expectRejected ([&] { (void)decodeAssetLayout (invalid); }, error);
    }
    auto count = layout;
    count[32] = 3;
    expectRejected ([&] { (void)decodeAssetLayout (count); }, "truncated");
    auto noPuppetHash = layout;
    noPuppetHash[106] = 1;
    expectRejected ([&] { (void)decodeAssetLayout (noPuppetHash); }, "at slot 1");
    auto trailing = layout;
    trailing.push_back (0);
    ++trailing[8];
    expectRejected ([&] { (void)decodeAssetLayout (trailing); }, "trailing bytes");
    expectRejected ([&] { (void)decodeAssetLayout (layout, { .maxBytes = layout.size () - 1 }); }, "byte limit");
    expectRejected ([&] { (void)decodeAssetLayout (layout, { .maxObjects = 1 }); }, "object limit");
    expectRejected ([&] { (void)decodeAssetLayout (layout, { .maxLayers = 1 }); }, "layer or vertex limit");
    expectRejected ([&] { (void)decodeAssetLayout (layout, { .maxPoseVertices = 1 }); }, "layer or vertex limit");
}

void checkRejectedImportedMeshes () {
    const auto packet = unhex (meshPacketHex);
    const std::array invalidFields {
	std::tuple { 0, 0, "header" },
	std::tuple { 4, 2, "header" },
	std::tuple { 6, 1, "header" },
	std::tuple { 8, 0, "length" },
	std::tuple { 16, 43, "generation" },
	std::tuple { 28, 1, "reserved" },
	std::tuple { 40, 0, "counts" },
	std::tuple { 44, 2, "counts" },
	std::tuple { 80, 0, "name" },
	std::tuple { 85, 0xff, "name" },
	std::tuple { 118, 3, "index out of range" },
    };
    for (const auto& [offset, value, reason] : invalidFields) {
	auto invalid = packet;
	invalid[offset] = static_cast<uint8_t> (value);
	expectRejected ([&] { (void)decodePuppetMeshes (invalid, 42); }, reason);
    }
    auto nan = packet;
    constexpr std::array<uint8_t, 4> nanBits { 0, 0, 0xc0, 0x7f };
    std::ranges::copy (nanBits, nan.begin () + 92);
    expectRejected ([&] { (void)decodePuppetMeshes (nan, 42); }, "non-finite");
    auto duplicate = packet;
    duplicate.insert (duplicate.end (), packet.begin () + 32, packet.end ());
    duplicate[8] = static_cast<uint8_t> (duplicate.size ());
    duplicate[24] = 2;
    expectRejected ([&] { (void)decodePuppetMeshes (duplicate, 42); }, "duplicate");
    auto trailing = packet;
    trailing.push_back (0);
    ++trailing[8];
    expectRejected ([&] { (void)decodePuppetMeshes (trailing, 42); }, "trailing");
    auto truncated = packet;
    truncated.pop_back ();
    --truncated[8];
    expectRejected ([&] { (void)decodePuppetMeshes (truncated, 42); }, "truncated");
}

void checkRejectedFrames () {
    const auto layout = decodeAssetLayout (unhex (fixedLayoutHex));
    const auto frame = unhex (fixedFrameHex);
    const std::array invalidFields {
	std::tuple { 16, 0, "identity" },        std::tuple { 24, 0, "identity" },
	std::tuple { 33, 0, "identity" },        std::tuple { 40, 0, "identity" },
	std::tuple { 48, 0, "digest" },          std::tuple { 80, 3, "shape" },
	std::tuple { 84, 1, "at slot 0" },       std::tuple { 88, 0, "at slot 0" },
	std::tuple { 120, 2, "at slot 0" },      std::tuple { 121, 0, "at slot 0" },
	std::tuple { 122, 1, "at slot 0" },      std::tuple { 124, 255, "at slot 0" },
	std::tuple { 136, 1, "pose at slot 0" }, std::tuple { 188, 2, "at slot 1" },
    };
    for (const auto& [offset, value, error] : invalidFields) {
	auto invalid = frame;
	invalid[offset] = static_cast<uint8_t> (value);
	expectRejected ([&] { (void)decodeFrame (invalid, layout, fixedKey); }, error);
    }

    // Non-finite transform and vertex values using explicit IEEE-754 bytes.
    for (const auto& [offset, error] :
	 std::array { std::pair { 92, "frame object" }, std::pair { 128, "pose at slot" } }) {
	auto invalid = frame;
	constexpr std::array<uint8_t, 4> nan { 0, 0, 0xc0, 0x7f };
	std::ranges::copy (nan, invalid.begin () + offset);
	expectRejected ([&] { (void)decodeFrame (invalid, layout, fixedKey); }, error);
    }

    auto trailing = frame;
    trailing.push_back (0);
    ++trailing[8];
    expectRejected ([&] { (void)decodeFrame (trailing, layout, fixedKey); }, "shape");
    auto truncated = frame;
    truncated.pop_back ();
    --truncated[8];
    expectRejected ([&] { (void)decodeFrame (truncated, layout, fixedKey); }, "shape");
    expectRejected (
	[&] { (void)decodeFrame (frame, layout, fixedKey, { .maxPoseVertices = 1 }); }, "layer or vertex limit"
    );
}

void checkRejectedInputs () {
    const auto layout = decodeAssetLayout (unhex (fixedLayoutHex));
    std::array<InputObject, 2> inputs { {
	{ { 1, 2, 3 }, { 1, 1, 1 }, { 0, 0, 0 }, true, { { 1, 1, 1, true }, { 2, 0, 0, false } } },
	{ { 3, 2, 1 }, { 1, 1, 1 }, { 0, 0, 0 }, false, {} },
    } };
    expectRejected ([&] { (void)encodeInputSnapshot (layout, fixedKey, -1.0f, inputs); }, "identity or time");
    expectRejected (
	[&] { (void)encodeInputSnapshot (layout, { { 0, 0 }, fixedKey.frameId, fixedKey.revision }, 0.0f, inputs); },
	"identity or time"
    );
    expectRejected ([&] { (void)encodeInputSnapshot (layout, fixedKey, 0.0f, {}); }, "object count");
    expectRejected (
	[&] { (void)encodeInputSnapshot (layout, fixedKey, 0.0f, inputs, { .maxBytes = 100 }); }, "byte limit"
    );
    inputs[0].layers[1].rate = std::numeric_limits<float>::infinity ();
    expectRejected ([&] { (void)encodeInputSnapshot (layout, fixedKey, 0.0f, inputs); }, "snapshot layer");
    inputs[0].layers.pop_back ();
    expectRejected ([&] { (void)encodeInputSnapshot (layout, fixedKey, 0.0f, inputs); }, "snapshot object");
}

std::vector<uint8_t> readPacket (const std::filesystem::path& path) {
    std::ifstream stream (path, std::ios::binary);
    if (!stream) {
	throw std::runtime_error ("cannot read " + path.string ());
    }
    return { std::istreambuf_iterator<char> (stream), std::istreambuf_iterator<char> () };
}

std::string hex (const Sha256Digest& bytes) {
    std::string result;
    for (const uint8_t byte : bytes) {
	result.push_back ("0123456789abcdef"[byte >> 4]);
	result.push_back ("0123456789abcdef"[byte & 15]);
    }
    return result;
}

using Json = nlohmann::json;

Json vec3Json (const glm::vec3& value) { return Json::array ({ value.x, value.y, value.z }); }

Json projectFrame (const AssetLayout& layout, const EvaluatedFrame& frame) {
    Json objects = Json::array ();
    for (size_t slot = 0; slot < frame.objects.size (); ++slot) {
	const auto& descriptor = layout.objects ()[slot];
	const auto& object = frame.objects[slot];
	Json positions = nullptr;
	if (descriptor.puppet) {
	    positions = Json::array ();
	    for (const auto& value : object.positions) {
		positions.push_back (vec3Json (value));
	    }
	}
	objects.push_back (
	    {
		{ "slot", slot },
		{ "id", object.id },
		{ "kind", static_cast<uint8_t> (descriptor.kind) },
		{ "parent", descriptor.parent ? Json (*descriptor.parent) : Json (nullptr) },
		{ "layer_additive", descriptor.layerAdditive },
		{ "mdl_sha256", descriptor.puppet ? Json (hex (descriptor.puppet->mdlSha256)) : Json (nullptr) },
		{ "origin", vec3Json (object.origin) },
		{ "scale", vec3Json (object.scale) },
		{ "angle", object.angle },
		{ "visible", object.visible },
		{ "puppet_positions", positions },
	    }
	);
    }
    return {
	{ "scene_id", frame.key.scene.sceneId }, { "generation", frame.key.scene.generation },
	{ "frame_id", frame.key.frameId },       { "revision", frame.key.revision },
	{ "objects", std::move (objects) },
    };
}

void checkRustFixture (const std::filesystem::path& directory) {
    const auto layout = decodeAssetLayout (readPacket (directory / "layout.bin"));
    const auto packet = readPacket (directory / "frame.bin");
    std::ifstream expectedStream (directory / "expected.json");
    const Json expected = Json::parse (expectedStream);
    const FrameKey key { { expected.at ("scene_id"), expected.at ("generation") },
			 expected.at ("frame_id"),
			 expected.at ("revision") };
    const auto frame = decodeFrame (packet, layout, key);
    require (frameEncodedSize (layout) == packet.size (), "Rust frame capacity");
    const auto actual = projectFrame (layout, frame);
    require (actual == expected, "Rust frame JSON projection differs from C++ decoder");
    expectRejected (
	[&] { (void)decodeFrame (packet, layout, key, { .maxPoseVertices = 4 }); }, "layer or vertex limit"
    );

    // The input values come from example_snapshot() in evaluation_transport.rs.
    const std::array<InputObject, 4> inputs { {
	{ { 3, 4, -0.0f }, { 1, 1, 1 }, { 0, 0, 0.25f }, true, { { 7, 1, 0.5f, true } } },
	{ { 11, -7, -0.0f }, { 2, 3, 1 }, { 0, 0, 0 }, false, {} },
	{ { 0, 1, -0.0f }, { 1, 1, 1 }, { 0, 0, 2 }, true, {} },
	{ { 1, 2, -0.0f }, { 1, 1, 1 }, { 0, 0, 0 }, false, {} },
    } };
    require (
	encodeInputSnapshot (layout, key, 0.25f, inputs) == readPacket (directory / "input.bin"),
	"C++ snapshot bytes differ from Rust input packet"
    );
}

void checkCanonicalMeshFixture (const std::filesystem::path& path) {
    const auto meshes = decodePuppetMeshes (readPacket (path), 0x1122334455667788);
    require (meshes.size () == 2 && meshes[0].id == -7 && meshes[1].id == 5, "authored mesh row order");
    const auto digest = unhex ("3b93974190739b2f36b194cb440f1c400dad1c9a6f5786377e251b585eb2d4b1");
    for (const auto& mesh : meshes) {
	require (mesh.name == "models/cárd.mdl", "shared UTF-8 logical MDL name");
	require (std::ranges::equal (mesh.sourceDigest, digest), "raw MDL SHA-256");
	require (mesh.texcoords == std::vector<glm::vec2> { { 0, 0 }, { 0.5f, 0 }, { 0.5f, 1 }, { 0, 1 } }, "card UVs");
	require (mesh.indices == std::vector<uint16_t> { 0, 2, 1, 0, 3, 2 }, "card triangles");
    }
}
} // namespace

int main (int argc, char** argv) {
    try {
	checkEmptyLayout ();
	checkImportedPuppetMeshes ();
	checkEmptyFrame ();
	checkEmptyInput ();
	checkOwnedPuppetFrame ();
	checkRejectedLayouts ();
	checkRejectedImportedMeshes ();
	checkRejectedFrames ();
	checkRejectedInputs ();
	if (argc == 2 || argc == 3) {
	    checkRustFixture (argv[1]);
	    if (argc == 3) {
		checkCanonicalMeshFixture (argv[2]);
	    }
	} else if (argc != 1) {
	    throw std::runtime_error ("usage: scene-abi-evaluation-contract [Rust fixture directory [mesh packet]]");
	}
	return EXIT_SUCCESS;
    } catch (const std::exception& error) {
	std::cerr << error.what () << '\n';
	return EXIT_FAILURE;
    }
}
