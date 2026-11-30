#include <catch2/catch_approx.hpp>
#include <catch2/catch_test_macros.hpp>

#include "WallpaperEngine/Data/Builders/ColorBuilder.h"
#include "WallpaperEngine/Data/Model/Property.h"
#include "WallpaperEngine/Data/Parsers/PropertyParser.h"

using WallpaperEngine::Data::Builders::ColorBuilder;
using WallpaperEngine::Data::JSON::JSON;
using WallpaperEngine::Data::Model::DynamicValue;
using WallpaperEngine::Data::Model::PropertyCombo;
using WallpaperEngine::Data::Parsers::PropertyParser;

TEST_CASE ("Bool properties without a value default to false") {
    const JSON propertyData = {
	{ "type", "bool" },
	{ "text", "Enabled" },
    };

    const auto property = PropertyParser::parse (propertyData, "enabled");

    REQUIRE (property != nullptr);
    CHECK (property->getType () == DynamicValue::Boolean);
    CHECK_FALSE (property->getBool ());
}

TEST_CASE ("Directory properties are parsed as file-like properties") {
    const JSON propertyData = {
	{ "type", "directory" },
	{ "text", "Folder" },
    };

    const auto property = PropertyParser::parse (propertyData, "folder");

    REQUIRE (property != nullptr);
    CHECK (property->dump ().find ("folder - file") != std::string::npos);
}

TEST_CASE ("Text input properties default to empty and preserve the supplied text", "[puppet-warp]") {
    const auto empty = PropertyParser::parse (JSON { { "type", "textinput" } }, "caption");
    const auto caption = PropertyParser::parse (JSON { { "type", "textinput" }, { "value", "Caption" } }, "caption");

    REQUIRE (empty != nullptr);
    REQUIRE (caption != nullptr);
    CHECK (empty->toString ().empty ());
    CHECK (caption->toString () == "Caption");
}

TEST_CASE ("Combo properties expose string keys for scene conditions and CLI overrides", "[property-parser]") {
    const auto property = PropertyParser::parse (
	JSON::parse (R"({
            "type": "combo",
            "value": 2,
            "options": [{"value": "2", "label": "String"}, {"value": 2, "label": "Number"}]
        })"),
	"mode"
    );

    REQUIRE (property != nullptr);
    REQUIRE (property->is<PropertyCombo> ());
    auto* combo = property->as<PropertyCombo> ();
    REQUIRE (combo->getSelectedOption () != nullptr);
    CHECK (combo->getType () == DynamicValue::String);
    CHECK (combo->getString () == "2");
    CHECK (combo->getSelectedOption ()->label == "Number");

    property->update (std::string ("2"), DynamicValue::User);
    REQUIRE (combo->getSelectedOption () != nullptr);
    CHECK (combo->getString () == "2");
    CHECK (combo->getSelectedOption ()->label == "String");
}

TEST_CASE ("Combo properties match equivalent numbers across JSON number kinds", "[property-parser]") {
    const auto property = PropertyParser::parse (
	JSON::parse (R"({
            "type": "combo",
            "value": -0.0,
            "options": [{"value": "0", "label": "String"}, {"value": 0, "label": "Number"}]
        })"),
	"mode"
    );

    REQUIRE (property != nullptr);
    REQUIRE (property->is<PropertyCombo> ());
    const auto* combo = property->as<PropertyCombo> ();
    REQUIRE (combo->getSelectedOption () != nullptr);
    CHECK (combo->getString () == "0");
    CHECK (combo->getSelectedOption ()->label == "Number");
}

TEST_CASE ("Combo properties keep adjacent large integer options distinct", "[property-parser]") {
    const auto property = PropertyParser::parse (
	JSON::parse (R"({
            "type": "combo",
            "value": 9007199254740993,
            "options": [
                {"value": 9007199254740992.0, "label": "Rounded"},
                {"value": 9007199254740993, "label": "Exact"}
            ]
        })"),
	"mode"
    );

    REQUIRE (property != nullptr);
    REQUIRE (property->is<PropertyCombo> ());
    const auto* option = property->as<PropertyCombo> ()->getSelectedOption ();
    REQUIRE (option != nullptr);
    REQUIRE (std::holds_alternative<uint64_t> (option->selection.value));
    CHECK (std::get<uint64_t> (option->selection.value) == 9007199254740993ULL);
    CHECK (option->label == "Exact");
}

TEST_CASE ("Hex colors preserve their RGB channels and alpha", "[property-parser]") {
    for (const auto* text : { "#f00", "#ff0000" }) {
	const auto color = ColorBuilder::parse (text, 0.25f);
	CHECK (color.r == 1.0f);
	CHECK (color.g == 0.0f);
	CHECK (color.b == 0.0f);
	CHECK (color.a == 0.25f);
    }

    const auto shorthand = ColorBuilder::parse ("#f008", 0.25f);
    CHECK (shorthand.r == 1.0f);
    CHECK (shorthand.g == 0.0f);
    CHECK (shorthand.b == 0.0f);
    CHECK (shorthand.a == Catch::Approx (136.0f / 255.0f));

    const auto rgba = ColorBuilder::parse ("#12ab3480", 0.25f);
    CHECK (rgba.r == Catch::Approx (18.0f / 255.0f));
    CHECK (rgba.g == Catch::Approx (171.0f / 255.0f));
    CHECK (rgba.b == Catch::Approx (52.0f / 255.0f));
    CHECK (rgba.a == Catch::Approx (128.0f / 255.0f));

    const auto white = ColorBuilder::parse ("#ffffffff");
    CHECK (white.r == 1.0f);
    CHECK (white.g == 1.0f);
    CHECK (white.b == 1.0f);
    CHECK (white.a == 1.0f);
    CHECK_THROWS_AS (ColorBuilder::parse ("#01ffzz"), std::invalid_argument);
}

TEST_CASE ("Color properties preserve normalized integer components", "[property-parser]") {
    const auto property = PropertyParser::parse (JSON { { "type", "color" }, { "value", "1 1 1" } }, "tint");
    REQUIRE (property != nullptr);
    CHECK (property->getVec4 () == glm::vec4 (1.0f));

    property->update (std::string ("1 0 1 0"), DynamicValue::User);
    CHECK (property->getVec4 () == glm::vec4 (1.0f, 0.0f, 1.0f, 0.0f));

    property->update (std::string ("255 128 0"), DynamicValue::User);
    CHECK (property->getVec4 () == glm::vec4 (1.0f, 128.0f / 255.0f, 0.0f, 1.0f));

    const auto sceneColor = ColorBuilder::parse ("1 1 1");
    CHECK (sceneColor.r == 1.0f / 255.0f);
    CHECK (sceneColor.g == 1.0f / 255.0f);
    CHECK (sceneColor.b == 1.0f / 255.0f);
}
