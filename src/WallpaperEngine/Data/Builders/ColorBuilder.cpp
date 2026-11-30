#include "ColorBuilder.h"
#include "VectorBuilder.h"

#include <algorithm>
#include <charconv>
#include <cstdint>
#include <glm/vec3.hpp>
#include <stdexcept>
#include <string_view>

const WallpaperEngine::Data::Model::Color WallpaperEngine::Data::Builders::ColorBuilder::White
    = WallpaperEngine::Data::Model::Color (1.0f, 1.0f, 1.0f, 1.0f);
const WallpaperEngine::Data::Model::Color WallpaperEngine::Data::Builders::ColorBuilder::Black
    = WallpaperEngine::Data::Model::Color (0.0f, 0.0f, 0.0f, 1.0f);

namespace {
using WallpaperEngine::Data::Builders::VectorBuilder;

WallpaperEngine::Data::Model::Color parseHexColor (std::string_view digits, float alpha) {
    const bool shortForm = digits.size () == 3 || digits.size () == 4;
    const bool hasAlpha = digits.size () == 4 || digits.size () == 8;
    if (!shortForm && digits.size () != 6 && digits.size () != 8) {
	throw std::invalid_argument ("Invalid CSS color notation");
    }

    uint32_t packed = 0;
    const auto* end = digits.data () + digits.size ();
    const auto parsed = std::from_chars (digits.data (), end, packed, 16);
    if (parsed.ec != std::errc {} || parsed.ptr != end) {
	throw std::invalid_argument ("Invalid CSS color notation");
    }

    const unsigned componentBits = shortForm ? 4 : 8;
    const uint32_t componentMask = (1u << componentBits) - 1;
    const auto component = [=] (unsigned offset) {
	return static_cast<float> ((packed >> (offset * componentBits)) & componentMask)
	    / static_cast<float> (componentMask);
    };
    const unsigned red = hasAlpha ? 3 : 2;
    return { component (red), component (red - 1), component (red - 2), hasAlpha ? component (0) : alpha };
}

WallpaperEngine::Data::Model::Color parseColor (const std::string& value, float alpha, bool normalizedIntegers) {
    if (value.starts_with ('#')) {
	return parseHexColor (std::string_view (value).substr (1), alpha);
    }

    auto copy = value;

    // replace the actual separators with spaces to normalize them
    if (copy.find (',') != std::string::npos) {
	// replace comma separator with spaces so it's
	std::ranges::replace (copy, ',', ' ');
    }

    int vectorSize = VectorBuilder::preparseSize (copy);

    if (vectorSize != 3 && vectorSize != 4) {
	throw std::invalid_argument ("Invalid color value");
    }

    if (copy.find ('.') == std::string::npos) {
	const auto final = vectorSize == 3 ? glm::ivec4 (VectorBuilder::parse<glm::ivec3> (copy), alpha * 255)
					   : VectorBuilder::parse<glm::ivec4> (copy);

	if (normalizedIntegers && final.r >= 0 && final.r <= 1 && final.g >= 0 && final.g <= 1 && final.b >= 0
	    && final.b <= 1 && (vectorSize == 3 || (final.a >= 0 && final.a <= 1))) {
	    return { final.r, final.g, final.b, vectorSize == 3 ? alpha : final.a };
	}
	return { final.r / 255.0f, final.g / 255.0f, final.b / 255.0f, final.a / 255.0f };
    }

    return WallpaperEngine::Data::Model::Color (
	vectorSize == 3 ? glm::vec4 (VectorBuilder::parse<glm::vec3> (copy), alpha)
			: VectorBuilder::parse<glm::vec4> (copy)
    );
}
}

WallpaperEngine::Data::Model::Color
WallpaperEngine::Data::Builders::ColorBuilder::parse (const std::string& value, float alpha) {
    return parseColor (value, alpha, false);
}

WallpaperEngine::Data::Model::Color
WallpaperEngine::Data::Builders::ColorBuilder::parseProperty (const std::string& value) {
    return parseColor (value, 1.0f, true);
}
