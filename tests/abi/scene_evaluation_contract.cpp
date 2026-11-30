#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"
#include "WallpaperEngine/Data/Model/Property.h"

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
    'L', 'W', 'E', 'T', 3, 0, 1, 0, 36, 0, 0, 0, 0, 0, 0, 0, 17, 0,
    0,   0,   0,   0,   0, 0, 5, 0, 0,  0, 0, 0, 0, 0, 0, 0, 0,  0,
};
constexpr Sha256Digest emptyDigest {
    0x27, 0xe6, 0xb5, 0x42, 0x16, 0x83, 0x52, 0x08, 0x19, 0x69, 0xfc, 0xf2, 0x04, 0xf3, 0xf3, 0xd0,
    0x4d, 0x4c, 0xee, 0x2e, 0x89, 0x40, 0xcb, 0x09, 0x75, 0xd8, 0x9a, 0x14, 0x16, 0x0b, 0xa2, 0xa4,
};

constexpr std::string_view fixedLayoutHex
    = "4c574554030001008e000000000000008070605040302010112233445566778802000000f9ffffff0101010002000000"
      "02000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f000000000100000000000400"
      "00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000";

constexpr std::string_view fixedFrameHex
    = "4c5745540800020070010000000000008070605040302010112233445566778800efbeadde0000008877665544332211"
      "b6b6a1d616f57a7f3d6d784b621cb259a074cb019eebbfde9a2b30d71e51e2db0200000000000000f9ffffff0000a03f"
      "000000c00000404000000000000080bf00000040000000bf00010000020000000000803e0000803f0000000000000000"
      "00000000000000000000803f000000000000000000000000000000000000803f00000000000000000000000000000000"
      "0000803f000000c00000803f000000000000404000008040000000800100000000000000000000000000000000000000"
      "0000803f0000803f0000803f0000000001000000000000000000403f0000803f00000000000000000000000000000000"
      "0000803f000000000000000000000000000000000000803f000000000000000000000000000000000000803f0000c03f"
      "00000040000040c000000000000000009a99193f00000000cdcc4c3f01000000";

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
    const auto assets = decodePuppetMeshes (packet, 42);
    const auto& meshes = assets.meshes;
    require (!assets.order, "v1 contains only meshes");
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
	= "4c5745540800020078000000000000001100000000000000050000000000000006000000000000000200"
	  "00000000000027e6b542168352081969fcf204f3f3d04d4cee2e8940cb0975d89a14160ba2a400000000"
	  "0000803f0000000000000000000000000000000000000000000000000000803f00000000";
    constexpr FrameKey key { { 17, 5 }, 6, 2 };
    const auto frame = decodeFrame (unhex (packetHex), decodeAssetLayout (emptyLayout), key);
    require (frame.key == key, "frame key");
    require (frame.objects.empty (), "empty frame");
}

void checkEmptyInput () {
    constexpr std::string_view expectedHex
	= "4c57455407000300580000000000000011000000000000000500000000000000060000000000000002000000"
	  "0000000027e6b542168352081969fcf204f3f3d04d4cee2e8940cb0975d89a14160ba2a40000204000000000";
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
    require (frame.cameraZoom == 1.5f, "camera zoom value");
    require (frame.cameraOrigin == glm::vec3 (2, -3, 0), "camera origin value");
    require (frame.cameraSelected && frame.cameraOrientation == glm::quat (0.8f, 0, 0.6f, 0), "selected camera orientation");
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
    require (imageResult.id == -7 && !imageResult.visible && imageResult.angle == -0.5f && imageResult.alpha == 0.25f, "image result");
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
	std::tuple { 0, 0, "magic" },      std::tuple { 4, 1, "version" },    std::tuple { 6, 2, "kind" },
	std::tuple { 8, 0, "length" },     std::tuple { 40, 7, "at slot 0" }, std::tuple { 41, 3, "at slot 0" },
	std::tuple { 42, 2, "at slot 0" }, std::tuple { 43, 2, "at slot 0" }, std::tuple { 44, 255, "truncated" },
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
	std::tuple { 4, 255, "header" },
	std::tuple { 6, 1, "header" },
	std::tuple { 8, 0, "length" },
	std::tuple { 16, 43, "generation" },
	std::tuple { 28, 1, "object row count" },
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

void checkImportedObjectOrder () {
    auto packet = unhex (
	"4c574d500200000048000000000000002a000000000000000000000003000000"
	"05000000060000000700000002000000010000000000000001000000020000000000000000000000"
    );
    const auto assets = decodePuppetMeshes (packet, 42);
    require (assets.meshes.empty () && assets.order.has_value (), "order-only scene assets");
    const auto& order = *assets.order;
    require (order.ids == std::vector<int32_t> { 5, 6, 7 }, "authored object IDs");
    require (order.creation == std::vector<uint32_t> { 2, 1, 0 }, "imported construction order");
    require (
	order.dependencies == std::vector<std::vector<uint32_t>> { { 2 }, {}, {} },
	"imported dependency slots"
    );
    for (const auto& [offset, value, reason] : std::array {
	     std::tuple { 44, 3, "creation order" },
	     std::tuple { 44, 0, "creation order" },
	     std::tuple { 60, 0, "dependency order" },
	     std::tuple { 60, 3, "dependency order" },
	     std::tuple { 56, 100, "dependency count" },
	 }) {
	auto invalid = packet;
	invalid[offset] = static_cast<uint8_t> (value);
	expectRejected ([&] { (void)decodePuppetMeshes (invalid, 42); }, reason);
    }
}

void checkSeparateRenderOrder () {
    auto packet = unhex (
	"4c574d500200001044000000000000002a000000000000000000000002000000"
	"570400009b01000000000000010000000100000000000000010000000100000000000000"
    );
    const auto assets = decodePuppetMeshes (packet, 42);
    require (assets.order->ids == std::vector<int32_t> { 1111, 411 }, "imported compose IDs");
    require (assets.order->creation == std::vector<uint32_t> { 0, 1 }, "imported parent-first order");
    require (assets.order->render == std::vector<uint32_t> { 1, 0 }, "imported child-first render order");
    require (assets.order->dependencies == std::vector<std::vector<uint32_t>> { { 1 }, {} },
	"imported child draw dependency");
    packet[48] = 0;
    expectRejected ([&] { (void)decodePuppetMeshes (packet, 42); }, "render order");
    packet[52] = 1;
    expectRejected ([&] { (void)decodePuppetMeshes (packet, 42); }, "dependency order");
}

void checkImportedParticleSheet () {
    const auto packet = unhex (
	"4c574d500200010050000000000000002a000000000000000000000002000000"
	"050000000700000000000000010000000000000000000000"
	"01000000010000000200000003000000060000000000a03f"
    );
    const auto assets = decodePuppetMeshes (packet, 42);
    require (assets.particleSheets.size () == 1, "one imported particle grid");
    const auto& row = assets.particleSheets.front ();
    require (row.slot == 1 && row.sheet.cols == 2 && row.sheet.rows == 3 && row.sheet.frames == 6
	&& row.sheet.duration == 1.25f, "imported particle grid fields");
    for (const auto& [offset, value, reason] : std::array {
	     std::tuple { 56, 0, "particle sheet count" },
	     std::tuple { 60, 2, "particle sheet row" },
	     std::tuple { 79, 0x7f, "particle sheet row" },
	 }) {
	auto invalid = packet;
	invalid[offset] = static_cast<uint8_t> (value);
	if (offset == 79) {
	    invalid[78] = 0xc0;
	}
	expectRejected ([&] { (void)decodePuppetMeshes (invalid, 42); }, reason);
    }
}

void checkImportedChildParticleSheet () {
    const auto packet = unhex (
	"4c574d500200040060000000000000002a000000000000000000000002000000"
	"050000000700000000000000010000000000000000000000"
	"0100000001000000030000000200000001000000000000000200000003000000060000000000a03f"
    );
    const auto assets = decodePuppetMeshes (packet, 42);
    require (assets.particleSheets.size () == 1, "one imported child particle grid");
    const auto& row = assets.particleSheets.front ();
    require (row.slot == 1 && row.children == std::vector<uint32_t> { 2, 1, 0 }
	&& row.sheet.cols == 2 && row.sheet.rows == 3 && row.sheet.frames == 6
	&& row.sheet.duration == 1.25f, "imported child particle grid fields");
    auto invalid = packet;
    invalid[64] = 0;
    expectRejected ([&] { (void)decodePuppetMeshes (invalid, 42); }, "child particle sheet path");
}

void checkImportedPuppetEvents () {
    auto packet = unhex (meshPacketHex);
    packet[4] = 2;
    packet[6] = 2;
    // A v2 scene with no object-order rows and one event track on its first mesh.
    const auto row = unhex ("01000000f9ffffff01000000000100000000003f01000000010000000000803e020000007b7d");
    const auto eventOffset = packet.size ();
    packet.insert (packet.end (), row.begin (), row.end ());
    for (size_t index = 0; index < 8; ++index) {
	packet[8 + index] = static_cast<uint8_t> (static_cast<uint64_t> (packet.size ()) >> (8 * index));
    }
    const auto assets = decodePuppetMeshes (packet, 42);
    const auto& tracks = assets.meshes.front ().eventTracks;
    require (tracks.size () == 1 && tracks[0].clipId == 256 && tracks[0].duration == 0.5f && tracks[0].looped,
	"imported puppet event track");
    const auto events = tracks[0].events ();
    require (events.size () == 1 && events[0].time == 0.25f && events[0].payload == "{}",
	"imported puppet event payload");
    packet[eventOffset + 32] = 3;
    expectRejected ([&] { (void)decodePuppetMeshes (packet, 42); }, "truncated");

    // v17 supplies duration and playback mode even for a clip without markers.
    packet[4] = 17;
    packet[eventOffset + 24] = 0;
    packet.resize (eventOffset + 28);
    for (size_t index = 0; index < 8; ++index) {
	packet[8 + index] = static_cast<uint8_t> (static_cast<uint64_t> (packet.size ()) >> (8 * index));
    }
    const auto clockAssets = decodePuppetMeshes (packet, 42);
    const auto& clockTrack = clockAssets.meshes.front ().eventTracks.front ();
    require (clockTrack.events ().empty () && clockTrack.duration == 0.5f && clockTrack.looped,
	"markerless clip clock metadata");
}

void checkLoopedPuppetEventBounds () {
    const PuppetEventTrack track { 256, 1.0f, true,
	{ { -0.25f, "negative" }, { 0.0f, "start" }, { 0.25f, "first" },
	  { 0.75f, "last" }, { 1.0f, "end" }, { 1.25f, "past-end" } } };
    std::vector<CrossedPuppetEvent> events;
    const auto collect = [&] (double from, double to, size_t limit) {
	events.clear ();
	appendPuppetEvents (track, 17, from, to, events, limit);
	std::vector<std::string_view> names;
	for (const auto& event : events) {
	    require (event.layerId == 17, "puppet event layer");
	    names.push_back (event.payload);
	}
	return names;
    };
    require (collect (0.5, 12.0, 16) == std::vector<std::string_view> { "last", "end", "start", "first" },
	"long puppet step leaked a marker outside the looping clip");
    require (collect (0.5, -12.0, 16) == std::vector<std::string_view> { "start", "first", "last", "end" },
	"long reverse puppet step leaked a marker outside the looping clip");
    require (collect (0.5, 12.0, 2) == std::vector<std::string_view> { "last", "end" },
	"loop seam exceeded the frame event limit");
    require (collect (0.5, 1.0, 16) == std::vector<std::string_view> { "last" },
	"puppet step must exclude its destination");
    require (collect (1.0, 1.5, 16) == std::vector<std::string_view> { "end", "start", "first" },
	"puppet step beginning at the loop seam must include the endpoint");

    const PuppetEventTrack authored { 256, 1.0f, false,
	{ { 0.75f, "late" }, { 0.25f, "early" }, { 0.75f, "late-second" } } };
    for (const auto& [from, to] : { std::pair { 0.0, 1.0 }, std::pair { 1.0, 0.0 } }) {
	events.clear ();
	appendPuppetEvents (authored, 17, from, to, events, 2);
	require (events.size () == 2 && events[0].payload == "late" && events[1].payload == "early",
	    "puppet events must retain MDL record order within a traversal");
    }

    const PuppetEventTrack oneShot { 256, 1.0f, false, { { 0.0f, "start" }, { 1.0f, "end" } } };
    PuppetPlaybackClock clock;
    const auto step = [&] (float delta) {
	std::vector<CrossedPuppetEvent> crossed;
	if (const auto interval = clock.advance (delta, oneShot.duration, oneShot.looped)) {
	    appendPuppetEvents (oneShot, 17, interval->first, interval->second, crossed, 16);
	}
	std::vector<std::string_view> names;
	for (const auto& cue : crossed) {
	    names.push_back (cue.payload);
	}
	return names;
    };
    require (step (0.5f) == std::vector<std::string_view> { "start" }, "start cue");
    require (step (0.5f).empty () && clock.position () == 1.0f, "exact arrival is half-open");
    require (step (0).empty () && clock.position () == 1.0f, "pause retains endpoint");
    require (step (0.5f) == std::vector<std::string_view> { "end" }, "deliver pending end once");
    require (step (0.5f).empty (), "held end must not repeat");
    require (step (-1.0f) == std::vector<std::string_view> { "end" } && clock.position () == 0.0f,
	"reverse starts at the held end");
    require (step (-0.5f) == std::vector<std::string_view> { "start" }, "deliver pending start once");
    require (step (-0.5f).empty (), "held start must not repeat");
}

void checkImportedSceneSettings () {
    auto packet = unhex (
	"4c574d500300c00000000000000000002a000000000000000000000000000000"
    );
    const auto word = [&packet] (uint32_t value) {
	for (unsigned shift = 0; shift < 32; shift += 8) {
	    packet.push_back (static_cast<uint8_t> (value >> shift));
	}
    };
    const auto text = [&packet, &word] (std::string_view value) {
	word (value.size ());
	packet.insert (packet.end (), value.begin (), value.end ());
    };
    word (0);
    text ("title");
    text ("scene.json");
    word (1);
    text ("mode");
    text ("Mode");
    word (5);
    text ("enabled");
    for (uint32_t axis = 0; axis < 9; ++axis) {
	word (axis == 5 || axis == 7 ? 0x3f800000 : 0);
    }
    word (3);
    word (0);
    word (0);
    word (0);
    word (0);
    const auto textType = packet.size ();
    word (8); // Preserve the native vector coercion of a mixed string.
    text ("1foo 2 3");
    word (0);
    word (241); // Bool with a property condition, script and timeline.
    word (0);
    text ("mode");
    text ("enabled");
    text ("export function update() { return true; }");
    word (1);
    text ("amount");
    word (2);
    word (2);
    const auto fpsOffset = packet.size ();
    word (24);
    word (5);
    word (2); // Mirror playback.
    text ("track");
    text ("parent");
    word (1);
    text ("child");
    word (2);
    word (3);
    text (R"({"name":"late","frame":3})");
    word (1);
    text (R"({"name":"ready","frame":1,"payload":{"number":42}})");
    const auto timelineEnd = packet.size ();
    for (size_t setting = 5; setting < 18; ++setting) {
	word (0);
    }
    for (size_t index = 0; index < 8; ++index) {
	packet[8 + index] = static_cast<uint8_t> (static_cast<uint64_t> (packet.size ()) >> (8 * index));
    }
    auto assets = decodePuppetMeshes (packet, 42);
    auto& scene = assets.settings->scene;
    require (scene.camera.preview && scene.camera.projection.isAuto, "imported Scene camera flags");
    require (!scene.camera.projection.zoom, "older settings omit the common camera zoom");
    require (scene.camera.configuration.eye.z == 1, "imported Scene camera eye");
    require (scene.colors.clear->value->getVec3 () == glm::vec3 (1, 2, 3), "native mixed text coercion");
    auto typedText = packet;
    typedText[textType] = 7;
    const auto typedAssets = decodePuppetMeshes (typedText, 42);
    require (
	typedAssets.settings->scene.colors.clear->value->getString () == "1foo 2 3",
	"typed Scene setting string must preserve its exact contents"
    );
    const auto& setting = *scene.camera.bloom.enabled;
    require (setting.value->getBool () && setting.property && setting.condition, "imported Scene property bound");
    require (setting.value->getScriptSource () && setting.value->getProperties ().at ("amount")->value->getInt () == 2,
	"imported Scene script metadata");
    require (setting.timelineEvents && setting.timelineEvents->events.size () == 4, "imported Scene timeline events");
    auto missingDefinitions = packet;
    missingDefinitions[4] = 13;
    missingDefinitions[7] |= 2; // Scene object table with no Particle definition table.
    expectRejected ([&] { (void)decodePuppetMeshes (missingDefinitions, 42); }, "Particle definition table");
    const auto& timeline = *setting.timelineEvents;
    require (timeline.fps == 24 && timeline.name == "track" && timeline.parentKey == "parent"
	&& timeline.childKeys == std::vector<std::string> { "child" }, "imported Scene timeline settings");
    require (timeline.events.front ().dueFrame == 1 && timeline.events.back ().dueFrame == 9
	&& timeline.events.front ().payload == timeline.events.back ().payload
	&& *timeline.events.front ().payload == R"({"name":"ready","frame":1,"payload":{"number":42}})",
	"imported Scene timeline order and payload");
    const auto original = packet;
    packet[4] = 22;
    expectRejected ([&] { (void)decodePuppetMeshes (packet, 42); }, "truncated");
    word (3);
    word (std::bit_cast<uint32_t> (1.25f));
    for (size_t index = 0; index < 8; ++index) {
	packet[8 + index] = static_cast<uint8_t> (static_cast<uint64_t> (packet.size ()) >> (8 * index));
    }
    const auto withZoom = decodePuppetMeshes (packet, 42);
    require (withZoom.settings->scene.camera.projection.zoom->value->getFloat () == 1.25f,
	"imported common camera zoom");
    packet = original;
    packet[fpsOffset] = 0;
    expectRejected ([&] { (void)decodePuppetMeshes (packet, 42); }, "timeline");
    // ABI v2 settings carry the full timeline as a JSON document.
    const auto tail = std::vector<uint8_t> (packet.begin () + timelineEnd, packet.end ());
    packet.resize (fpsOffset);
    packet[4] = 2;
    text (R"({"options":{"mode":"mirror","fps":24,"length":5,"events":[{"name":"ready","frame":1}]}})");
    packet.insert (packet.end (), tail.begin (), tail.end ());
    for (size_t index = 0; index < 8; ++index) {
	packet[8 + index] = static_cast<uint8_t> (static_cast<uint64_t> (packet.size ()) >> (8 * index));
    }
    const auto legacy = decodePuppetMeshes (packet, 42);
    const auto& legacyTimeline = legacy.settings->scene.camera.bloom.enabled->timelineEvents;
    require (legacyTimeline && legacyTimeline->events.size () == 2 && legacyTimeline->events.back ().dueFrame == 9,
	"legacy imported Scene timeline");
    setting.property->update (std::string ("off"), WallpaperEngine::Data::Model::DynamicValue::UpdateSource::Initialization);
    require (!setting.value->getBool (), "imported Scene property update");
}

void checkImportedParticleBehaviors () {
    std::string bytes;
    const auto word = [&bytes] (uint32_t value) {
	for (unsigned shift = 0; shift < 32; shift += 8) {
	    bytes.push_back (static_cast<char> (value >> shift));
	}
    };
    word (1);
    word (3); // LifetimeRandom
    word (3); word (0x3e800000); // min = 0.25
    word (3); word (0x3f000000); // max = 0.5
    word (1);
    word (0); // Movement
    word (3); word (0x3f400000); // drag = 0.75
    word (5); word (0); word (0x3f800000); word (0); // gravity = (0, 1, 0)
    const auto behaviors = decodeParticleBehaviors (bytes, {});
    require (behaviors.initializers.size () == 1 && behaviors.operators.size () == 1, "typed Particle behavior count");
    const auto* lifetime = dynamic_cast<const WallpaperEngine::Data::Model::LifetimeRandomInitializer*> (
	behaviors.initializers.front ().get ()
    );
    const auto* movement = dynamic_cast<const WallpaperEngine::Data::Model::MovementOperator*> (
	behaviors.operators.front ().get ()
    );
    require (lifetime && lifetime->min->value->getFloat () == 0.25f && lifetime->max->value->getFloat () == 0.5f,
	"typed Particle lifetime bounds");
    require (movement && movement->drag->value->getFloat () == 0.75f
	&& movement->gravity->value->getVec3 () == glm::vec3 (0, 1, 0), "typed Particle movement");
    bytes[4] = 127;
    expectRejected ([&] { (void)decodeParticleBehaviors (bytes, {}); }, "initializer tag");
}

void checkImportedMaterialConstants () {
    std::string bytes;
    const auto word = [&bytes] (uint32_t value) {
	for (unsigned shift = 0; shift < 32; shift += 8) {
	    bytes.push_back (static_cast<char> (value >> shift));
	}
    };
    const auto text = [&bytes, &word] (std::string_view value) {
	word (value.size ());
	bytes.append (value);
    };
    word (1);
    text ("tint");
    word (131); // Float with an event track.
    word (0x3f000000);
    word (30); // FPS
    word (9); // length
    word (4); // starts paused
    text ("paint");
    text ("");
    word (0);
    word (1);
    word (4);
    text (R"({"frame":4,"name":"painted"})");
    auto first = decodeMaterialConstants (bytes, {});
    auto second = decodeMaterialConstants (bytes, {});
    const auto& tint = *first.at ("tint");
    require (tint.value->getFloat () == 0.5f && tint.timelineEvents
	&& tint.timelineEvents->startPaused && tint.timelineEvents->name == "paint"
	&& tint.timelineEvents->events.size () == 1 && tint.timelineEvents->events[0].dueFrame == 4,
	"typed Material constant value and clock");
    require (tint.value.get () != second.at ("tint")->value.get (), "Material instances own their settings");
    bytes.push_back (0);
    expectRejected ([&] { (void)decodeMaterialConstants (bytes, {}); }, "trailing imported Material constant data");

    bytes.clear ();
    word (1);
    text ("tint");
    word (131);
    word (0x3f000000);
    word (24); word (5); word (18); // Mirror, prepared event order.
    text ("paint"); text (""); word (0);
    word (4);
    word (1); text (R"({"frame":1,"name":"first"})");
    word (1); text (R"({"frame":1,"name":"second"})");
    word (4); text (R"({"frame":4,"name":"third"})");
    word (5); text (R"({"frame":5,"name":"end"})");
    const auto returnOffset = bytes.size ();
    word (2); word (0); word (1);
    const auto prepared = decodeMaterialConstants (bytes, {});
    const auto& cues = prepared.at ("tint")->timelineEvents->events;
    require (cues.size () == 7 && cues[3].dueFrame == 5 && cues[4].dueFrame == 6
	&& cues[5].dueFrame == 9 && cues[6].dueFrame == 9 && cues[4].payload == cues[2].payload
	&& cues[5].payload == cues[0].payload && cues[6].payload == cues[1].payload,
	"prepared mirror order, endpoint and shared event payload");
    bytes[returnOffset + 8] = 0;
    expectRejected ([&] { (void)decodeMaterialConstants (bytes, {}); }, "timeline return order");
    bytes[returnOffset] = 3;
    expectRejected ([&] { (void)decodeMaterialConstants (bytes, {}); }, "timeline return index");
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
	std::tuple { 204, 1, "pose at slot 0" }, std::tuple { 256, 2, "at slot 1" },
    };
    for (const auto& [offset, value, error] : invalidFields) {
	auto invalid = frame;
	invalid[offset] = static_cast<uint8_t> (value);
	expectRejected ([&] { (void)decodeFrame (invalid, layout, fixedKey); }, error);
    }

    // Non-finite transform and vertex values using explicit IEEE-754 bytes.
    for (const auto& [offset, error] : std::array { std::pair { 92, "frame object" }, std::pair { 128, "frame object" },
						    std::pair { 196, "pose at slot" } }) {
	auto invalid = frame;
	constexpr std::array<uint8_t, 4> nan { 0, 0, 0xc0, 0x7f };
	std::ranges::copy (nan, invalid.begin () + offset);
	expectRejected ([&] { (void)decodeFrame (invalid, layout, fixedKey); }, error);
    }

    auto trailing = frame;
    auto invalidZoom = frame;
    std::ranges::fill (std::span (invalidZoom).last<36> ().first<4> (), 0);
    expectRejected ([&] { (void)decodeFrame (invalidZoom, layout, fixedKey); }, "camera zoom");
    auto invalidOrigin = frame;
    std::ranges::copy (std::array<uint8_t, 4> { 0, 0, 0xc0, 0x7f }, invalidOrigin.end () - 24);
    expectRejected ([&] { (void)decodeFrame (invalidOrigin, layout, fixedKey); }, "camera origin");
    auto invalidOrientation = frame;
    std::ranges::fill (std::span (invalidOrientation).last<20> ().first<16> (), 0);
    expectRejected ([&] { (void)decodeFrame (invalidOrientation, layout, fixedKey); }, "camera orientation");
    auto invalidSelection = frame;
    invalidSelection[invalidSelection.size () - 4] = 2;
    expectRejected ([&] { (void)decodeFrame (invalidSelection, layout, fixedKey); }, "camera orientation");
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
	    for (const auto& value : object.puppetPositions ()) {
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
		{ "alpha", object.alpha },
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
    std::array<InputObject, 4> inputs { {
	{ { 3, 4, -0.0f }, { 1, 1, 1 }, { 0, 0, 0.25f }, true, { { 7, 1, 0.5f, true, -0.125f } } },
	{ { 11, -7, -0.0f }, { 2, 3, 1 }, { 0, 0, 0 }, false, {} },
	{ { 0, 1, -0.0f }, { 1, 1, 1 }, { 0, 0, 2 }, true, {} },
	{ { 1, 2, -0.0f }, { 1, 1, 1 }, { 0, 0, 0 }, false, {} },
    } };
    for (auto& input : inputs) {
	input.scaleTimelineTime = 0.125f;
	input.scriptWroteAngles = true;
	input.visibilityTimelineTime = 0.25f;
	input.scriptWroteVisible = true;
	input.alpha = 0.5f;
	input.alphaTimelineTime = 0.375f;
	input.scriptWroteAlpha = true;
	input.zoom = 1.5f;
	input.zoomTimelineTime = 0.75f;
	input.scriptWroteZoom = true;
    }
    require (
	encodeInputSnapshot (layout, key, 0.25f, inputs) == readPacket (directory / "input.bin"),
	"C++ snapshot bytes differ from Rust input packet"
    );
}

void checkCanonicalMeshFixture (const std::filesystem::path& path) {
    const auto assets = decodePuppetMeshes (readPacket (path), 0x1122334455667788);
    const auto& meshes = assets.meshes;
    require (assets.order && assets.order->ids == std::vector<int32_t> { -7, 0, 5 }, "canonical object slots");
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
	checkImportedObjectOrder ();
	checkSeparateRenderOrder ();
	checkImportedParticleSheet ();
	checkImportedChildParticleSheet ();
	checkImportedPuppetEvents ();
	checkLoopedPuppetEventBounds ();
	checkImportedSceneSettings ();
	checkImportedMaterialConstants ();
	checkImportedParticleBehaviors ();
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
