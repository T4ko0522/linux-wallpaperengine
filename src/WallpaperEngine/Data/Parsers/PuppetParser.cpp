#include "PuppetParser.h"

#include <bit>
#include <cmath>
#include <glm/gtc/matrix_inverse.hpp>
#include <stdexcept>
#include <utility>

using namespace WallpaperEngine::Data::Model;

namespace {
constexpr size_t markerSize = 9;

class PuppetReader {
public:
    explicit PuppetReader (std::string_view data) : m_data (data) { }

    [[nodiscard]] size_t remaining () const { return m_data.size (); }

    std::string_view take (size_t count) {
	if (count > m_data.size ()) {
	    throw std::runtime_error ("Truncated puppet model");
	}
	const auto result = m_data.substr (0, count);
	m_data.remove_prefix (count);
	return result;
    }

    uint32_t u32 () {
	const auto bytes = take (4);
	uint32_t value = 0;
	for (unsigned int i = 0; i < 4; ++i) {
	    value |= static_cast<uint32_t> (static_cast<unsigned char> (bytes[i])) << (8 * i);
	}
	return value;
    }

    float number () {
	const auto result = std::bit_cast<float> (u32 ());
	if (!std::isfinite (result)) {
	    throw std::runtime_error ("Non-finite value in puppet model");
	}
	return result;
    }

    glm::vec3 vector () { return { number (), number (), number () }; }

    std::string_view string () {
	const auto end = m_data.find ('\0');
	if (end == std::string_view::npos) {
	    throw std::runtime_error ("Unterminated string in puppet model");
	}
	const auto result = take (end);
	take (1);
	return result;
    }

private:
    std::string_view m_data;
};

struct VertexLayout {
    size_t stride;
    size_t bonesOffset;
};

PuppetModel parseMesh (std::string_view data, VertexLayout layout) {
    // The prefix before the vertex block differs between MDLV versions.
    // Locate a block with the expected layout and in-range triangle indices.
    for (size_t offset = markerSize; offset + 12 < data.size (); ++offset) {
	PuppetReader block (data.substr (offset));
	block.u32 (); // section offset
	const auto vertexBytes = block.u32 ();
	if (vertexBytes == 0 || vertexBytes % layout.stride != 0 || vertexBytes > block.remaining () - 4) {
	    continue;
	}

	const auto vertices = block.take (vertexBytes);
	const auto indexBytes = block.u32 ();
	if (indexBytes == 0 || indexBytes % 6 != 0 || indexBytes > block.remaining ()) {
	    continue;
	}

	PuppetModel model;
	const auto vertexCount = vertexBytes / layout.stride;
	const auto indices = block.take (indexBytes);
	model.indices.reserve (indexBytes / 2);
	for (size_t index = 0; index < indices.size (); index += 2) {
	    const auto low = static_cast<unsigned char> (indices[index]);
	    const auto high = static_cast<unsigned char> (indices[index + 1]);
	    const auto value = static_cast<uint16_t> (low | (high << 8));
	    if (value >= vertexCount) {
		break;
	    }
	    model.indices.push_back (value);
	}
	if (model.indices.size () != indexBytes / 2) {
	    continue;
	}

	model.vertices.reserve (vertexCount);
	for (size_t index = 0; index < vertexCount; ++index) {
	    const auto record = vertices.substr (index * layout.stride, layout.stride);
	    PuppetReader position (record);
	    PuppetReader skin (record.substr (layout.bonesOffset));
	    model.vertices.push_back (
		{
		    .position = position.vector (),
		    .uv = {},
		    .bones = { skin.u32 (), skin.u32 (), skin.u32 (), skin.u32 () },
		    .weights = { skin.number (), skin.number (), skin.number (), skin.number () },
		}
	    );
	    model.vertices.back ().uv = { skin.number (), skin.number () };
	}
	return model;
    }
    throw std::runtime_error ("Could not find a usable MDLV mesh block");
}

std::vector<PuppetBone> parseSkeleton (PuppetReader& skeleton, bool hasMetadata) {
    skeleton.u32 (); // section offset
    const auto count = skeleton.u32 ();
    if (count == 0 || count > 256) {
	throw std::runtime_error ("Invalid puppet bone count");
    }
    std::vector<PuppetBone> bones;
    std::vector<glm::mat4> bindWorld;
    bones.reserve (count);
    bindWorld.reserve (count);
    for (uint32_t index = 0; index < count; ++index) {
	skeleton.string (); // name
	skeleton.u32 (); // flags
	const auto parent = std::bit_cast<int32_t> (skeleton.u32 ());
	if (parent < -1 || parent >= static_cast<int32_t> (index) || skeleton.u32 () != 64) {
	    throw std::runtime_error ("Invalid puppet bone record");
	}

	glm::mat4 bindLocal;
	for (int column = 0; column < 4; ++column) {
	    for (int row = 0; row < 4; ++row) {
		bindLocal[column][row] = skeleton.number ();
	    }
	}
	if (hasMetadata) {
	    skeleton.string (); // per-bone JSON
	} else {
	    skeleton.take (1); // separator
	}

	bindWorld.push_back (parent < 0 ? bindLocal : bindWorld[parent] * bindLocal);
	const auto determinant = glm::determinant (bindWorld.back ());
	if (!std::isfinite (determinant) || determinant == 0.0f) {
	    throw std::runtime_error ("Singular puppet bind matrix");
	}
	bones.push_back ({ parent, bindLocal, glm::inverse (bindWorld.back ()) });
    }
    return bones;
}

PuppetClip parseClip (PuppetReader& animation, size_t boneCount) {
    const auto id = animation.u32 ();
    animation.u32 (); // flags
    animation.string (); // name
    const auto loop = animation.string () == "loop";
    const auto fps = animation.number ();
    animation.u32 (); // last frame number
    animation.u32 (); // unknown
    if (animation.u32 () != boneCount) {
	throw std::runtime_error ("Puppet animation track count differs from its skeleton");
    }

    PuppetClip clip { .id = id, .fps = fps > 0.0f ? fps : 30.0f, .loop = loop, .tracks = {} };
    clip.tracks.reserve (boneCount);
    constexpr size_t keyframeSize = 36;
    for (size_t index = 0; index < boneCount; ++index) {
	animation.u32 (); // track offset
	const auto trackBytes = animation.u32 ();
	if (trackBytes % keyframeSize != 0) {
	    throw std::runtime_error ("Invalid puppet animation track length");
	}
	PuppetReader track (animation.take (trackBytes));
	auto& frames = clip.tracks.emplace_back ();
	frames.reserve (trackBytes / keyframeSize);
	while (track.remaining () != 0) {
	    frames.push_back ({ track.vector (), track.vector (), track.vector () });
	}
    }
    return clip;
}

void parseRig (PuppetModel& model, std::string_view data) {
    const auto skeletonVersion = data.substr (0, markerSize - 1);
    if (skeletonVersion != "MDLS0001" && skeletonVersion != "MDLS0003") {
	return;
    }
    PuppetReader skeleton (data.substr (markerSize));
    auto bones = parseSkeleton (skeleton, skeletonVersion == "MDLS0003");

    const auto animationOffset = data.find ("MDLA", data.size () - skeleton.remaining ());
    if (animationOffset == std::string_view::npos || data.size () - animationOffset < markerSize) {
	return;
    }
    const auto animationVersion = data.substr (animationOffset, markerSize - 1);
    if (animationVersion != "MDLA0001" && animationVersion != "MDLA0006") {
	return;
    }
    PuppetReader animation (data.substr (animationOffset + markerSize));
    animation.u32 (); // section offset
    const auto count = animation.u32 ();
    if (count > 64) {
	throw std::runtime_error ("Invalid puppet animation count");
    }
    std::vector<PuppetClip> clips;
    clips.reserve (count);
    for (uint32_t index = 0; index < count; ++index) {
	auto clip = parseClip (animation, bones.size ());
	const auto frames = clip.tracks.front ().size ();
	bool consistent = frames != 0;
	for (const auto& track : clip.tracks) {
	    consistent = consistent && track.size () == frames;
	}
	if (consistent) {
	    clips.push_back (std::move (clip));
	}
	if (index + 1 < count) {
	    animation.take (animationVersion == "MDLA0001" ? 4 : 35);
	}
    }

    model.bones = std::move (bones);
    model.clips = std::move (clips);
}
}

PuppetModel WallpaperEngine::Data::Parsers::parsePuppet (std::string_view data) {
    if (data.size () < markerSize) {
	throw std::runtime_error ("Truncated MDLV header");
    }
    const auto version = data.substr (0, markerSize - 1);
    VertexLayout layout;
    if (version == "MDLV0013") {
	layout = { 52, 12 };
    } else if (version == "MDLV0021" || version == "MDLV0023") {
	layout = { 80, 40 };
    } else {
	throw std::runtime_error ("Unsupported MDLV version");
    }

    const auto skeletonOffset = data.find ("MDLS", markerSize);
    auto model = parseMesh (data.substr (0, skeletonOffset), layout);
    if (skeletonOffset != std::string_view::npos && data.size () - skeletonOffset >= markerSize) {
	try {
	    parseRig (model, data.substr (skeletonOffset));
	} catch (const std::runtime_error&) {
	    // The mesh remains drawable in its bind pose if the optional rig is malformed.
	}
    }
    return model;
}
