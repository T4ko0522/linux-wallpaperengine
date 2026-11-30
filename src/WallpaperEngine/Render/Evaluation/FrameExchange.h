#pragma once

#include "WallpaperEngine/Data/Assets/Texture.h"

#include <array>
#include <cstddef>
#include <cstdint>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include <glm/gtc/quaternion.hpp>
#include <glm/mat4x4.hpp>
#include <glm/vec2.hpp>
#include <glm/vec3.hpp>

#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Parsers/ModelParser.h"
#include "WallpaperEngine/Data/Parsers/ProjectParser.h"

namespace WallpaperEngine::Data::Parsers {
struct ImportedImageEffect {
    int id;
    std::string name;
    std::string file;
    Data::Model::UserSettingUniquePtr visible;
    std::vector<Data::Model::ImageEffectPassOverrideUniquePtr> passes;
};
struct ImportedImage {
    std::string model;
    Data::Model::ImageData data;
    Data::Model::TextureMap textures;
    Data::Model::TextureMap userTextures;
};
struct ImportedParticleSettings {
    Data::Model::UserSettingUniquePtr scale;
    Data::Model::UserSettingUniquePtr angles;
    Data::Model::UserSettingUniquePtr visible;
    Data::Model::UserSettingUniquePtr parallaxDepth;
    Data::Model::ParticleInstanceOverride instance;
    std::optional<std::vector<Data::Model::ParticleEmitter>> emitters;
    std::optional<Data::Model::ImportedParticleRendering> rendering;
    std::optional<std::string> behaviors;
    std::optional<Data::Model::ImportedParticleDefinition> inlineDefinition;
    bool typedDefinition = false;
    std::optional<std::string> reference;
};
struct ImportedSceneObject {
    Data::Model::ObjectData common;
    std::string authoredFields;
    std::optional<std::vector<ImportedImageEffect>> imageEffects;
    std::optional<Data::Model::TextData> text;
    std::optional<ImportedImage> image;
    bool typedVisuals = false;
    std::optional<Data::Model::SoundData> sound;
    bool typedSound = false;
    std::optional<ImportedParticleSettings> particle;
    bool typedParticles = false;
    bool typedOnly = false;
};
struct ImportedSceneSettings {
    Data::Model::SceneData scene;
    std::optional<std::vector<ImportedSceneObject>> objects;
};
}

namespace WallpaperEngine::Render::Evaluation {
using Sha256Digest = std::array<uint8_t, 32>;

struct PuppetEvent {
    float time;
    std::string payload;
};

struct PuppetEventTrack {
    PuppetEventTrack (uint32_t clipId, float duration, bool looped, std::vector<PuppetEvent> events);

    uint32_t clipId;
    float duration;
    bool looped;

    [[nodiscard]] std::span<const PuppetEvent> events () const { return m_events; }
    [[nodiscard]] std::span<const uint32_t> timeOrder () const { return m_timeOrder; }

private:
    std::vector<PuppetEvent> m_events;
    std::vector<uint32_t> m_timeOrder;
};

struct CrossedPuppetEvent {
    int32_t layerId;
    std::string_view payload;
};

class PuppetPlaybackClock {
public:
    [[nodiscard]] float position () const { return m_position; }
    std::optional<std::pair<float, float>> advance (float delta, std::optional<float> duration, bool looped);

private:
    float m_position = 0.0f;
    bool m_pendingEndpoint = true;
};

// Each traversal visits events in MDL record order. Payload views borrow the track.
void appendPuppetEvents (
    const PuppetEventTrack& track, int32_t layerId, double from, double to, std::vector<CrossedPuppetEvent>& events,
    size_t limit
);

struct ImportedPuppetMesh {
    int32_t id;
    std::string name;
    Sha256Digest sourceDigest;
    std::vector<glm::vec2> texcoords;
    std::vector<uint16_t> indices;
    std::vector<PuppetEventTrack> eventTracks;
};

struct ImportedObjectOrder {
    std::vector<int32_t> ids;
    std::vector<uint32_t> creation;
    std::vector<uint32_t> render;
    std::vector<std::vector<uint32_t>> dependencies;
};

struct ImportedParticleSheet {
    uint32_t cols;
    uint32_t rows;
    uint32_t frames;
    float duration;
    std::optional<Data::Assets::TextureFormat> format;
};

struct ImportedParticleSheetRow {
    uint32_t slot;
    std::vector<uint32_t> children;
    ImportedParticleSheet sheet;
};

struct ImportedBloomImage {
    Data::Model::ObjectData common;
    Data::Parsers::ImportedImage image;
    std::vector<Data::Parsers::ImportedImageEffect> effects;
};

struct ImportedSceneAssets {
    std::vector<ImportedPuppetMesh> meshes;
    std::optional<ImportedObjectOrder> order;
    std::vector<ImportedParticleSheetRow> particleSheets;
    std::optional<std::vector<Data::Parsers::ImportedImageModel>> imageModels;
    std::optional<Data::Parsers::ImportedImageModel> bloomModel;
    std::optional<ImportedBloomImage> bloomImage;
    Data::Model::ImportedMaterials materials;
    Data::Model::ImportedEffects effects;
    std::optional<Data::Parsers::ImportedProject> project;
    std::optional<Data::Parsers::ImportedSceneSettings> settings;
    std::optional<Data::Model::ImportedParticleDefinitions> particles;
    std::map<std::string, Data::Assets::TextureUniquePtr> textures;
    std::map<std::string, Data::Assets::TextureFormat> nativeUploadFormats;
};

[[nodiscard]] ImportedSceneAssets decodePuppetMeshes (
    std::span<const uint8_t> packet, uint64_t expectedGeneration,
    std::span<const std::span<const uint8_t>> textureSegments = {}
);
struct ImportedParticleBehaviors {
    std::vector<Data::Model::ParticleInitializerUniquePtr> initializers;
    std::vector<Data::Model::ParticleOperatorUniquePtr> operators;
};
[[nodiscard]] ImportedParticleBehaviors
decodeParticleBehaviors (std::string_view payload, const Data::Model::Properties& properties);
[[nodiscard]] Data::Model::ShaderConstantMap
decodeMaterialConstants (std::string_view payload, const Data::Model::Properties& properties);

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
    std::shared_ptr<const std::vector<glm::vec3>> cliplessPositions;
};

struct ObjectLayout {
    int32_t id;
    ObjectKind kind;
    std::optional<int32_t> parent;
    std::optional<PuppetLayout> puppet;
    std::vector<bool> layerAdditive;
    bool directMesh = false;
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
    float alpha = 1.0f;
    std::shared_ptr<const std::vector<glm::vec3>> cliplessPositions;

    glm::mat4 modelTransform { 1.0f };

    [[nodiscard]] std::span<const glm::vec3> puppetPositions () const {
	return cliplessPositions ? *cliplessPositions : positions;
    }
};

struct EvaluatedFrame {
    FrameKey key;
    std::vector<FrameObject> objects;
    float cameraZoom = 1.0f;
    glm::vec3 cameraOrigin {};
    glm::quat cameraOrientation { 1, 0, 0, 0 };
    bool cameraSelected = false;
};

struct InputLayer {
    uint32_t animationId;
    float rate;
    float blend;
    bool visible;
    std::optional<float> clipTime = std::nullopt;
};

struct InputObject {
    glm::vec3 origin;
    glm::vec3 scale;
    glm::vec3 angles;
    bool visible;
    std::vector<InputLayer> layers;
    std::optional<float> originTimelineTime = std::nullopt;
    bool scriptWroteOrigin = false;
    std::optional<float> scaleTimelineTime = std::nullopt;
    std::optional<float> anglesTimelineTime = std::nullopt;
    bool scriptWroteScale = false;
    bool scriptWroteAngles = false;
    std::optional<float> visibilityTimelineTime = std::nullopt;
    bool scriptWroteVisible = false;
    float alpha = 1.0f;
    std::optional<float> alphaTimelineTime = std::nullopt;
    bool scriptWroteAlpha = false;
    float zoom = 1.0f;
    std::optional<float> zoomTimelineTime = std::nullopt;
    bool scriptWroteZoom = false;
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
