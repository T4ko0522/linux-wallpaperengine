#include "FrameExchange.h"
#include "WallpaperEngine/Data/Model/Property.h"
#include "WallpaperEngine/Data/Parsers/DynamicValueParser.h"
#include "WallpaperEngine/Data/Parsers/TextureParser.h"
#include "WallpaperEngine/Data/Parsers/UserSettingParser.h"

#include <algorithm>
#include <bit>
#include <cmath>
#include <cstddef>
#include <cstring>
#include <iterator>
#include <limits>
#include <memory>
#include <numeric>
#include <ranges>
#include <stdexcept>
#include <string>
#include <type_traits>
#include <utility>

extern "C" {
#include <libavutil/mem.h>
#include <libavutil/sha.h>
}

namespace WallpaperEngine::Render::Evaluation {
namespace {
    constexpr std::array<uint8_t, 4> magic { 'L', 'W', 'E', 'T' };
    constexpr std::array<uint8_t, 4> puppetMeshMagic { 'L', 'W', 'M', 'P' };
    constexpr uint16_t layoutVersion = 3;
    constexpr uint16_t layoutPacket = 1;
    constexpr uint16_t framePacket = 2;
    constexpr uint16_t inputPacket = 3;
    constexpr size_t layoutRowSize = 52;
    constexpr size_t frameOverhead = 120;
    constexpr uint16_t frameVersion = 8;
    constexpr size_t frameRowSize = 112;
    constexpr size_t positionSize = 12;
    constexpr size_t inputPrefixSize = 88;
    constexpr uint16_t inputVersion = 7;
    constexpr size_t inputRowSize = 84;
    constexpr size_t inputLayerSize = 20;
    constexpr size_t maxMeshRows = 16 * 1024;
    constexpr uint16_t nativeUploadFormatFlag = 2048;
    constexpr uint16_t separateRenderOrderFlag = 4096;
    constexpr size_t maxObjectDependencies = 64 * 1024;
    static_assert (sizeof (float) == sizeof (uint32_t) && std::numeric_limits<float>::is_iec559);

    uint32_t readU32 (const uint8_t* bytes) {
	if constexpr (std::endian::native == std::endian::little) {
	    uint32_t value;
	    std::memcpy (&value, bytes, sizeof value);
	    return value;
	} else {
	    return static_cast<uint32_t> (bytes[0]) | (static_cast<uint32_t> (bytes[1]) << 8)
		| (static_cast<uint32_t> (bytes[2]) << 16) | (static_cast<uint32_t> (bytes[3]) << 24);
	}
    }

    glm::vec3 decodeVec3 (const uint8_t* bytes) {
	return {
	    std::bit_cast<float> (readU32 (bytes)),
	    std::bit_cast<float> (readU32 (bytes + sizeof (float))),
	    std::bit_cast<float> (readU32 (bytes + 2 * sizeof (float))),
	};
    }

    class Reader {
    public:
	explicit Reader (std::span<const uint8_t> packet) : m_rest (packet) { }

	std::span<const uint8_t> take (size_t count) {
	    if (count > m_rest.size ()) {
		throw std::runtime_error ("evaluation packet is truncated");
	    }
	    const auto result = m_rest.first (count);
	    m_rest = m_rest.subspan (count);
	    return result;
	}

	template <typename T> T unsignedValue () {
	    const auto bytes = take (sizeof (T));
	    uint64_t value = 0;
	    for (size_t i = 0; i < bytes.size (); ++i) {
		value |= static_cast<uint64_t> (bytes[i]) << (i * 8);
	    }
	    return static_cast<T> (value);
	}

	int32_t i32 () { return std::bit_cast<int32_t> (unsignedValue<uint32_t> ()); }

	float f32 () { return std::bit_cast<float> (unsignedValue<uint32_t> ()); }

	glm::vec3 vec3 () { return decodeVec3 (take (positionSize).data ()); }

	SceneIdentity identity () { return { unsignedValue<uint64_t> (), unsignedValue<uint64_t> () }; }

	Sha256Digest digest () {
	    Sha256Digest result;
	    std::ranges::copy (take (result.size ()), result.begin ());
	    return result;
	}

	size_t remaining () const { return m_rest.size (); }

    private:
	std::span<const uint8_t> m_rest;
    };

    Reader openPacket (std::span<const uint8_t> packet, uint16_t kind, const ExchangeLimits& limits) {
	if (packet.size () > limits.maxBytes) {
	    throw std::runtime_error ("evaluation packet exceeds byte limit");
	}
	Reader reader (packet);
	if (!std::ranges::equal (reader.take (magic.size ()), magic)) {
	    throw std::runtime_error ("invalid evaluation packet magic");
	}
	if (reader.unsignedValue<uint16_t> () != (kind == framePacket ? frameVersion : layoutVersion)) {
	    throw std::runtime_error ("unsupported evaluation packet version");
	}
	if (reader.unsignedValue<uint16_t> () != kind) {
	    throw std::runtime_error ("wrong evaluation packet kind");
	}
	if (reader.unsignedValue<uint64_t> () != packet.size ()) {
	    throw std::runtime_error ("wrong evaluation packet length");
	}
	return reader;
    }

    bool validUtf8 (std::span<const uint8_t> name, bool allowNull = false) {
	for (size_t i = 0; i < name.size ();) {
	    const uint8_t first = name[i++];
	    if (first == 0 && !allowNull) {
		return false;
	    }
	    if (first < 0x80) {
		continue;
	    }
	    if (first < 0xc2 || first > 0xf4) {
		return false;
	    }
	    const size_t tail = first < 0xe0 ? 1 : first < 0xf0 ? 2 : 3;
	    if (tail > name.size () - i) {
		return false;
	    }
	    const auto second = name[i];
	    if ((first == 0xe0 && second < 0xa0) || (first == 0xed && second > 0x9f) || (first == 0xf0 && second < 0x90)
		|| (first == 0xf4 && second > 0x8f)) {
		return false;
	    }
	    for (size_t j = 0; j < tail; ++j) {
		if ((name[i++] & 0xc0) != 0x80) {
		    return false;
		}
	    }
	}
	return true;
    }

    bool validMeshName (std::span<const uint8_t> name) { return !name.empty () && validUtf8 (name); }

    Data::Parsers::ImportedProject readProject (Reader& reader) {
	using namespace Data::Model;
	const auto text = [&reader] (bool path = false) {
	    const auto length = reader.unsignedValue<uint32_t> ();
	    if (length > (path ? 4095u : 1024u * 1024u)) {
		throw std::runtime_error ("imported Project string exceeds limit");
	    }
	    const auto bytes = reader.take (length);
	    if (!validUtf8 (bytes, !path)) {
		throw std::runtime_error ("invalid imported Project string");
	    }
	    const std::string_view value (reinterpret_cast<const char*> (bytes.data ()), length);
	    if (path
		&& (value.empty () || value.back () == '/'
		    || std::ranges::any_of (std::views::split (value, '/'), [] (const auto& part) {
			   const std::string_view component (part.begin (), part.end ());
			   return component.empty () || component == "." || component == "..";
		       }))) {
		throw std::runtime_error ("invalid imported Project scene path");
	    }
	    return std::string (value);
	};
	const auto scalar = [&reader] {
	    const auto value = reader.f32 ();
	    if (!std::isfinite (value)) {
		throw std::runtime_error ("non-finite imported Project property");
	    }
	    return value;
	};
	const auto boolean = [&reader] {
	    const auto value = reader.unsignedValue<uint32_t> ();
	    if (value > 1) {
		throw std::runtime_error ("invalid imported Project boolean");
	    }
	    return value == 1;
	};
	const auto combo = [&reader, &text] () -> ComboValue {
	    auto key = text ();
	    switch (reader.unsignedValue<uint32_t> ()) {
		case 0:
		    return { std::move (key), text () };
		case 1:
		    return { std::move (key), std::bit_cast<int64_t> (reader.unsignedValue<uint64_t> ()) };
		case 2:
		    return { std::move (key), reader.unsignedValue<uint64_t> () };
		case 3:
		    {
			const auto value = std::bit_cast<double> (reader.unsignedValue<uint64_t> ());
			if (std::isfinite (value)) {
			    return { std::move (key), value };
			}
			break;
		    }
	    }
	    throw std::runtime_error ("invalid imported Project combo value");
	};
	const auto flags = reader.unsignedValue<uint32_t> ();
	if (flags > 3) {
	    throw std::runtime_error ("invalid imported Project flags");
	}
	Data::Parsers::ImportedProject project {
	    text (), text (true), flags & 2 ? std::optional { text () } : std::nullopt, (flags & 1) != 0, {},
	};
	const auto count = reader.unsignedValue<uint32_t> ();
	if (count > 4096 || count > reader.remaining () / 12) {
	    throw std::runtime_error ("invalid imported Project property count");
	}
	for (uint32_t index = 0; index < count; ++index) {
	    PropertyData data { text (), text () };
	    if (project.properties.contains (data.name)) {
		throw std::runtime_error ("duplicate imported Project property");
	    }
	    const auto name = data.name;
	    PropertySharedPtr property;
	    switch (reader.unsignedValue<uint32_t> ()) {
		case 0:
		    property = std::make_shared<PropertyBoolean> (std::move (data), boolean ());
		    break;
		case 1:
		    {
			const auto value = scalar ();
			const SliderData limits { scalar (), scalar (), scalar () };
			property = std::make_shared<PropertySlider> (std::move (data), limits, value);
			break;
		    }
		case 2:
		    {
			const Color color { scalar (), scalar (), scalar (), scalar () };
			property = std::make_shared<PropertyColor> (std::move (data), color);
			break;
		    }
		case 3:
		    {
			const auto initial = combo ();
			const auto options = reader.unsignedValue<uint32_t> ();
			if (options > reader.remaining () / 16) {
			    throw std::runtime_error ("invalid imported Project combo count");
			}
			std::vector<ComboOption> values;
			values.reserve (options);
			for (uint32_t i = 0; i < options; ++i) {
			    auto option = combo ();
			    if (!values.empty () && values.back ().selection.key > option.key) {
				throw std::runtime_error ("invalid imported Project combo order");
			    }
			    values.push_back ({ std::move (option), text () });
			}
			property = std::make_shared<PropertyCombo> (std::move (data), std::move (values), initial);
			break;
		    }
		case 4:
		    property = std::make_shared<PropertyText> (std::move (data));
		    break;
		case 5:
		    property = std::make_shared<PropertyTextInput> (std::move (data), text ());
		    break;
		case 6:
		    property = std::make_shared<PropertyFile> (std::move (data), text ());
		    break;
		case 7:
		    property = std::make_shared<PropertySceneTexture> (std::move (data), text ());
		    break;
		default:
		    throw std::runtime_error ("invalid imported Project property type");
	    }
	    project.properties.emplace (name, std::move (property));
	}
	return project;
    }

    float sceneScalar (Reader& reader) {
	const auto value = reader.f32 ();
	if (!std::isfinite (value)) {
	    throw std::runtime_error ("non-finite imported Scene setting");
	}
	return value;
    }

    std::string sceneText (Reader& reader, size_t limit = 1024 * 1024) {
	const auto size = reader.unsignedValue<uint32_t> ();
	if (size > limit) {
	    throw std::runtime_error ("imported Scene setting string exceeds limit");
	}
	const auto bytes = reader.take (size);
	if (!validUtf8 (bytes, true)) {
	    throw std::runtime_error ("invalid imported Scene setting string");
	}
	return std::string (reinterpret_cast<const char*> (bytes.data ()), bytes.size ());
    }

    Data::Model::TimelineEvents readSceneTimeline (Reader& reader, bool allowVisibilityKeys) {
	using namespace Data::Model;
	const auto fps = reader.unsignedValue<uint32_t> ();
	const auto length = reader.unsignedValue<uint32_t> ();
	const auto flags = reader.unsignedValue<uint32_t> ();
	const auto mode = flags & 3;
	if (fps == 0 || flags > (allowVisibilityKeys ? 63u : 31u) || mode == 3 || (length == 0 && mode != 0)) {
	    throw std::runtime_error ("invalid imported Scene timeline options");
	}
	TimelineEvents track {
	    .fps = fps,
	    .length = length,
	    .playback = static_cast<TimelinePlayback> (mode),
	    .name = sceneText (reader),
	    .startPaused = (flags & 4) != 0,
	    .events = {},
	    .parentKey = sceneText (reader),
	    .childKeys = {},
	    .wrapLoop = (flags & 8) != 0,
	    .hasVisibilityKeys = (flags & 32) != 0,
	};
	const auto children = reader.unsignedValue<uint32_t> ();
	if (children > reader.remaining () / 4) {
	    throw std::runtime_error ("invalid imported Scene timeline child count");
	}
	for (uint32_t index = 0; index < children; ++index) {
	    track.childKeys.push_back (sceneText (reader));
	}
	const auto events = reader.unsignedValue<uint32_t> ();
	const bool ordered = (flags & 16) != 0;
	if (events > reader.remaining () / 8) {
	    throw std::runtime_error ("invalid imported Scene timeline event count");
	}
	for (uint32_t index = 0; index < events; ++index) {
	    const auto frame = reader.unsignedValue<uint32_t> ();
	    // The host supplies the event object for SceneScript to decode on dispatch.
	    auto payload = sceneText (reader);
	    if (frame > length || payload.empty ()
		|| (ordered && !track.events.empty () && frame < track.events.back ().frame)) {
		throw std::runtime_error ("invalid imported Scene timeline event");
	    }
	    track.events.push_back ({ frame, std::make_shared<const std::string> (std::move (payload)), frame });
	}
	if (!ordered) {
	    Data::Parsers::UserSettingParser::orderTimelineEvents (track);
	} else if (track.playback == TimelinePlayback::Mirror) {
	    const auto end = std::ranges::lower_bound (track.events, length, {}, &TimelineEvent::frame);
	    const auto count = static_cast<uint32_t> (end - track.events.begin ());
	    if (count > reader.remaining () / 4) {
		throw std::runtime_error ("invalid imported Scene timeline return count");
	    }
	    track.events.reserve (track.events.size () + count);
	    uint32_t previousFrame = length;
	    uint32_t previousIndex = 0;
	    for (uint32_t cue = 0; cue < count; ++cue) {
		const auto index = reader.unsignedValue<uint32_t> ();
		if (index >= count) {
		    throw std::runtime_error ("invalid imported Scene timeline return index");
		}
		auto event = track.events[index];
		if (event.frame > previousFrame || (event.frame == previousFrame && index <= previousIndex)) {
		    throw std::runtime_error ("invalid imported Scene timeline return order");
		}
		previousFrame = event.frame;
		previousIndex = index;
		event.dueFrame = 2ULL * length - event.frame;
		track.events.push_back (std::move (event));
	    }
	}
	return track;
    }

    Data::Model::UserSettingUniquePtr readSceneSetting (
	Reader& reader, const Data::Model::Properties& properties, bool typedTimeline, size_t depth = 0,
	bool allowVisibilityKeys = false
    ) {
	using namespace Data::Model;
	if (depth >= 64) {
	    throw std::runtime_error ("imported Scene setting nesting exceeds limit");
	}
	const auto tag = reader.unsignedValue<uint32_t> ();
	if (tag > 255 || ((tag & 32) && !(tag & 16))) {
	    throw std::runtime_error ("invalid imported Scene setting flags");
	}
	auto value = std::make_unique<DynamicValue> ();
	constexpr auto init = DynamicValue::UpdateSource::Initialization;
	switch (tag & 15) {
	    case 0:
		value->update (init);
		break;
	    case 1:
		{
		    const auto flag = reader.unsignedValue<uint32_t> ();
		    if (flag > 1) {
			throw std::runtime_error ("invalid imported Scene setting boolean");
		    }
		    value->update (flag == 1, init);
		    break;
		}
	    case 2:
		value->update (reader.i32 (), init);
		break;
	    case 3:
		value->update (sceneScalar (reader), init);
		break;
	    case 4:
		value->update (glm::vec2 { sceneScalar (reader), sceneScalar (reader) }, init);
		break;
	    case 5:
		value->update (glm::vec3 { sceneScalar (reader), sceneScalar (reader), sceneScalar (reader) }, init);
		break;
	    case 6:
		value->update (
		    glm::vec4 { sceneScalar (reader), sceneScalar (reader), sceneScalar (reader),
				sceneScalar (reader) },
		    init
		);
		break;
	    case 7:
		value->update (sceneText (reader), init);
		break;
	    case 8:
		value = Data::Parsers::DynamicValueParser::parse (sceneText (reader), properties, false);
		break;
	    default:
		throw std::runtime_error ("invalid imported Scene setting type");
	}
	PropertySharedPtr property;
	std::optional<ConditionInfo> condition;
	if (tag & 16) {
	    const auto name = sceneText (reader);
	    if (tag & 32) {
		condition = ConditionInfo { name, sceneText (reader) };
	    }
	    if (const auto found = properties.find (name); found != properties.end ()) {
		property = found->second;
	    }
	}
	if (tag & 64) {
	    const auto script = sceneText (reader);
	    const auto count = reader.unsignedValue<uint32_t> ();
	    if (count > reader.remaining () / 8) {
		throw std::runtime_error ("invalid imported Scene script property count");
	    }
	    std::map<std::string, UserSettingUniquePtr> scriptProperties;
	    for (uint32_t index = 0; index < count; ++index) {
		auto name = sceneText (reader);
		if (scriptProperties.contains (name)) {
		    throw std::runtime_error ("duplicate imported Scene script property");
		}
		scriptProperties.emplace (
		    std::move (name), readSceneSetting (reader, properties, typedTimeline, depth + 1)
		);
	    }
	    value->setProperties (std::move (scriptProperties));
	    value->setScriptSource (script);
	}
	std::optional<TimelineEvents> timeline;
	if ((tag & 128) && typedTimeline) {
	    timeline = readSceneTimeline (reader, allowVisibilityKeys && (tag & 15) == 1);
	} else if (tag & 128) {
	    using Data::Parsers::json;
	    const auto animation = json::parse (sceneText (reader), [] (int depth, json::parse_event_t, json&) {
		if (depth > 64) {
		    throw std::runtime_error ("imported Scene timeline nesting exceeds limit");
		}
		return true;
	    });
	    auto metadata = Data::Parsers::UserSettingParser::parse (
		{ { "value", nullptr }, { "animation", animation } }, properties
	    );
	    timeline = std::move (metadata->timelineEvents);
	}
	if (property) {
	    if (condition) {
		value->attachCondition (*condition);
	    }
	    value->connect (property.get ());
	}
	return std::make_unique<UserSetting> (UserSetting {
	    std::move (value),
	    std::move (property),
	    std::move (condition),
	    std::move (timeline),
	});
    }

    Data::Parsers::ImportedSceneSettings
    readSceneSettings (Reader& reader, const Data::Model::Properties& properties, uint16_t packetVersion) {
	const auto vector
	    = [&reader] { return glm::vec3 { sceneScalar (reader), sceneScalar (reader), sceneScalar (reader) }; };
	const auto center = vector ();
	const auto eye = vector ();
	const auto up = vector ();
	const auto flags = reader.unsignedValue<uint32_t> ();
	const auto width = reader.i32 ();
	const auto height = reader.i32 ();
	if (flags > 3 || ((flags & 2) && (width != 0 || height != 0))) {
	    throw std::runtime_error ("invalid imported Scene projection");
	}
	const auto setting = [&] { return readSceneSetting (reader, properties, packetVersion >= 3); };
	return { Data::Model::SceneData {
	    .colors = { setting (), setting (), setting () },
	    .camera = {
		.fade = setting (),
		.preview = (flags & 1) != 0,
		.bloom = { setting (), setting (), setting () },
		.parallax = { setting (), setting (), setting (), setting () },
		.shake = { setting (), setting (), setting (), setting () },
		.configuration = { center, eye, up },
		.projection = {
		    width, height, (flags & 2) != 0, setting (), setting (), setting (),
		    packetVersion >= 22 ? setting () : nullptr,
		},
	    },
	    .objects = {},
	} };
    }

    struct MeshRow {
	int32_t id;
	size_t vertexCount;
	size_t indexCount;
	Sha256Digest sourceDigest;
	std::span<const uint8_t> name;
	std::span<const uint8_t> uvs;
	std::span<const uint8_t> indices;
    };

    MeshRow readMeshRow (Reader& reader) {
	const auto id = reader.i32 ();
	const size_t nameBytes = reader.unsignedValue<uint32_t> ();
	const size_t vertexCount = reader.unsignedValue<uint32_t> ();
	const size_t indexCount = reader.unsignedValue<uint32_t> ();
	const auto digest = reader.digest ();
	if (nameBytes > 1024 * 1024 || vertexCount == 0 || vertexCount > 65536 || indexCount == 0
	    || indexCount > 3000000 || indexCount % 3 != 0) {
	    throw std::runtime_error ("invalid imported puppet mesh counts");
	}
	return {
	    id,
	    vertexCount,
	    indexCount,
	    digest,
	    reader.take (nameBytes),
	    reader.take (vertexCount * 8),
	    reader.take (indexCount * 2),
	};
    }

    struct LayoutRow {
	int32_t id;
	ObjectKind kind;
	std::optional<int32_t> parent;
	std::optional<PuppetLayout> puppet;
	std::span<const uint8_t> layers;
	bool clipless;
	bool directMesh;
    };

    [[noreturn]] void invalidLayoutRow (size_t slot) {
	throw std::runtime_error ("invalid evaluation layout at slot " + std::to_string (slot));
    }

    LayoutRow readLayoutRow (Reader& reader, size_t slot) {
	const auto id = reader.i32 ();
	const auto fields = reader.take (4);
	const auto kind = static_cast<ObjectKind> (fields[0]);
	const auto hasMdl = fields[1];
	const auto hasParent = fields[2];
	const auto reserved = fields[3];
	const auto layers = reader.unsignedValue<uint32_t> ();
	const auto vertices = reader.unsignedValue<uint32_t> ();
	const auto digest = reader.digest ();
	const auto parent = reader.i32 ();

	if (kind > ObjectKind::Shape || hasMdl > 2 || hasParent > 1 || reserved > 1 || (reserved == 1 && hasMdl == 0)
	    || (hasParent == 0 && parent != 0) || (kind != ObjectKind::Image && (layers != 0 || hasMdl != 0))
	    || (hasMdl == 0 && (vertices != 0 || digest != Sha256Digest {})) || (hasMdl != 0 && vertices == 0)) {
	    invalidLayoutRow (slot);
	}

	return {
	    id,
	    kind,
	    hasParent == 1 ? std::optional (parent) : std::nullopt,
	    hasMdl != 0 ? std::optional (PuppetLayout { vertices, digest, {} }) : std::nullopt,
	    reader.take (layers),
	    hasMdl == 2,
	    reserved == 1,
	};
    }

    size_t frameVertexCount (const ObjectLayout& descriptor) {
	return descriptor.puppet && !descriptor.puppet->cliplessPositions ? descriptor.puppet->vertexCount : 0;
    }

    struct Totals {
	size_t layers = 0;
	size_t vertices = 0;
	size_t frameVertices = 0;

	void add (size_t layerCount, const std::optional<PuppetLayout>& puppet, const ExchangeLimits& limits) {
	    const size_t vertexCount = puppet ? puppet->vertexCount : 0;
	    if (layerCount > limits.maxLayers - layers || vertexCount > limits.maxPoseVertices - vertices) {
		throw std::runtime_error ("evaluation layout exceeds layer or vertex limit");
	    }
	    layers += layerCount;
	    vertices += vertexCount;
	}
    };

    Totals layoutTotals (const AssetLayout& layout, const ExchangeLimits& limits) {
	if (layout.objects ().size () > limits.maxObjects) {
	    throw std::runtime_error ("evaluation layout exceeds object limit");
	}
	Totals totals;
	for (const auto& object : layout.objects ()) {
	    totals.add (object.layerAdditive.size (), object.puppet, limits);
	    totals.frameVertices += frameVertexCount (object);
	}
	return totals;
    }

    size_t addPacketRows (size_t size, size_t count, size_t rowSize, size_t maxBytes) {
	if (size > maxBytes || count > (maxBytes - size) / rowSize) {
	    throw std::runtime_error ("evaluation packet exceeds byte limit");
	}
	return size + count * rowSize;
    }

    bool finite (const glm::vec3& vector) {
	return std::isfinite (vector.x) && std::isfinite (vector.y) && std::isfinite (vector.z);
    }

    template <bool Validate> FrameObject readFrameRow (Reader& reader, size_t slot, const ObjectLayout& descriptor) {
	const auto actualSlot = reader.unsignedValue<uint32_t> ();
	const auto id = reader.i32 ();
	const auto origin = reader.vec3 ();
	const auto scale = reader.vec3 ();
	const auto angle = reader.f32 ();
	const auto flags = reader.take (4);
	const auto count = reader.unsignedValue<uint32_t> ();
	const auto alpha = reader.f32 ();
	glm::mat4 modelTransform;
	for (size_t column = 0; column < 4; ++column) {
	    for (size_t row = 0; row < 4; ++row) {
		const float value = reader.f32 ();
		if constexpr (Validate) {
		    if (!std::isfinite (value)) {
			throw std::runtime_error ("invalid model transform");
		    }
		}
		modelTransform[column][row] = value;
	    }
	}
	if constexpr (Validate) {
	    const auto expectedCount = frameVertexCount (descriptor);
	    if (actualSlot != slot || id != descriptor.id || flags[0] > 1
		|| flags[1] != static_cast<uint8_t> (expectedCount != 0) || flags[2] != 0 || flags[3] != 0
		|| count != expectedCount || !finite (origin) || !finite (scale) || !std::isfinite (angle)
		|| !std::isfinite (alpha)) {
		throw std::runtime_error ("invalid evaluation frame object at slot " + std::to_string (slot));
	    }
	}
	return { id, origin, scale, angle, flags[0] == 1, {}, alpha, {}, modelTransform };
    }

    class Writer {
    public:
	explicit Writer (size_t size) { bytes.reserve (size); }

	template <typename T> void unsignedValue (T value) {
	    for (size_t i = 0; i < sizeof (T); ++i) {
		bytes.push_back (static_cast<uint8_t> (value >> (i * 8)));
	    }
	}

	void f32 (float value) { unsignedValue (std::bit_cast<uint32_t> (value)); }

	void vec3 (const glm::vec3& value) {
	    f32 (value.x);
	    f32 (value.y);
	    f32 (value.z);
	}

	void flag (bool value) {
	    bytes.push_back (static_cast<uint8_t> (value));
	    bytes.insert (bytes.end (), 3, 0);
	}

	void append (std::span<const uint8_t> values) { bytes.insert (bytes.end (), values.begin (), values.end ()); }

	std::vector<uint8_t> bytes;
    };
    uint32_t importedCount (Reader& reader, size_t minimumBytes) {
	const auto count = reader.unsignedValue<uint32_t> ();
	if (count > reader.remaining () / minimumBytes) {
	    throw std::runtime_error ("invalid imported setting row count");
	}
	return count;
    }

    std::vector<Data::Model::ParticleEmitter> readEmitters (Reader& reader) {
	const auto count = importedCount (reader, 144);
	const auto scalar = [&] { return sceneScalar (reader); };
	const auto vector = [&] { return glm::vec3 { scalar (), scalar (), scalar () }; };
	std::vector<Data::Model::ParticleEmitter> emitters;
	emitters.reserve (count);
	for (uint32_t index = 0; index < count; ++index) {
	    emitters.push_back (
		{
		    reader.i32 (),
		    sceneText (reader),
		    vector (),
		    vector (),
		    vector (),
		    vector (),
		    { reader.i32 (), reader.i32 (), reader.i32 () },
		    reader.unsignedValue<uint32_t> (),
		    scalar (),
		    scalar (),
		    scalar (),
		    reader.i32 (),
		    reader.unsignedValue<uint32_t> (),
		    scalar (),
		    scalar (),
		    scalar (),
		    { scalar (), scalar () },
		    scalar (),
		    reader.i32 (),
		    reader.i32 (),
		    reader.i32 (),
		    scalar (),
		    scalar (),
		    scalar (),
		    scalar (),
		}
	    );
	}
	return emitters;
    }

    std::string readBehaviorBytes (Reader& reader) {
	const auto bytes = reader.take (reader.unsignedValue<uint32_t> ());
	return std::string (reinterpret_cast<const char*> (bytes.data ()), bytes.size ());
    }

    Data::Model::ImportedParticleRendering readParticleRendering (Reader& reader) {
	Data::Model::ImportedParticleRendering rendering;
	const auto rendererCount = importedCount (reader, 32);
	for (uint32_t index = 0; index < rendererCount; ++index) {
	    Data::Model::ParticleRenderer renderer {
		sceneText (reader),
		sceneScalar (reader),
		sceneScalar (reader),
		sceneScalar (reader),
		sceneScalar (reader),
		sceneScalar (reader),
		sceneScalar (reader),
		false,
		false,
		false,
		false,
	    };
	    const auto flags = reader.unsignedValue<uint32_t> ();
	    if (flags > 15) {
		throw std::runtime_error ("invalid imported Particle renderer flags");
	    }
	    renderer.uvScrolling = (flags & 1) != 0;
	    renderer.uvSmoothing = (flags & 2) != 0;
	    renderer.fadeAlpha = (flags & 4) != 0;
	    renderer.fadeSize = (flags & 8) != 0;
	    rendering.renderers.push_back (std::move (renderer));
	}
	const auto pointCount = importedCount (reader, 28);
	for (uint32_t index = 0; index < pointCount; ++index) {
	    const auto id = reader.i32 ();
	    const auto flags = reader.unsignedValue<uint32_t> ();
	    const glm::vec3 offset { sceneScalar (reader), sceneScalar (reader), sceneScalar (reader) };
	    const auto lock = reader.unsignedValue<uint32_t> ();
	    if (lock > 1) {
		throw std::runtime_error ("invalid imported Particle control point lock");
	    }
	    rendering.controlPoints.push_back ({ id, flags, offset, lock != 0, reader.i32 () });
	}
	return rendering;
    }

    Data::Model::ImportedParticleDefinition readParticleDefinition (Reader& reader) {
	using namespace Data::Model;
	const auto hasMaterial = reader.unsignedValue<uint32_t> ();
	if (hasMaterial > 1) {
	    throw std::runtime_error ("invalid imported Particle material flag");
	}
	ImportedParticleDefinition definition {
	    .material = hasMaterial ? std::optional { sceneText (reader) } : std::nullopt,
	    .animationMode = sceneText (reader),
	    .sequenceMultiplier = sceneScalar (reader),
	    .maxCount = reader.unsignedValue<uint32_t> (),
	    .startTime = reader.unsignedValue<uint32_t> (),
	    .flags = reader.unsignedValue<uint32_t> (),
	    .authored = {},
	    .emitters = readEmitters (reader),
	    .rendering = readParticleRendering (reader),
	    .behaviors = readBehaviorBytes (reader),
	    .children = std::vector<ParticleChild> {},
	};
	if (definition.behaviors.size () < 8) {
	    throw std::runtime_error ("missing imported Particle behavior counts");
	}
	const auto count = importedCount (reader, 64);
	const auto vector
	    = [&] { return glm::vec3 { sceneScalar (reader), sceneScalar (reader), sceneScalar (reader) }; };
	for (uint32_t index = 0; index < count; ++index) {
	    ParticleChild child {
		.type = sceneText (reader),
		.name = sceneText (reader),
		.maxCount = reader.i32 (),
		.controlPointStartIndex = reader.i32 (),
		.setControlPoints = false,
	    };
	    const auto flags = reader.unsignedValue<uint32_t> ();
	    if (flags > 1) {
		throw std::runtime_error ("invalid imported Particle child flags");
	    }
	    child.setControlPoints = flags != 0;
	    child.probability = sceneScalar (reader);
	    child.angles = vector ();
	    child.origin = vector ();
	    child.scale = vector ();
	    child.particleFile = sceneText (reader);
	    definition.children->push_back (std::move (child));
	}
	return definition;
    }

    Data::Model::ShaderConstantMap readSettingMap (Reader& reader, const Data::Model::Properties& properties) {
	Data::Model::ShaderConstantMap constants;
	const auto count = importedCount (reader, 8);
	for (uint32_t index = 0; index < count; ++index) {
	    auto key = sceneText (reader);
	    if (!constants.empty () && constants.rbegin ()->first >= key) {
		throw std::runtime_error ("invalid imported shader constant order");
	    }
	    constants.emplace (std::move (key), readSceneSetting (reader, properties, true));
	}
	return constants;
    }

    Data::Model::TextureMap readOverrideTextures (Reader& reader) {
	Data::Model::TextureMap textures;
	const auto count = importedCount (reader, 8);
	for (uint32_t index = 0; index < count; ++index) {
	    const auto slot = reader.i32 ();
	    if (slot < 0 || (!textures.empty () && textures.rbegin ()->first >= slot)) {
		throw std::runtime_error ("invalid imported Image effect texture slot");
	    }
	    textures.emplace (slot, sceneText (reader));
	}
	return textures;
    }

    std::vector<Data::Parsers::ImportedImageEffect>
    readImageEffects (Reader& reader, const Data::Model::Properties& properties, bool allowVisibilityKeys) {
	using namespace Data::Model;
	std::vector<Data::Parsers::ImportedImageEffect> effects;
	const auto count = importedCount (reader, 20);
	for (uint32_t index = 0; index < count; ++index) {
	    Data::Parsers::ImportedImageEffect effect {
		reader.i32 (),
		sceneText (reader),
		sceneText (reader),
		readSceneSetting (reader, properties, true, 0, allowVisibilityKeys),
		{},
	    };
	    const auto passes = importedCount (reader, 20);
	    for (uint32_t index = 0; index < passes; ++index) {
		auto pass = std::make_unique<ImageEffectPassOverride> ();
		pass->id = reader.i32 ();
		const auto combos = importedCount (reader, 8);
		for (uint32_t index = 0; index < combos; ++index) {
		    auto key = sceneText (reader);
		    if (!pass->combos.empty () && pass->combos.rbegin ()->first >= key) {
			throw std::runtime_error ("invalid imported Image effect combo order");
		    }
		    pass->combos.emplace (std::move (key), reader.i32 ());
		}
		pass->constants = readSettingMap (reader, properties);
		pass->textures = readOverrideTextures (reader);
		pass->usertextures = readOverrideTextures (reader);
		effect.passes.push_back (std::move (pass));
	    }
	    effects.push_back (std::move (effect));
	}
	return effects;
    }

    Data::Parsers::ImportedImage readImage (Reader& reader, const Data::Model::Properties& properties) {
	using namespace Data::Model;
	auto model = sceneText (reader);
	const auto setting = [&] { return readSceneSetting (reader, properties, true); };
	ImageData data {
	    .scale = setting (),
	    .angles = setting (),
	    .visible = setting (),
	    .alpha = setting (),
	    .color = setting (),
	    .alignment = sceneText (reader),
	    .size = setting ()->value->getVec2 (),
	    .parallaxDepth = setting (),
	    .colorBlendMode = setting (),
	    .brightness = setting (),
	    .model = {},
	    .effects = {},
	    .animationLayers = {},
	};
	const auto count = importedCount (reader, 24);
	for (uint32_t index = 0; index < count; ++index) {
	    const auto id = reader.i32 ();
	    const auto additive = reader.unsignedValue<uint32_t> ();
	    if (additive > 1) {
		throw std::runtime_error ("invalid imported Image animation layer mode");
	    }
	    data.animationLayers.push_back (
		std::make_unique<ImageAnimationLayer> (ImageAnimationLayer {
		    id,
		    additive != 0,
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		})
	    );
	}
	return { std::move (model), std::move (data), readOverrideTextures (reader), readOverrideTextures (reader) };
    }
} // namespace

ImportedParticleBehaviors
decodeParticleBehaviors (std::string_view payload, const Data::Model::Properties& properties) {
    using namespace Data::Model;
    Reader reader (std::span (reinterpret_cast<const uint8_t*> (payload.data ()), payload.size ()));
    const auto setting = [&] { return readSceneSetting (reader, properties, true); };
    ImportedParticleBehaviors result;
    const auto initializerCount = importedCount (reader, 12);
    for (uint32_t index = 0; index < initializerCount; ++index) {
	switch (reader.unsignedValue<uint32_t> ()) {
	    case 0:
		result.initializers.emplace_back (ParticleInitializerUniquePtr (new ColorRandomInitializer {
		    setting (),
		    setting (),
		}));
		break;
	    case 1:
		result.initializers.emplace_back (ParticleInitializerUniquePtr (new SizeRandomInitializer {
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    case 2:
		result.initializers.emplace_back (ParticleInitializerUniquePtr (new AlphaRandomInitializer {
		    setting (),
		    setting (),
		}));
		break;
	    case 3:
		result.initializers.emplace_back (ParticleInitializerUniquePtr (new LifetimeRandomInitializer {
		    setting (),
		    setting (),
		}));
		break;
	    case 4:
		result.initializers.emplace_back (ParticleInitializerUniquePtr (new VelocityRandomInitializer {
		    setting (),
		    setting (),
		}));
		break;
	    case 5:
		result.initializers.emplace_back (ParticleInitializerUniquePtr (new RotationRandomInitializer {
		    setting (),
		    setting (),
		}));
		break;
	    case 6:
		result.initializers.emplace_back (ParticleInitializerUniquePtr (new AngularVelocityRandomInitializer {
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    case 7:
		result.initializers.emplace_back (ParticleInitializerUniquePtr (new TurbulentVelocityRandomInitializer {
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    case 8:
		result.initializers.emplace_back (
		    ParticleInitializerUniquePtr (new MapSequenceAroundControlPointInitializer {
			setting (),
			setting (),
			setting (),
			setting (),
		    })
		);
		break;
	    default:
		throw std::runtime_error ("invalid imported Particle initializer tag");
	}
    }
    const auto operatorCount = importedCount (reader, 12);
    for (uint32_t index = 0; index < operatorCount; ++index) {
	switch (reader.unsignedValue<uint32_t> ()) {
	    case 0:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new MovementOperator {
		    setting (),
		    setting (),
		}));
		break;
	    case 1:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new AngularMovementOperator {
		    setting (),
		    setting (),
		}));
		break;
	    case 2:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new AlphaFadeOperator {
		    setting (),
		    setting (),
		}));
		break;
	    case 3:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new SizeChangeOperator {
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    case 4:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new AlphaChangeOperator {
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    case 5:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new ColorChangeOperator {
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    case 6:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new TurbulenceOperator {
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    case 7:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new VortexOperator {
		    reader.i32 (),
		    reader.i32 (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    case 8:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new ControlPointAttractOperator {
		    reader.i32 (),
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    case 9:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new OscillateAlphaOperator {
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    case 10:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new OscillateSizeOperator {
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    case 11:
		result.operators.emplace_back (ParticleOperatorUniquePtr (new OscillatePositionOperator {
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		    setting (),
		}));
		break;
	    default:
		throw std::runtime_error ("invalid imported Particle operator tag");
	}
    }
    if (reader.remaining () != 0) {
	throw std::runtime_error ("trailing imported Particle behavior data");
    }
    return result;
}

Data::Model::ShaderConstantMap
decodeMaterialConstants (std::string_view payload, const Data::Model::Properties& properties) {
    Reader reader (std::span (reinterpret_cast<const uint8_t*> (payload.data ()), payload.size ()));
    auto constants = readSettingMap (reader, properties);
    if (constants.empty () || reader.remaining () != 0) {
	throw std::runtime_error ("invalid or trailing imported Material constant data");
    }
    return constants;
}

ImportedSceneAssets decodePuppetMeshes (
    std::span<const uint8_t> packet, uint64_t expectedGeneration,
    std::span<const std::span<const uint8_t>> textureSegments
) {
    if (packet.size () > 128 * 1024 * 1024) {
	throw std::runtime_error ("imported puppet mesh packet exceeds byte limit");
    }
    Reader reader (packet);
    const auto name = reader.take (puppetMeshMagic.size ());
    const auto packetVersion = reader.unsignedValue<uint16_t> ();
    const auto flags = reader.unsignedValue<uint16_t> ();
    constexpr uint16_t effectVisibilityClocks = 1 << 13;
    constexpr uint16_t effectFboFit = 1 << 14;
    constexpr uint16_t effectFboExtent = 1 << 15;
    constexpr uint16_t effectFboFlags = effectFboFit | effectFboExtent;
    if (!std::ranges::equal (name, puppetMeshMagic) || packetVersion < 1 || packetVersion > 25
	|| (flags & ~(separateRenderOrderFlag | effectVisibilityClocks | effectFboFlags))
	    > (packetVersion == 1       ? 0
		   : packetVersion < 18 ? 0x7ff
					: 0xfff)
	|| ((flags & effectVisibilityClocks) && (packetVersion < 14 || !(flags & 512)))
	|| ((flags & effectFboFlags) && !(flags & 32)) || (packetVersion == 1 && (flags & separateRenderOrderFlag))) {
	throw std::runtime_error ("invalid imported puppet mesh header");
    }
    if (!(flags & (256 | nativeUploadFormatFlag)) && packet.size () > 32 * 1024 * 1024) {
	throw std::runtime_error ("imported puppet mesh packet exceeds byte limit");
    }
    if (reader.unsignedValue<uint64_t> () != packet.size ()) {
	throw std::runtime_error ("wrong imported puppet mesh packet length");
    }
    if (reader.unsignedValue<uint64_t> () != expectedGeneration) {
	throw std::runtime_error ("wrong imported puppet mesh generation");
    }
    const size_t count = reader.unsignedValue<uint32_t> ();
    const size_t objectCount = reader.unsignedValue<uint32_t> ();
    if (objectCount > maxMeshRows || (packetVersion == 1 && objectCount != 0) || count > maxMeshRows
	|| count > reader.remaining () / 48) {
	throw std::runtime_error ("invalid imported mesh or object row count");
    }

    ImportedSceneAssets result;
    if (packetVersion >= 2) {
	auto& order = result.order.emplace ();
	order.ids.reserve (objectCount);
	order.creation.reserve (objectCount);
	order.dependencies.reserve (objectCount);
	for (size_t slot = 0; slot < objectCount; ++slot) {
	    order.ids.push_back (reader.i32 ());
	}
	const auto unseen = static_cast<uint32_t> (objectCount);
	std::vector<uint32_t> ranks (objectCount, unseen);
	for (uint32_t rank = 0; rank < objectCount; ++rank) {
	    const auto slot = reader.unsignedValue<uint32_t> ();
	    if (slot >= objectCount || ranks[slot] != unseen) {
		throw std::runtime_error ("invalid imported scene creation order");
	    }
	    ranks[slot] = rank;
	    order.creation.push_back (slot);
	}
	if (flags & separateRenderOrderFlag) {
	    order.render.reserve (objectCount);
	    std::ranges::fill (ranks, unseen);
	    for (uint32_t rank = 0; rank < objectCount; ++rank) {
		const auto slot = reader.unsignedValue<uint32_t> ();
		if (slot >= objectCount || ranks[slot] != unseen) {
		    throw std::runtime_error ("invalid imported scene render order");
		}
		ranks[slot] = rank;
		order.render.push_back (slot);
	    }
	}
	size_t remainingEdges = maxObjectDependencies;
	for (size_t slot = 0; slot < objectCount; ++slot) {
	    const auto dependencyCount = reader.unsignedValue<uint32_t> ();
	    if (dependencyCount > remainingEdges || dependencyCount > reader.remaining () / sizeof (uint32_t)) {
		throw std::runtime_error ("invalid imported scene dependency count");
	    }
	    remainingEdges -= dependencyCount;
	    auto& edges = order.dependencies.emplace_back ();
	    edges.reserve (dependencyCount);
	    for (size_t edge = 0; edge < dependencyCount; ++edge) {
		const auto dependency = reader.unsignedValue<uint32_t> ();
		if (dependency >= objectCount || ranks[dependency] >= ranks[slot]) {
		    throw std::runtime_error ("invalid imported scene dependency order");
		}
		edges.push_back (dependency);
	    }
	}
    }

    const auto readSheet = [&reader, packetVersion] {
	ImportedParticleSheet sheet {
	    reader.unsignedValue<uint32_t> (),
	    reader.unsignedValue<uint32_t> (),
	    reader.unsignedValue<uint32_t> (),
	    reader.f32 (),
	    std::nullopt,
	};
	if (packetVersion >= 16) {
	    const auto format = reader.unsignedValue<uint32_t> ();
	    if (format != UINT32_MAX - 1) {
		sheet.format = Data::Parsers::TextureParser::parseTextureFormat (format);
	    }
	}
	const auto maximum = static_cast<uint32_t> (std::numeric_limits<int>::max ());
	if (sheet.cols > maximum || sheet.rows > maximum || sheet.frames > maximum || !std::isfinite (sheet.duration)) {
	    throw std::runtime_error ("invalid imported particle sheet row grid");
	}
	return sheet;
    };
    if (flags & 1) {
	const auto sheets = reader.unsignedValue<uint32_t> ();
	if (sheets == 0 || sheets > objectCount || sheets > reader.remaining () / (packetVersion >= 16 ? 24 : 20)) {
	    throw std::runtime_error ("invalid imported particle sheet count");
	}
	result.particleSheets.reserve (sheets);
	std::optional<uint32_t> previous;
	for (size_t index = 0; index < sheets; ++index) {
	    const auto slot = reader.unsignedValue<uint32_t> ();
	    if (slot >= objectCount || (previous && slot <= *previous)) {
		throw std::runtime_error ("invalid imported particle sheet row");
	    }
	    result.particleSheets.push_back ({ slot, {}, readSheet () });
	    previous = slot;
	}
    }
    if (flags & 4) {
	constexpr size_t maxChildren = 256;
	constexpr size_t maxPath = 15;
	const auto sheets = reader.unsignedValue<uint32_t> ();
	if (sheets == 0 || sheets > objectCount * maxChildren
	    || sheets > reader.remaining () / (packetVersion >= 16 ? 32 : 28)) {
	    throw std::runtime_error ("invalid imported child particle sheet count");
	}
	result.particleSheets.reserve (result.particleSheets.size () + sheets);
	std::optional<uint32_t> previous;
	size_t childrenInSlot = 0;
	for (size_t index = 0; index < sheets; ++index) {
	    const auto slot = reader.unsignedValue<uint32_t> ();
	    const auto depth = reader.unsignedValue<uint32_t> ();
	    if (slot >= objectCount || (previous && slot < *previous) || depth == 0 || depth > maxPath) {
		throw std::runtime_error ("invalid imported child particle sheet path");
	    }
	    std::vector<uint32_t> path;
	    path.reserve (depth);
	    for (uint32_t step = 0; step < depth; ++step) {
		path.push_back (reader.unsignedValue<uint32_t> ());
	    }
	    if (previous == slot) {
		if (++childrenInSlot > maxChildren || result.particleSheets.back ().children >= path) {
		    throw std::runtime_error ("invalid imported child particle sheet order");
		}
	    } else {
		childrenInSlot = 1;
	    }
	    result.particleSheets.push_back ({ slot, std::move (path), readSheet () });
	    previous = slot;
	}
    }

    const auto readName = [&reader] (uint32_t length, bool pathName) {
	if (length > 1024 * 1024) {
	    throw std::runtime_error ("imported asset name exceeds limit");
	}
	const auto name = reader.take (length);
	const std::string_view value (reinterpret_cast<const char*> (name.data ()), length);
	const auto invalidPart = [] (const auto& part) {
	    const std::string_view component (part.begin (), part.end ());
	    return component.empty () || component == "." || component == "..";
	};
	if ((!name.empty () && !validMeshName (name))
	    || (pathName
		&& (value.empty () || value.back () == '/'
		    || std::ranges::any_of (std::views::split (value, '/'), invalidPart)))) {
	    throw std::runtime_error ("invalid imported asset name");
	}
	return std::string (value);
    };
    if (flags & 8) {
	const auto rows = reader.unsignedValue<uint32_t> ();
	const bool supportsBloom = packetVersion >= 20;
	if (rows == 0 || rows > objectCount + static_cast<uint32_t> (supportsBloom)
	    || rows > reader.remaining () / 36) {
	    throw std::runtime_error ("invalid imported Image model count");
	}
	auto& models = result.imageModels.emplace ();
	models.reserve (rows);
	for (uint32_t row = 0; row < rows; ++row) {
	    const auto slot = reader.unsignedValue<uint32_t> ();
	    const auto modelFlags = reader.unsignedValue<uint32_t> ();
	    const auto width = reader.i32 ();
	    const auto height = reader.i32 ();
	    const glm::vec2 crop { reader.f32 (), reader.f32 () };
	    const auto filenameLength = reader.unsignedValue<uint32_t> ();
	    const auto materialLength = reader.unsignedValue<uint32_t> ();
	    const auto puppetLength = reader.unsignedValue<uint32_t> ();
	    const bool bloom = slot == objectCount && supportsBloom && row == rows - 1;
	    if ((!bloom && slot >= objectCount) || (!models.empty () && models.back ().slot >= slot)
		|| modelFlags > (packetVersion >= 25 ? 255u : 127u) || (!(modelFlags & 32) && width != 0)
		|| (!(modelFlags & 64) && height != 0) || !std::isfinite (crop.x) || !std::isfinite (crop.y)) {
		throw std::runtime_error ("invalid imported Image model row");
	    }
	    auto filename = readName (filenameLength, true);
	    auto material = readName (materialLength, true);
	    std::optional<std::string> puppet;
	    if (puppetLength != 0) {
		puppet = readName (puppetLength, true);
	    }
	    Data::Parsers::ImportedImageModel model {
		slot,
		std::move (filename),
		std::move (material),
		std::move (puppet),
		modelFlags & 32 ? std::optional { width } : std::nullopt,
		modelFlags & 64 ? std::optional { height } : std::nullopt,
		crop,
		modelFlags,
	    };
	    if ((modelFlags & 128) && (bloom || model.puppet != model.filename)) {
		throw std::runtime_error ("invalid imported direct mesh reference");
	    }
	    if (bloom) {
		if (model.filename != "models/wpenginelinux.json" || model.puppet) {
		    throw std::runtime_error ("invalid imported Bloom model");
		}
		result.bloomModel.emplace (std::move (model));
	    } else {
		models.push_back (std::move (model));
	    }
	}
    }

    if (flags & 16) {
	const auto count = reader.unsignedValue<uint32_t> ();
	if (count == 0 || count > reader.remaining () / 9) {
	    throw std::runtime_error ("invalid imported Material count");
	}
	const auto readTextures = [&reader, &readName] {
	    Data::Model::TextureMap textures;
	    const auto count = reader.unsignedValue<uint32_t> ();
	    if (count > reader.remaining () / 8) {
		throw std::runtime_error ("invalid imported Material texture count");
	    }
	    for (uint32_t index = 0; index < count; ++index) {
		const auto slot = reader.i32 ();
		if (slot < 0 || (!textures.empty () && textures.rbegin ()->first >= slot)) {
		    throw std::runtime_error ("invalid imported Material texture slot");
		}
		textures.emplace (slot, readName (reader.unsignedValue<uint32_t> (), false));
	    }
	    return textures;
	};
	for (uint32_t index = 0; index < count; ++index) {
	    auto name = readName (reader.unsignedValue<uint32_t> (), true);
	    if (!result.materials.empty () && result.materials.rbegin ()->first >= name) {
		throw std::runtime_error ("invalid imported Material order");
	    }
	    auto& passes = result.materials[std::move (name)];
	    const auto passCount = reader.unsignedValue<uint32_t> ();
	    if (passCount > reader.remaining () / 24) {
		throw std::runtime_error ("invalid imported Material pass count");
	    }
	    passes.reserve (passCount);
	    for (uint32_t pass = 0; pass < passCount; ++pass) {
		const auto modes = reader.unsignedValue<uint32_t> ();
		if (modes > 31 || (modes & 3) == 3) {
		    throw std::runtime_error ("invalid imported Material modes");
		}
		auto shader = readName (reader.unsignedValue<uint32_t> (), false);
		auto textures = readTextures ();
		auto usertextures = readTextures ();
		Data::Model::ComboMap combos;
		const auto comboCount = reader.unsignedValue<uint32_t> ();
		if (comboCount > reader.remaining () / 8) {
		    throw std::runtime_error ("invalid imported Material combo count");
		}
		for (uint32_t combo = 0; combo < comboCount; ++combo) {
		    auto key = readName (reader.unsignedValue<uint32_t> (), false);
		    if (!combos.empty () && combos.rbegin ()->first >= key) {
			throw std::runtime_error ("invalid imported Material combo order");
		    }
		    combos.emplace (std::move (key), reader.i32 ());
		}
		const auto payload = reader.take (reader.unsignedValue<uint32_t> ());
		passes.push_back (
		    {
			modes,
			std::move (shader),
			std::move (textures),
			std::move (usertextures),
			std::move (combos),
			std::string (reinterpret_cast<const char*> (payload.data ()), payload.size ()),
			packetVersion >= 4,
		    }
		);
	    }
	}
    }

    if (flags & 32) {
	const bool hasFit = (flags & effectFboFit) != 0;
	const bool hasExtent = (flags & effectFboExtent) != 0;
	const auto readText
	    = [&reader, &readName] (bool path = false) { return readName (reader.unsignedValue<uint32_t> (), path); };
	const auto readCount = [&reader] (size_t minBytes) {
	    const auto count = reader.unsignedValue<uint32_t> ();
	    if (count > reader.remaining () / minBytes) {
		throw std::runtime_error ("invalid imported Effect count");
	    }
	    return count;
	};
	const auto count = readCount (33);
	if (count == 0) {
	    throw std::runtime_error ("invalid imported Effect count");
	}
	for (uint32_t index = 0; index < count; ++index) {
	    auto path = readText (true);
	    if (!result.effects.empty () && result.effects.rbegin ()->first >= path) {
		throw std::runtime_error ("invalid imported Effect order");
	    }
	    auto& effect = result.effects[std::move (path)];
	    effect.name = readText ();
	    effect.description = readText ();
	    effect.group = readText ();
	    effect.preview = readText ();
	    const auto dependencies = readCount (4);
	    effect.dependencies.reserve (dependencies);
	    for (uint32_t dependency = 0; dependency < dependencies; ++dependency) {
		effect.dependencies.push_back (readText ());
	    }
	    const auto fbos = readCount (16 + (hasFit ? 4 : 0) + (hasExtent ? 8 : 0));
	    effect.fbos.reserve (fbos);
	    for (uint32_t fbo = 0; fbo < fbos; ++fbo) {
		auto name = readText ();
		auto format = readText ();
		const auto scale = reader.f32 ();
		const auto unique = reader.unsignedValue<uint32_t> ();
		const auto fit = hasFit ? reader.unsignedValue<uint32_t> () : 0;
		const auto width = hasExtent ? reader.unsignedValue<uint32_t> () : 0;
		const auto height = hasExtent ? reader.unsignedValue<uint32_t> () : 0;
		constexpr auto maxExtent = std::numeric_limits<int32_t>::max ();
		if (!std::isfinite (scale) || unique > 1 || fit > maxExtent || width > maxExtent || height > maxExtent
		    || (width == 0) != (height == 0)) {
		    throw std::runtime_error ("invalid imported Effect FBO");
		}
		effect.fbos.push_back (
		    {
			std::move (name),
			std::move (format),
			scale,
			unique == 1,
			fit == 0 ? std::nullopt : std::optional { fit },
			width == 0 ? std::nullopt : std::optional { std::array { width, height } },
		    }
		);
	    }
	    const auto passes = readCount (8);
	    effect.passes.reserve (passes);
	    for (uint32_t slot = 0; slot < passes; ++slot) {
		const auto route = reader.unsignedValue<uint32_t> ();
		const auto command = route & 3;
		if (route > 31 || command == 3 || (command != 0 && (route & 24) != 24)) {
		    throw std::runtime_error ("invalid imported Effect route");
		}
		Data::Model::ImportedEffectPass pass;
		if (route & 4) {
		    pass.material = readText (true);
		    if (!result.materials.contains (*pass.material)) {
			throw std::runtime_error ("missing imported Effect Material");
		    }
		}
		if (route & 8) {
		    pass.source = readText ();
		}
		if (route & 16) {
		    pass.target = readText ();
		}
		if (command != 0) {
		    pass.command = command == 1 ? Data::Model::Command_Copy : Data::Model::Command_Swap;
		}
		const auto binds = readCount (8);
		for (uint32_t bind = 0; bind < binds; ++bind) {
		    const auto index = reader.i32 ();
		    if (!pass.binds.empty () && pass.binds.rbegin ()->first >= index) {
			throw std::runtime_error ("invalid imported Effect bind order");
		    }
		    pass.binds.emplace (index, readText ());
		}
		effect.passes.push_back (std::move (pass));
	    }
	}
    }

    if (flags & 64) {
	result.project = readProject (reader);
    }
    if (flags & 128) {
	if (!result.project) {
	    throw std::runtime_error ("imported Scene settings require a Project");
	}
	result.settings = readSceneSettings (reader, result.project->properties, packetVersion);
    }
    if (flags & 512) {
	if (packetVersion >= 13 && !(flags & 1024)) {
	    throw std::runtime_error ("imported Scene objects require a Particle definition table");
	}
	if (!result.settings || !result.project || !result.order) {
	    throw std::runtime_error ("imported Scene objects require Project, settings and order");
	}
	const auto count = reader.unsignedValue<uint32_t> ();
	if (count != objectCount || count > reader.remaining () / 34) {
	    throw std::runtime_error ("invalid imported Scene object count");
	}
	auto& rows = result.settings->objects.emplace ();
	rows.reserve (count);
	size_t remainingDependencies = maxObjectDependencies;
	for (size_t slot = 0; slot < count; ++slot) {
	    const auto id = reader.i32 ();
	    auto name = sceneText (reader);
	    const auto hasParent = reader.unsignedValue<uint32_t> ();
	    if (id != result.order->ids[slot] || hasParent > 1) {
		throw std::runtime_error ("invalid imported Scene object identity");
	    }
	    const auto parent = hasParent ? std::optional { reader.i32 () } : std::nullopt;
	    const auto dependencyCount = reader.unsignedValue<uint32_t> ();
	    if (dependencyCount > remainingDependencies || dependencyCount > reader.remaining () / 4) {
		throw std::runtime_error ("invalid imported Scene object dependency count");
	    }
	    remainingDependencies -= dependencyCount;
	    std::vector<int> dependencies;
	    dependencies.reserve (dependencyCount);
	    for (uint32_t index = 0; index < dependencyCount; ++index) {
		dependencies.push_back (reader.i32 ());
	    }
	    const auto setting
		= [&] { return readSceneSetting (reader, result.project->properties, packetVersion >= 3); };
	    Data::Model::ObjectData common {
		id, std::move (name), std::move (dependencies), parent, setting (), setting (), setting (), setting (),
	    };
	    if (packetVersion >= 21) {
		const auto hasZoom = reader.unsignedValue<uint32_t> ();
		if (hasZoom > 1) {
		    throw std::runtime_error ("invalid imported Camera zoom presence");
		}
		if (hasZoom) {
		    common.cameraZoom = setting ();
		}
	    }
	    if (packetVersion >= 24) {
		const auto hasDepth = reader.unsignedValue<uint32_t> ();
		if (hasDepth > 1) {
		    throw std::runtime_error ("invalid imported group parallax depth presence");
		}
		if (hasDepth) {
		    common.groupParallaxDepth = setting ();
		}
	    }
	    std::optional<std::vector<Data::Parsers::ImportedImageEffect>> effects;
	    if (packetVersion >= 5) {
		effects = readImageEffects (reader, result.project->properties, (flags & effectVisibilityClocks) != 0);
	    }
	    std::optional<Data::Model::TextData> text;
	    if (packetVersion >= 6) {
		const auto present = reader.unsignedValue<uint32_t> ();
		if (present > 1 || (present && !effects->empty ())) {
		    throw std::runtime_error ("invalid imported Text presence");
		}
		if (present) {
		    text = Data::Model::TextData {
			.text = setting (),
			.font = sceneText (reader),
			.pointSize = setting (),
			.size = { sceneScalar (reader), sceneScalar (reader) },
			.scale = setting (),
			.color = setting (),
			.alpha = setting (),
			.visible = setting (),
			.alignment = sceneText (reader),
			.verticalalign = sceneText (reader),
			.padding = { sceneScalar (reader), sceneScalar (reader) },
		    };
		}
	    }
	    std::optional<Data::Parsers::ImportedImage> image;
	    if (packetVersion >= 7) {
		const auto present = reader.unsignedValue<uint32_t> ();
		if (present > 1 || (present && text) || (!present && !effects->empty ())) {
		    throw std::runtime_error ("invalid imported Image presence");
		}
		if (present) {
		    image = readImage (reader, result.project->properties);
		}
	    }
	    std::optional<Data::Model::SoundData> sound;
	    if (packetVersion >= 8) {
		const auto present = reader.unsignedValue<uint32_t> ();
		if (present > 1 || (present && (text || image))) {
		    throw std::runtime_error ("invalid imported Sound presence");
		}
		if (present) {
		    const auto flags = reader.unsignedValue<uint32_t> ();
		    if (flags > 3) {
			throw std::runtime_error ("invalid imported Sound flags");
		    }
		    sound.emplace ();
		    sound->startSilent = (flags & 1) != 0;
		    if (flags & 2) {
			sound->playbackmode = sceneText (reader);
		    }
		    const auto count = importedCount (reader, 4);
		    for (uint32_t index = 0; index < count; ++index) {
			sound->sounds.push_back (sceneText (reader));
		    }
		}
	    }
	    std::optional<Data::Parsers::ImportedParticleSettings> particle;
	    if (packetVersion >= 9) {
		const auto present = reader.unsignedValue<uint32_t> ();
		if (present > 1 || (present && (image || text || sound))) {
		    throw std::runtime_error ("invalid imported Particle presence");
		}
		if (present) {
		    particle = Data::Parsers::ImportedParticleSettings {
			setting (),
			setting (),
			setting (),
			setting (),
			{ setting (), setting (), setting (), setting (), setting (), setting (), setting (),
			  setting (), setting () },
			packetVersion >= 10 && packetVersion < 13 ? std::optional { readEmitters (reader) }
								  : std::nullopt,
			packetVersion >= 11 && packetVersion < 13 ? std::optional { readParticleRendering (reader) }
								  : std::nullopt,
			packetVersion == 12 ? std::optional { readBehaviorBytes (reader) } : std::nullopt,
		    };
		    if (packetVersion >= 13) {
			particle->typedDefinition = true;
			const auto mode = reader.unsignedValue<uint32_t> ();
			if (mode > 1) {
			    throw std::runtime_error ("invalid imported inline Particle flag");
			}
			if (mode) {
			    particle->inlineDefinition = readParticleDefinition (reader);
			    const auto& material = particle->inlineDefinition->material;
			    if (material && !result.materials.contains (*material)) {
				throw std::runtime_error ("missing imported inline Particle material");
			    }
			} else if (packetVersion >= 14) {
			    particle->reference = sceneText (reader);
			    if (particle->reference->empty () || *particle->reference == "None") {
				throw std::runtime_error ("invalid imported external Particle reference");
			    }
			}
		    }
		}
	    }
	    if (common.cameraZoom && (image || text || sound || particle)) {
		throw std::runtime_error ("unexpected imported Camera zoom on typed Scene object");
	    }
	    auto authored = packetVersion >= 14 ? std::string {} : sceneText (reader, 32 * 1024 * 1024);
	    if (packetVersion < 14 && (text || image || sound) && authored != "{}") {
		throw std::runtime_error ("unexpected authored fields on typed Scene object");
	    }
	    rows.push_back (
		{
		    std::move (common),
		    std::move (authored),
		    std::move (effects),
		    std::move (text),
		    std::move (image),
		    packetVersion >= 7,
		    std::move (sound),
		    packetVersion >= 8,
		    std::move (particle),
		    packetVersion >= 9,
		    packetVersion >= 14,
		}
	    );
	}
    }

    if (flags & 1024) {
	if (!result.project || !result.settings || !result.settings->objects) {
	    throw std::runtime_error ("imported Particle definitions require Scene object rows");
	}
	const auto count = reader.unsignedValue<uint32_t> ();
	if (count > 4096 || count > reader.remaining () / 35) {
	    throw std::runtime_error ("invalid imported Particle definition count");
	}
	auto& particles = result.particles.emplace ();
	for (uint32_t row = 0; row < count; ++row) {
	    auto path = readName (reader.unsignedValue<uint32_t> (), true);
	    if (!particles.empty () && particles.rbegin ()->first >= path) {
		throw std::runtime_error ("invalid imported Particle definition order");
	    }
	    if (packetVersion >= 13) {
		auto definition = readParticleDefinition (reader);
		if (definition.material && !result.materials.contains (*definition.material)) {
		    throw std::runtime_error ("missing imported Particle material");
		}
		particles.emplace (std::move (path), std::move (definition));
		continue;
	    }
	    const auto hasMaterial = reader.unsignedValue<uint32_t> ();
	    if (hasMaterial > 1) {
		throw std::runtime_error ("invalid imported Particle material flag");
	    }
	    std::optional<std::string> material;
	    if (hasMaterial) {
		material = readName (reader.unsignedValue<uint32_t> (), true);
		if (!result.materials.contains (*material)) {
		    throw std::runtime_error ("missing imported Particle material");
		}
	    }
	    Data::Model::ImportedParticleDefinition definition {
		std::move (material),
		sceneText (reader),
		sceneScalar (reader),
		reader.unsignedValue<uint32_t> (),
		reader.unsignedValue<uint32_t> (),
		reader.unsignedValue<uint32_t> (),
		{},
		{},
		{},
		{},
	    };
	    if (packetVersion >= 10) {
		definition.emitters = readEmitters (reader);
	    }
	    if (packetVersion >= 11) {
		definition.rendering = readParticleRendering (reader);
	    }
	    if (packetVersion >= 12) {
		definition.behaviors = readBehaviorBytes (reader);
		if (definition.behaviors.size () < 8) {
		    throw std::runtime_error ("missing imported Particle behavior counts");
		}
	    }
	    definition.authored = sceneText (reader, 32 * 1024 * 1024);
	    particles.emplace (std::move (path), std::move (definition));
	}
    }

    const bool segmentedTextures = !textureSegments.empty ();
    if (flags & 256) {
	using namespace Data::Assets;
	const auto dimensions = [&reader] {
	    const auto value = reader.unsignedValue<uint32_t> ();
	    if (value == 0 || value > 32768) {
		throw std::runtime_error ("invalid imported TEX dimensions");
	    }
	    return value;
	};
	const auto textureCount = reader.unsignedValue<uint32_t> ();
	if (textureCount == 0 || (segmentedTextures && textureCount != 1) || textureCount > maxMeshRows
	    || textureCount > reader.remaining () / 44) {
	    throw std::runtime_error ("invalid imported TEX count");
	}
	const auto mipData = [&reader, &textureSegments, segmentedTextures] (size_t bytes) {
	    if (!segmentedTextures) {
		return reader.take (bytes);
	    }
	    if (textureSegments.empty () || textureSegments.front ().size () != bytes) {
		throw std::runtime_error ("wrong imported TEX segment size or count");
	    }
	    const auto data = textureSegments.front ();
	    textureSegments = textureSegments.subspan (1);
	    return data;
	};
	size_t remainingMips = 16384;
	for (uint32_t index = 0; index < textureCount; ++index) {
	    auto key = readName (reader.unsignedValue<uint32_t> (), true);
	    if (!result.textures.empty () && key <= result.textures.rbegin ()->first) {
		throw std::runtime_error ("invalid imported TEX order");
	    }
	    auto tex = std::make_unique<Texture> ();
	    const auto format = reader.unsignedValue<uint32_t> ();
	    tex->flags = reader.unsignedValue<uint32_t> ();
	    if (tex->flags >= TextureFlags_All) {
		throw std::runtime_error ("invalid imported TEX flags");
	    }
	    tex->textureWidth = dimensions ();
	    tex->textureHeight = dimensions ();
	    tex->width = dimensions ();
	    tex->height = dimensions ();
	    auto embedded = reader.unsignedValue<uint32_t> ();
	    if (embedded != UINT32_MAX && (embedded & (1u << 30))) {
		if (packetVersion < 19 || (embedded & (1u << 31))) {
		    throw std::runtime_error ("invalid imported TEX decode mode");
		}
		tex->deferredImageDecode = true;
		embedded &= ~(1u << 30);
	    }
	    if (embedded != UINT32_MAX && (embedded & (1u << 31))) {
		tex->isVideoMp4 = true;
		embedded &= ~(1u << 31);
		if (embedded == 255) {
		    embedded = UINT32_MAX;
		}
	    }
	    if (embedded != UINT32_MAX && embedded > 36) {
		throw std::runtime_error ("invalid imported TEX embedded format");
	    }
	    tex->freeImageFormat = embedded == UINT32_MAX ? FIF_UNKNOWN : static_cast<FIF> (embedded);
	    const bool video = tex->isVideoMp4 || (tex->flags & TextureFlags_Video);
	    if (video && static_cast<uint64_t> (tex->textureWidth) * tex->textureHeight > 268435456) {
		throw std::runtime_error ("invalid imported video TEX layout");
	    }
	    const bool decoded = !video && tex->freeImageFormat != FIF_UNKNOWN;
	    if (tex->deferredImageDecode && !decoded) {
		throw std::runtime_error ("invalid imported TEX decode mode");
	    }
	    uint64_t deferredBytes = 0;
	    tex->imageCount = packetVersion >= 15 || tex->isAnimated () ? reader.unsignedValue<uint32_t> () : 1;
	    if (tex->imageCount == 0 || tex->imageCount > 4096 || tex->imageCount > remainingMips
		|| (video && !tex->isAnimated () && tex->imageCount != 1)) {
		throw std::runtime_error ("invalid imported TEX image count");
	    }
	    for (uint32_t image = 0; image < tex->imageCount; ++image) {
		auto& mips = tex->images[image];
		const auto mipCount = reader.unsignedValue<uint32_t> ();
		if (mipCount == 0 || (video && mipCount != 1) || mipCount > remainingMips
		    || mipCount > reader.remaining () / 12) {
		    throw std::runtime_error ("invalid imported TEX mip count");
		}
		remainingMips -= mipCount;
		mips.reserve (mipCount);
		for (uint32_t level = 0; level < mipCount; ++level) {
		    const auto width = dimensions ();
		    const auto height = dimensions ();
		    const auto decodedWidth = decoded ? dimensions () : 0;
		    const auto decodedHeight = decoded ? dimensions () : 0;
		    const auto bytes = reader.unsignedValue<uint32_t> ();
		    if (video) {
			if ((bytes == 0) != (image != 0)) {
			    throw std::runtime_error ("invalid imported video TEX stream placement");
			}
		    } else if (tex->deferredImageDecode) {
			deferredBytes += static_cast<uint64_t> (decodedWidth) * decodedHeight * 4;
			if (bytes == 0 || deferredBytes > (64u << 20)) {
			    throw std::runtime_error ("invalid imported TEX decode size");
			}
		    } else {
			const uint64_t pixels = static_cast<uint64_t> (width) * height;
			const uint64_t blocks = ((width + 3) / 4) * ((height + 3) / 4);
			uint64_t expected;
			switch (decoded ? TextureFormat_ARGB8888 : format) {
			    case TextureFormat_ARGB8888:
				expected
				    = (decoded ? static_cast<uint64_t> (decodedWidth) * decodedHeight : pixels) * 4;
				break;
			    case TextureFormat_RG88:
			    case TextureFormat_RGB565:
			    case TextureFormat_R16f:
				expected = pixels * 2;
				break;
			    case TextureFormat_RGB888:
				expected = pixels * 3;
				break;
			    case TextureFormat_RG1616f:
			    case TextureFormat_RGBa1010102:
				expected = pixels * 4;
				break;
			    case TextureFormat_RGB161616f:
				expected = pixels * 6;
				break;
			    case TextureFormat_RGBA16161616f:
				expected = pixels * 8;
				break;
			    case TextureFormat_R8:
				expected = pixels;
				break;
			    case TextureFormat_DXT1:
				expected = blocks * 8;
				break;
			    case TextureFormat_DXT3:
			    case TextureFormat_DXT5:
			    case TextureFormat_BC7:
				expected = blocks * 16;
				break;
			    default:
				throw std::runtime_error ("unknown imported TEX format");
			}
			if (bytes != expected) {
			    throw std::runtime_error ("invalid imported TEX mip size");
			}
		    }
		    const auto data = mipData (bytes);
		    auto mip = std::make_shared<Mipmap> ();
		    mip->width = width;
		    mip->height = height;
		    mip->decodedWidth = decodedWidth;
		    mip->decodedHeight = decodedHeight;
		    mip->uncompressedSize = bytes;
		    if (bytes != 0) {
			mip->uncompressedData = std::make_unique_for_overwrite<char[]> (bytes);
			std::memcpy (mip->uncompressedData.get (), data.data (), bytes);
		    }
		    mips.push_back (std::move (mip));
		}
	    }
	    if (tex->isAnimated ()) {
		tex->gifWidth = dimensions ();
		tex->gifHeight = dimensions ();
		const auto count = reader.unsignedValue<uint32_t> ();
		if (count > 65536 || count > reader.remaining () / 32) {
		    throw std::runtime_error ("invalid imported TEX frame count");
		}
		const auto component = [&reader] {
		    const auto value = reader.f32 ();
		    if (!std::isfinite (value)) {
			throw std::runtime_error ("invalid imported TEX frame component");
		    }
		    return value;
		};
		tex->frames.reserve (count);
		for (uint32_t index = 0; index < count; ++index) {
		    auto frame = std::make_shared<Frame> ();
		    frame->frameNumber = reader.unsignedValue<uint32_t> ();
		    frame->frametime = component ();
		    frame->x = component ();
		    frame->y = component ();
		    frame->width1 = component ();
		    frame->width2 = component ();
		    frame->height2 = component ();
		    frame->height1 = component ();
		    tex->frames.push_back (std::move (frame));
		}
	    }
	    tex->format = static_cast<TextureFormat> (format);
	    result.textures.emplace (std::move (key), std::move (tex));
	}
    }

    // Validate contents and reject duplicates before allocating owned rows or geometry.
    std::array<int32_t, maxMeshRows> ids;
    auto checked = reader;
    for (size_t slot = 0; slot < count; ++slot) {
	const auto row = readMeshRow (checked);
	ids[slot] = row.id;
	if (!validMeshName (row.name)) {
	    throw std::runtime_error ("invalid imported puppet mesh name");
	}
	Reader uvs (row.uvs);
	while (uvs.remaining () != 0) {
	    if (!std::isfinite (uvs.f32 ())) {
		throw std::runtime_error ("non-finite imported puppet mesh UV");
	    }
	}
	Reader indices (row.indices);
	while (indices.remaining () != 0) {
	    if (indices.unsignedValue<uint16_t> () >= row.vertexCount) {
		throw std::runtime_error ("imported puppet mesh index out of range");
	    }
	}
    }
    if (!(flags & (2 | nativeUploadFormatFlag)) && !(packetVersion >= 23 && result.bloomModel)
	&& checked.remaining () != 0) {
	throw std::runtime_error ("imported puppet mesh packet has trailing bytes");
    }
    const auto usedIds = std::span (ids).first (count);
    std::ranges::sort (usedIds);
    if (std::ranges::adjacent_find (usedIds) != usedIds.end ()) {
	throw std::runtime_error ("duplicate imported puppet mesh ID");
    }

    result.meshes.reserve (count);
    for (size_t slot = 0; slot < count; ++slot) {
	const auto row = readMeshRow (reader);
	ImportedPuppetMesh mesh {
	    row.id,
	    std::string (reinterpret_cast<const char*> (row.name.data ()), row.name.size ()),
	    row.sourceDigest,
	    {},
	    {},
	};
	mesh.texcoords.reserve (row.vertexCount);
	Reader uvs (row.uvs);
	for (size_t vertex = 0; vertex < row.vertexCount; ++vertex) {
	    const float u = uvs.f32 ();
	    mesh.texcoords.emplace_back (u, uvs.f32 ());
	}
	mesh.indices.reserve (row.indexCount);
	Reader indices (row.indices);
	for (size_t index = 0; index < row.indexCount; ++index) {
	    mesh.indices.push_back (indices.unsignedValue<uint16_t> ());
	}
	result.meshes.push_back (std::move (mesh));
    }
    if (flags & 2) {
	const auto rows = reader.unsignedValue<uint32_t> ();
	if (rows == 0 || rows > count) {
	    throw std::runtime_error ("invalid imported puppet event row count");
	}
	size_t meshIndex = 0;
	size_t remainingEvents = 65536;
	size_t remainingClips = 65536;
	for (size_t row = 0; row < rows; ++row) {
	    const auto id = reader.i32 ();
	    while (meshIndex < count && result.meshes[meshIndex].id != id) {
		++meshIndex;
	    }
	    if (meshIndex == count) {
		throw std::runtime_error ("invalid imported puppet event row order");
	    }
	    auto& tracks = result.meshes[meshIndex++].eventTracks;
	    const auto clips = reader.unsignedValue<uint32_t> ();
	    if (clips == 0 || clips > remainingClips || clips > reader.remaining () / 16) {
		throw std::runtime_error ("invalid imported puppet event clip count");
	    }
	    remainingClips -= clips;
	    tracks.reserve (clips);
	    for (size_t clip = 0; clip < clips; ++clip) {
		const auto clipId = reader.unsignedValue<uint32_t> ();
		const auto duration = reader.f32 ();
		const auto looped = reader.unsignedValue<uint32_t> ();
		const auto events = reader.unsignedValue<uint32_t> ();
		if (!std::isfinite (duration) || duration < 0 || looped > 1 || (packetVersion < 17 && events == 0)
		    || events > remainingEvents || events > reader.remaining () / 8) {
		    throw std::runtime_error ("invalid imported puppet event track");
		}
		remainingEvents -= events;
		std::vector<PuppetEvent> markers;
		markers.reserve (events);
		for (size_t event = 0; event < events; ++event) {
		    const auto time = reader.f32 ();
		    const auto length = reader.unsignedValue<uint32_t> ();
		    if (!std::isfinite (time) || length > 1024 * 1024) {
			throw std::runtime_error ("invalid imported puppet event");
		    }
		    const auto payload = reader.take (length);
		    if (time >= 0 && time <= duration) {
			markers.push_back (
			    { time, std::string (reinterpret_cast<const char*> (payload.data ()), length) }
			);
		    }
		}
		tracks.emplace_back (clipId, duration, looped != 0, std::move (markers));
	    }
	}
    }
    if (flags & nativeUploadFormatFlag) {
	if (reader.remaining () > 1024 * 1024) {
	    throw std::runtime_error ("imported native TEX format table exceeds byte limit");
	}
	const auto rows = reader.unsignedValue<uint32_t> ();
	if (rows == 0 || rows > objectCount || rows > reader.remaining () / 9) {
	    throw std::runtime_error ("invalid imported native TEX format count");
	}
	for (uint32_t row = 0; row < rows; ++row) {
	    auto name = sceneText (reader);
	    const auto format = Data::Parsers::TextureParser::parseTextureFormat (reader.unsignedValue<uint32_t> ());
	    if (name.empty () || result.textures.contains (name)
		|| !result.nativeUploadFormats.emplace (std::move (name), format).second) {
		throw std::runtime_error ("invalid or duplicate imported native TEX format");
	    }
	}
    }
    if (!textureSegments.empty ()) {
	throw std::runtime_error ("imported TEX has trailing segments");
    }
    if (packetVersion >= 23 && result.bloomModel) {
	const Data::Model::Properties properties;
	const auto setting = [&] { return readSceneSetting (reader, properties, true); };
	Data::Model::ObjectData common {
	    .id = reader.i32 (),
	    .name = sceneText (reader),
	    .origin = setting (),
	    .groupScale = setting (),
	    .groupAngles = setting (),
	    .groupVisible = setting (),
	};
	auto effects = readImageEffects (reader, properties, false);
	auto image = readImage (reader, properties);
	if (common.id != -1 || image.model != result.bloomModel->filename || effects.size () != 1
	    || effects.front ().file != "effects/wpenginelinux/bloomeffect.json" || !image.data.animationLayers.empty ()
	    || std::ranges::any_of (effects.front ().passes, [] (const auto& pass) {
		   return pass->constants.size () != 2 || !pass->constants.contains ("bloomstrength")
		       || !pass->constants.contains ("bloomthreshold");
	       })) {
	    throw std::runtime_error ("invalid imported Bloom image");
	}
	result.bloomImage.emplace (std::move (common), std::move (image), std::move (effects));
    }
    if (reader.remaining () != 0) {
	throw std::runtime_error ("imported puppet mesh packet has trailing bytes");
    }
    if (result.bloomModel) {
	const auto effect = result.effects.find ("effects/wpenginelinux/bloomeffect.json");
	if (effect == result.effects.end () || !result.materials.contains (result.bloomModel->material)
	    || std::ranges::any_of (effect->second.passes, [&result] (const auto& pass) {
		   return pass.material && !result.materials.contains (*pass.material);
	       })) {
	    throw std::runtime_error ("missing imported Bloom dependencies");
	}
    }
    return result;
}

PuppetEventTrack::PuppetEventTrack (uint32_t clipId, float duration, bool looped, std::vector<PuppetEvent> events) :
    clipId (clipId), duration (duration), looped (looped), m_events (std::move (events)),
    m_timeOrder (m_events.size ()) {
    std::iota (m_timeOrder.begin (), m_timeOrder.end (), uint32_t { 0 });
    std::ranges::sort (m_timeOrder, {}, [this] (uint32_t index) { return m_events[index].time; });
}

std::optional<std::pair<float, float>>
PuppetPlaybackClock::advance (float delta, std::optional<float> duration, bool looped) {
    const float previous = m_position;
    const float current = previous + delta;
    if (!std::isfinite (current) || current == previous) {
	return std::nullopt;
    }
    if (!duration) {
	m_position = current;
    } else if (looped && *duration > 0.0f) {
	const float wrapped = std::fmod (current, *duration);
	// Keep the boundary from which the next event traversal starts.
	m_position = wrapped < 0.0f || (wrapped == 0.0f && current > 0.0f) ? wrapped + *duration : wrapped;
    } else {
	m_position = std::clamp (current, 0.0f, *duration);
	const bool moved = m_position != previous;
	const bool crossed = moved || m_pendingEndpoint;
	// Exact arrivals leave the endpoint for the next half-open interval.
	m_pendingEndpoint = moved && current == m_position && (m_position == 0.0f || m_position == *duration);
	if (!crossed) {
	    return std::nullopt;
	}
    }
    return std::pair { previous, current };
}

void appendPuppetEvents (
    const PuppetEventTrack& track, int32_t layerId, double from, double to, std::vector<CrossedPuppetEvent>& events,
    size_t limit
) {
    if (!std::isfinite (from) || !std::isfinite (to) || from == to || events.size () >= limit) {
	return;
    }
    const bool forward = from < to;
    const auto order = track.timeOrder ();
    const auto markers = track.events ();
    const auto timeAt = [markers] (uint32_t index) { return markers[index].time; };
    std::vector<uint32_t> candidates;
    const auto collect = [&] (double start, double end, bool includeEnd = false) {
	if (events.size () == limit) {
	    return;
	}
	const auto [low, high] = std::minmax (start, end);
	const auto first = forward || includeEnd ? std::ranges::lower_bound (order, low, {}, timeAt)
						 : std::ranges::upper_bound (order, low, {}, timeAt);
	const auto last = !forward || includeEnd ? std::ranges::upper_bound (order, high, {}, timeAt)
						 : std::ranges::lower_bound (order, high, {}, timeAt);
	if (first >= last) {
	    return;
	}
	if (last - first == 1) {
	    events.push_back ({ layerId, markers[*first].payload });
	    return;
	}
	candidates.assign (first, last);
	const auto remaining = limit - events.size ();
	if (candidates.size () > remaining) {
	    std::ranges::nth_element (candidates, candidates.begin () + remaining);
	    candidates.resize (remaining);
	}
	std::ranges::sort (candidates);
	for (const auto index : candidates) {
	    events.push_back ({ layerId, markers[index].payload });
	}
    };
    if (!track.looped || track.duration <= 0) {
	collect (from, to);
	return;
    }
    const double duration = track.duration;
    double wrapped = std::fmod (from, duration);
    if (wrapped < 0) {
	wrapped += duration;
    } else if (wrapped == 0 && from > 0) {
	wrapped = duration;
    }
    // Deliver at most one period after a suspend or a playback-rate jump.
    const double end = wrapped + std::clamp (to - from, -duration, duration);
    if (end < 0) {
	collect (wrapped, 0, true);
	collect (duration, end + duration);
    } else if (end > duration) {
	collect (wrapped, duration, true);
	collect (0, end - duration);
    } else {
	collect (wrapped, end);
    }
}

Sha256Digest sha256 (std::span<const uint8_t> bytes) {
    const std::unique_ptr<AVSHA, decltype (&av_free)> context (av_sha_alloc (), av_free);
    if (!context || av_sha_init (context.get (), 256) != 0) {
	throw std::runtime_error ("cannot initialize evaluation digest");
    }
    if (!bytes.empty ()) {
	av_sha_update (context.get (), bytes.data (), bytes.size ());
    }
    Sha256Digest result;
    av_sha_final (context.get (), result.data ());
    return result;
}

AssetLayout decodeAssetLayout (std::span<const uint8_t> packet, const ExchangeLimits& limits) {
    auto reader = openPacket (packet, layoutPacket, limits);
    AssetLayout layout;
    layout.m_identity = reader.identity ();
    const size_t count = reader.unsignedValue<uint32_t> ();
    if (count > limits.maxObjects) {
	throw std::runtime_error ("evaluation layout exceeds object limit");
    }
    if (count > reader.remaining () / layoutRowSize) {
	throw std::runtime_error ("evaluation layout is truncated");
    }

    // Check the entire packet and aggregate budgets before allocating owned rows.
    auto checked = reader;
    Totals totals;
    for (size_t slot = 0; slot < count; ++slot) {
	const auto row = readLayoutRow (checked, slot);
	totals.add (row.layers.size (), row.puppet, limits);
	if (std::ranges::any_of (row.layers, [] (uint8_t value) { return value > 1; })) {
	    invalidLayoutRow (slot);
	}
	if (row.clipless) {
	    for (uint32_t vertex = 0; vertex < row.puppet->vertexCount; ++vertex) {
		const auto position = checked.vec3 ();
		if (!finite (position) || (!row.directMesh && position.z != 0.0f)) {
		    invalidLayoutRow (slot);
		}
	    }
	}
    }
    if (checked.remaining () != 0) {
	throw std::runtime_error ("evaluation layout has trailing bytes");
    }

    layout.m_objects.reserve (count);
    for (size_t slot = 0; slot < count; ++slot) {
	const auto row = readLayoutRow (reader, slot);
	ObjectLayout object { row.id, row.kind, row.parent, row.puppet, {}, row.directMesh };
	object.layerAdditive.reserve (row.layers.size ());
	for (const auto value : row.layers) {
	    object.layerAdditive.push_back (value == 1);
	}
	if (row.clipless) {
	    auto positions = std::make_shared<std::vector<glm::vec3>> ();
	    positions->reserve (row.puppet->vertexCount);
	    for (uint32_t vertex = 0; vertex < row.puppet->vertexCount; ++vertex) {
		positions->push_back (reader.vec3 ());
	    }
	    object.puppet->cliplessPositions = std::move (positions);
	}
	layout.m_objects.push_back (std::move (object));
    }
    layout.m_digest = sha256 (packet);
    return layout;
}

size_t frameEncodedSize (const AssetLayout& layout, const ExchangeLimits& limits) {
    const auto totals = layoutTotals (layout, limits);
    const auto prefix = addPacketRows (frameOverhead, layout.objects ().size (), frameRowSize, limits.maxBytes);
    return addPacketRows (prefix, totals.frameVertices, positionSize, limits.maxBytes);
}

EvaluatedFrame decodeFrame (
    std::span<const uint8_t> packet, const AssetLayout& layout, FrameKey expected, const ExchangeLimits& limits
) {
    auto reader = openPacket (packet, framePacket, limits);
    const FrameKey key { reader.identity (), reader.unsignedValue<uint64_t> (), reader.unsignedValue<uint64_t> () };
    if (key != expected || key.scene != layout.identity ()) {
	throw std::runtime_error ("wrong evaluation frame identity");
    }
    if (reader.digest () != layout.digest ()) {
	throw std::runtime_error ("wrong evaluation frame layout digest");
    }
    const auto count = reader.unsignedValue<uint32_t> ();
    if (count != layout.objects ().size () || packet.size () != frameEncodedSize (layout, limits)) {
	throw std::runtime_error ("wrong evaluation frame shape");
    }

    // Validate every row before allocating output. Pose counts come from the
    // expected layout even when the packet claims a different count.
    auto checked = reader;
    for (size_t slot = 0; slot < count; ++slot) {
	const auto& descriptor = layout.objects ()[slot];
	readFrameRow<true> (checked, slot, descriptor);
	const auto pose = checked.take (frameVertexCount (descriptor) * positionSize);
	for (size_t offset = 0; offset < pose.size (); offset += positionSize) {
	    const auto position = decodeVec3 (pose.data () + offset);
	    if (!finite (position) || (!descriptor.directMesh && position.z != 0.0f)) {
		throw std::runtime_error (
		    "invalid evaluation pose at slot " + std::to_string (slot) + ", vertex "
		    + std::to_string (offset / positionSize)
		);
	    }
	}
    }

    const auto zoom = checked.f32 ();
    if (!std::isfinite (zoom) || zoom <= 0.0f) {
	throw std::runtime_error ("invalid evaluation camera zoom");
    }
    const auto origin = checked.vec3 ();
    if (!finite (origin)) {
	throw std::runtime_error ("invalid evaluation camera origin");
    }
    const auto rotation = checked.vec3 ();
    const glm::quat orientation { checked.f32 (), rotation.x, rotation.y, rotation.z };
    const auto selected = checked.unsignedValue<uint32_t> ();
    const auto lengthError = std::abs (glm::dot (orientation, orientation) - 1.0f);
    if (!(lengthError <= 1e-4f) || selected > 1) {
	throw std::runtime_error ("invalid evaluation camera orientation");
    }
    EvaluatedFrame frame { key, {}, zoom, origin, orientation, selected == 1 };
    frame.objects.reserve (count);
    for (size_t slot = 0; slot < count; ++slot) {
	const auto& descriptor = layout.objects ()[slot];
	auto object = readFrameRow<false> (reader, slot, descriptor);
	const auto vertices = frameVertexCount (descriptor);
	if (descriptor.puppet) {
	    object.cliplessPositions = descriptor.puppet->cliplessPositions;
	}
	const auto pose = reader.take (vertices * positionSize);
	// The pose was validated above. Copy it in one operation when the
	// in-memory vector matches the wire representation.
	if constexpr (
	    std::endian::native == std::endian::little && sizeof (glm::vec3) == positionSize
	    && std::is_trivially_copyable_v<glm::vec3> && std::is_standard_layout_v<glm::vec3>
	    && offsetof (glm::vec3, x) == 0 && offsetof (glm::vec3, y) == sizeof (float)
	    && offsetof (glm::vec3, z) == 2 * sizeof (float)
	) {
	    if (!pose.empty ()) {
		object.positions.resize (vertices);
		std::memcpy (object.positions.data (), pose.data (), pose.size ());
	    }
	} else {
	    object.positions.reserve (vertices);
	    for (size_t offset = 0; offset < pose.size (); offset += positionSize) {
		object.positions.push_back (decodeVec3 (pose.data () + offset));
	    }
	}
	frame.objects.push_back (std::move (object));
    }
    return frame;
}

std::vector<uint8_t> encodeInputSnapshot (
    const AssetLayout& layout, FrameKey key, float time, std::span<const InputObject> objects,
    const ExchangeLimits& limits
) {
    if (key.scene != layout.identity () || !std::isfinite (time) || time < 0.0f) {
	throw std::runtime_error ("invalid evaluation snapshot identity or time");
    }
    if (objects.size () != layout.objects ().size ()) {
	throw std::runtime_error ("wrong evaluation snapshot object count");
    }
    const auto totals = layoutTotals (layout, limits);
    const auto prefix = addPacketRows (inputPrefixSize, objects.size (), inputRowSize, limits.maxBytes);
    const auto size = addPacketRows (prefix, totals.layers, inputLayerSize, limits.maxBytes);
    for (size_t slot = 0; slot < objects.size (); ++slot) {
	const auto& object = objects[slot];
	const auto invalidClock
	    = [] (std::optional<float> clock) { return clock && (!std::isfinite (*clock) || *clock < 0); };
	if (invalidClock (object.originTimelineTime) || invalidClock (object.scaleTimelineTime)
	    || invalidClock (object.anglesTimelineTime) || invalidClock (object.visibilityTimelineTime)
	    || invalidClock (object.alphaTimelineTime) || !std::isfinite (object.alpha)
	    || invalidClock (object.zoomTimelineTime) || !std::isfinite (object.zoom) || !finite (object.origin)
	    || !finite (object.scale) || !finite (object.angles)
	    || object.layers.size () != layout.objects ()[slot].layerAdditive.size ()) {
	    throw std::runtime_error ("invalid evaluation snapshot object at slot " + std::to_string (slot));
	}
	for (const auto& layer : object.layers) {
	    if (!std::isfinite (layer.rate) || !std::isfinite (layer.blend)
		|| (layer.clipTime && !std::isfinite (*layer.clipTime))) {
		throw std::runtime_error ("invalid evaluation snapshot layer at slot " + std::to_string (slot));
	    }
	}
    }

    Writer writer (size);
    writer.append (magic);
    writer.unsignedValue (inputVersion);
    writer.unsignedValue (inputPacket);
    writer.unsignedValue (static_cast<uint64_t> (size));
    writer.unsignedValue (key.scene.sceneId);
    writer.unsignedValue (key.scene.generation);
    writer.unsignedValue (key.frameId);
    writer.unsignedValue (key.revision);
    writer.append (layout.digest ());
    writer.f32 (time);
    writer.unsignedValue (static_cast<uint32_t> (objects.size ()));
    for (size_t slot = 0; slot < objects.size (); ++slot) {
	const auto& object = objects[slot];
	writer.unsignedValue (static_cast<uint32_t> (slot));
	writer.unsignedValue (std::bit_cast<uint32_t> (layout.objects ()[slot].id));
	writer.vec3 (object.origin);
	writer.vec3 (object.scale);
	writer.vec3 (object.angles);
	writer.unsignedValue (static_cast<uint8_t> (object.visible));
	writer.unsignedValue (static_cast<uint8_t> (object.originTimelineTime.has_value ()));
	writer.unsignedValue (static_cast<uint8_t> (object.scriptWroteOrigin));
	writer.unsignedValue (
	    static_cast<uint8_t> (
		object.scriptWroteScale | (object.scriptWroteAngles << 1) | (object.scriptWroteVisible << 2)
		| (object.scriptWroteAlpha << 3) | (object.scriptWroteZoom << 4)
	    )
	);
	writer.f32 (object.originTimelineTime.value_or (0.0f));
	writer.f32 (object.scaleTimelineTime.value_or (-1.0f));
	writer.f32 (object.anglesTimelineTime.value_or (-1.0f));
	writer.f32 (object.visibilityTimelineTime.value_or (-1.0f));
	writer.unsignedValue (static_cast<uint32_t> (object.layers.size ()));
	writer.f32 (object.alpha);
	writer.f32 (object.alphaTimelineTime.value_or (-1.0f));
	writer.f32 (object.zoom);
	writer.f32 (object.zoomTimelineTime.value_or (-1.0f));
	for (const auto& layer : object.layers) {
	    writer.unsignedValue (layer.animationId);
	    writer.f32 (layer.rate);
	    writer.f32 (layer.blend);
	    writer.unsignedValue (static_cast<uint8_t> (layer.visible));
	    writer.unsignedValue (static_cast<uint8_t> (layer.clipTime.has_value ()));
	    writer.unsignedValue (uint16_t { 0 });
	    writer.f32 (layer.clipTime.value_or (0.0f));
	}
    }
    return std::move (writer.bytes);
}
} // namespace WallpaperEngine::Render::Evaluation
