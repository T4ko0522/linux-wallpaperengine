#pragma once

#include "CRenderable.h"
#include "WallpaperEngine/Data/Model/Object.h"
#include "WallpaperEngine/Render/Objects/Effects/CPass.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"
#include "WallpaperEngine/Scripting/ScriptableObject.h"

#include <functional>
#include <glm/mat4x4.hpp>
#include <glm/vec3.hpp>
#include <glm/vec4.hpp>
#include <memory>
#include <random>
#include <vector>

using namespace WallpaperEngine;
using namespace WallpaperEngine::Render;
using namespace WallpaperEngine::Data::Model;

namespace WallpaperEngine::Render::Objects {

constexpr uint32_t DEFAULT_MAX_PARTICLES = 1000;

/**
 * Runtime particle instance state
 */
struct ParticleInstance {
    uint64_t id { 0 };

    // Position and movement
    glm::vec3 position { 0.0f };
    glm::vec3 velocity { 0.0f };
    glm::vec3 acceleration { 0.0f };

    // Rotation
    glm::vec3 rotation { 0.0f };
    glm::vec3 angularVelocity { 0.0f };
    glm::vec3 angularAcceleration { 0.0f };

    // Visual properties
    glm::vec3 color { 1.0f };
    float alpha { 1.0f };
    float size { 20.0f };
    float animationPhase { -1.0f }; // Normalized sprite-sheet position

    // Lifetime
    float lifetime { 1.0f }; // Total lifetime in seconds
    float age { 0.0f }; // Current age in seconds
    float turbulenceSample { 0.0f };

    // Oscillator state (per-particle random values)
    // base is updated by alphafade/sizechange operators so oscillation combines properly
    struct ScalarOscillator {
	float frequency { 0.0f };
	float scale { 1.0f };
	float phase { 0.0f };
	float base { 1.0f };
	bool initialized { false };
    } oscillateAlpha, oscillateSize;

    struct {
	glm::vec3 frequency { 0.0f };
	glm::vec3 scale { 1.0f };
	glm::vec3 phase { 0.0f };
	bool initialized { false };
    } oscillatePosition;

    // Initial values for resets/multipliers
    struct {
	glm::vec3 color { 1.0f };
	float alpha { 1.0f };
	float size { 20.0f };
	float lifetime { 1.0f };
    } initial;

    bool alive { false };
    bool expired { false };

    // Get normalized lifetime position (0.0 to 1.0)
    float getLifetimePos () const { return lifetime > 0.0f ? (age / lifetime) : 1.0f; }

    bool isAlive () const { return alive && !expired; }
};

/**
 * Control point runtime data
 */
struct ControlPointData {
    glm::vec3 position { 0.0f };
    glm::vec3 offset { 0.0f };
    bool linkMouse { false };
    bool worldSpace { false };
    std::optional<size_t> parent;
    bool copyRaw { false };
};

/**
 * Particle emitter function. Returns whether it can still emit.
 */
using EmitterFunc = std::function<bool (std::vector<ParticleInstance>&, uint32_t&, float)>;

/**
 * Particle initializer function
 */
using InitializerFunc = std::function<void (ParticleInstance&)>;

/**
 * Particle operator function
 */
using OperatorFunc = std::function<
    void (std::vector<ParticleInstance>&, uint32_t, const std::vector<ControlPointData>&, float, float)>;

class CParticle final : public CRenderable, public Scripting::ScriptableObject {
    friend CObject;

public:
    CParticle (Wallpapers::CScene& scene, const Particle& particle);
    ~CParticle ();

    void setup () override;
    void render () override;
    void releaseRenderTargets () const override;

    [[nodiscard]] const Particle& getParticle () const;

    [[nodiscard]] const float& getBrightness () const override;
    [[nodiscard]] const float& getUserAlpha () const override;
    [[nodiscard]] const float& getAlpha () const override;
    [[nodiscard]] const glm::vec3& getColor () const override;
    [[nodiscard]] const glm::vec4& getColor4 () const override;
    [[nodiscard]] const glm::vec3& getCompositeColor () const override;

protected:
    void setupEmitters ();
    void setupInitializers ();
    void setupOperators ();

    // Emitter creators
    EmitterFunc scheduleEmitter (const ParticleEmitter& emitter, EmitterFunc emit);
    EmitterFunc createBoxEmitter (const ParticleEmitter& emitter);
    EmitterFunc createSphereEmitter (const ParticleEmitter& emitter);

    // Initializer creators
    InitializerFunc createColorRandomInitializer (const ColorRandomInitializer& init);
    template <typename Legacy>
    glm::vec3 evaluateInitializer (const lwe_scene_particle_initializer& input, Legacy&& legacy) const;
    InitializerFunc createSizeRandomInitializer (const SizeRandomInitializer& init);
    InitializerFunc createAlphaRandomInitializer (const AlphaRandomInitializer& init);
    InitializerFunc createLifetimeRandomInitializer (const LifetimeRandomInitializer& init);
    InitializerFunc createVelocityRandomInitializer (const VelocityRandomInitializer& init);
    InitializerFunc createRotationRandomInitializer (const RotationRandomInitializer& init);
    InitializerFunc createAngularVelocityRandomInitializer (const AngularVelocityRandomInitializer& init);
    InitializerFunc createTurbulentVelocityRandomInitializer (const TurbulentVelocityRandomInitializer& init);
    InitializerFunc
    createMapSequenceAroundControlPointInitializer (const MapSequenceAroundControlPointInitializer& init);

    // Operator creators
    OperatorFunc createMovementOperator (const MovementOperator& op);
    OperatorFunc createAngularMovementOperator (const AngularMovementOperator& op);
    bool evaluateMotion (lwe_scene_particle_step step, std::vector<ParticleInstance>& particles, uint32_t count);
    enum class CurveTarget { Alpha, Size, Color };
    bool evaluateCurve (
	const lwe_scene_particle_curve& curve, CurveTarget target, std::vector<ParticleInstance>& particles,
	uint32_t count
    );
    OperatorFunc createAlphaFadeOperator (const AlphaFadeOperator& op);
    OperatorFunc createSizeChangeOperator (const SizeChangeOperator& op);
    OperatorFunc createAlphaChangeOperator (const AlphaChangeOperator& op);
    OperatorFunc createColorChangeOperator (const ColorChangeOperator& op);
    OperatorFunc createTurbulenceOperator (const TurbulenceOperator& op);
    OperatorFunc createVortexOperator (const VortexOperator& op);
    OperatorFunc createControlPointAttractOperator (const ControlPointAttractOperator& op);
    template <typename Op>
    OperatorFunc createScalarOscillateOperator (
	const Op& op, ParticleInstance::ScalarOscillator ParticleInstance::* state, float ParticleInstance::* value
    );
    OperatorFunc createOscillatePositionOperator (const OscillatePositionOperator& op);
    glm::vec3 sampleOscillator (const glm::vec3& min, const glm::vec3& max);

    // Rendering
    void renderSprites ();
    void renderRope ();
    void buildRope ();
    void updateTrails (float dt);
    void buildTrails ();
    void appendRopeQuad (
	const glm::vec3& posPrev, const glm::vec3& posStart, const glm::vec3& posEnd, const glm::vec3& posAfter,
	float sizeStart, float sizeEnd, const glm::vec4& colorStart, const glm::vec4& colorEnd, float trailLength,
	float trailPosition, float end = 1.0f
    );
    void drawQuads ();
    void setupPass ();
    void setupGeometryCallbacks ();
    void setupParticleUniforms ();
    void updateMatrices ();
    void updateParticleViewProjection ();
    void updateParticleRenderVars ();

private:
    struct ChildInstance {
	size_t descriptor;
	std::unique_ptr<CParticle> particle;
	std::optional<uint64_t> follow;
    };

    CParticle (
	Wallpapers::CScene& scene, const Particle& particle, const CParticle* parent, std::string prefix,
	std::optional<size_t> parentParticleStart
    );
    [[nodiscard]] glm::mat4 simulationTransform (const Evaluation::FrameObject* evaluated) const;
    void updateControlPoints ();
    void update (float dt);
    void updateAnimationFrames ();
    ChildInstance& createChild (size_t index, float initialStep);
    void triggerChildren (const ParticleInstance& source, bool death, float dt);
    void updateFollowingChildren ();
    void stopEmitting ();
    [[nodiscard]] bool finished () const;

    const Particle& m_particle;
    const CParticle* m_parent;
    const std::string m_prefix;
    const std::optional<size_t> m_parentParticleStart;
    glm::mat4 m_simulationTransform { 1.0f };
    glm::vec3 m_eventOrigin { 0.0f };
    std::vector<ChildInstance> m_children;
    std::vector<size_t> m_eventDescriptors;
    std::vector<size_t> m_childCounts;

    std::vector<ParticleInstance> m_particles;
    std::vector<lwe_scene_particle_row> m_stepRows;
    std::vector<lwe_scene_particle_curve_row> m_curveRows;
    std::vector<lwe_scene_particle_oscillation_row> m_oscillationRows;
    std::vector<lwe_scene_particle_animation_row> m_animationRows;
    std::vector<lwe_scene_particle_event_row> m_eventRows;
    std::vector<lwe_scene_particle_follow_source> m_followSources;
    std::vector<lwe_scene_particle_follow_row> m_followRows;
    uint64_t m_nextParticleId { 0 };
    uint32_t m_particleCount { 0 };
    uint32_t m_maxParticles { DEFAULT_MAX_PARTICLES };

    std::vector<EmitterFunc> m_emitters;
    std::vector<InitializerFunc> m_initializers;
    std::vector<OperatorFunc> m_operators;
    bool m_hasTurbulence { false };

    std::vector<ControlPointData> m_controlPoints;

    std::vector<float> m_vertices;

    std::optional<float> m_time;
    float m_initialStep { 0.0f };

    // CPass-based rendering
    Effects::CPass* m_pass { nullptr };
    std::unique_ptr<ImageEffectPassOverride> m_passOverride;
    std::shared_ptr<FBOProvider> m_passFBOProvider;
    TextureMap m_passBinds;
    size_t m_activeQuadCount { 0 };
    size_t m_indexQuadCapacity { 0 };

    // REFRACT support: copy of scene FBO to avoid read-write conflict
    bool m_hasRefract { false };
    std::shared_ptr<CFBO> m_refractFBO;

    // OpenGL buffers
    GLuint m_vao { 0 };
    GLuint m_vbo { 0 };
    GLuint m_ebo { 0 };
    GLint m_prevVAO { 0 };

    // Particle-specific uniform data (stored here, pointed to by CPass)
    glm::mat4 m_modelMatrix { 1.0f };
    glm::mat4 m_modelMatrixInverse { 1.0f };
    glm::mat4 m_mvpMatrix { 1.0f };
    glm::mat4 m_mvpMatrixInverse { 1.0f };
    glm::mat4 m_viewProjectionMatrix { 1.0f };
    glm::vec3 m_orientationUp { 0.0f, 1.0f, 0.0f };
    glm::vec3 m_orientationRight { 1.0f, 0.0f, 0.0f };
    glm::vec3 m_orientationForward { 0.0f, 0.0f, 1.0f };
    glm::vec3 m_viewUp { 0.0f, 1.0f, 0.0f };
    glm::vec3 m_viewRight { 1.0f, 0.0f, 0.0f };
    glm::vec3 m_eyePosition { 0.0f, 0.0f, 1000.0f };
    glm::vec4 m_renderVar0 { 0.0f };
    glm::vec4 m_renderVar1 { 0.0f };

    // Spritesheet animation data
    int m_spritesheetCols { 0 };
    int m_spritesheetRows { 0 };
    int m_spritesheetFrames { 0 };

    // Material shader constants
    float m_overbright { 1.0f };
    float m_refractAmount { 0.05f }; // Default from shader annotation

    // Renderer configuration
    float m_trailLength { 0.05f };
    float m_trailMaxLength { 10.0f };
    float m_trailMinLength { 0.0f };
    // Rope renderer (rope + ropetrail both use genericropeparticle shader)
    bool m_useRopeRenderer { false };
    int m_ropeSubdivision { 4 }; // Catmull-Rom subdivisions between points (smoothing)
    size_t m_ropeSegments { 0 };
    float m_trailFraction { 0.0f };
    // Only ropetrail has history. Each slot holds the live head followed by the newest samples first.
    std::vector<std::vector<glm::vec3>> m_trails;
    float m_ropeUVScale { 1.0f };
    bool m_ropeUVScrolling { false };
    bool m_ropeUVSmoothing { true }; // rope only
    bool m_uniformLifetimes { false }; // true when lifetime min==max (enables UV smoothing)

    // Per-vertex float counts for different renderer types
    static constexpr int SPRITE_FLOATS_PER_VERTEX = 17;
    static constexpr int ROPE_FLOATS_PER_VERTEX = 26;

    // Random number generator
    std::mt19937 m_rng;

    bool m_initialized { false };
    bool m_disabledBySettings { false };
};
} // namespace WallpaperEngine::Render::Objects
