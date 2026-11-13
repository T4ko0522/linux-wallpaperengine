#include "FrameExchange.h"

#include <algorithm>
#include <bit>
#include <cmath>
#include <limits>
#include <memory>
#include <stdexcept>
#include <string>
#include <utility>

extern "C" {
#include <libavutil/mem.h>
#include <libavutil/sha.h>
}

namespace WallpaperEngine::Render::Evaluation {
namespace {
    constexpr std::array<uint8_t, 4> magic { 'L', 'W', 'E', 'T' };
    constexpr std::array<uint8_t, 4> puppetMeshMagic { 'L', 'W', 'M', 'P' };
    constexpr uint16_t version = 1;
    constexpr uint16_t layoutPacket = 1;
    constexpr uint16_t framePacket = 2;
    constexpr uint16_t inputPacket = 3;
    constexpr size_t layoutRowSize = 52;
    constexpr size_t framePrefixSize = 84;
    constexpr size_t frameRowSize = 44;
    constexpr size_t positionSize = 12;
    constexpr size_t inputPrefixSize = 88;
    constexpr size_t inputRowSize = 52;
    constexpr size_t inputLayerSize = 16;
    constexpr size_t maxMeshRows = 16 * 1024;
    static_assert (sizeof (float) == sizeof (uint32_t) && std::numeric_limits<float>::is_iec559);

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

	glm::vec3 vec3 () { return { f32 (), f32 (), f32 () }; }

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
	if (reader.unsignedValue<uint16_t> () != version) {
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

    bool validMeshName (std::span<const uint8_t> name) {
	for (size_t i = 0; i < name.size ();) {
	    const uint8_t first = name[i++];
	    if (first == 0) {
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
	return !name.empty ();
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

	if (kind > ObjectKind::Shape || hasMdl > 1 || hasParent > 1 || reserved != 0 || (hasParent == 0 && parent != 0)
	    || (kind != ObjectKind::Image && (layers != 0 || hasMdl == 1))
	    || (hasMdl == 0 && (vertices != 0 || digest != Sha256Digest {})) || (hasMdl == 1 && vertices == 0)) {
	    invalidLayoutRow (slot);
	}

	return {
	    id,
	    kind,
	    hasParent == 1 ? std::optional (parent) : std::nullopt,
	    hasMdl == 1 ? std::optional (PuppetLayout { vertices, digest }) : std::nullopt,
	    reader.take (layers),
	};
    }

    struct Totals {
	size_t layers = 0;
	size_t vertices = 0;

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

    size_t vertexCount (const ObjectLayout& descriptor) {
	return descriptor.puppet ? descriptor.puppet->vertexCount : 0;
    }

    FrameObject readFrameRow (Reader& reader, size_t slot, const ObjectLayout& descriptor) {
	const auto actualSlot = reader.unsignedValue<uint32_t> ();
	const auto id = reader.i32 ();
	const auto origin = reader.vec3 ();
	const auto scale = reader.vec3 ();
	const auto angle = reader.f32 ();
	const auto flags = reader.take (4);
	const auto count = reader.unsignedValue<uint32_t> ();
	if (actualSlot != slot || id != descriptor.id || flags[0] > 1
	    || flags[1] != static_cast<uint8_t> (descriptor.puppet.has_value ()) || flags[2] != 0 || flags[3] != 0
	    || count != vertexCount (descriptor) || !finite (origin) || !finite (scale) || !std::isfinite (angle)) {
	    throw std::runtime_error ("invalid evaluation frame object at slot " + std::to_string (slot));
	}
	return { id, origin, scale, angle, flags[0] == 1, {} };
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
} // namespace

ImportedPuppetMeshes decodePuppetMeshes (std::span<const uint8_t> packet, uint64_t expectedGeneration) {
    if (packet.size () > 32 * 1024 * 1024) {
	throw std::runtime_error ("imported puppet mesh packet exceeds byte limit");
    }
    Reader reader (packet);
    if (!std::ranges::equal (reader.take (puppetMeshMagic.size ()), puppetMeshMagic)
	|| reader.unsignedValue<uint16_t> () != version || reader.unsignedValue<uint16_t> () != 0) {
	throw std::runtime_error ("invalid imported puppet mesh header");
    }
    if (reader.unsignedValue<uint64_t> () != packet.size ()) {
	throw std::runtime_error ("wrong imported puppet mesh packet length");
    }
    if (reader.unsignedValue<uint64_t> () != expectedGeneration) {
	throw std::runtime_error ("wrong imported puppet mesh generation");
    }
    const size_t count = reader.unsignedValue<uint32_t> ();
    if (reader.unsignedValue<uint32_t> () != 0 || count > maxMeshRows || count > reader.remaining () / 48) {
	throw std::runtime_error ("invalid imported puppet mesh row count or reserved field");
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
    if (checked.remaining () != 0) {
	throw std::runtime_error ("imported puppet mesh packet has trailing bytes");
    }
    const auto usedIds = std::span (ids).first (count);
    std::ranges::sort (usedIds);
    if (std::ranges::adjacent_find (usedIds) != usedIds.end ()) {
	throw std::runtime_error ("duplicate imported puppet mesh ID");
    }

    ImportedPuppetMeshes result;
    result.reserve (count);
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
	result.push_back (std::move (mesh));
    }
    return result;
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
    }
    if (checked.remaining () != 0) {
	throw std::runtime_error ("evaluation layout has trailing bytes");
    }

    layout.m_objects.reserve (count);
    for (size_t slot = 0; slot < count; ++slot) {
	const auto row = readLayoutRow (reader, slot);
	ObjectLayout object { row.id, row.kind, row.parent, row.puppet, {} };
	object.layerAdditive.reserve (row.layers.size ());
	for (const auto value : row.layers) {
	    object.layerAdditive.push_back (value == 1);
	}
	layout.m_objects.push_back (std::move (object));
    }
    layout.m_digest = sha256 (packet);
    return layout;
}

size_t frameEncodedSize (const AssetLayout& layout, const ExchangeLimits& limits) {
    const auto totals = layoutTotals (layout, limits);
    const auto prefix = addPacketRows (framePrefixSize, layout.objects ().size (), frameRowSize, limits.maxBytes);
    return addPacketRows (prefix, totals.vertices, positionSize, limits.maxBytes);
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
	readFrameRow (checked, slot, descriptor);
	for (size_t vertex = 0; vertex < vertexCount (descriptor); ++vertex) {
	    const auto position = checked.vec3 ();
	    if (!finite (position) || position.z != 0.0f) {
		throw std::runtime_error (
		    "invalid evaluation pose at slot " + std::to_string (slot) + ", vertex " + std::to_string (vertex)
		);
	    }
	}
    }

    EvaluatedFrame frame { key, {} };
    frame.objects.reserve (count);
    for (size_t slot = 0; slot < count; ++slot) {
	const auto& descriptor = layout.objects ()[slot];
	auto object = readFrameRow (reader, slot, descriptor);
	const auto vertices = vertexCount (descriptor);
	object.positions.reserve (vertices);
	for (size_t vertex = 0; vertex < vertices; ++vertex) {
	    object.positions.push_back (reader.vec3 ());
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
	if (!finite (object.origin) || !finite (object.scale) || !finite (object.angles)
	    || object.layers.size () != layout.objects ()[slot].layerAdditive.size ()) {
	    throw std::runtime_error ("invalid evaluation snapshot object at slot " + std::to_string (slot));
	}
	for (const auto& layer : object.layers) {
	    if (!std::isfinite (layer.rate) || !std::isfinite (layer.blend)) {
		throw std::runtime_error ("invalid evaluation snapshot layer at slot " + std::to_string (slot));
	    }
	}
    }

    Writer writer (size);
    writer.append (magic);
    writer.unsignedValue (version);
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
	writer.flag (object.visible);
	writer.unsignedValue (static_cast<uint32_t> (object.layers.size ()));
	for (const auto& layer : object.layers) {
	    writer.unsignedValue (layer.animationId);
	    writer.f32 (layer.rate);
	    writer.f32 (layer.blend);
	    writer.flag (layer.visible);
	}
    }
    return std::move (writer.bytes);
}
} // namespace WallpaperEngine::Render::Evaluation
