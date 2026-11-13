#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <vector>

#include <glm/vec2.hpp>
#include <glm/vec3.hpp>

namespace WallpaperEngine::Render::Evaluation {
using Sha256Digest = std::array<uint8_t, 32>;

struct ImportedPuppetMesh {
    int32_t id;
    std::string name;
    Sha256Digest sourceDigest;
    std::vector<glm::vec2> texcoords;
    std::vector<uint16_t> indices;
};

using ImportedPuppetMeshes = std::vector<ImportedPuppetMesh>;

[[nodiscard]] ImportedPuppetMeshes decodePuppetMeshes (std::span<const uint8_t> packet, uint64_t expectedGeneration);

struct ExchangeLimits {
    size_t maxBytes = 64 * 1024 * 1024;
    size_t maxObjects = 16 * 1024;
    size_t maxLayers = 64 * 1024;
    size_t maxPoseVertices = 4 * 1024 * 1024;
};

struct SceneIdentity {
    uint64_t sceneId;
    uint64_t generation;
    bool operator== (const SceneIdentity&) const = default;
};

struct FrameKey {
    SceneIdentity scene;
    uint64_t frameId;
    uint64_t revision;
    bool operator== (const FrameKey&) const = default;
};

enum class ObjectKind : uint8_t {
    Base = 0,
    Image = 1,
    Sound = 2,
    Particle = 3,
    Text = 4,
    Light = 5,
    Shape = 6,
};

struct PuppetLayout {
    uint32_t vertexCount;
    Sha256Digest mdlSha256;
};

struct ObjectLayout {
    int32_t id;
    ObjectKind kind;
    std::optional<int32_t> parent;
    std::optional<PuppetLayout> puppet;
    std::vector<bool> layerAdditive;
};

class AssetLayout {
public:
    [[nodiscard]] SceneIdentity identity () const { return m_identity; }
    [[nodiscard]] const std::vector<ObjectLayout>& objects () const { return m_objects; }
    [[nodiscard]] const Sha256Digest& digest () const { return m_digest; }

private:
    AssetLayout () = default;
    SceneIdentity m_identity {};
    std::vector<ObjectLayout> m_objects;
    Sha256Digest m_digest {};
    friend AssetLayout decodeAssetLayout (std::span<const uint8_t>, const ExchangeLimits&);
};

struct FrameObject {
    int32_t id;
    glm::vec3 origin;
    glm::vec3 scale;
    float angle;
    bool visible;
    std::vector<glm::vec3> positions;
};

struct EvaluatedFrame {
    FrameKey key;
    std::vector<FrameObject> objects;
};

struct InputLayer {
    uint32_t animationId;
    float rate;
    float blend;
    bool visible;
};

struct InputObject {
    glm::vec3 origin;
    glm::vec3 scale;
    glm::vec3 angles;
    bool visible;
    std::vector<InputLayer> layers;
};

[[nodiscard]] Sha256Digest sha256 (std::span<const uint8_t> bytes);

// Decoders return owned data. Packets must stay readable and unchanged until the
// call returns. Malformed and over-limit packets throw std::runtime_error.
[[nodiscard]] AssetLayout decodeAssetLayout (std::span<const uint8_t> packet, const ExchangeLimits& limits = {});
[[nodiscard]] EvaluatedFrame decodeFrame (
    std::span<const uint8_t> packet, const AssetLayout& layout, FrameKey expected, const ExchangeLimits& limits = {}
);
[[nodiscard]] size_t frameEncodedSize (const AssetLayout& layout, const ExchangeLimits& limits = {});
[[nodiscard]] std::vector<uint8_t> encodeInputSnapshot (
    const AssetLayout& layout, FrameKey key, float time, std::span<const InputObject> objects,
    const ExchangeLimits& limits = {}
);
} // namespace WallpaperEngine::Render::Evaluation
