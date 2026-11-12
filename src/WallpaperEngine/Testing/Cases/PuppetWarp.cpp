#include <catch2/catch_test_macros.hpp>

#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Parsers/ObjectParser.h"
#include "WallpaperEngine/Data/Parsers/PuppetParser.h"

#include "WallpaperEngine/Data/Parsers/WallpaperParser.h"
#include "WallpaperEngine/Render/Objects/ImageGeometry.h"
#include "WallpaperEngine/Render/Objects/PuppetAnimation.h"
#include "WallpaperEngine/Render/Objects/TextGeometry.h"
#include <bit>
#include <limits>

#include <catch2/catch_approx.hpp>
#include <glm/gtc/constants.hpp>

using WallpaperEngine::Assets::AssetLocator;
using WallpaperEngine::Data::JSON::JSON;
using WallpaperEngine::Data::Model::Project;
using WallpaperEngine::Data::Model::Scene;
using WallpaperEngine::Data::Model::Text;
using WallpaperEngine::Data::Parsers::ObjectParser;
using WallpaperEngine::Data::Parsers::parsePuppet;
using WallpaperEngine::Data::Parsers::WallpaperParser;
using WallpaperEngine::FileSystem::Container;

TEST_CASE ("Text padding accepts a scalar string on both axes", "[puppet-warp]") {
    const Project project {};
    const auto object = ObjectParser::parse (
	JSON {
	    { "id", 1 }, { "name", "caption" }, { "text", "Caption" }, { "particle", "None" }, { "padding", "12.5" } },
	project
    );

    REQUIRE (object->is<Text> ());
    CHECK (object->as<Text> ()->padding == glm::vec2 (12.5f));
}

TEST_CASE ("Scenes without explicit orthogonal projection select automatic sizing", "[puppet-warp]") {
    auto assets = std::make_unique<Container> ();
    assets->getVFS ().add (
	"scene.json",
	JSON {
	    { "camera", { { "center", "0 0 0" }, { "eye", "0 0 1" }, { "up", "0 1 0" } } },
	    { "general", JSON::object () },
	    { "objects", JSON::array () },
	}
    );
    Project project { .type = Project::Type_Scene,
		      .assetLocator = std::make_unique<AssetLocator> (std::move (assets)) };

    const auto wallpaper = WallpaperParser::parse ("scene.json", project);

    REQUIRE (wallpaper->is<Scene> ());
    const auto& projection = wallpaper->as<Scene> ()->camera.projection;
    CHECK (projection.isAuto);
    CHECK (projection.width == 0);
    CHECK (projection.height == 0);
}

namespace {
void appendU32 (std::string& bytes, uint32_t value) {
    for (unsigned int shift = 0; shift < 32; shift += 8) {
	bytes.push_back (static_cast<char> (value >> shift));
    }
}

void appendFloat (std::string& bytes, float value) { appendU32 (bytes, std::bit_cast<uint32_t> (value)); }

void appendString (std::string& bytes, std::string_view value) {
    bytes.append (value);
    bytes.push_back ('\0');
}

std::string puppetFixture (std::string_view meshVersion, bool hasBoneMetadata, bool hasLongFooter) {
    std::string data;
    appendString (data, meshVersion);
    const bool compactVertex = meshVersion == "MDLV0013";
    const uint32_t stride = compactVertex ? 52 : 80;
    appendU32 (data, 0);
    appendU32 (data, 3 * stride);

    for (int i = 0; i < 3; ++i) {
	appendFloat (data, static_cast<float> (i));
	appendFloat (data, 2.0f);
	appendFloat (data, 0.0f);
	if (!compactVertex) {
	    data.append (28, '\0');
	}
	appendU32 (data, 1);
	data.append (12, '\0');
	appendFloat (data, 1.0f);
	data.append (12, '\0');
	appendFloat (data, 0.5f);
	appendFloat (data, 0.75f);
    }
    appendU32 (data, 6);
    data.append ({ '\0', '\0', '\1', '\0', '\2', '\0' });

    appendString (data, hasBoneMetadata ? "MDLS0003" : "MDLS0001");
    appendU32 (data, 0);
    appendU32 (data, 2);
    for (int i = 0; i < 2; ++i) {
	appendString (data, i == 0 ? "root" : "child");
	appendU32 (data, 0);
	appendU32 (data, i == 0 ? UINT32_MAX : 0);
	appendU32 (data, 64);
	for (int element = 0; element < 16; ++element) {
	    appendFloat (data, element % 5 == 0 ? 1.0f : 0.0f);
	}
	appendString (data, hasBoneMetadata ? R"({"bone":"metadata"})" : "");
    }

    appendString (data, hasLongFooter ? "MDLA0006" : "MDLA0001");
    appendU32 (data, 0);
    appendU32 (data, 2);
    for (uint32_t id : { 7, 256 }) {
	appendU32 (data, id);
	appendU32 (data, 0);
	appendString (data, "animation");
	appendString (data, "loop");
	appendFloat (data, 2.0f);
	appendU32 (data, 1);
	appendU32 (data, 0);
	appendU32 (data, 2);
	for (int bone = 0; bone < 2; ++bone) {
	    appendU32 (data, 0);
	    appendU32 (data, 72);
	    for (int frame = 0; frame < 2; ++frame) {
		appendFloat (data, frame == 0 ? 0.0f : 4.0f);
		data.append (20, '\0');
		for (int axis = 0; axis < 3; ++axis) {
		    appendFloat (data, 1.0f);
		}
	    }
	}
	data.append (hasLongFooter ? 35 : 4, '\0');
    }
    return data;
}
}

TEST_CASE ("Puppet meshes retain skin weights and read both skeleton and animation formats", "[puppet-warp]") {
    for (std::string_view meshVersion : { "MDLV0013", "MDLV0021", "MDLV0023" }) {
	CAPTURE (meshVersion);
	const bool newer = meshVersion != "MDLV0013";
	const auto model = parsePuppet (puppetFixture (meshVersion, newer, newer));

	REQUIRE (model.vertices.size () == 3);
	CHECK (model.vertices[2].position == glm::vec3 (2.0f, 2.0f, 0.0f));
	CHECK (model.vertices[2].uv == glm::vec2 (0.5f, 0.75f));
	CHECK (model.vertices[2].bones.x == 1);
	CHECK (model.vertices[2].weights.x == 1.0f);
	CHECK (model.indices == std::vector<uint16_t> { 0, 1, 2 });
	REQUIRE (model.bones.size () == 2);
	CHECK (model.bones[1].parent == 0);
	REQUIRE (model.clips.size () == 2);
	CHECK (model.clips[1].id == 256);
	CHECK (model.clips[1].fps == 2.0f);
	CHECK (model.clips[1].loop);
	CHECK (model.clips[1].tracks[1][1].position.x == 4.0f);
    }
}

TEST_CASE ("Puppet layers combine skin weights, hierarchy, playback rates and blend modes", "[puppet-warp]") {
    using WallpaperEngine::Render::Objects::PuppetLayer;
    using WallpaperEngine::Render::Objects::skinPuppet;

    auto model = parsePuppet (puppetFixture ("MDLV0021", true, true));
    REQUIRE (model.vertices.size () == 3);
    model.vertices[2].bones = { 0, 1, 0, 0 };
    model.vertices[2].weights = { 0.5f, 0.5f, 0.0f, 0.0f };

    const PuppetLayer layers[] = {
	{ .animationId = 7, .rate = 1.0f, .blend = 0.5f, .visible = true, .additive = false },
	{ .animationId = 256, .rate = 2.0f, .blend = 0.5f, .visible = true, .additive = true },
	{ .animationId = 7, .rate = 2.0f, .blend = 1.0f, .visible = false, .additive = false },
    };
    std::vector<glm::vec3> positions;
    skinPuppet (model, layers, 0.125f, positions);

    REQUIRE (positions.size () == 3);
    CHECK (positions[2] == glm::vec3 (4.25f, -2.0f, 0.0f));
}

TEST_CASE ("Text grows downward from its scene anchor", "[puppet-warp]") {
    using WallpaperEngine::Render::Objects::textModelMatrix;
    using WallpaperEngine::Render::Objects::textQuadVertices;

    const auto model = textModelMatrix ({ 50.0f, 30.0f, 0.0f }, { 1.0f, 2.0f, 1.0f }, 0.0f, { 100.0f, 80.0f });
    const auto quad = textQuadVertices ({ 20.0f, 10.0f });
    const auto top = model * glm::vec4 (quad[0], quad[1], 0.0f, 1.0f);
    const auto bottom = model * glm::vec4 (quad[8], quad[9], 0.0f, 1.0f);

    CHECK (top == glm::vec4 (-10.0f, 10.0f, 0.0f, 1.0f));
    CHECK (bottom == glm::vec4 (10.0f, 30.0f, 0.0f, 1.0f));
    CHECK (quad[3] == 0.0f);
    CHECK (quad[11] == 1.0f);
    const glm::vec2 edge1 (quad[4] - quad[0], quad[5] - quad[1]);
    const glm::vec2 edge2 (quad[8] - quad[0], quad[9] - quad[1]);
    CHECK (edge1.x * edge2.y - edge1.y * edge2.x > 0.0f);
}

TEST_CASE ("A positive text rotation matches the image coordinate system", "[puppet-warp]") {
    using WallpaperEngine::Render::Objects::textModelMatrix;
    using WallpaperEngine::Render::Objects::textQuadVertices;

    const auto model
	= textModelMatrix ({ 50.0f, 40.0f, 0.0f }, { 1.0f, 1.0f, 1.0f }, glm::half_pi<float> (), { 100.0f, 80.0f });
    const auto right = model * glm::vec4 (10.0f, 0.0f, 0.0f, 1.0f);
    const auto quad = textQuadVertices ({ 20.0f, 10.0f });
    const auto glyphDepth = model * glm::vec4 (0.0f, quad[9] - quad[1], 0.0f, 0.0f);

    CHECK (right.x == Catch::Approx (0.0f).margin (0.0001f));
    CHECK (right.y == Catch::Approx (-10.0f));
    CHECK (glyphDepth.x == Catch::Approx (10.0f));
    CHECK (glyphDepth.y == Catch::Approx (0.0f).margin (0.0001f));
}

TEST_CASE ("An explicitly hidden puppet layer preserves the bind pose", "[puppet-warp]") {
    using WallpaperEngine::Render::Objects::PuppetLayer;
    using WallpaperEngine::Render::Objects::skinPuppet;

    const auto model = parsePuppet (puppetFixture ("MDLV0021", true, true));
    const PuppetLayer hidden { .animationId = 7, .rate = 1.0f, .blend = 1.0f, .visible = false, .additive = false };
    const PuppetLayer unknown { .animationId = 99, .rate = 1.0f, .blend = 1.0f, .visible = true, .additive = false };
    std::vector<glm::vec3> positions;

    skinPuppet (model, { &hidden, 1 }, 0.25f, positions);
    REQUIRE (positions.size () == 3);
    CHECK (positions[2] == glm::vec3 (2.0f, -2.0f, 0.0f));

    skinPuppet (model, {}, 0.25f, positions);
    CHECK (positions[2] == glm::vec3 (6.0f, -2.0f, 0.0f));

    skinPuppet (model, { &unknown, 1 }, 0.25f, positions);
    CHECK (positions[2] == glm::vec3 (6.0f, -2.0f, 0.0f));
}

TEST_CASE ("Authored image geometry takes precedence over texture and model sizes", "[puppet-warp]") {
    using WallpaperEngine::Render::Objects::imageGeometrySize;

    const glm::vec2 authored (120.0f, 70.0f);
    const glm::vec2 texture (512.0f, 512.0f);
    const glm::vec2 model (300.0f, 200.0f);
    CHECK (imageGeometrySize (authored, texture, model) == authored);
    CHECK (imageGeometrySize ({ 0.0f, 70.0f }, texture, model) == texture);
    CHECK (imageGeometrySize ({ 0.0f, 0.0f }, std::nullopt, model) == model);
}

TEST_CASE ("Invalid puppet mesh data cannot supply render vertices", "[puppet-warp]") {
    auto data = puppetFixture ("MDLV0013", false, false);

    SECTION ("The triangle index buffer is truncated") {
	data.resize (data.find ("MDLS") - 1);
	CHECK_THROWS (parsePuppet (data));
    }

    SECTION ("A triangle points past the end of the vertex buffer") {
	data[data.find ("MDLS") - 2] = 3;
	CHECK_THROWS (parsePuppet (data));
    }

    SECTION ("A vertex position is non-finite") {
	std::string nonFinite;
	appendFloat (nonFinite, std::numeric_limits<float>::infinity ());
	constexpr size_t firstVertex = 9 + 8;
	data.replace (firstVertex, nonFinite.size (), nonFinite);
	CHECK_THROWS (parsePuppet (data));
    }
}

TEST_CASE ("A malformed optional puppet rig leaves the bind mesh drawable", "[puppet-warp]") {
    auto data = puppetFixture ("MDLV0021", true, true);

    SECTION ("A bone cannot parent itself") {
	const auto childParent = data.find ("child") + sizeof ("child") + sizeof (uint32_t);
	data[childParent] = 1;
    }

    SECTION ("Animation keyframes are truncated") { data.resize (data.size () - 35 - sizeof (float)); }

    SECTION ("An animation frame rate is non-finite") {
	std::string nonFinite;
	appendFloat (nonFinite, std::numeric_limits<float>::quiet_NaN ());
	const auto frameRate = data.find ("loop") + sizeof ("loop");
	data.replace (frameRate, nonFinite.size (), nonFinite);
    }

    const auto model = parsePuppet (data);
    CHECK (model.vertices.size () == 3);
    CHECK (model.indices == std::vector<uint16_t> { 0, 1, 2 });
    CHECK (model.bones.empty ());
    CHECK (model.clips.empty ());
}

TEST_CASE ("Image parsing keeps the authored size and puppet layer settings", "[puppet-warp]") {
    using WallpaperEngine::Data::Model::Image;

    auto assets = std::make_unique<Container> ();
    assets->getVFS ().add ("material.json", JSON { { "passes", JSON::array ({ { { "shader", "genericimage3" } } }) } });
    assets->getVFS ().add (
	"model.json",
	JSON {
	    { "material", "material.json" },
	    { "puppet", "model.mdl" },
	    { "width", 512 },
	    { "height", 512 },
	    { "cropoffset", "8 12" },
	}
    );
    Project project { .assetLocator = std::make_unique<AssetLocator> (std::move (assets)) };

    const auto image = ObjectParser::parse (
	JSON::parse (R"({
            "id": 1,
            "name": "puppet",
            "image": "model.json",
            "size": "120 70",
            "animationlayers": [
                {"id": 1, "animation": 7, "rate": 2, "blend": 0.5, "visible": true, "additive": true},
                {"id": 2, "animation": 256}
            ]
        })"),
	project
    );

    REQUIRE (image->is<Image> ());
    const auto& parsed = *image->as<Image> ();
    CHECK (parsed.size == glm::vec2 (120.0f, 70.0f));
    CHECK (parsed.model->cropoffset == glm::vec2 (8.0f, 12.0f));
    REQUIRE (parsed.animationLayers.size () == 2);
    const auto& active = *parsed.animationLayers[0];
    CHECK (active.animation->value->getInt () == 7);
    CHECK (active.rate->value->getFloat () == 2.0f);
    CHECK (active.blend->value->getFloat () == 0.5f);
    CHECK (active.visible->value->getBool ());
    CHECK (active.additive);
    CHECK_FALSE (parsed.animationLayers[1]->additive);
}
