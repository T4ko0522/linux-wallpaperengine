#include "CParticle.h"

#include "WallpaperEngine/Render/Planning/BorrowedPrograms.h"
#include "WallpaperEngine/Render/Planning/PassInputs.h"
#include "WallpaperEngine/Render/Planning/ScenePlan.h"

#include "WallpaperEngine/Audio/AudioContext.h"
#include "WallpaperEngine/Audio/Drivers/Recorders/PlaybackRecorder.h"
#include "WallpaperEngine/Data/Model/Property.h"
#include "WallpaperEngine/Logging/Log.h"
#include "WallpaperEngine/Maths.h"
#include "WallpaperEngine/Render/Utils/NoiseUtils.h"

#include <GL/glew.h>
#include <algorithm>
#include <cmath>
#include <exception>
#include <glm/gtc/constants.hpp>
#include <glm/gtc/matrix_transform.hpp>
#include <utility>

using namespace WallpaperEngine::Render::Objects;
using namespace WallpaperEngine::Render::Utils;
using namespace WallpaperEngine::Data::Model;

namespace {
constexpr uint32_t verticesPerQuad = 4;
constexpr std::array<uint32_t, 6> quadIndices { 0, 1, 2, 2, 3, 0 };

float sampleInitializerRange (float unit, float min, float max) {
    if (max < min) {
	std::swap (min, max);
    }
    return min + unit * (max - min);
}

glm::vec3 sampleInitializerRange (const glm::vec3& unit, const glm::vec3& min, const glm::vec3& max) {
    return { sampleInitializerRange (unit.x, min.x, max.x), sampleInitializerRange (unit.y, min.y, max.y),
	     sampleInitializerRange (unit.z, min.z, max.z) };
}

float audioResponse (
    const std::array<float, 16>& bands, int mode, const glm::vec2& bounds, float exponent, int firstBand, int lastBand
) {
    if (mode == 0) {
	return 1.0f;
    }

    firstBand = std::clamp (firstBand, 0, 15);
    lastBand = std::clamp (lastBand, 0, 15);
    if (firstBand > lastBand) {
	std::swap (firstBand, lastBand);
    }
    const auto begin = bands.begin () + firstBand;
    const auto end = bands.begin () + lastBand + 1;
    const float amplitude = mode >= 1 && mode <= 3 ? std::max (0.0f, *std::max_element (begin, end)) : 0.0f;
    if (!std::isfinite (bounds.x) || !std::isfinite (bounds.y) || !std::isfinite (exponent)) {
	return 0.0f;
    }
    const float normalized = std::fmax (0.0f, std::fmin (1.0f, (amplitude - bounds.x) / (bounds.y - bounds.x)));
    const float smoothed = normalized * normalized * (3.0f - 2.0f * normalized);
    return std::fmax (0.0f, std::fmin (1.0f, std::pow (smoothed, exponent)));
}

uint32_t accumulateEmission (double& carry, double rate, float dt, float response, uint32_t available) {
    if (!std::isfinite (rate) || rate <= 0.0 || response <= 0.0f) {
	return 0;
    }
    double whole = 0.0;
    carry = std::modf (carry + dt * rate * response, &whole);
    return static_cast<uint32_t> (std::min (whole, static_cast<double> (available)));
}

lwe_scene_particle_output
evaluateParticle (const WallpaperEngine::Render::Wallpapers::CScene& scene, lwe_scene_particle_input input) {
    using WallpaperEngine::Audio::Drivers::Recorders::AudioChannel;
    auto channel = AudioChannel::Average;
    if (input.audio_mode == 1) {
	channel = AudioChannel::Left;
    } else if (input.audio_mode == 2) {
	channel = AudioChannel::Right;
    }
    const auto& spectrum = scene.getAudioContext ().getRecorder ().spectrum (channel).audio16;
    if (const auto& evaluate = scene.particleEvaluator ()) {
	if (input.audio_mode != 0) {
	    std::ranges::copy (spectrum, input.bands);
	}
	return evaluate->evaluate (input);
    }
    const auto response = audioResponse (
	spectrum, input.audio_mode, { input.lower_bound, input.upper_bound }, input.exponent, input.first_band,
	input.last_band
    );
    const auto emit = accumulateEmission (input.carry, input.rate, input.delta_time, response, input.available);
    return { input.carry, response, emit };
}

lwe_scene_particle_output evaluateEmitter (
    const WallpaperEngine::Render::Wallpapers::CScene& scene, const ParticleEmitter& emitter, double carry, double rate,
    float dt, uint32_t available
) {
    return evaluateParticle (
	scene,
	{ carry,
	  rate,
	  dt,
	  available,
	  emitter.audioProcessingMode,
	  emitter.audioProcessingFrequencyStart,
	  emitter.audioProcessingFrequencyEnd,
	  emitter.audioProcessingBounds.x,
	  emitter.audioProcessingBounds.y,
	  emitter.audioProcessingExponent,
	  {} }
    );
}
} // namespace

CParticle::CParticle (Wallpapers::CScene& scene, const Particle& particle) :
    CParticle (scene, particle, nullptr, "object/" + std::to_string (particle.id), std::nullopt) { }

CParticle::CParticle (
    Wallpapers::CScene& scene, const Particle& particle, const CParticle* parent, std::string prefix,
    std::optional<size_t> parentParticleStart
) :
    CObject (scene, particle), CRenderable (scene, particle, *particle.material->material),
    ScriptableObject (scene, particle), m_particle (particle), m_parent (parent), m_prefix (std::move (prefix)),
    m_parentParticleStart (parentParticleStart) {
    this->registerProperty ("parallaxDepth", *particle.parallaxDepth);
    const auto& settings = scene.getContext ().getSettings ();
    const bool mouseTrail = settings.disableMouseTrails
	&& std::ranges::any_of (particle.controlPoints, [] (const ParticleControlPoint& point) {
				return point.id >= 0 && point.id < 8 && (point.lockToPointer || (point.flags & 1) != 0);
			    });
    m_disabledBySettings = settings.disableParticles || mouseTrail;
    if (settings.disableParticles) {
	sLog.debug ("Ignoring particle system (disabled in settings): ", particle.name);
    } else if (mouseTrail) {
	sLog.debug ("Ignoring mouse trail particle system (disabled in settings): ", particle.name);
    }

    // Initialize random number generator with time-based seed
    std::random_device rd;
    m_rng.seed (rd ());

    // Read renderer configuration early to determine rendering mode
    if (!m_particle.renderers.empty ()) {
	const auto& renderer = m_particle.renderers[0];
	if (renderer.name == "rope" || renderer.name == "ropetrail") {
	    // Both rope and ropetrail use genericropeparticle shader
	    m_useRopeRenderer = true;
	    m_ropeSubdivision = std::max (0, static_cast<int> (renderer.subdivision));
	    m_ropeUVScale = renderer.uvScale;
	    m_ropeUVScrolling = renderer.uvScrolling;
	    m_ropeUVSmoothing = renderer.uvSmoothing;

	    if (renderer.name == "ropetrail") {
		m_trailLength = std::max (0.001f, renderer.length);
		m_ropeSegments = static_cast<size_t> (std::clamp (renderer.segments, 2.0f, 32.0f));
	    }
	} else if (renderer.name == "spritetrail") {
	    // spritetrail uses genericparticle with TRAILRENDERER combo
	    m_trailLength = renderer.length;
	    m_trailMaxLength = renderer.maxLength;
	    m_trailMinLength = renderer.minLength;
	}
    }

    // Apply count instance override to particle pool size
    float countMultiplier = particle.instanceOverride.count->value->getFloat ();
    uint32_t adjustedMaxCount = static_cast<uint32_t> (particle.maxCount * countMultiplier);

    // Use wallpaper's specified count, or default if maxCount is 0
    m_maxParticles = (adjustedMaxCount > 0) ? adjustedMaxCount : DEFAULT_MAX_PARTICLES;

    m_particles.resize (m_maxParticles);

    // Each sprite or rope sub-segment contributes one quad.
    if (m_ropeSegments) {
	m_trails.resize (m_maxParticles);
    } else if (m_useRopeRenderer) {
	// Rope: connects N particles with (N-1) segments, each subdivided into sub-segments
	const size_t subdivision = std::max (1, m_ropeSubdivision);
	const size_t maxSubSegments = std::max (1u, m_maxParticles - 1) * subdivision;
	m_vertices.resize (maxSubSegments * verticesPerQuad * ROPE_FLOATS_PER_VERTEX);
    } else {
	m_vertices.resize (static_cast<size_t> (m_maxParticles) * verticesPerQuad * SPRITE_FLOATS_PER_VERTEX);
    }
}

CParticle::~CParticle () {
    delete m_pass;

    if (m_vao != 0) {
	glDeleteVertexArrays (1, &m_vao);
    }
    if (m_vbo != 0) {
	glDeleteBuffers (1, &m_vbo);
    }
    if (m_ebo != 0) {
	glDeleteBuffers (1, &m_ebo);
    }

    m_vertices.clear ();
}

void CParticle::setup () {
    if (m_initialized) {
	return;
    }
    this->detectTexture ();

    // Load particle material constants
    if (m_particle.material && m_particle.material->material && !m_particle.material->material->passes.empty ()) {
	auto& firstPass = *m_particle.material->material->passes.begin ();

	// Read overbright constant (brightness multiplier for additive particles)
	auto overbrightIt = firstPass->constants.find ("ui_editor_properties_overbright");
	if (overbrightIt != firstPass->constants.end ()) {
	    m_overbright = overbrightIt->second->value->getFloat ();
	}
    }

    // Texture is resolved by CRenderable base class; read spritesheet data.
    // TextureParser computes spritesheet grid from TEXS frame data (animated textures)
    // or .tex-json metadata (static textures). For GIF-style animated textures (separate
    // GL texture per frame), the parser returns 0 cols/rows since a 1x1 grid can't hold
    // all frames — so no SPRITESHEET mode is needed (frame switching happens via texture ID).
    const auto* programs = getScene ().getBorrowedPrograms ();
    const auto* sheet = programs ? programs->plan ().particleSpriteSheet (m_prefix) : nullptr;
    if (sheet) {
	m_spritesheetCols = static_cast<int> (sheet->cols);
	m_spritesheetRows = static_cast<int> (sheet->rows);
	m_spritesheetFrames = static_cast<int> (sheet->frames);
    } else if (const auto texture = getTexture ()) {
	m_spritesheetCols = static_cast<int> (texture->getSpritesheetCols ());
	m_spritesheetRows = static_cast<int> (texture->getSpritesheetRows ());
	m_spritesheetFrames = static_cast<int> (texture->getSpritesheetFrames ());
    }

    setupEmitters ();
    setupInitializers ();
    setupOperators ();
    setupPass ();

    m_controlPoints.resize (8);
    for (const auto& cp : m_particle.controlPoints) {
	if (cp.id < 0 || cp.id >= static_cast<int> (m_controlPoints.size ())) {
	    continue;
	}
	auto& point = m_controlPoints[cp.id];
	point.offset = cp.offset;
	point.linkMouse = cp.id != 0 && (cp.lockToPointer || (cp.flags & 1) != 0);
	point.worldSpace = cp.id != 0 && (cp.flags & 2) != 0;
	point.copyRaw = (cp.flags & 8) != 0;
	if ((cp.flags & 4) != 0 && cp.parentControlPoint >= 0 && cp.parentControlPoint < 8) {
	    point.parent = static_cast<size_t> (cp.parentControlPoint);
	}
    }
    m_childCounts.resize (m_particle.children.size ());
    for (size_t index = 0; index < m_particle.children.size (); ++index) {
	const auto& descriptor = m_particle.children[index];
	const auto& child = descriptor.definition;
	if (!child || !child->material || !child->material->material) {
	    continue;
	}
	if (descriptor.type == "static") {
	    createChild (index, m_initialStep);
	} else if (descriptor.type == "eventdeath" || (descriptor.maxCount > 0 && descriptor.probability > 0)) {
	    m_eventDescriptors.push_back (index);
	}
    }

    m_initialized = true;
}

void CParticle::render () {
    if (!m_initialized || m_disabledBySettings) {
	return;
    }
    const auto* evaluated = m_parent ? nullptr : getScene ().evaluatedObject (m_particle);
    if (!(evaluated ? evaluated->visible : m_particle.visible->value->getBool ())) {
	return;
    }

    m_simulationTransform = simulationTransform (evaluated);
    updateControlPoints ();
    const float now = getScene ().getTime ();
    const float dt = m_time ? now - *m_time : std::exchange (m_initialStep, 0.0f);
    m_time = now;
    if (dt > 0.0f) {
	update (std::min (dt, 0.1f));
    }

    if (m_particleCount > 0) {
	if (m_useRopeRenderer) {
	    renderRope ();
	} else {
	    renderSprites ();
	}
    }
    for (const auto& child : m_children) {
	child.particle->render ();
    }
    std::erase_if (m_children, [this] (const ChildInstance& child) {
	if (m_particle.children[child.descriptor].type == "static" || child.follow || !child.particle->finished ()) {
	    return false;
	}
	--m_childCounts[child.descriptor];
	return true;
    });
}

CParticle::ChildInstance& CParticle::createChild (size_t index, float initialStep) {
    const auto& descriptor = m_particle.children[index];
    std::optional<size_t> start;
    if (descriptor.setControlPoints && descriptor.controlPointStartIndex >= 0
	&& descriptor.controlPointStartIndex < 8) {
	start = static_cast<size_t> (descriptor.controlPointStartIndex);
    }
    auto runtime = std::unique_ptr<CParticle> (
	new CParticle (getScene (), *descriptor.definition, this, m_prefix + "/child/" + std::to_string (index), start)
    );
    runtime->m_initialStep = initialStep;
    runtime->setup ();
    ++m_childCounts[index];
    return m_children.emplace_back (ChildInstance { index, std::move (runtime), std::nullopt });
}

void CParticle::triggerChildren (const ParticleInstance& source, bool death, float dt) {
    if (m_eventDescriptors.empty ()) {
	return;
    }
    if (const auto& evaluator = getScene ().particleEvaluator ()) {
	m_eventRows.clear ();
	for (const size_t index : m_eventDescriptors) {
	    const auto& descriptor = m_particle.children[index];
	    m_eventRows.push_back (
		{
		    m_childCounts[index],
		    static_cast<size_t> (descriptor.maxCount),
		    descriptor.probability,
		    descriptor.type == "eventdeath",
		    descriptor.type == "eventfollow",
		    UINT32_MAX,
		}
	    );
	}
	evaluator->events (
	    death, m_eventRows,
	    [] (void* randomContext) {
		auto& rng = *static_cast<std::mt19937*> (randomContext);
		return WallpaperEngine::Maths::randomFloat (rng, 0.0f, 1.0f);
	    },
	    &m_rng
	);
	if (std::ranges::any_of (m_eventRows, [] (const auto& row) {
		return row.action > LWE_PARTICLE_CHILD_FOLLOW;
	    })) {
	    throw std::runtime_error ("invalid external Particle child action");
	}
	for (size_t i = 0; i < m_eventRows.size (); ++i) {
	    const auto action = m_eventRows[i].action;
	    if (action != LWE_PARTICLE_CHILD_SKIP) {
		auto& child = createChild (m_eventDescriptors[i], dt);
		child.particle->m_eventOrigin = source.position;
		if (action == LWE_PARTICLE_CHILD_FOLLOW) {
		    child.follow = source.id;
		}
	    }
	}
	return;
    }
    if (death) {
	uint32_t available = 0;
	for (const auto index : m_eventDescriptors) {
	    const auto& descriptor = m_particle.children[index];
	    if (descriptor.type == "eventdeath") {
		available += static_cast<uint32_t> (descriptor.maxCount) - static_cast<uint32_t> (m_childCounts[index]);
	    }
	}
	if (available == 0) {
	    return;
	}
    }
    for (const size_t index : m_eventDescriptors) {
	const auto& descriptor = m_particle.children[index];
	if (death != (descriptor.type == "eventdeath")
	    || (!death && m_childCounts[index] >= static_cast<size_t> (descriptor.maxCount))) {
	    continue;
	}
	const bool rejected = death ? WallpaperEngine::Maths::randomFloat (m_rng, 0.0f, 1.0f) > descriptor.probability
				    : descriptor.probability < 1.0f
		&& WallpaperEngine::Maths::randomFloat (m_rng, 0.0f, 1.0f) >= descriptor.probability;
	if (rejected) {
	    continue;
	}
	auto& child = createChild (index, dt);
	child.particle->m_eventOrigin = source.position;
	if (descriptor.type == "eventfollow") {
	    child.follow = source.id;
	}
	if (death && static_cast<uint32_t> (m_childCounts[index]) == static_cast<uint32_t> (descriptor.maxCount)) {
	    break;
	}
    }
}

void CParticle::updateFollowingChildren () {
    if (const auto& evaluator = getScene ().particleEvaluator ()) {
	m_followRows.clear ();
	for (const auto& child : m_children) {
	    if (child.follow) {
		const auto& position = child.particle->m_eventOrigin;
		m_followRows.push_back ({ *child.follow, { position.x, position.y, position.z }, UINT32_MAX });
	    }
	}
	if (m_followRows.empty ()) {
	    return;
	}
	m_followSources.clear ();
	for (uint32_t i = 0; i < m_particleCount; ++i) {
	    const auto& source = m_particles[i];
	    m_followSources.push_back (
		{
		    source.id,
		    { source.position.x, source.position.y, source.position.z },
		    source.isAlive (),
		}
	    );
	}
	evaluator->follow (m_followSources, m_followRows);
	if (std::ranges::any_of (m_followRows, [] (const auto& row) { return row.attached > 1; })) {
	    throw std::runtime_error ("invalid external Particle follow action");
	}
	auto row = m_followRows.begin ();
	for (auto& child : m_children) {
	    if (child.follow) {
		child.particle->m_eventOrigin = { row->position[0], row->position[1], row->position[2] };
		if (!row->attached) {
		    child.follow.reset ();
		    child.particle->stopEmitting ();
		}
		++row;
	    }
	}
	return;
    }
    const auto end = m_particles.begin () + m_particleCount;
    for (auto& child : m_children) {
	if (!child.follow) {
	    continue;
	}
	const auto source = std::lower_bound (
	    m_particles.begin (), end, *child.follow,
	    [] (const ParticleInstance& particle, uint64_t id) { return particle.id < id; }
	);
	if (source != end && source->id == *child.follow) {
	    child.particle->m_eventOrigin = source->position;
	    if (source->isAlive ()) {
		continue;
	    }
	}
	child.follow.reset ();
	child.particle->stopEmitting ();
    }
}

void CParticle::stopEmitting () {
    m_emitters.clear ();
    for (const auto& child : m_children) {
	if (m_particle.children[child.descriptor].type == "static") {
	    child.particle->stopEmitting ();
	}
    }
}

bool CParticle::finished () const {
    return m_emitters.empty () && m_particleCount == 0
	&& std::all_of (m_children.begin (), m_children.end (), [] (const ChildInstance& child) {
	       return child.particle->finished ();
	   });
}

glm::mat4 CParticle::simulationTransform (const Evaluation::FrameObject* evaluated) const {
    auto origin = m_particle.origin->value->getVec3 ();
    auto scale = m_particle.scale->value->getVec3 ();
    auto angles = m_particle.angles->value->getVec3 ();
    if (evaluated) {
	origin = evaluated->origin;
	scale = evaluated->scale;
	angles.z = evaluated->angle;
    } else if (!m_parent && m_particle.parent) {
	const auto transform = resolveTransform (m_particle);
	origin = transform.origin;
	scale = transform.scale;
	angles.z = transform.angle;
    }
    origin.y = -origin.y;
    if (!m_parent) {
	origin.x -= getScene ().getWidth () / 2.0f;
	origin.y += getScene ().getHeight () / 2.0f;
    }

    auto transform = glm::translate (glm::mat4 (1.0f), origin + m_eventOrigin);
    transform = glm::rotate (transform, -angles.z, glm::vec3 (0, 0, 1));
    transform = glm::rotate (transform, angles.y, glm::vec3 (0, 1, 0));
    transform = glm::rotate (transform, -angles.x, glm::vec3 (1, 0, 0));
    transform = glm::scale (transform, scale);
    return m_parent ? m_parent->m_simulationTransform * transform : transform;
}

void CParticle::updateControlPoints () {
    const bool invertible = glm::determinant (m_simulationTransform) != 0.0f;
    const auto worldToLocal = invertible ? glm::inverse (m_simulationTransform) : glm::mat4 (1.0f);
    const auto& mouse = *getScene ().getMousePositionNormalized ();
    const float width = getScene ().getWidth ();
    const float height = getScene ().getHeight ();
    const glm::vec3 pointer { (mouse.x - 0.5f) * width, (0.5f - mouse.y) * height, 0.0f };
    for (size_t i = 0; i < m_controlPoints.size (); ++i) {
	auto& cp = m_controlPoints[i];
	cp.position = cp.offset;
	if (m_parent && cp.parent) {
	    const auto source = m_parent->m_controlPoints[*cp.parent].position;
	    if (cp.copyRaw) {
		cp.position = source;
	    } else if (invertible) {
		cp.position = glm::vec3 (worldToLocal * m_parent->m_simulationTransform * glm::vec4 (source, 1));
	    }
	} else if (invertible && (cp.worldSpace || cp.linkMouse)) {
	    const auto world = cp.linkMouse ? pointer + cp.offset : cp.offset;
	    cp.position = glm::vec3 (worldToLocal * glm::vec4 (world, 1));
	}
	if (invertible && m_parent && m_parentParticleStart && i >= *m_parentParticleStart) {
	    const size_t index = i - *m_parentParticleStart;
	    if (index < m_parent->m_particleCount) {
		const auto source = m_parent->m_particles[index].position;
		cp.position = glm::vec3 (worldToLocal * m_parent->m_simulationTransform * glm::vec4 (source, 1));
	    }
	}
    }
}

void CParticle::update (float dt) {
    const auto previouslyAlive = m_particleCount;
    std::exception_ptr emissionFailure;
    std::erase_if (m_emitters, [this, dt, &emissionFailure] (const EmitterFunc& emitter) {
	if (emissionFailure) {
	    return false;
	}
	try {
	    return !emitter (m_particles, m_particleCount, dt);
	} catch (...) {
	    emissionFailure = std::current_exception ();
	    return false;
	}
    });
    if (emissionFailure) {
	// Discard births that have not received IDs or triggered children. Finish
	// emitter compaction before rethrowing so later frames have valid callbacks.
	m_particleCount = previouslyAlive;
	std::rethrow_exception (emissionFailure);
    }
    const bool randomFrame = m_spritesheetFrames > 0 && m_particle.animationMode == "randomframe";
    if (randomFrame || m_hasTurbulence || !m_eventDescriptors.empty ()) {
	// Seed each new particle before operators and capture its position for birth events.
	for (uint32_t i = previouslyAlive; i < m_particleCount; ++i) {
	    auto& particle = m_particles[i];
	    if (randomFrame) {
		particle.animationPhase = static_cast<float> (m_rng () >> 8) * 0x1p-24f;
	    }
	    if (m_hasTurbulence) {
		particle.turbulenceSample = static_cast<float> (m_rng () >> 8) * 0x1p-24f;
	    }
	    if (!m_eventDescriptors.empty ()) {
		particle.id = m_nextParticleId++;
		triggerChildren (particle, false, dt);
	    }
	}
    }

    if (m_ropeSegments) {
	for (uint32_t i = previouslyAlive; i < m_particleCount; ++i) {
	    m_trails[i].assign (2, m_particles[i].position);
	}
    }

    // Age the particles before operators, but keep expiry separate until compaction.
    if (const auto& evaluator = getScene ().particleEvaluator (); evaluator && m_particleCount != 0) {
	m_stepRows.resize (m_particleCount);
	for (uint32_t i = 0; i < m_particleCount; ++i) {
	    const auto& particle = m_particles[i];
	    m_stepRows[i].age = particle.age;
	    m_stepRows[i].lifetime = particle.lifetime;
	    m_stepRows[i].alive = particle.alive;
	    m_stepRows[i].expired = 2;
	}
	evaluator->step ({ .operation = LWE_PARTICLE_AGE, .delta_time = dt }, m_stepRows);
	for (const auto& row : m_stepRows) {
	    if (row.expired > 1) {
		throw std::runtime_error ("invalid external Particle expiry output");
	    }
	}
	for (uint32_t i = 0; i < m_particleCount; ++i) {
	    m_particles[i].age = m_stepRows[i].age;
	    m_particles[i].expired = m_stepRows[i].expired != 0;
	}
    } else {
	for (uint32_t i = 0; i < m_particleCount; ++i) {
	    auto& particle = m_particles[i];
	    particle.age += dt;
	    particle.expired = !(particle.age < particle.lifetime);
	}
    }

    // Apply operators to living particles (including alphafade)
    for (auto& op : m_operators) {
	op (m_particles, m_particleCount, m_controlPoints, m_time.value_or (0.0f), dt);
    }
    if (!m_eventDescriptors.empty ()) {
	// The particle IDs are still in emission order and dead particles retain their final positions.
	updateFollowingChildren ();
    }

    if (m_ropeSegments) {
	updateTrails (dt);
    }
    updateAnimationFrames ();

    // Remove dead particles with order-preserving compaction.
    // Particles only die from natural lifetime expiry (age >= lifetime).
    // We never kill based on size — particles may fade in/out with oscillating size.
    // Compaction preserves spawn order so array index 0 is always the oldest particle.
    uint32_t writeIdx = 0;
    for (uint32_t readIdx = 0; readIdx < m_particleCount; readIdx++) {
	if (m_particles[readIdx].isAlive ()) {
	    if (writeIdx != readIdx) {
		m_particles[writeIdx] = m_particles[readIdx];
		if (m_ropeSegments) {
		    m_trails[writeIdx].swap (m_trails[readIdx]);
		}
	    }
	    writeIdx++;
	} else {
	    triggerChildren (m_particles[readIdx], true, dt);
	}
    }
    m_particleCount = writeIdx;
}

void CParticle::updateAnimationFrames () {
    if (m_spritesheetFrames <= 0 || m_particleCount == 0 || m_particle.animationMode == "randomframe") {
	return;
    }

    const auto frameCount = static_cast<float> (m_spritesheetFrames);
    const lwe_scene_particle_animation input {
	.frames = static_cast<uint32_t> (m_spritesheetFrames),
	.mode = LWE_PARTICLE_ANIMATION_SEQUENCE,
	.speed = m_particle.sequenceMultiplier,
    };
    if (const auto& evaluate = getScene ().evaluateParticleAnimation) {
	m_animationRows.resize (m_particleCount);
	for (uint32_t i = 0; i < m_particleCount; ++i) {
	    const auto& particle = m_particles[i];
	    m_animationRows[i] = { particle.age, particle.lifetime, -1.0f };
	}
	evaluate (input, m_animationRows);
	for (uint32_t i = 0; i < m_particleCount; ++i) {
	    m_particles[i].animationPhase = m_animationRows[i].frame / frameCount;
	}
	return;
    }

    const auto frames = static_cast<double> (input.frames);
    const auto lastFloat = std::nextafter (frameCount, 0.0f);
    for (uint32_t i = 0; i < m_particleCount; ++i) {
	auto& particle = m_particles[i];
	const auto normalized = particle.lifetime > 0.0f ? static_cast<double> (particle.age) / particle.lifetime : 1.0;
	const auto cycles = normalized * input.speed;
	const auto frame = (cycles - std::floor (cycles)) * frames;
	particle.animationPhase = std::min (static_cast<float> (frame), lastFloat) / frameCount;
    }
}

const Particle& CParticle::getParticle () const { return m_particle; }

const float& CParticle::getBrightness () const { return m_overbright; }

const float& CParticle::getUserAlpha () const { return m_particle.instanceOverride.alpha->value->getFloat (); }

const float& CParticle::getAlpha () const { return m_particle.instanceOverride.alpha->value->getFloat (); }

const glm::vec3& CParticle::getColor () const {
    static const glm::vec3 defaultColor (1.0f);
    if (m_particle.instanceOverride.color && m_particle.instanceOverride.color->value) {
	return m_particle.instanceOverride.color->value->getVec3 ();
    }
    return defaultColor;
}

const glm::vec4& CParticle::getColor4 () const {
    static const glm::vec4 defaultColor (1.0f);
    if (m_particle.instanceOverride.color && m_particle.instanceOverride.color->value) {
	return m_particle.instanceOverride.color->value->getVec4 ();
    }
    return defaultColor;
}

const glm::vec3& CParticle::getCompositeColor () const { return getColor (); }

// ========== EMITTERS ==========

void CParticle::setupEmitters () {
    for (const auto& emitter : m_particle.emitters) {
	EmitterFunc func;

	if (emitter.name == "boxrandom") {
	    func = createBoxEmitter (emitter);
	} else if (emitter.name == "sphererandom") {
	    func = createSphereEmitter (emitter);
	} else {
	    sLog.out ("Unknown emitter type: ", emitter.name);
	    continue;
	}

	if (emitter.delay > 0 || emitter.duration > 0 || (emitter.flags & 4)) {
	    func = scheduleEmitter (emitter, std::move (func));
	}
	m_emitters.push_back (std::move (func));
    }
}

EmitterFunc CParticle::scheduleEmitter (const ParticleEmitter& emitter, EmitterFunc emit) {
    // Both shapes use the same clock. Only active time contributes to the rate accumulator.
    return [this, emitter, emit = std::move (emit), delay = emitter.delay, remaining = emitter.duration, burst = 0.0f,
	    pause = 0.0f] (std::vector<ParticleInstance>& particles, uint32_t& count, float dt) mutable {
	if (delay > 0) {
	    const float wait = std::min (dt, delay);
	    delay -= wait;
	    dt -= wait;
	    if (dt <= 0) {
		return true;
	    }
	}
	if (emitter.duration > 0) {
	    dt = std::min (dt, remaining);
	    remaining -= dt;
	}
	float active = dt;
	if (emitter.flags & 4) {
	    active = 0;
	    while (dt > 0) {
		const float before = dt;
		const float wait = std::min (dt, pause);
		pause -= wait;
		dt -= wait;
		if (dt <= 0) {
		    break;
		}
		if (burst <= 0) {
		    burst = Maths::randomFloat (
			m_rng, std::min (emitter.minPeriodicDuration, emitter.maxPeriodicDuration),
			emitter.maxPeriodicDuration
		    );
		}
		const float tick = std::clamp (burst, 0.0f, dt);
		active += tick;
		dt -= tick;
		burst -= tick;
		if (burst <= 0) {
		    pause = std::max (
			0.0f,
			Maths::randomFloat (
			    m_rng, std::min (emitter.minPeriodicDelay, emitter.maxPeriodicDelay),
			    emitter.maxPeriodicDelay
			)
		    );
		}
		if (before == dt) {
		    break;
		}
	    }
	}
	const bool keep = active <= 0 || emit (particles, count, active);
	return keep && (emitter.duration <= 0 || remaining > 0);
    };
}

EmitterFunc CParticle::createBoxEmitter (const ParticleEmitter& emitter) {
    float rate = emitter.rate * m_particle.instanceOverride.rate->value->getFloat ();

    glm::vec3 transformedEmitterOrigin = emitter.origin;
    transformedEmitterOrigin.y = -transformedEmitterOrigin.y;

    int controlPointIndex = emitter.controlPoint;
    if (controlPointIndex == -1 && !m_particle.controlPoints.empty ()) {
	const auto& cp0 = m_particle.controlPoints[0];
	if ((cp0.flags & 1) != 0) {
	    controlPointIndex = 0;
	}
    }

    glm::vec3 flippedDirections = emitter.directions;
    flippedDirections.y = -flippedDirections.y;

    bool limitOnePerFrame = (emitter.flags & 2) != 0;
    return
	[this, emitter, transformedEmitterOrigin, controlPointIndex, rate, flippedDirections, limitOnePerFrame,
	 emissionTimer = 0.0,
	 instantaneousEmitted = false] (std::vector<ParticleInstance>& particles, uint32_t& count, float dt) mutable {
	    if (count >= particles.size ()) {
		return true;
	    }

	    const auto capacity = static_cast<uint32_t> (particles.size () - count);
	    const auto result
		= evaluateEmitter (getScene (), emitter, emissionTimer, rate, dt, limitOnePerFrame ? 1 : capacity);
	    if (result.response == 0.0f) {
		return rate > 0 || (emitter.instantaneous > 0 && !instantaneousEmitted);
	    }
	    emissionTimer = result.carry;
	    uint32_t toEmit = result.emit_count;
	    if (emitter.instantaneous > 0 && !instantaneousEmitted) {
		toEmit += std::min (emitter.instantaneous, capacity - toEmit);
		instantaneousEmitted = true;
	    }

	    // Emit particles
	    for (uint32_t i = 0; i < toEmit && count < particles.size (); i++) {
		auto& p = particles[count];

		glm::vec3 spawnOrigin = transformedEmitterOrigin;
		if (controlPointIndex >= 0 && controlPointIndex < static_cast<int> (m_controlPoints.size ())) {
		    spawnOrigin += m_controlPoints[controlPointIndex].position;
		}

		glm::vec3 samples, signs;
		for (int axis = 0; axis < 3; ++axis) {
		    samples[axis] = WallpaperEngine::Maths::randomFloat (m_rng, 0.0f, 1.0f);
		    signs[axis] = WallpaperEngine::Maths::randomFloat (m_rng, 0.0f, 1.0f);
		}
		const auto randomPos = evaluateInitializer (
		    { .kind = LWE_PARTICLE_INIT_BOX_POSITION,
		      .sample = { samples.x, samples.y, samples.z },
		      .min = { emitter.distanceMin.x, emitter.distanceMin.y, emitter.distanceMin.z },
		      .max = { emitter.distanceMax.x, emitter.distanceMax.y, emitter.distanceMax.z },
		      .multiplier = { flippedDirections.x, flippedDirections.y, flippedDirections.z },
		      .forward = { signs.x, signs.y, signs.z } },
		    [&] {
			glm::vec3 position;
			for (int axis = 0; axis < 3; ++axis) {
			    const auto low = std::min (emitter.distanceMin[axis], emitter.distanceMax[axis]);
			    const auto high = std::max (emitter.distanceMin[axis], emitter.distanceMax[axis]);
			    const auto distance = low + samples[axis] * (high - low);
			    position[axis] = (signs[axis] < 0.5f ? -distance : distance) * flippedDirections[axis];
			}
			return position;
		    }
		);

		p.position = spawnOrigin + randomPos;

		// Emitter does not set velocity - initializers handle that
		p.velocity = glm::vec3 (0.0f);
		p.acceleration = glm::vec3 (0.0f);
		p.rotation = glm::vec3 (0.0f);
		p.angularVelocity = glm::vec3 (0.0f);
		p.angularAcceleration = glm::vec3 (0.0f);

		p.color = glm::vec3 (1.0f) * m_particle.instanceOverride.colorn->value->getVec3 ();
		p.alpha = 1.0f * m_particle.instanceOverride.alpha->value->getFloat ();
		p.size = 20.0f * m_particle.instanceOverride.size->value->getFloat ();
		p.lifetime = 1.0f * m_particle.instanceOverride.lifetime->value->getFloat ();
		p.age = 0.0f;
		p.alive = true;
		p.animationPhase = -1.0f;

		p.initial.color = p.color;
		p.initial.alpha = p.alpha;
		p.initial.size = p.size;
		p.initial.lifetime = p.lifetime;

		// Reset oscillator state for reused particles
		p.oscillateAlpha = {};
		p.oscillateSize = {};
		p.oscillatePosition = {};

		// Apply initializers
		for (auto& init : m_initializers) {
		    init (p);
		}

		count++;
	    }
	    return rate > 0;
	};
}

EmitterFunc CParticle::createSphereEmitter (const ParticleEmitter& emitter) {
    float rate = emitter.rate * m_particle.instanceOverride.rate->value->getFloat ();
    float lifetime = 1.0f * m_particle.instanceOverride.lifetime->value->getFloat ();

    // Convert emitter origin from screen space (Y down) to centered space (Y up)
    glm::vec3 transformedEmitterOrigin = emitter.origin;
    transformedEmitterOrigin.y = -transformedEmitterOrigin.y;

    int controlPointIndex = emitter.controlPoint;

    // Auto-detect control point 0 usage if controlPoint field not specified and CP0 has linkMouse
    if (controlPointIndex == -1 && !m_particle.controlPoints.empty ()) {
	const auto& cp0 = m_particle.controlPoints[0];
	if ((cp0.flags & 1) != 0) { // Bit 0: linkMouse flag
	    controlPointIndex = 0;
	}
    }

    bool limitOnePerFrame = (emitter.flags & 2) != 0;

    return [this, emitter, transformedEmitterOrigin, controlPointIndex, rate, lifetime, limitOnePerFrame,
	    emissionTimer = 0.0,
	    remaining
	    = emitter.instantaneous] (std::vector<ParticleInstance>& particles, uint32_t& count, float dt) mutable {
	if (count >= particles.size ()) {
	    return true;
	}

	const auto capacity = static_cast<uint32_t> (particles.size () - count);
	const auto result
	    = evaluateEmitter (getScene (), emitter, emissionTimer, rate, dt, limitOnePerFrame ? 1 : capacity);
	if (result.response == 0.0f) {
	    return rate > 0 || remaining > 0;
	}
	emissionTimer = result.carry;
	uint32_t toEmit = result.emit_count;

	if (remaining > 0) {
	    toEmit = remaining;
	    remaining = 0;
	}

	for (uint32_t i = 0; i < toEmit && count < particles.size (); i++) {
	    auto& p = particles[count];

	    // Determine spawn origin (control point or emitter origin)
	    glm::vec3 spawnOrigin = transformedEmitterOrigin;
	    if (controlPointIndex >= 0 && controlPointIndex < static_cast<int> (m_controlPoints.size ())) {
		spawnOrigin += m_controlPoints[controlPointIndex].position;
	    }

	    const glm::vec3 samples { WallpaperEngine::Maths::randomFloat (m_rng, 0.0f, 1.0f),
				      WallpaperEngine::Maths::randomFloat (m_rng, 0.0f, 1.0f),
				      WallpaperEngine::Maths::randomFloat (m_rng, 0.0f, 1.0f) };
	    const auto randomPos = evaluateInitializer (
		{ .kind
		  = (m_particle.flags & 4) == 0 ? LWE_PARTICLE_INIT_DISK_POSITION : LWE_PARTICLE_INIT_SPHERE_POSITION,
		  .sample = { samples.x, samples.y, samples.z },
		  .min = { emitter.distanceMin.x },
		  .max = { emitter.distanceMax.x },
		  .multiplier = { emitter.directions.x, emitter.directions.y, emitter.directions.z },
		  .right = { float (emitter.sign.x), float (emitter.sign.y), float (emitter.sign.z) } },
		[&] {
		    const auto sampleRange = [] (float sample, float min, float max) {
			const auto low = std::min (min, max);
			return low + sample * (std::max (min, max) - low);
		    };
		    glm::vec3 randomPos;

		    // Orthographic particles (flags & 4 == 0): use 2D disk distribution in X/Y plane
		    // Perspective particles (flags & 4 != 0): use 3D spherical shell distribution
		    if ((m_particle.flags & 4) == 0) {
			// 2D disk distribution with random Z offset
			float angle = samples[0] * glm::two_pi<float> ();
			float minRadius = emitter.distanceMin.x;
			float maxRadius = emitter.distanceMax.x;

			// Use sqrt for uniform area distribution in annulus
			float minRadiusSq = minRadius * minRadius;
			float maxRadiusSq = maxRadius * maxRadius;
			float radiusXY = std::sqrt (sampleRange (samples[1], minRadiusSq, maxRadiusSq));

			randomPos = glm::vec3 (
			    radiusXY * std::cos (angle), radiusXY * std::sin (angle),
			    sampleRange (samples[2], -maxRadius, maxRadius)
			);

			randomPos *= emitter.directions;
		    } else {
			// 3D spherical shell distribution
			float theta = samples[0] * glm::two_pi<float> ();
			float cosTheta = -1.0f + 2.0f * samples[1];
			float sinTheta = std::sqrt (1.0f - cosTheta * cosTheta);

			randomPos = glm::vec3 (sinTheta * std::cos (theta), sinTheta * std::sin (theta), cosTheta);

			// Use cubic root for uniform volume distribution
			float minRadius = emitter.distanceMin.x;
			float maxRadius = emitter.distanceMax.x;
			float minRadiusCubed = minRadius * minRadius * minRadius;
			float maxRadiusCubed = maxRadius * maxRadius * maxRadius;
			float radius = std::cbrt (sampleRange (samples[2], minRadiusCubed, maxRadiusCubed));

			randomPos *= radius;
			randomPos *= emitter.directions;
		    }

		    // Apply sign property to force positive/negative values per axis
		    // 0 = both, 1 = positive only, -1 = negative only
		    for (int i = 0; i < 3; i++) {
			if (emitter.sign[i] == 1) {
			    randomPos[i] = std::abs (randomPos[i]); // Force positive
			} else if (emitter.sign[i] == -1) {
			    randomPos[i] = -std::abs (randomPos[i]); // Force negative
			}
			// If sign[i] == 0, leave as-is (both positive and negative possible)
		    }
		    return randomPos;
		}
	    );
	    p.position = spawnOrigin + randomPos;

	    // Set velocity only if emitter specifies speed (otherwise use initializers)
	    if (emitter.speedMax > 0.0f || emitter.speedMin != 0.0f) {
		const float speedSample = WallpaperEngine::Maths::randomFloat (m_rng, 0, 1);
		p.velocity = evaluateInitializer (
		    { .kind = LWE_PARTICLE_INIT_RADIAL_VELOCITY,
		      .sample = { speedSample },
		      .min = { emitter.speedMin },
		      .max = { emitter.speedMax },
		      .position = { randomPos.x, randomPos.y, randomPos.z } },
		    [&] {
			const auto direction = glm::length (randomPos) > 0.0f ? glm::normalize (randomPos)
									      : glm::vec3 (0.0f, 1.0f, 0.0f);
			return direction * sampleInitializerRange (speedSample, emitter.speedMin, emitter.speedMax);
		    }
		);
	    } else {
		// No emitter speed specified, velocity will be set by initializers
		p.velocity = glm::vec3 (0.0f);
	    }

	    p.acceleration = glm::vec3 (0.0f);
	    p.rotation = glm::vec3 (0.0f);
	    p.angularVelocity = glm::vec3 (0.0f);
	    p.angularAcceleration = glm::vec3 (0.0f);

	    p.color = glm::vec3 (1.0f) * m_particle.instanceOverride.colorn->value->getVec3 ();
	    p.alpha = 1.0f * m_particle.instanceOverride.alpha->value->getFloat ();
	    p.size = 20.0f * m_particle.instanceOverride.size->value->getFloat ();
	    p.lifetime = lifetime;
	    p.age = 0.0f;
	    p.alive = true;
	    p.animationPhase = -1.0f;

	    p.initial.color = p.color;
	    p.initial.alpha = p.alpha;
	    p.initial.size = p.size;
	    p.initial.lifetime = p.lifetime;

	    // Reset oscillator state for reused particles
	    p.oscillateAlpha = {};
	    p.oscillateSize = {};
	    p.oscillatePosition = {};

	    for (auto& init : m_initializers) {
		init (p);
	    }

	    count++;
	}
	return rate > 0;
    };
}

// ========== INITIALIZERS ==========

void CParticle::setupInitializers () {
    for (const auto& initializer : m_particle.initializers) {
	if (!initializer) {
	    continue;
	}

	InitializerFunc func;

	if (initializer->is<ColorRandomInitializer> ()) {
	    func = createColorRandomInitializer (*initializer->as<ColorRandomInitializer> ());
	} else if (initializer->is<SizeRandomInitializer> ()) {
	    func = createSizeRandomInitializer (*initializer->as<SizeRandomInitializer> ());
	} else if (initializer->is<AlphaRandomInitializer> ()) {
	    func = createAlphaRandomInitializer (*initializer->as<AlphaRandomInitializer> ());
	} else if (initializer->is<LifetimeRandomInitializer> ()) {
	    const auto& lifeInit = *initializer->as<LifetimeRandomInitializer> ();
	    m_uniformLifetimes = (lifeInit.min->value->getFloat () == lifeInit.max->value->getFloat ());
	    func = createLifetimeRandomInitializer (lifeInit);
	} else if (initializer->is<VelocityRandomInitializer> ()) {
	    func = createVelocityRandomInitializer (*initializer->as<VelocityRandomInitializer> ());
	} else if (initializer->is<RotationRandomInitializer> ()) {
	    func = createRotationRandomInitializer (*initializer->as<RotationRandomInitializer> ());
	} else if (initializer->is<AngularVelocityRandomInitializer> ()) {
	    func = createAngularVelocityRandomInitializer (*initializer->as<AngularVelocityRandomInitializer> ());
	} else if (initializer->is<TurbulentVelocityRandomInitializer> ()) {
	    func = createTurbulentVelocityRandomInitializer (*initializer->as<TurbulentVelocityRandomInitializer> ());
	} else if (initializer->is<MapSequenceAroundControlPointInitializer> ()) {
	    func = createMapSequenceAroundControlPointInitializer (
		*initializer->as<MapSequenceAroundControlPointInitializer> ()
	    );
	} else {
	    sLog.out ("Unknown initializer type");
	}

	if (func) {
	    m_initializers.push_back (std::move (func));
	}
    }
}

template <typename Legacy>
glm::vec3 CParticle::evaluateInitializer (const lwe_scene_particle_initializer& input, Legacy&& legacy) const {
    if (const auto& evaluator = getScene ().particleEvaluator ()) {
	const auto value = evaluator->initialize (input);
	return { value[0], value[1], value[2] };
    }
    return legacy ();
}

InitializerFunc CParticle::createColorRandomInitializer (const ColorRandomInitializer& init) {
    DynamicValue* minValue = init.min->value.get ();
    DynamicValue* maxValue = init.max->value.get ();
    DynamicValue* colorOverride = m_particle.instanceOverride.colorn->value.get ();

    return [this, minValue, maxValue, colorOverride] (ParticleInstance& p) {
	const auto sample = WallpaperEngine::Maths::randomVec3 (m_rng, glm::vec3 (0), glm::vec3 (1));
	const auto min = minValue->getVec3 ();
	const auto max = maxValue->getVec3 ();
	const auto multiplier = colorOverride->getVec3 ();
	p.color = evaluateInitializer (
	    { .kind = LWE_PARTICLE_INIT_PRODUCT,
	      .sample = { sample.x, sample.y, sample.z },
	      .min = { min.x, min.y, min.z },
	      .max = { max.x, max.y, max.z },
	      .multiplier = { multiplier.x, multiplier.y, multiplier.z } },
	    [&] { return sampleInitializerRange (sample, min, max) * multiplier; }
	);
	p.initial.color = p.color;
    };
}

InitializerFunc CParticle::createSizeRandomInitializer (const SizeRandomInitializer& init) {
    DynamicValue* minValue = init.min->value.get ();
    DynamicValue* maxValue = init.max->value.get ();
    DynamicValue* exponentValue = init.exponent->value.get ();
    DynamicValue* sizeOverride = m_particle.instanceOverride.size->value.get ();

    return [this, minValue, maxValue, exponentValue, sizeOverride] (ParticleInstance& p) {
	float t = WallpaperEngine::Maths::randomFloat (m_rng, 0.0f, 1.0f);
	float exponent = exponentValue->getFloat ();
	float min = minValue->getFloat ();
	float max = maxValue->getFloat ();

	const float multiplier = sizeOverride->getFloat ();
	p.size = evaluateInitializer (
		     { .kind = LWE_PARTICLE_INIT_SIZE,
		       .sample = { t },
		       .min = { min },
		       .max = { max },
		       .multiplier = { multiplier },
		       .exponent = exponent },
		     [&] { return glm::vec3 ((min + std::pow (t, exponent) * (max - min)) * multiplier / 2.0f); }
	).x;
	p.initial.size = p.size;
    };
}

InitializerFunc CParticle::createAlphaRandomInitializer (const AlphaRandomInitializer& init) {
    DynamicValue* minValue = init.min->value.get ();
    DynamicValue* maxValue = init.max->value.get ();
    DynamicValue* alphaOverride = m_particle.instanceOverride.alpha->value.get ();

    return [this, minValue, maxValue, alphaOverride] (ParticleInstance& p) {
	const float sample = WallpaperEngine::Maths::randomFloat (m_rng, 0, 1);
	const float min = minValue->getFloat ();
	const float max = maxValue->getFloat ();
	const float multiplier = alphaOverride->getFloat ();
	p.alpha = evaluateInitializer (
		      { .kind = LWE_PARTICLE_INIT_PRODUCT,
			.sample = { sample },
			.min = { min },
			.max = { max },
			.multiplier = { multiplier } },
		      [&] { return glm::vec3 (sampleInitializerRange (sample, min, max) * multiplier); }
	).x;
	p.initial.alpha = p.alpha;
    };
}

InitializerFunc CParticle::createLifetimeRandomInitializer (const LifetimeRandomInitializer& init) {
    DynamicValue* minValue = init.min->value.get ();
    DynamicValue* maxValue = init.max->value.get ();
    DynamicValue* lifetimeOverride = m_particle.instanceOverride.lifetime->value.get ();

    return [this, minValue, maxValue, lifetimeOverride] (ParticleInstance& p) {
	const float sample = WallpaperEngine::Maths::randomFloat (m_rng, 0, 1);
	const float min = minValue->getFloat ();
	const float max = maxValue->getFloat ();
	const float multiplier = lifetimeOverride->getFloat ();
	p.lifetime = evaluateInitializer (
			 { .kind = LWE_PARTICLE_INIT_PRODUCT,
			   .sample = { sample },
			   .min = { min },
			   .max = { max },
			   .multiplier = { multiplier } },
			 [&] { return glm::vec3 (sampleInitializerRange (sample, min, max) * multiplier); }
	).x;
	p.initial.lifetime = p.lifetime;
    };
}

InitializerFunc CParticle::createVelocityRandomInitializer (const VelocityRandomInitializer& init) {
    DynamicValue* minValue = init.min->value.get ();
    DynamicValue* maxValue = init.max->value.get ();
    DynamicValue* speedOverride = m_particle.instanceOverride.speed->value.get ();

    return [this, minValue, maxValue, speedOverride] (ParticleInstance& p) {
	const auto sample = WallpaperEngine::Maths::randomVec3 (m_rng, glm::vec3 (0), glm::vec3 (1));
	const auto min = minValue->getVec3 ();
	const auto max = maxValue->getVec3 ();
	const float speed = speedOverride->getFloat ();
	p.velocity += evaluateInitializer (
	    { .kind = LWE_PARTICLE_INIT_VELOCITY,
	      .sample = { sample.x, sample.y, sample.z },
	      .min = { min.x, min.y, min.z },
	      .max = { max.x, max.y, max.z },
	      .multiplier = { speed, speed, speed } },
	    [&] {
		const auto velocity = sampleInitializerRange (sample, min, max);
		return glm::vec3 (velocity.x, -velocity.y, velocity.z) * speed;
	    }
	);
    };
}

InitializerFunc CParticle::createRotationRandomInitializer (const RotationRandomInitializer& init) {
    DynamicValue* minValue = init.min->value.get ();
    DynamicValue* maxValue = init.max->value.get ();
    DynamicValue* speedOverride = m_particle.instanceOverride.speed->value.get ();

    return [this, minValue, maxValue, speedOverride] (ParticleInstance& p) {
	const auto sample = WallpaperEngine::Maths::randomVec3 (m_rng, glm::vec3 (0), glm::vec3 (1));
	const auto min = minValue->getVec3 ();
	const auto max = maxValue->getVec3 ();
	const float speed = speedOverride->getFloat ();
	p.rotation = evaluateInitializer (
	    { .kind = LWE_PARTICLE_INIT_PRODUCT,
	      .sample = { sample.x, sample.y, sample.z },
	      .min = { min.x, min.y, min.z },
	      .max = { max.x, max.y, max.z },
	      .multiplier = { speed, speed, speed } },
	    [&] { return sampleInitializerRange (sample, min, max) * speed; }
	);
    };
}

InitializerFunc CParticle::createAngularVelocityRandomInitializer (const AngularVelocityRandomInitializer& init) {
    DynamicValue* minValue = init.min->value.get ();
    DynamicValue* maxValue = init.max->value.get ();
    DynamicValue* exponentValue = init.exponent->value.get ();
    DynamicValue* speedOverride = m_particle.instanceOverride.speed->value.get ();

    return [this, minValue, maxValue, exponentValue, speedOverride] (ParticleInstance& p) {
	glm::vec3 minVec = minValue->getVec3 ();
	glm::vec3 maxVec = maxValue->getVec3 ();
	float exponent = exponentValue->getFloat ();

	// Apply exponent bias to random distribution
	// exponent = 1: uniform distribution
	// exponent -> 0: bias towards max
	// exponent >= 2: bias towards min
	float samples[3];
	for (auto& sample : samples) {
	    sample = WallpaperEngine::Maths::randomFloat (m_rng, 0.0f, 1.0f);
	}
	const float speed = speedOverride->getFloat ();
	p.angularVelocity = evaluateInitializer (
	    { .kind = LWE_PARTICLE_INIT_ANGULAR,
	      .sample = { samples[0], samples[1], samples[2] },
	      .min = { minVec.x, minVec.y, minVec.z },
	      .max = { maxVec.x, maxVec.y, maxVec.z },
	      .multiplier = { speed, speed, speed },
	      .exponent = exponent },
	    [&] {
		glm::vec3 result;
		for (int axis = 0; axis < 3; ++axis) {
		    result[axis] = minVec[axis] + std::pow (samples[axis], exponent) * (maxVec[axis] - minVec[axis]);
		}
		return result * speed;
	    }
	);
    };
}

InitializerFunc CParticle::createTurbulentVelocityRandomInitializer (const TurbulentVelocityRandomInitializer& init) {
    DynamicValue* speedMin = init.speedMin->value.get ();
    DynamicValue* speedMax = init.speedMax->value.get ();
    DynamicValue* offsetVal = init.offset->value.get ();
    DynamicValue* scaleVal = init.scale->value.get ();
    DynamicValue* forwardVal = init.forward->value.get ();
    DynamicValue* timeScaleVal = init.timeScale->value.get ();
    DynamicValue* phaseMinVal = init.phaseMin->value.get ();
    DynamicValue* phaseMaxVal = init.phaseMax->value.get ();
    DynamicValue* rightVal = init.right->value.get ();
    DynamicValue* speedOverride = m_particle.instanceOverride.speed->value.get ();

    return [this, speedMin, speedMax, offsetVal, scaleVal, forwardVal, timeScaleVal, phaseMinVal, phaseMaxVal, rightVal,
	    speedOverride] (ParticleInstance& p) {
	const auto authoredForward = forwardVal->getVec3 ();
	const auto authoredRight = rightVal->getVec3 ();
	const float speedSample = WallpaperEngine::Maths::randomFloat (m_rng, 0, 1);
	const float scale = scaleVal->getFloat ();
	const float offset = offsetVal->getFloat ();
	const float timeOffset = m_time.value_or (0.0f) * timeScaleVal->getFloat ();
	const float phaseSample = WallpaperEngine::Maths::randomFloat (m_rng, 0, 1);
	const float minSpeed = speedMin->getFloat ();
	const float maxSpeed = speedMax->getFloat ();
	const float minPhase = phaseMinVal->getFloat ();
	const float maxPhase = phaseMaxVal->getFloat ();
	const float instanceSpeed = speedOverride->getFloat ();
	p.velocity += evaluateInitializer (
	    { .kind = LWE_PARTICLE_INIT_TURBULENT,
	      .sample = { speedSample, phaseSample },
	      .min = { minSpeed, minPhase },
	      .max = { maxSpeed, maxPhase },
	      .multiplier = { instanceSpeed },
	      .position = { p.position.x, p.position.y, p.position.z },
	      .forward = { authoredForward.x, authoredForward.y, authoredForward.z },
	      .right = { authoredRight.x, authoredRight.y, authoredRight.z },
	      .time_offset = timeOffset,
	      .scale = scale,
	      .angle = offset,
	      .flags = static_cast<uint32_t> (m_particle.flags) },
	    [&] {
		glm::vec3 forward { authoredForward.x, -authoredForward.y, authoredForward.z };
		glm::vec3 right { authoredRight.x, -authoredRight.y, authoredRight.z };
		forward = glm::length (forward) > 0.0001f ? glm::normalize (forward) : glm::vec3 (0, 1, 0);
		right = glm::length (right) > 0.0001f ? glm::normalize (right) : glm::vec3 (1, 0, 0);
		const float phase = sampleInitializerRange (phaseSample, minPhase, maxPhase);
		const glm::vec3 samplePos
		    = p.position * 0.1f + glm::vec3 (timeOffset) + glm::vec3 (phase, phase * 0.7f, phase * 1.3f);

		// Sample curl noise for direction and normalize
		glm::vec3 result = curlNoise (samplePos);
		float len = glm::length (result);
		if (len < 0.0001f) {
		    result = forward;
		} else {
		    result = result / len;
		}

		// Scale limits how far direction can deviate from forward
		if (scale < 2.0f) {
		    float cosAngle = glm::dot (result, forward);
		    float angle = std::acos (glm::clamp (cosAngle, -1.0f, 1.0f)) / glm::pi<float> ();
		    float maxAngle = scale / 2.0f;

		    if (angle > maxAngle && maxAngle > 0.0001f) {
			glm::vec3 axis = glm::cross (result, forward);
			float axisLen = glm::length (axis);
			if (axisLen > 0.0001f) {
			    axis = axis / axisLen;
			    float rotAngle = (angle - maxAngle) * glm::pi<float> ();
			    glm::mat3 rot = glm::mat3 (glm::rotate (glm::mat4 (1.0f), rotAngle, axis));
			    result = rot * result;
			}
		    }
		}

		// Offset rotates result around right axis (tilts up/down)
		if (std::abs (offset) > 0.0001f) {
		    glm::mat3 rot = glm::mat3 (glm::rotate (glm::mat4 (1.0f), -offset, right));
		    result = rot * result;
		}

		// For 2D/orthographic particles (flags & 4 == 0), project direction onto XY plane.
		// curlNoise is 3D but z-drift is meaningless for 2D particles and causes
		// rope segments to diverge in depth, breaking visual connectivity.
		if ((m_particle.flags & 4) == 0) {
		    result.z = 0.0f;
		    float len2d = glm::length (result);
		    if (len2d > 0.0001f) {
			result /= len2d;
		    }
		}

		return result * sampleInitializerRange (speedSample, minSpeed, maxSpeed) * instanceSpeed;
	    }
	);
    };
}

InitializerFunc
CParticle::createMapSequenceAroundControlPointInitializer (const MapSequenceAroundControlPointInitializer& init) {
    DynamicValue* controlPointValue = init.controlPoint->value.get ();
    DynamicValue* countValue = init.count->value.get ();
    DynamicValue* speedMinValue = init.speedMin->value.get ();
    DynamicValue* speedMaxValue = init.speedMax->value.get ();
    DynamicValue* speedOverride = m_particle.instanceOverride.speed->value.get ();

    // Sequence counter shared across all particles spawned with this initializer
    // This creates the circular distribution pattern
    int sequenceIndex = 0;

    return [this, controlPointValue, countValue, speedMinValue, speedMaxValue, sequenceIndex,
	    speedOverride] (ParticleInstance& p) mutable {
	const int controlPoint = static_cast<int> (controlPointValue->getFloat ());
	const int count = std::max (1, countValue->getInt ());

	sequenceIndex %= count; // Count may shrink after a property change.
	const int index = sequenceIndex;
	sequenceIndex = (sequenceIndex + 1) % count;

	// Get control point position to spawn around
	glm::vec3 centerPos = glm::vec3 (0.0f);
	if (controlPoint >= 0 && controlPoint < static_cast<int> (m_controlPoints.size ())) {
	    centerPos = m_controlPoints[controlPoint].position;
	}

	// Set particle position in circular pattern around control point
	// This creates the natural clustering seen in the original
	p.position = centerPos;

	const auto sample = WallpaperEngine::Maths::randomVec3 (m_rng, glm::vec3 (0), glm::vec3 (1));
	const auto min = speedMinValue->getVec3 ();
	const auto max = speedMaxValue->getVec3 ();
	const float speed = speedOverride->getFloat ();
	p.velocity = evaluateInitializer (
	    { .kind = LWE_PARTICLE_INIT_SEQUENCE,
	      .sample = { sample.x, sample.y, sample.z },
	      .min = { min.x, min.y, min.z },
	      .max = { max.x, max.y, max.z },
	      .multiplier = { speed, speed, speed },
	      .sequence_index = static_cast<uint32_t> (index),
	      .sequence_count = static_cast<uint32_t> (count) },
	    [&] {
		const float angle = (static_cast<float> (index) / static_cast<float> (count)) * glm::two_pi<float> ();
		const float sin = std::sin (angle);
		const float cos = std::cos (angle);
		const glm::mat3 rotation (cos, -sin, 0, sin, cos, 0, 0, 0, 1);
		const auto velocity = sampleInitializerRange (sample, min, max);
		return rotation * glm::vec3 (velocity.x, -velocity.y, velocity.z) * speed;
	    }
	);
    };
}

// ========== OPERATORS ==========

void CParticle::setupOperators () {
    for (const auto& op : m_particle.operators) {
	if (!op) {
	    continue;
	}

	OperatorFunc func;

	if (op->is<MovementOperator> ()) {
	    func = createMovementOperator (*op->as<MovementOperator> ());
	} else if (op->is<AngularMovementOperator> ()) {
	    func = createAngularMovementOperator (*op->as<AngularMovementOperator> ());
	} else if (op->is<AlphaFadeOperator> ()) {
	    func = createAlphaFadeOperator (*op->as<AlphaFadeOperator> ());
	} else if (op->is<SizeChangeOperator> ()) {
	    func = createSizeChangeOperator (*op->as<SizeChangeOperator> ());
	} else if (op->is<AlphaChangeOperator> ()) {
	    func = createAlphaChangeOperator (*op->as<AlphaChangeOperator> ());
	} else if (op->is<ColorChangeOperator> ()) {
	    func = createColorChangeOperator (*op->as<ColorChangeOperator> ());
	} else if (op->is<TurbulenceOperator> ()) {
	    func = createTurbulenceOperator (*op->as<TurbulenceOperator> ());
	} else if (op->is<VortexOperator> ()) {
	    func = createVortexOperator (*op->as<VortexOperator> ());
	} else if (op->is<ControlPointAttractOperator> ()) {
	    func = createControlPointAttractOperator (*op->as<ControlPointAttractOperator> ());
	} else if (op->is<OscillateAlphaOperator> ()) {
	    func = createScalarOscillateOperator (
		*op->as<OscillateAlphaOperator> (), &ParticleInstance::oscillateAlpha, &ParticleInstance::alpha
	    );
	} else if (op->is<OscillateSizeOperator> ()) {
	    func = createScalarOscillateOperator (
		*op->as<OscillateSizeOperator> (), &ParticleInstance::oscillateSize, &ParticleInstance::size
	    );
	} else if (op->is<OscillatePositionOperator> ()) {
	    func = createOscillatePositionOperator (*op->as<OscillatePositionOperator> ());
	} else {
	    sLog.out ("Unknown operator type");
	}

	if (func) {
	    m_operators.push_back (std::move (func));
	}
    }
}

bool CParticle::evaluateMotion (
    lwe_scene_particle_step step, std::vector<ParticleInstance>& particles, uint32_t count
) {
    const auto& evaluator = getScene ().particleEvaluator ();
    if (!evaluator) {
	return false;
    }
    if (count == 0) {
	return true;
    }

    const bool rotates = step.operation == LWE_PARTICLE_ROTATE;
    const auto positionMember = rotates ? &ParticleInstance::rotation : &ParticleInstance::position;
    const auto velocityMember = rotates ? &ParticleInstance::angularVelocity : &ParticleInstance::velocity;
    m_stepRows.resize (count);
    for (uint32_t i = 0; i < count; ++i) {
	const auto& particle = particles[i];
	const auto& position = particle.*positionMember;
	const auto& velocity = particle.*velocityMember;
	m_stepRows[i] = {
	    { position.x, position.y, position.z },
	    { velocity.x, velocity.y, velocity.z },
	    particle.age,
	    particle.lifetime,
	    particle.alive,
	    particle.expired,
	    particle.turbulenceSample,
	};
    }
    evaluator->step (step, m_stepRows);
    for (uint32_t i = 0; i < count; ++i) {
	const auto& row = m_stepRows[i];
	particles[i].*positionMember = { row.position[0], row.position[1], row.position[2] };
	particles[i].*velocityMember = { row.velocity[0], row.velocity[1], row.velocity[2] };
    }
    return true;
}

OperatorFunc CParticle::createMovementOperator (const MovementOperator& op) {
    DynamicValue* dragValue = op.drag->value.get ();
    DynamicValue* gravityValue = op.gravity->value.get ();
    DynamicValue* speedOverride = m_particle.instanceOverride.speed->value.get ();

    return [this, dragValue, gravityValue, speedOverride] (
	       std::vector<ParticleInstance>& particles, uint32_t count, const std::vector<ControlPointData>&, float,
	       float dt
	   ) {
	float speed = speedOverride->getFloat ();
	float drag = dragValue->getFloat ();
	glm::vec3 gravity = gravityValue->getVec3 ();
	// Flip gravity Y for centered space
	gravity.y = -gravity.y;

	if (evaluateMotion (
		{ LWE_PARTICLE_MOVE, dt, { gravity.x, gravity.y, gravity.z }, drag, speed }, particles, count
	    )) {
	    return;
	}

	for (uint32_t i = 0; i < count; i++) {
	    auto& p = particles[i];
	    if (!p.alive) {
		continue;
	    }

	    // Update position FIRST using current velocity
	    // Velocity is already scaled by speed override
	    p.position += p.velocity * dt;

	    // Then apply forces to modify velocity for NEXT frame
	    // Apply gravity
	    p.velocity += gravity * dt * speed;

	    // Apply drag (velocity decay)
	    // Clamp to prevent velocity reversal if drag*dt > 1.0
	    float dragFactor = 1.0f - (drag * dt);
	    if (dragFactor < 0.0f) {
		dragFactor = 0.0f;
	    }
	    p.velocity *= dragFactor;
	}
    };
}

OperatorFunc CParticle::createAngularMovementOperator (const AngularMovementOperator& op) {
    DynamicValue* dragValue = op.drag->value.get ();
    DynamicValue* forceValue = op.force->value.get ();
    DynamicValue* speedOverride = m_particle.instanceOverride.speed->value.get ();

    return [this, dragValue, forceValue, speedOverride] (
	       std::vector<ParticleInstance>& particles, uint32_t count, const std::vector<ControlPointData>&, float,
	       float dt
	   ) {
	float drag = dragValue->getFloat ();
	float speed = speedOverride->getFloat ();
	glm::vec3 force = forceValue->getVec3 ();
	if (evaluateMotion (
		{ LWE_PARTICLE_ROTATE, dt, { force.x, force.y, force.z }, drag, speed }, particles, count
	    )) {
	    return;
	}

	for (uint32_t i = 0; i < count; i++) {
	    auto& p = particles[i];
	    if (!p.alive) {
		continue;
	    }

	    // Update rotation using current angular velocity
	    p.rotation += p.angularVelocity * dt * speed;

	    // Apply force (angular acceleration)
	    p.angularVelocity += force * dt * speed;

	    // Apply drag (angular velocity decay)
	    // Positive drag slows down, negative drag speeds up
	    // Clamp to prevent velocity reversal if drag*dt > 1.0
	    float dragFactor = 1.0f - (drag * dt);
	    if (dragFactor < 0.0f) {
		dragFactor = 0.0f;
	    }
	    p.angularVelocity *= dragFactor;

	    // Wrap rotation to prevent floating-point precision issues
	    const float pi = glm::pi<float> ();
	    const float two_pi = glm::two_pi<float> ();
	    for (int j = 0; j < 3; j++) {
		while (p.rotation[j] > pi) {
		    p.rotation[j] -= two_pi;
		}
		while (p.rotation[j] < -pi) {
		    p.rotation[j] += two_pi;
		}
	    }
	}
    };
}

bool CParticle::evaluateCurve (
    const lwe_scene_particle_curve& curve, CurveTarget target, std::vector<ParticleInstance>& particles, uint32_t count
) {
    const auto& evaluator = getScene ().particleEvaluator ();
    if (!evaluator) {
	return false;
    }

    const auto runCurve = [&] (auto initial, auto apply) {
	m_curveRows.clear ();
	m_curveRows.reserve (count);
	for (uint32_t i = 0; i < count; ++i) {
	    const auto& particle = particles[i];
	    if (particle.alive) {
		const auto value = initial (particle);
		m_curveRows.push_back ({ particle.age, particle.lifetime, { value.x, value.y, value.z }, {} });
	    }
	}
	if (m_curveRows.empty ()) {
	    return;
	}
	evaluator->curve (curve, m_curveRows);
	size_t row = 0;
	for (uint32_t i = 0; i < count; ++i) {
	    auto& particle = particles[i];
	    if (particle.alive) {
		apply (particle, m_curveRows[row++].value);
	    }
	}
    };
    switch (target) {
	case CurveTarget::Alpha:
	    runCurve (
		[] (const auto& p) { return glm::vec3 (p.initial.alpha, 0, 0); },
		[] (auto& p, const auto& value) { p.oscillateAlpha.base = p.alpha = value[0]; }
	    );
	    break;
	case CurveTarget::Size:
	    runCurve (
		[] (const auto& p) { return glm::vec3 (p.initial.size, 0, 0); },
		[] (auto& p, const auto& value) { p.oscillateSize.base = p.size = value[0]; }
	    );
	    break;
	case CurveTarget::Color:
	    runCurve (
		[] (const auto& p) { return p.initial.color; },
		[] (auto& p, const auto& value) { p.color = { value[0], value[1], value[2] }; }
	    );
	    break;
    }
    return true;
}

OperatorFunc CParticle::createAlphaFadeOperator (const AlphaFadeOperator& op) {
    DynamicValue* fadeInTimeValue = op.fadeInTime->value.get ();
    DynamicValue* fadeOutTimeValue = op.fadeOutTime->value.get ();

    return
	[this, fadeInTimeValue, fadeOutTimeValue] (
	    std::vector<ParticleInstance>& particles, uint32_t count, const std::vector<ControlPointData>&, float, float
	) {
	    float fadeInTime = fadeInTimeValue->getFloat ();
	    float fadeOutTime = fadeOutTimeValue->getFloat ();
	    if (evaluateCurve (
		    { LWE_PARTICLE_CURVE_FADE, fadeInTime, fadeOutTime, {}, {} }, CurveTarget::Alpha, particles, count
		)) {
		return;
	    }

	    for (uint32_t i = 0; i < count; i++) {
		auto& p = particles[i];
		if (!p.alive) {
		    continue;
		}

		float life = p.getLifetimePos ();

		if (life <= fadeInTime) {
		    float fade = WallpaperEngine::Maths::fadeValue (life, 0.0f, fadeInTime, 0.0f, 1.0f);
		    p.alpha = p.initial.alpha * fade;
		} else if (life > fadeOutTime) {
		    float fade = 1.0f - WallpaperEngine::Maths::fadeValue (life, fadeOutTime, 1.0f, 0.0f, 1.0f);
		    p.alpha = p.initial.alpha * fade;
		} else {
		    p.alpha = p.initial.alpha;
		}

		// Update oscillator base so oscillateAlpha combines properly
		p.oscillateAlpha.base = p.alpha;
	    }
	};
}

OperatorFunc CParticle::createSizeChangeOperator (const SizeChangeOperator& op) {
    DynamicValue* startTimeValue = op.startTime->value.get ();
    DynamicValue* endTimeValue = op.endTime->value.get ();
    DynamicValue* startValueValue = op.startValue->value.get ();
    DynamicValue* endValueValue = op.endValue->value.get ();

    return
	[this, startTimeValue, endTimeValue, startValueValue, endValueValue] (
	    std::vector<ParticleInstance>& particles, uint32_t count, const std::vector<ControlPointData>&, float, float
	) {
	    float startTime = startTimeValue->getFloat ();
	    float endTime = endTimeValue->getFloat ();
	    float startValue = startValueValue->getFloat ();
	    float endValue = endValueValue->getFloat ();
	    if (evaluateCurve (
		    { LWE_PARTICLE_CURVE_LINEAR, startTime, endTime, { startValue }, { endValue } }, CurveTarget::Size,
		    particles, count
		)) {
		return;
	    }

	    for (uint32_t i = 0; i < count; i++) {
		auto& p = particles[i];
		if (!p.alive) {
		    continue;
		}

		float life = p.getLifetimePos ();
		float multiplier = WallpaperEngine::Maths::fadeValue (life, startTime, endTime, startValue, endValue);
		p.size = p.initial.size * multiplier;

		// Update oscillator base so oscillateSize combines properly
		p.oscillateSize.base = p.size;
	    }
	};
}

OperatorFunc CParticle::createAlphaChangeOperator (const AlphaChangeOperator& op) {
    DynamicValue* startTimeValue = op.startTime->value.get ();
    DynamicValue* endTimeValue = op.endTime->value.get ();
    DynamicValue* startValueValue = op.startValue->value.get ();
    DynamicValue* endValueValue = op.endValue->value.get ();

    return
	[this, startTimeValue, endTimeValue, startValueValue, endValueValue] (
	    std::vector<ParticleInstance>& particles, uint32_t count, const std::vector<ControlPointData>&, float, float
	) {
	    float startTime = startTimeValue->getFloat ();
	    float endTime = endTimeValue->getFloat ();
	    float startValue = startValueValue->getFloat ();
	    float endValue = endValueValue->getFloat ();
	    if (evaluateCurve (
		    { LWE_PARTICLE_CURVE_LINEAR, startTime, endTime, { startValue }, { endValue } }, CurveTarget::Alpha,
		    particles, count
		)) {
		return;
	    }

	    for (uint32_t i = 0; i < count; i++) {
		auto& p = particles[i];
		if (!p.alive) {
		    continue;
		}

		float life = p.getLifetimePos ();
		float multiplier = WallpaperEngine::Maths::fadeValue (life, startTime, endTime, startValue, endValue);
		p.alpha = p.initial.alpha * multiplier;

		// Update oscillator base so oscillateAlpha combines properly
		p.oscillateAlpha.base = p.alpha;
	    }
	};
}

OperatorFunc CParticle::createColorChangeOperator (const ColorChangeOperator& op) {
    DynamicValue* startTimeValue = op.startTime->value.get ();
    DynamicValue* endTimeValue = op.endTime->value.get ();
    DynamicValue* startValueValue = op.startValue->value.get ();
    DynamicValue* endValueValue = op.endValue->value.get ();

    return
	[this, startTimeValue, endTimeValue, startValueValue, endValueValue] (
	    std::vector<ParticleInstance>& particles, uint32_t count, const std::vector<ControlPointData>&, float, float
	) {
	    float startTime = startTimeValue->getFloat ();
	    float endTime = endTimeValue->getFloat ();
	    glm::vec3 startValue = startValueValue->getVec3 ();
	    glm::vec3 endValue = endValueValue->getVec3 ();
	    if (evaluateCurve (
		    { LWE_PARTICLE_CURVE_LINEAR,
		      startTime,
		      endTime,
		      { startValue.r, startValue.g, startValue.b },
		      { endValue.r, endValue.g, endValue.b } },
		    CurveTarget::Color, particles, count
		)) {
		return;
	    }

	    for (uint32_t i = 0; i < count; i++) {
		auto& p = particles[i];
		if (!p.alive) {
		    continue;
		}

		float life = p.getLifetimePos ();

		glm::vec3 color;
		color.r = WallpaperEngine::Maths::fadeValue (life, startTime, endTime, startValue.r, endValue.r);
		color.g = WallpaperEngine::Maths::fadeValue (life, startTime, endTime, startValue.g, endValue.g);
		color.b = WallpaperEngine::Maths::fadeValue (life, startTime, endTime, startValue.b, endValue.b);

		p.color = p.initial.color * color;
	    }
	};
}

OperatorFunc CParticle::createTurbulenceOperator (const TurbulenceOperator& op) {
    m_hasTurbulence = true;
    DynamicValue* scaleValue = op.scale->value.get ();
    DynamicValue* speedMinValue = op.speedMin->value.get ();
    DynamicValue* speedMaxValue = op.speedMax->value.get ();
    DynamicValue* timeScaleValue = op.timeScale->value.get ();
    DynamicValue* maskValue = op.mask->value.get ();
    DynamicValue* phaseMinValue = op.phaseMin->value.get ();
    DynamicValue* phaseMaxValue = op.phaseMax->value.get ();
    DynamicValue* speedOverride = m_particle.instanceOverride.speed->value.get ();

    const auto* audioMode = op.audioProcessingMode->value.get ();
    const auto* audioBounds = op.audioProcessingBounds->value.get ();
    const auto* audioExponent = op.audioProcessingExponent->value.get ();
    const auto* audioFirstBand = op.audioProcessingFrequencyStart->value.get ();
    const auto* audioLastBand = op.audioProcessingFrequencyEnd->value.get ();

    return [this, scaleValue, timeScaleValue, maskValue, speedOverride, phaseMinValue, phaseMaxValue, speedMinValue,
	    speedMaxValue, audioMode, audioBounds, audioExponent, audioFirstBand, audioLastBand] (
	       std::vector<ParticleInstance>& particles, uint32_t count, const std::vector<ControlPointData>&,
	       float currentTime, float dt
	   ) {
	if (count == 0) {
	    return;
	}
	float response = 1.0f;
	if (const auto mode = audioMode->getInt (); mode != 0) {
	    const auto bounds = audioBounds->getVec2 ();
	    response = evaluateParticle (
			   getScene (),
			   { 0.0,
			     0.0,
			     dt,
			     0,
			     mode,
			     audioFirstBand->getInt (),
			     audioLastBand->getInt (),
			     bounds.x,
			     bounds.y,
			     audioExponent->getFloat (),
			     {} }
	    ).response;
	    if (response == 0.0f) {
		return;
	    }
	}

	const float noiseScale = scaleValue->getFloat ();
	const float noiseOffset = timeScaleValue->getFloat () * currentTime;
	const float phaseRange = phaseMaxValue->getFloat () - phaseMinValue->getFloat ();
	const float firstSpeed = speedMinValue->getFloat ();
	const float speedRange = speedMaxValue->getFloat () - firstSpeed;
	const glm::vec3 mask = maskValue->getVec3 ();
	const float speed = speedOverride->getFloat ();

	if (evaluateMotion (
		{ .operation = LWE_PARTICLE_TURBULENCE,
		  .delta_time = dt,
		  .speed = speed,
		  .force = { .mask = { mask.x, mask.y, mask.z },
			     .response = response,
			     .strength = firstSpeed,
			     .noise_scale = noiseScale,
			     .noise_offset = noiseOffset,
			     .noise_phase_delta = phaseRange,
			     .noise_speed_delta = speedRange } },
		particles, count
	    )) {
	    return;
	}

	const auto frameMask = mask * dt;
	const auto scaledSpeed = firstSpeed * response;
	const auto scaledRange = speedRange * response;
	for (size_t i = 0; i < count; ++i) {
	    ParticleInstance& p = particles[i];
	    if (!p.alive) {
		continue;
	    }

	    const float offset = noiseOffset + p.turbulenceSample * phaseRange;
	    const auto noisePos = (p.position + glm::vec3 (offset)) * noiseScale;
	    const auto strength = scaledSpeed + p.turbulenceSample * scaledRange;
	    p.velocity += curlNoise (noisePos) * frameMask * strength * speed;
	}
    };
}

OperatorFunc CParticle::createVortexOperator (const VortexOperator& op) {
    int controlPoint = op.controlPoint;
    int flags = op.flags;
    DynamicValue* axisValue = op.axis->value.get ();
    DynamicValue* offsetValue = op.offset->value.get ();
    DynamicValue* distanceInnerValue = op.distanceInner->value.get ();
    DynamicValue* distanceOuterValue = op.distanceOuter->value.get ();
    DynamicValue* speedInnerValue = op.speedInner->value.get ();
    DynamicValue* speedOuterValue = op.speedOuter->value.get ();
    DynamicValue* centerForceValue = op.centerForce->value.get ();
    DynamicValue* ringRadiusValue = op.ringRadius->value.get ();
    DynamicValue* ringWidthValue = op.ringWidth->value.get ();
    DynamicValue* ringPullDistanceValue = op.ringPullDistance->value.get ();
    DynamicValue* ringPullForceValue = op.ringPullForce->value.get ();
    DynamicValue* audioModeValue = op.audioProcessingMode->value.get ();
    DynamicValue* speedOverride = m_particle.instanceOverride.speed->value.get ();

    const auto* audioBounds = op.audioProcessingBounds->value.get ();
    const auto* audioExponent = op.audioProcessingExponent->value.get ();
    const auto* audioFirstBand = op.audioProcessingFrequencyStart->value.get ();
    const auto* audioLastBand = op.audioProcessingFrequencyEnd->value.get ();

    // Extract flag bits
    bool infiniteAxis = (flags & 1) != 0;
    bool maintainDistance = (flags & 2) != 0;
    bool ringShape = (flags & 4) != 0;

    return [this, controlPoint, axisValue, offsetValue, distanceInnerValue, distanceOuterValue, speedInnerValue,
	    speedOuterValue, centerForceValue, ringRadiusValue, ringWidthValue, ringPullDistanceValue,
	    ringPullForceValue, audioModeValue, audioBounds, audioExponent, audioFirstBand, audioLastBand, flags,
	    infiniteAxis, maintainDistance, ringShape, speedOverride] (
	       std::vector<ParticleInstance>& particles, uint32_t count,
	       const std::vector<ControlPointData>& controlPoints, float, float dt
	   ) {
	const auto bounds = audioBounds->getVec2 ();
	const float response = evaluateParticle (
				   getScene (),
				   {
				       0.0,
				       0.0,
				       dt,
				       0,
				       audioModeValue->getInt (),
				       audioFirstBand->getInt (),
				       audioLastBand->getInt (),
				       bounds.x,
				       bounds.y,
				       audioExponent->getFloat (),
				       {},
				   }
	)
				   .response;
	if (response == 0.0f) {
	    return;
	}

	glm::vec3 axis = axisValue->getVec3 ();
	glm::vec3 offset = offsetValue->getVec3 ();
	float distanceInner = distanceInnerValue->getFloat ();
	float distanceOuter = distanceOuterValue->getFloat ();
	float speedInner = speedInnerValue->getFloat ();
	float speedOuter = speedOuterValue->getFloat ();
	float centerForce = centerForceValue->getFloat ();
	float ringRadius = ringRadiusValue->getFloat ();
	float ringWidth = ringWidthValue->getFloat ();
	float ringPullDistance = ringPullDistanceValue->getFloat ();
	float ringPullForce = ringPullForceValue->getFloat ();

	// Get vortex center from control point
	glm::vec3 center = glm::vec3 (0.0f);
	if (controlPoint >= 0 && controlPoint < static_cast<int> (controlPoints.size ())) {
	    center = controlPoints[controlPoint].position + offset;
	} else {
	    center = offset;
	}
	const float instanceSpeed = speedOverride->getFloat ();
	if (evaluateMotion (
		{ .operation = LWE_PARTICLE_VORTEX,
		  .delta_time = dt,
		  .speed = instanceSpeed,
		  .force = { .center = { center.x, center.y, center.z },
			     .axis = { axis.x, axis.y, axis.z },
			     .flags = static_cast<uint32_t> (flags),
			     .response = response,
			     .distance_inner = distanceInner,
			     .distance_outer = distanceOuter,
			     .speed_inner = speedInner,
			     .speed_outer = speedOuter,
			     .center_force = centerForce,
			     .ring_radius = ringRadius,
			     .ring_width = ringWidth,
			     .ring_pull_distance = ringPullDistance,
			     .ring_pull_force = ringPullForce } },
		particles, count
	    )) {
	    return;
	}

	// Normalize axis
	if (glm::length (axis) > 0.0f) {
	    axis = glm::normalize (axis);
	} else {
	    axis = glm::vec3 (0.0f, 0.0f, 1.0f); // Default to Z-axis
	}

	for (uint32_t i = 0; i < count; i++) {
	    auto& p = particles[i];
	    if (!p.alive) {
		continue;
	    }

	    // Calculate vector from center to particle
	    glm::vec3 toParticle = p.position - center;

	    // For infinite axis mode, project onto plane perpendicular to axis (cylinder shape)
	    // Otherwise use full 3D distance (sphere shape)
	    float axialDistance = 0.0f;
	    glm::vec3 radialVector = toParticle;
	    if (infiniteAxis) {
		// Project out the axis component
		axialDistance = glm::dot (toParticle, axis);
		radialVector = toParticle - axis * axialDistance;
	    }

	    float distance = glm::length (radialVector);

	    // Compute tangent direction (perpendicular to both axis and radial vector)
	    glm::vec3 tangent = glm::cross (axis, radialVector);
	    if (glm::length (tangent) > 0.001f) {
		tangent = glm::normalize (tangent);
	    } else {
		continue; // Particle is on the axis
	    }

	    // Calculate spin speed and apply forces based on mode
	    float speed = 0.0f;
	    glm::vec3 radialForce = glm::vec3 (0.0f);

	    if (ringShape) {
		// Ring mode: hollow center with ring-shaped influence zone
		float ringInner = ringRadius - ringWidth * 0.5f;
		float ringOuter = ringRadius + ringWidth * 0.5f;

		if (distance < ringInner) {
		    // Inside the ring's hollow center - no spin, but may be pulled outward
		    speed = 0.0f;
		} else if (distance <= ringOuter) {
		    // Inside the ring - full effect
		    float t = (distance - ringInner) / ringWidth;
		    speed = glm::mix (speedInner, speedOuter, t);
		} else if (distance <= ringOuter + ringPullDistance) {
		    // Outside ring but within pull distance - attract toward ring
		    float pullT = (distance - ringOuter) / ringPullDistance;
		    speed = speedOuter * (1.0f - pullT);
		    // Pull toward ring
		    if (distance > 0.001f) {
			glm::vec3 towardRing = -glm::normalize (radialVector);
			radialForce = towardRing * ringPullForce * pullT;
		    }
		} else {
		    // Too far from ring - no effect
		    speed = 0.0f;
		}
	    } else {
		// Standard vortex mode
		float disMid = distanceOuter - distanceInner + 0.1f;

		if (disMid < 0 || distance < distanceInner) {
		    speed = speedInner;
		} else if (distance > distanceOuter) {
		    speed = speedOuter;
		} else {
		    float t = (distance - distanceInner) / disMid;
		    speed = glm::mix (speedInner, speedOuter, t);
		}
	    }

	    // Apply tangential velocity (spinning)
	    p.velocity += tangent * speed * response * dt * instanceSpeed;

	    // Apply radial force (ring pull)
	    p.velocity += radialForce * dt * instanceSpeed;

	    // Apply center force when maintain distance is enabled
	    if (maintainDistance && distance > 0.001f) {
		glm::vec3 towardCenter = -glm::normalize (radialVector);
		p.velocity += towardCenter * centerForce * dt * instanceSpeed;
	    }
	}
    };
}

OperatorFunc CParticle::createControlPointAttractOperator (const ControlPointAttractOperator& op) {
    int controlPoint = op.controlPoint;
    DynamicValue* originValue = op.origin->value.get ();
    DynamicValue* scaleValue = op.scale->value.get ();
    DynamicValue* thresholdValue = op.threshold->value.get ();
    DynamicValue* speedOverride = m_particle.instanceOverride.speed->value.get ();

    return [this, controlPoint, originValue, scaleValue, thresholdValue, speedOverride] (
	       std::vector<ParticleInstance>& particles, uint32_t count,
	       const std::vector<ControlPointData>& controlPoints, float currentTime, float dt
	   ) {
	// Get dynamic values
	glm::vec3 origin = originValue->getVec3 ();
	float scale = scaleValue->getFloat ();
	float threshold = thresholdValue->getFloat () / 2.0f;

	// Get control point position
	if (controlPoint < 0 || controlPoint >= static_cast<int> (controlPoints.size ())) {
	    return;
	}

	glm::vec3 center = controlPoints[controlPoint].position + origin;
	const float speed = speedOverride->getFloat ();
	if (evaluateMotion (
		{ .operation = LWE_PARTICLE_ATTRACT,
		  .delta_time = dt,
		  .speed = speed,
		  .force = { .center = { center.x, center.y, center.z }, .strength = scale, .threshold = threshold } },
		particles, count
	    )) {
	    return;
	}

	// Apply attraction force to all particles within threshold
	for (uint32_t i = 0; i < count; i++) {
	    auto& p = particles[i];
	    if (!p.alive) {
		continue;
	    }

	    // Calculate distance and direction to control point
	    glm::vec3 toCenter = center - p.position;
	    float distance = glm::length (toCenter);

	    // Only apply force if within threshold
	    if (distance > 0.001f && distance < threshold) {
		// Normalize direction
		glm::vec3 direction = toCenter / distance;

		// Apply constant force in direction of control point
		glm::vec3 forceVec = direction * scale * dt;
		p.velocity += forceVec * speed;
	    }
	}
    };
}

glm::vec3 CParticle::sampleOscillator (const glm::vec3& min, const glm::vec3& max) {
    // Keep the draw order: frequency, scale, then phase.
    const glm::vec3 sample {
	WallpaperEngine::Maths::randomFloat (m_rng, 0, 1),
	WallpaperEngine::Maths::randomFloat (m_rng, 0, 1),
	WallpaperEngine::Maths::randomFloat (m_rng, 0, 1),
    };
    return evaluateInitializer (
	{ .kind = LWE_PARTICLE_INIT_PRODUCT,
	  .sample = { sample.x, sample.y, sample.z },
	  .min = { min.x, min.y, min.z },
	  .max = { max.x, max.y, max.z },
	  .multiplier = { 1, 1, 1 } },
	[&] { return sampleInitializerRange (sample, min, max); }
    );
}

template <typename Op>
OperatorFunc CParticle::createScalarOscillateOperator (
    const Op& op, ParticleInstance::ScalarOscillator ParticleInstance::* state, float ParticleInstance::* value
) {
    DynamicValue* freqMinValue = op.frequencyMin->value.get ();
    DynamicValue* freqMaxValue = op.frequencyMax->value.get ();
    DynamicValue* scaleMinValue = op.scaleMin->value.get ();
    DynamicValue* scaleMaxValue = op.scaleMax->value.get ();
    DynamicValue* phaseMinValue = op.phaseMin->value.get ();
    DynamicValue* phaseMaxValue = op.phaseMax->value.get ();

    return
	[this, state, value, freqMinValue, freqMaxValue, scaleMinValue, scaleMaxValue, phaseMinValue, phaseMaxValue] (
	    std::vector<ParticleInstance>& particles, uint32_t count, const std::vector<ControlPointData>&, float, float
	) {
	    const float freqMin = freqMinValue->getFloat ();
	    const float freqMax = freqMaxValue->getFloat ();
	    const float scaleMin = scaleMinValue->getFloat ();
	    const float scaleMax = scaleMaxValue->getFloat ();
	    const glm::vec3 min { freqMin, scaleMin, phaseMinValue->getFloat () };
	    const glm::vec3 max { freqMax, scaleMax, phaseMaxValue->getFloat () };
	    const auto& evaluator = getScene ().particleEvaluator ();
	    if (evaluator) {
		m_oscillationRows.resize (count);
	    }

	    for (uint32_t i = 0; i < count; ++i) {
		auto& particle = particles[i];
		auto& oscillator = particle.*state;
		if (!oscillator.initialized) {
		    const auto sample = sampleOscillator (min, max);
		    oscillator.frequency = sample.x;
		    oscillator.scale = sample.y;
		    oscillator.phase = sample.z;
		    oscillator.base = particle.*value;
		    oscillator.initialized = true;
		}
		if (evaluator) {
		    m_oscillationRows[i]
			= { particle.age, { oscillator.frequency }, { oscillator.phase }, { oscillator.base }, {} };
		} else {
		    const float weight
			= (std::cos (oscillator.frequency * particle.age + oscillator.phase) + 1.0f) * 0.5f;
		    particle.*value = oscillator.base * glm::mix (scaleMin, scaleMax, weight);
		}
	    }
	    if (evaluator && count != 0) {
		evaluator->oscillate (
		    { .kind = LWE_PARTICLE_OSCILLATE_SCALAR, .scale_min = scaleMin, .scale_max = scaleMax },
		    m_oscillationRows
		);
		for (uint32_t i = 0; i < count; ++i) {
		    particles[i].*value = m_oscillationRows[i].value[0];
		}
	    }
	};
}

OperatorFunc CParticle::createOscillatePositionOperator (const OscillatePositionOperator& op) {
    DynamicValue* freqMinValue = op.frequencyMin->value.get ();
    DynamicValue* freqMaxValue = op.frequencyMax->value.get ();
    DynamicValue* scaleMinValue = op.scaleMin->value.get ();
    DynamicValue* scaleMaxValue = op.scaleMax->value.get ();
    DynamicValue* phaseMinValue = op.phaseMin->value.get ();
    DynamicValue* phaseMaxValue = op.phaseMax->value.get ();
    DynamicValue* maskValue = op.mask->value.get ();
    DynamicValue* speedOverride = m_particle.instanceOverride.speed->value.get ();

    return [this, freqMinValue, freqMaxValue, scaleMinValue, scaleMaxValue, phaseMinValue, phaseMaxValue, maskValue,
	    speedOverride] (
	       std::vector<ParticleInstance>& particles, uint32_t count, const std::vector<ControlPointData>&, float,
	       float dt
	   ) {
	const glm::vec3 min { freqMinValue->getFloat (), scaleMinValue->getFloat (), phaseMinValue->getFloat () };
	const glm::vec3 max {
	    freqMaxValue->getFloat (),
	    scaleMaxValue->getFloat (),
	    phaseMaxValue->getFloat (),
	};
	const auto mask = maskValue->getVec3 ();
	const auto speed = speedOverride->getFloat ();
	const auto& evaluator = getScene ().particleEvaluator ();
	if (evaluator) {
	    m_oscillationRows.resize (count);
	}

	for (uint32_t i = 0; i < count; i++) {
	    auto& p = particles[i];

	    // Initialize per-particle oscillator values on first use (per axis)
	    if (!p.oscillatePosition.initialized) {
		for (int axis = 0; axis < 3; axis++) {
		    const auto sample = sampleOscillator (min, max);
		    p.oscillatePosition.frequency[axis] = sample.x;
		    p.oscillatePosition.scale[axis] = sample.y;
		    p.oscillatePosition.phase[axis] = sample.z;
		}
		p.oscillatePosition.initialized = true;
	    }

	    if (evaluator) {
		const auto& oscillator = p.oscillatePosition;
		m_oscillationRows[i] = {
		    p.age,
		    { oscillator.frequency.x, oscillator.frequency.y, oscillator.frequency.z },
		    { oscillator.phase.x, oscillator.phase.y, oscillator.phase.z },
		    { oscillator.scale.x, oscillator.scale.y, oscillator.scale.z },
		    {},
		};
		continue;
	    }

	    // Calculate position delta for each axis
	    float t = p.age;
	    glm::vec3 delta (0.0f);

	    for (int axis = 0; axis < 3; axis++) {
		float w = 2.0f * glm::pi<float> () * p.oscillatePosition.frequency[axis] / (2.0f * glm::pi<float> ());
		// Derivative of cos is -sin, multiply by dt for position change
		float move
		    = -p.oscillatePosition.scale[axis] * w * std::sin (w * t + p.oscillatePosition.phase[axis]) * dt;
		// Apply mask as bias multiplier for this axis
		delta[axis] = move * mask[axis] * speed;
	    }

	    p.position += delta;
	}
	if (evaluator && count != 0) {
	    evaluator->oscillate (
		{ .kind = LWE_PARTICLE_OSCILLATE_POSITION,
		  .delta_time = dt,
		  .mask = { mask.x, mask.y, mask.z },
		  .speed = speed },
		m_oscillationRows
	    );
	    for (uint32_t i = 0; i < count; ++i) {
		const auto& delta = m_oscillationRows[i].value;
		particles[i].position += glm::vec3 (delta[0], delta[1], delta[2]);
	    }
	}
    };
}

// ========== RENDERING ==========

void CParticle::setupPass () {
    if (!m_particle.material || !m_particle.material->material || m_particle.material->material->passes.empty ()) {
	sLog.error ("No valid material for particle ", m_particle.name);
	return;
    }

    const auto& firstPass = **m_particle.material->material->passes.begin ();

    auto* programs = getScene ().getBorrowedPrograms ();
    auto currentOverride = Planning::particleOverride (m_particle, m_spritesheetFrames > 0);
    if (!programs) {
	m_passOverride = std::make_unique<ImageEffectPassOverride> (std::move (currentOverride));
    }
    const auto& passOverride = programs ? programs->plan ().particleOverride (m_prefix + "/particle") : *m_passOverride;
    if (programs
	&& (passOverride.combos != currentOverride.combos
	    || passOverride.shaderOverride != currentOverride.shaderOverride)) {
	throw std::runtime_error ("particle shader inputs changed after planning");
    }

    // Force texture 0 to use the input (particle texture) rather than the shader's
    // default "util/white" annotation, which would override it in setupRenderTexture()
    m_passBinds = { { 0, "previous" } };

    // Check if material uses REFRACT combo
    auto refractIt = firstPass.combos.find ("REFRACT");
    m_hasRefract = refractIt != firstPass.combos.end () && refractIt->second != 0;

    // Create the FBO provider for CPass
    m_passFBOProvider = std::make_shared<FBOProvider> (this);

    // For REFRACT: create a copy FBO that shadows _rt_FullFrameBuffer.
    // The REFRACT shader reads g_Texture3 (= _rt_FullFrameBuffer) while we render TO the scene FBO.
    // Reading from the same FBO being rendered to is undefined behavior in OpenGL, causing
    // black reads on NVIDIA. By placing a copy FBO with the same name in our FBOProvider,
    // CPass resolves g_Texture3 to the copy instead. We blit the scene content before each render.
    if (m_hasRefract) {
	m_refractFBO = getScene ().refractFramebuffer ();
	m_passFBOProvider->share ("_rt_FullFrameBuffer", m_refractFBO);
    }

    // Create CPass with the WP particle shader
    m_pass = new Effects::CPass (
	*this, m_passFBOProvider, firstPass, passOverride, m_passBinds, std::nullopt, m_prefix + "/particle"
    );

    // Set destination to scene FBO and input to particle texture
    m_pass->setDestination (getScene ().getFBO ());
    m_pass->setInput (getTexture ());

    // Set matrix pointers - CPass will dereference these each frame
    m_pass->setModelViewProjectionMatrix (&m_mvpMatrix);
    m_pass->setModelViewProjectionMatrixInverse (&m_mvpMatrixInverse);
    m_pass->setModelMatrix (&m_modelMatrix);
    m_pass->setViewProjectionMatrix (&m_viewProjectionMatrix);

    // Create OpenGL buffers
    GLint prevVAO = 0;
    glGetIntegerv (GL_VERTEX_ARRAY_BINDING, &prevVAO);

    glGenVertexArrays (1, &m_vao);
    glGenBuffers (1, &m_vbo);
    glGenBuffers (1, &m_ebo);

    glBindVertexArray (m_vao);
    glBindBuffer (GL_ARRAY_BUFFER, m_vbo);
    glBindBuffer (GL_ELEMENT_ARRAY_BUFFER, m_ebo);

    if (m_useRopeRenderer) {
	// Rope vertex layout: 7 attributes, 26 floats/vertex, stride=104 bytes
	// a_PositionVec4(4) + a_TexCoordVec4(4) + a_TexCoordVec4C1(4) + a_TexCoordVec4C2(4)
	// + a_TexCoordVec4C3(4) + a_TexCoordC4(2) + a_Color(4) = 26
	const GLsizei stride = sizeof (float) * ROPE_FLOATS_PER_VERTEX;

	const GLint loc0 = m_pass->floatAttributeLocation ("a_PositionVec4");
	const GLint loc1 = m_pass->floatAttributeLocation ("a_TexCoordVec4");
	const GLint loc2 = m_pass->floatAttributeLocation ("a_TexCoordVec4C1");
	const GLint loc3 = m_pass->floatAttributeLocation ("a_TexCoordVec4C2");
	const GLint loc4 = m_pass->floatAttributeLocation ("a_TexCoordVec4C3");
	const GLint loc5 = m_pass->floatAttributeLocation ("a_TexCoordC4");
	const GLint loc6 = m_pass->floatAttributeLocation ("a_Color");

	if (loc0 >= 0) {
	    glEnableVertexAttribArray (loc0);
	    glVertexAttribPointer (loc0, 4, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 0));
	}
	if (loc1 >= 0) {
	    glEnableVertexAttribArray (loc1);
	    glVertexAttribPointer (loc1, 4, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 4));
	}
	if (loc2 >= 0) {
	    glEnableVertexAttribArray (loc2);
	    glVertexAttribPointer (loc2, 4, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 8));
	}
	if (loc3 >= 0) {
	    glEnableVertexAttribArray (loc3);
	    glVertexAttribPointer (loc3, 4, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 12));
	}
	if (loc4 >= 0) {
	    glEnableVertexAttribArray (loc4);
	    glVertexAttribPointer (loc4, 4, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 16));
	}
	if (loc5 >= 0) {
	    glEnableVertexAttribArray (loc5);
	    glVertexAttribPointer (loc5, 2, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 20));
	}
	if (loc6 >= 0) {
	    glEnableVertexAttribArray (loc6);
	    glVertexAttribPointer (loc6, 4, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 22));
	}
    } else {
	// Sprite vertex layout: 5 attributes, 17 floats/vertex, stride=68 bytes
	// a_Position(3) + a_TexCoordVec4(4) + a_Color(4) + a_TexCoordVec4C1(4) + a_TexCoordC2(2) = 17
	const GLsizei stride = sizeof (float) * SPRITE_FLOATS_PER_VERTEX;

	const GLint loc0 = m_pass->floatAttributeLocation ("a_Position");
	const GLint loc1 = m_pass->floatAttributeLocation ("a_TexCoordVec4");
	const GLint loc2 = m_pass->floatAttributeLocation ("a_Color");
	const GLint loc3 = m_pass->floatAttributeLocation ("a_TexCoordVec4C1");
	const GLint loc4 = m_pass->floatAttributeLocation ("a_TexCoordC2");

	if (loc0 >= 0) {
	    glEnableVertexAttribArray (loc0);
	    glVertexAttribPointer (loc0, 3, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 0));
	}
	if (loc1 >= 0) {
	    glEnableVertexAttribArray (loc1);
	    glVertexAttribPointer (loc1, 4, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 3));
	}
	if (loc2 >= 0) {
	    glEnableVertexAttribArray (loc2);
	    glVertexAttribPointer (loc2, 4, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 7));
	}
	if (loc3 >= 0) {
	    glEnableVertexAttribArray (loc3);
	    glVertexAttribPointer (loc3, 4, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 11));
	}
	if (loc4 >= 0) {
	    glEnableVertexAttribArray (loc4);
	    glVertexAttribPointer (loc4, 2, GL_FLOAT, GL_FALSE, stride, (void*)(sizeof (float) * 15));
	}
    }

    glBindVertexArray (prevVAO);

    setupGeometryCallbacks ();
    setupParticleUniforms ();
    m_pass->finishSetup ();
}

void CParticle::setupGeometryCallbacks () {
    m_pass->setGeometryCallback (
	// Setup attribs: save current VAO, bind particle VAO
	[this] () {
	    glGetIntegerv (GL_VERTEX_ARRAY_BINDING, &m_prevVAO);
	    glBindVertexArray (m_vao);
	},
	// Draw geometry: indexed rendering
	[this] () { drawQuads (); },
	// Cleanup: restore previous VAO
	[this] () { glBindVertexArray (m_prevVAO); }
    );
}

void CParticle::drawQuads () {
    if (m_activeQuadCount > m_indexQuadCapacity) {
	const auto floatsPerVertex = m_useRopeRenderer ? ROPE_FLOATS_PER_VERTEX : SPRITE_FLOATS_PER_VERTEX;
	const auto maxQuads = m_vertices.size () / (verticesPerQuad * floatsPerVertex);
	const auto capacity = std::max (m_activeQuadCount, std::min (maxQuads, m_indexQuadCapacity * 2));
	std::vector<uint32_t> indices (capacity * quadIndices.size ());
	for (size_t quad = 0; quad < capacity; ++quad) {
	    const auto firstVertex = static_cast<uint32_t> (quad * verticesPerQuad);
	    std::ranges::transform (
		quadIndices, indices.begin () + quad * quadIndices.size (),
		[firstVertex] (uint32_t offset) { return firstVertex + offset; }
	    );
	}
	// The geometry callback has already bound this particle's VAO and element buffer.
	const auto bytes = static_cast<GLsizeiptr> (indices.size () * sizeof (uint32_t));
	glBufferData (GL_ELEMENT_ARRAY_BUFFER, bytes, indices.data (), GL_STATIC_DRAW);
	GLint64 allocatedBytes = 0;
	glGetBufferParameteri64v (GL_ELEMENT_ARRAY_BUFFER, GL_BUFFER_SIZE, &allocatedBytes);
	if (allocatedBytes != bytes) {
	    return;
	}
	m_indexQuadCapacity = capacity;
    }

    glDrawElements (
	GL_TRIANGLES, static_cast<GLsizei> (m_activeQuadCount * quadIndices.size ()), GL_UNSIGNED_INT, nullptr
    );
}

void CParticle::setupParticleUniforms () {
    // Add particle-specific uniforms from common_particles.h that CPass doesn't provide
    // These are pointer-based: CPass reads the current value each frame
    m_pass->addUniform ("g_ModelMatrixInverse", &m_modelMatrixInverse);
    m_pass->addUniform ("g_OrientationUp", &m_orientationUp);
    m_pass->addUniform ("g_OrientationRight", &m_orientationRight);
    m_pass->addUniform ("g_OrientationForward", &m_orientationForward);
    m_pass->addUniform ("g_ViewUp", &m_viewUp);
    m_pass->addUniform ("g_ViewRight", &m_viewRight);
    m_pass->addUniform ("g_EyePosition", &m_eyePosition);
    m_pass->addUniform ("g_RenderVar0", &m_renderVar0);
    m_pass->addUniform ("g_RenderVar1", &m_renderVar1);

    // REFRACT: set g_RefractAmount (shader default 0.05, may not be applied by CPass's parameter system)
    if (m_hasRefract) {
	m_pass->addUniform ("g_RefractAmount", &m_refractAmount);
    }
}

void CParticle::updateMatrices () {
    m_modelMatrix = m_simulationTransform;
    m_modelMatrix[3] += glm::vec4 (this->parallaxOffset (), 0.0f);
    m_modelMatrixInverse = glm::inverse (m_modelMatrix);

    this->updateParticleViewProjection ();
    m_mvpMatrix = m_viewProjectionMatrix * m_modelMatrix;
    m_mvpMatrixInverse = glm::inverse (m_mvpMatrix);

    m_orientationUp = glm::vec3 (0.0f, 1.0f, 0.0f);
    m_orientationRight = glm::vec3 (1.0f, 0.0f, 0.0f);
    m_orientationForward = glm::vec3 (0.0f, 0.0f, 1.0f);
    m_viewUp = glm::vec3 (0.0f, 1.0f, 0.0f);
    m_viewRight = glm::vec3 (1.0f, 0.0f, 0.0f);

    this->updateParticleRenderVars ();
}

void CParticle::updateParticleViewProjection () {
    if ((m_particle.flags & 4) != 0) {
	// Perspective particles use a dedicated perspective projection
	float width = getScene ().getCamera ().getWidth ();
	float height = getScene ().getCamera ().getHeight ();
	float aspect = width / height;
	float fov = glm::radians (getScene ().getCamera ().getFov ());
	float nearz = getScene ().getCamera ().getNearZ ();
	float farz = getScene ().getCamera ().getFarZ ();

	glm::mat4 perspectiveProj = glm::perspective (fov, aspect, nearz, farz);
	glm::mat4 perspectiveView
	    = glm::lookAt (glm::vec3 (0.0f, 0.0f, 1000.0f), glm::vec3 (0.0f, 0.0f, 0.0f), glm::vec3 (0.0f, 1.0f, 0.0f));

	m_viewProjectionMatrix = perspectiveProj * perspectiveView;
	m_eyePosition = glm::vec3 (0.0f, 0.0f, 1000.0f);
    } else {
	// Orthographic projection from scene camera
	m_viewProjectionMatrix = getScene ().getCamera ().getProjection () * getScene ().getCamera ().getLookAt ();
	// For 2D/orthographic scenes the camera eye is at (0,0,0). The shader's
	// ComputeParticleTrailTangents uses cross(eyeDirection, velocity) to
	// compute the trail ribbon width. With eye at z=0 and particles at z=0,
	// eyeDirection is purely in XY — the cross product yields a Z-only vector
	// that is invisible under orthographic projection. Place the eye at z=1000
	// so the cross product produces a visible XY perpendicular direction.
	m_eyePosition = glm::vec3 (0.0f, 0.0f, 1000.0f);
    }
}

void CParticle::updateParticleRenderVars () {
    m_renderVar0 = m_ropeSegments ? glm::vec4 (0.0f, 0.0f, m_trailFraction, static_cast<float> (m_ropeSegments + 1))
				  : glm::vec4 (m_trailLength, m_trailMaxLength, m_trailMinLength, 0.0f);

    if (m_spritesheetFrames > 0 && m_spritesheetCols > 0 && m_spritesheetRows > 0) {
	float frameWidth = 1.0f / static_cast<float> (m_spritesheetCols);
	float frameHeight = 1.0f / static_cast<float> (m_spritesheetRows);
	float textureRatio = 1.0f;
	if (const auto texture = getTexture ()) {
	    // Use atlas dimensions (from resolution vec4) for textureRatio, NOT getRealWidth/Height
	    // which returns per-frame dimensions for animated textures. The shader needs the
	    // per-frame pixel aspect ratio: (atlasH * frameHeight) / (atlasW * frameWidth).
	    const glm::vec4* res = texture->getResolution ();
	    float w = res->x; // atlas/GL texture width
	    float h = res->y; // atlas/GL texture height
	    if (w > 0.0f) {
		textureRatio = (h * frameHeight) / (w * frameWidth);
	    }
	}
	m_renderVar1 = glm::vec4 (frameWidth, frameHeight, static_cast<float> (m_spritesheetFrames), textureRatio);
    } else {
	// No spritesheet - texture ratio is height/width
	float textureRatio = 1.0f;
	if (const auto texture = getTexture ()) {
	    float w = static_cast<float> (texture->getRealWidth ());
	    float h = static_cast<float> (texture->getRealHeight ());
	    if (w > 0.0f) {
		textureRatio = h / w;
	    }
	}
	m_renderVar1 = glm::vec4 (0.0f, 0.0f, 0.0f, textureRatio);
    }
}

void CParticle::renderSprites () {
    if (m_particleCount == 0 || m_pass == nullptr) {
	return;
    }

    // Count alive particles
    uint32_t aliveCount = 0;
    for (uint32_t i = 0; i < m_particleCount; i++) {
	if (m_particles[i].alive) {
	    aliveCount++;
	}
    }

    if (aliveCount == 0) {
	return;
    }

    // Build vertex data in WP shader layout:
    // a_Position(3) + a_TexCoordVec4(uv.x, uv.y, rotZ, size)(4) + a_Color(4)
    //   + a_TexCoordVec4C1(vel.x, vel.y, vel.z, lifetime)(4) + a_TexCoordC2(rotX, rotY)(2) = 17 floats
    uint32_t vertexIndex = 0;

    for (uint32_t i = 0; i < m_particleCount; i++) {
	const auto& p = m_particles[i];
	if (!p.alive) {
	    continue;
	}

	// Skip particles with invalid values
	if (!std::isfinite (p.position.x) || !std::isfinite (p.position.y) || !std::isfinite (p.position.z)
	    || !std::isfinite (p.size) || p.size <= 0.0f || p.size > 10000.0f) {
	    continue;
	}

	// ComputeSpriteFrame uses the lifetime lane as the sprite-sheet phase.
	const float lifetime
	    = m_spritesheetFrames > 0 && p.animationPhase >= 0.0f ? p.animationPhase : p.getLifetimePos ();

	auto addVertex = [&] (float u, float v) {
	    const uint32_t base = vertexIndex * SPRITE_FLOATS_PER_VERTEX;
	    // a_Position (vec3)
	    m_vertices[base + 0] = p.position.x;
	    m_vertices[base + 1] = p.position.y;
	    m_vertices[base + 2] = p.position.z;
	    // a_TexCoordVec4 (vec4: uv.x, uv.y, rotZ, size)
	    m_vertices[base + 3] = u;
	    m_vertices[base + 4] = v;
	    m_vertices[base + 5] = p.rotation.z;
	    m_vertices[base + 6] = p.size;
	    // a_Color (vec4: r, g, b, a)
	    m_vertices[base + 7] = p.color.r;
	    m_vertices[base + 8] = p.color.g;
	    m_vertices[base + 9] = p.color.b;
	    m_vertices[base + 10] = p.alpha;
	    // a_TexCoordVec4C1 (vec4: vel.x, vel.y, vel.z, lifetime)
	    m_vertices[base + 11] = p.velocity.x;
	    m_vertices[base + 12] = p.velocity.y;
	    m_vertices[base + 13] = p.velocity.z;
	    m_vertices[base + 14] = lifetime;
	    // a_TexCoordC2 (vec2: rotX, rotY)
	    m_vertices[base + 15] = p.rotation.x;
	    m_vertices[base + 16] = p.rotation.y;
	    vertexIndex++;
	};

	// 4 vertices for quad corners
	addVertex (0.0f, 1.0f); // 0: Bottom-left
	addVertex (1.0f, 1.0f); // 1: Bottom-right
	addVertex (1.0f, 0.0f); // 2: Top-right
	addVertex (0.0f, 0.0f); // 3: Top-left
    }

    m_activeQuadCount = vertexIndex / verticesPerQuad;
    if (m_activeQuadCount == 0) {
	return;
    }

#if !NDEBUG
    std::string str = "Particles ";
    str += this->getParticle ().name + " (" + std::to_string (this->getId ()) + ", " + this->getParticle ().particleFile
	+ ")";
    glPushDebugGroup (GL_DEBUG_SOURCE_APPLICATION, 0, -1, str.c_str ());
#endif

    // Upload the current vertices.
    glBindBuffer (GL_ARRAY_BUFFER, m_vbo);
    glBufferData (
	GL_ARRAY_BUFFER, static_cast<GLsizeiptr> (vertexIndex * SPRITE_FLOATS_PER_VERTEX * sizeof (float)),
	m_vertices.data (), GL_DYNAMIC_DRAW
    );

    // Update matrices and uniform data
    updateMatrices ();

    // For REFRACT: blit current scene content into the copy FBO before rendering.
    // This gives the shader a snapshot of what's behind the particles for refraction,
    // without a feedback loop (rendering to scene FBO while reading from copy FBO).
    if (m_hasRefract && m_refractFBO) {
	auto sceneFBO = getScene ().getFBO ();
	GLint w = static_cast<GLint> (sceneFBO->getRealWidth ());
	GLint h = static_cast<GLint> (sceneFBO->getRealHeight ());
	glBindFramebuffer (GL_READ_FRAMEBUFFER, sceneFBO->getFramebuffer ());
	glBindFramebuffer (GL_DRAW_FRAMEBUFFER, m_refractFBO->getFramebuffer ());
	glBlitFramebuffer (0, 0, w, h, 0, 0, w, h, GL_COLOR_BUFFER_BIT, GL_NEAREST);
    }

    // The shader's ComputeParticleTrailTangents produces a right vector with a Z component
    // (from cross(eyeDirection, velocity) where eyeDirection has XY offset from model transform).
    // For 2D/ortho particles at z≈0, the ortho near plane sits at ndc.z=-1 — any Z offset from
    // the right vector pushes vertices past the near plane, causing half the quad to be clipped.
    // GL_DEPTH_CLAMP prevents near/far clipping by clamping depth instead.
    glEnable (GL_DEPTH_CLAMP);

    // CPass::render() handles: FBO binding, texture setup, uniforms, blending, draw call, cleanup
    m_pass->render ();

    glDisable (GL_DEPTH_CLAMP);

#if !NDEBUG
    glPopDebugGroup ();
#endif
}

void CParticle::updateTrails (float dt) {
    // The renderer shares one history clock. Keep the head separate so it moves between samples.
    const float step = m_trailLength / static_cast<float> (m_ropeSegments);
    const float elapsed = m_trailFraction + dt / step;
    // Keep the fraction in (0, 1] so an exact boundary never produces a zero-length head.
    const float crossed = std::max (0.0f, std::ceil (elapsed) - 1.0f);
    m_trailFraction = elapsed - crossed;
    // One extra sample brackets the moving tail between history ticks.
    const size_t samples = std::min (m_ropeSegments + 1, static_cast<size_t> (crossed));
    for (uint32_t i = 0; i < m_particleCount; ++i) {
	auto& points = m_trails[i];
	const auto& head = m_particles[i].position;
	if (samples) {
	    const auto previous = points.front ();
	    points.resize (std::min (points.size () + samples, m_ropeSegments + 2));
	    std::move_backward (points.begin () + 1, points.end () - samples, points.end ());
	    for (size_t j = 0; j < samples; ++j) {
		const float age = (m_trailFraction + static_cast<float> (j)) * step;
		points[j + 1] = glm::mix (head, previous, age / dt);
	    }
	}
	points.front () = head;
    }
}

void CParticle::buildTrails () {
    for (uint32_t i = 0; i < m_particleCount; ++i) {
	const auto& points = m_trails[i];
	const auto& particle = m_particles[i];
	const glm::vec4 color (particle.color, particle.alpha);
	const auto segments = points.size () - 1;
	for (size_t j = 0; j < segments; ++j) {
	    // The shader interpolates both position and UV with a_TexCoordC4.y.
	    const float end = j == m_ropeSegments ? 1.0f - m_trailFraction : 1.0f;
	    if (end == 0.0f || points[j] == points[j + 1]) {
		continue;
	    }
	    appendRopeQuad (
		points[j ? j - 1 : 0], points[j], points[j + 1], points[std::min (j + 2, segments)], particle.size,
		particle.size, color, color, static_cast<float> (segments), static_cast<float> (j), end
	    );
	}
    }
}

void CParticle::buildRope () {
    // Array is already in spawn order (oldest at index 0) thanks to order-preserving
    // compaction in update(). All particles in [0, m_particleCount) are alive.
    const uint32_t aliveCount = m_particleCount;

    // Build vertex data with Catmull-Rom spline subdivision.
    // Each segment between consecutive particles is subdivided into m_ropeSubdivision
    // sub-segments for smooth curves instead of harsh corners at particle positions.
    //
    // Rope vertex layout (26 floats per vertex, THICKFORMAT):
    // [0-3]   a_PositionVec4:   startPos.xyz, sizeStart
    // [4-7]   a_TexCoordVec4:   endPos.xyz, trailLength
    // [8-11]  a_TexCoordVec4C1: CP0.xyz, trailPosition
    // [12-15] a_TexCoordVec4C2: CP1.xyz, sizeEnd
    // [16-19] a_TexCoordVec4C3: colorEnd.rgba
    // [20-21] a_TexCoordC4:     uvs.xy
    // [22-25] a_Color:          colorStart.rgba

    const uint32_t numSegments = aliveCount - 1;
    const int subdivision = std::max (1, m_ropeSubdivision);

    // Catmull-Rom spline evaluation
    auto catmullRom = [] (const glm::vec3& p0, const glm::vec3& p1, const glm::vec3& p2, const glm::vec3& p3,
			  float t) -> glm::vec3 {
	float t2 = t * t, t3 = t2 * t;
	return 0.5f
	    * ((2.0f * p1) + (-p0 + p2) * t + (2.0f * p0 - 5.0f * p1 + 4.0f * p2 - p3) * t2
	       + (-p0 + 3.0f * p1 - 3.0f * p2 + p3) * t3);
    };

    // First pass: evaluate spline to get all interpolated points
    const uint32_t totalPoints = numSegments * subdivision + 1;
    // Store position, size, color (rgba) per point = 3 + 1 + 4 = 8 floats
    std::vector<glm::vec3> splinePositions (totalPoints);
    std::vector<float> splineSizes (totalPoints);
    std::vector<glm::vec4> splineColors (totalPoints); // rgba

    for (uint32_t i = 0; i < numSegments; i++) {
	const auto& p1 = m_particles[i];
	const auto& p2 = m_particles[i + 1];
	const auto& p0 = (i > 0) ? m_particles[i - 1] : p1;
	const auto& p3 = (i + 2 < aliveCount) ? m_particles[i + 2] : p2;

	for (int k = 0; k < subdivision; k++) {
	    float t = static_cast<float> (k) / static_cast<float> (subdivision);
	    uint32_t idx = i * subdivision + k;

	    splinePositions[idx] = catmullRom (p0.position, p1.position, p2.position, p3.position, t);
	    splineSizes[idx] = glm::mix (p1.size, p2.size, t);
	    splineColors[idx] = glm::mix (glm::vec4 (p1.color, p1.alpha), glm::vec4 (p2.color, p2.alpha), t);
	}
    }
    // Last point is the final particle
    {
	const auto& pLast = m_particles[aliveCount - 1];
	splinePositions[totalPoints - 1] = pLast.position;
	splineSizes[totalPoints - 1] = pLast.size;
	splineColors[totalPoints - 1] = glm::vec4 (pLast.color, pLast.alpha);
    }

    // Second pass: build quads from consecutive spline points.
    // The shader computes UV.v from trailPosition / (trailLength - 1), consuming
    // 1/(trailLength-1) of UV space per quad. Express trailLength and trailPosition
    // in sub-segment units so each sub-segment quad gets the correct UV slice.
    // UV scale divides the effective length, making UVs exceed [0,1] → texture repeats.
    const uint32_t totalSubSegments = totalPoints - 1;
    const float uvScale = (m_ropeUVScale > 0.0f) ? m_ropeUVScale : 1.0f;
    const float trailLength = static_cast<float> (totalSubSegments) / uvScale + 1.0f;
    const float usableLength = trailLength - 1.0f;

    // UV smoothing: distribute UV proportional to arc length instead of uniform index.
    // Per wiki: only when all particle lifetimes match and scrolling is disabled.
    const bool useSmoothing = m_ropeUVSmoothing && m_uniformLifetimes && !m_ropeUVScrolling;
    std::vector<float> cumulativeArcLength;
    float totalArcLength = 0.0f;

    if (useSmoothing) {
	cumulativeArcLength.resize (totalPoints, 0.0f);
	for (uint32_t i = 1; i < totalPoints; i++) {
	    totalArcLength += glm::distance (splinePositions[i], splinePositions[i - 1]);
	    cumulativeArcLength[i] = totalArcLength;
	}
    }

    // UV scrolling: shift UV along the rope over time (1 UV cycle per second)
    float scrollOffset = 0.0f;
    if (m_ropeUVScrolling && usableLength > 0.0f) {
	scrollOffset = std::fmod (static_cast<float> (this->getScene ().getTime ()), 10000.0f) * usableLength;
    }

    for (uint32_t s = 0; s < totalSubSegments; s++) {
	const glm::vec3& posStart = splinePositions[s];
	const glm::vec3& posEnd = splinePositions[s + 1];
	float sizeStart = splineSizes[s];
	float sizeEnd = splineSizes[s + 1];
	const glm::vec4& colorStart = splineColors[s];
	const glm::vec4& colorEnd = splineColors[s + 1];

	// Neighboring points for shader tangent computation (CP0/CP1)
	const glm::vec3& posPrev = (s > 0) ? splinePositions[s - 1] : posStart;
	const glm::vec3& posAfter = (s + 2 < totalPoints) ? splinePositions[s + 2] : posEnd;

	// Compute trailPosition for UV mapping
	float trailPosition;
	if (useSmoothing && totalArcLength > 0.0f) {
	    // Arc-length parameterization: map cumulative distance to sub-segment space
	    trailPosition = cumulativeArcLength[s] / totalArcLength * static_cast<float> (totalSubSegments);
	} else {
	    trailPosition = static_cast<float> (s);
	}
	trailPosition += scrollOffset;

	appendRopeQuad (
	    posPrev, posStart, posEnd, posAfter, sizeStart, sizeEnd, colorStart, colorEnd, trailLength, trailPosition
	);
    }
}

void CParticle::appendRopeQuad (
    const glm::vec3& posPrev, const glm::vec3& posStart, const glm::vec3& posEnd, const glm::vec3& posAfter,
    float sizeStart, float sizeEnd, const glm::vec4& colorStart, const glm::vec4& colorEnd, float trailLength,
    float trailPosition, float end
) {
    size_t vertexIndex = m_activeQuadCount * verticesPerQuad;
    const auto required = (vertexIndex + verticesPerQuad) * ROPE_FLOATS_PER_VERTEX;
    if (m_vertices.size () < required) {
	m_vertices.resize (required);
    }
    auto addRopeVertex = [&] (float uvX, float uvY) {
	const size_t base = vertexIndex * ROPE_FLOATS_PER_VERTEX;

	// a_PositionVec4: startPos.xyz, sizeStart
	m_vertices[base + 0] = posStart.x;
	m_vertices[base + 1] = posStart.y;
	m_vertices[base + 2] = posStart.z;
	m_vertices[base + 3] = sizeStart;

	// a_TexCoordVec4: endPos.xyz, trailLength
	m_vertices[base + 4] = posEnd.x;
	m_vertices[base + 5] = posEnd.y;
	m_vertices[base + 6] = posEnd.z;
	m_vertices[base + 7] = trailLength;

	// a_TexCoordVec4C1: CP0.xyz (neighbor before start), trailPosition
	m_vertices[base + 8] = posPrev.x;
	m_vertices[base + 9] = posPrev.y;
	m_vertices[base + 10] = posPrev.z;
	m_vertices[base + 11] = trailPosition;

	// a_TexCoordVec4C2: CP1.xyz (neighbor after end), sizeEnd
	m_vertices[base + 12] = posAfter.x;
	m_vertices[base + 13] = posAfter.y;
	m_vertices[base + 14] = posAfter.z;
	m_vertices[base + 15] = sizeEnd;

	// a_TexCoordVec4C3: colorEnd.rgba
	m_vertices[base + 16] = colorEnd.r;
	m_vertices[base + 17] = colorEnd.g;
	m_vertices[base + 18] = colorEnd.b;
	m_vertices[base + 19] = colorEnd.a;

	// a_TexCoordC4: uvs.xy
	m_vertices[base + 20] = uvX;
	m_vertices[base + 21] = uvY;

	// a_Color: colorStart.rgba
	m_vertices[base + 22] = colorStart.r;
	m_vertices[base + 23] = colorStart.g;
	m_vertices[base + 24] = colorStart.b;
	m_vertices[base + 25] = colorStart.a;

	vertexIndex++;
    };

    // Quad: 4 vertices (left/right at start/end of segment)
    addRopeVertex (0.0f, 0.0f); // left at start
    addRopeVertex (1.0f, 0.0f); // right at start
    addRopeVertex (1.0f, end); // right at end
    addRopeVertex (0.0f, end); // left at end
    ++m_activeQuadCount;
}

void CParticle::renderRope () {
    if (!m_pass || (!m_ropeSegments && m_particleCount < 2)) {
	return;
    }
    m_activeQuadCount = 0;
    if (m_ropeSegments) {
	buildTrails ();
    } else {
	buildRope ();
    }
    if (!m_activeQuadCount) {
	return;
    }
    const auto vertexIndex = m_activeQuadCount * verticesPerQuad;

#if !NDEBUG
    std::string str = "Rope particles ";
    str += this->getParticle ().name + " (" + std::to_string (this->getId ()) + ", " + this->getParticle ().particleFile
	+ ")";
    glPushDebugGroup (GL_DEBUG_SOURCE_APPLICATION, 0, -1, str.c_str ());
#endif

    // Upload the current vertices.
    glBindBuffer (GL_ARRAY_BUFFER, m_vbo);
    glBufferData (
	GL_ARRAY_BUFFER, static_cast<GLsizeiptr> (vertexIndex * ROPE_FLOATS_PER_VERTEX * sizeof (float)),
	m_vertices.data (), GL_DYNAMIC_DRAW
    );

    // Update matrices and uniform data
    updateMatrices ();

    // For REFRACT: blit current scene content into the copy FBO before rendering
    if (m_hasRefract && m_refractFBO) {
	auto sceneFBO = getScene ().getFBO ();
	GLint w = static_cast<GLint> (sceneFBO->getRealWidth ());
	GLint h = static_cast<GLint> (sceneFBO->getRealHeight ());
	glBindFramebuffer (GL_READ_FRAMEBUFFER, sceneFBO->getFramebuffer ());
	glBindFramebuffer (GL_DRAW_FRAMEBUFFER, m_refractFBO->getFramebuffer ());
	glBlitFramebuffer (0, 0, w, h, 0, 0, w, h, GL_COLOR_BUFFER_BIT, GL_NEAREST);
    }

    glEnable (GL_DEPTH_CLAMP);
    m_pass->render ();
    glDisable (GL_DEPTH_CLAMP);

#if !NDEBUG
    glPopDebugGroup ();
#endif
}

void CParticle::releaseRenderTargets () const {
    CRenderable::releaseRenderTargets ();
    if (m_passFBOProvider) {
	m_passFBOProvider->releaseAllocations ();
    }
}
