#include "WallpaperEngine/Render/Objects/CImage.h"
#include "WallpaperEngine/Render/Objects/CParticle.h"
#include "WallpaperEngine/Render/Objects/CSound.h"
#include "WallpaperEngine/Render/Objects/CText.h"
#include "WallpaperEngine/Render/Planning/BloomPlan.h"
#include "WallpaperEngine/Render/Planning/BorrowedPrograms.h"
#include "WallpaperEngine/Render/Planning/ScenePlan.h"

#include "WallpaperEngine/Render/WallpaperState.h"

#include "CScene.h"
#include "WallpaperEngine/Logging/Log.h"

#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Scripting/ScriptableObject.h"

#include <algorithm>
#include <ranges>
#include <stdexcept>
#include <utility>

using namespace WallpaperEngine;
using namespace WallpaperEngine::Render;
using namespace WallpaperEngine::Data::Model;
using WallpaperEngine::Data::Utils::ScopeGuard;
using namespace WallpaperEngine::Render::Wallpapers;

namespace {
Evaluation::ObjectKind evaluationKind (const Object& object) {
    using Kind = Evaluation::ObjectKind;
    if (object.is<Image> ()) {
	return Kind::Image;
    }
    if (object.is<Sound> ()) {
	return Kind::Sound;
    }
    if (object.is<Particle> ()) {
	return Kind::Particle;
    }
    if (object.is<Text> ()) {
	return Kind::Text;
    }
    return Kind::Base;
}

bool matchesKind (Evaluation::ObjectKind authored, Evaluation::ObjectKind native) {
    using Kind = Evaluation::ObjectKind;
    // The native parser represents Light and Shape as ordinary group objects.
    return authored == native || (native == Kind::Base && (authored == Kind::Light || authored == Kind::Shape));
}

Evaluation::InputObject
snapshotObject (const Object& object, Evaluation::ObjectKind kind, const CScene& scene, const ScriptEngine& script) {
    Evaluation::InputObject input {
	.origin = object.origin->value->getVec3 (),
	.layers = {},
    };
    const auto pausedClock = [&script] (const UserSetting& setting) {
	return setting.timelineEvents
		&& (setting.timelineEvents->startPaused || !setting.timelineEvents->parentKey.empty ())
	    ? script.timelineElapsed (*setting.timelineEvents)
	    : std::nullopt;
    };
    const auto* scale = object.groupScale.get ();
    const auto* angles = object.groupAngles.get ();
    const auto* visible = object.groupVisible.get ();
    const UserSetting* alpha = nullptr;
    input.originTimelineTime = pausedClock (*object.origin);
    input.scriptWroteOrigin = object.origin->value->wasWrittenByScript ();
    using Kind = Evaluation::ObjectKind;
    // setEvaluator checks the layout kind against this authored object.
    if (kind == Kind::Image) {
	const auto& image = static_cast<const Image&> (object);
	scale = image.scale.get ();
	angles = image.angles.get ();
	visible = image.visible.get ();
	alpha = image.alpha.get ();
	const auto* consumer = image.animationLayers.empty () ? nullptr : scene.getObject (object.id);
	const auto* renderedImage = dynamic_cast<const Objects::CImage*> (consumer);
	input.layers.reserve (image.animationLayers.size ());
	for (const auto& layer : image.animationLayers) {
	    const auto clipId = static_cast<uint32_t> (layer->animation->value->getInt ());
	    input.layers.push_back (
		{
		    .animationId = clipId,
		    .rate = layer->rate->value->getFloat (),
		    .blend = layer->blend->value->getFloat (),
		    .visible = layer->visible->value->getBool (),
		    .clipTime
		    = renderedImage ? renderedImage->puppetClipTime (input.layers.size (), clipId) : std::nullopt,
		}
	    );
	}
    } else if (kind == Kind::Text) {
	const auto& text = static_cast<const Text&> (object);
	scale = text.scale.get ();
	angles = nullptr;
	visible = text.visible.get ();
	alpha = text.alpha.get ();
    } else if (kind == Kind::Particle) {
	const auto& particle = static_cast<const Particle&> (object);
	scale = particle.scale.get ();
	angles = particle.angles.get ();
	visible = particle.visible.get ();
    }
    input.scale = scale->value->getVec3 ();
    input.angles = angles ? angles->value->getVec3 () : glm::vec3 (0.0f);
    input.visible = visible->value->getBool ();
    input.scaleTimelineTime = pausedClock (*scale);
    input.scriptWroteScale = scale->value->wasWrittenByScript ();
    input.visibilityTimelineTime = pausedClock (*visible);
    input.scriptWroteVisible = visible->value->wasWrittenByScript ();
    if (alpha) {
	input.alpha = alpha->value->getFloat ();
	input.alphaTimelineTime = pausedClock (*alpha);
	input.scriptWroteAlpha = alpha->value->wasWrittenByScript ();
    }
    if (const auto* zoom = object.cameraZoom.get ()) {
	input.zoom = zoom->value->getFloat ();
	input.zoomTimelineTime = pausedClock (*zoom);
	input.scriptWroteZoom = zoom->value->wasWrittenByScript ();
    }
    if (angles) {
	input.anglesTimelineTime = pausedClock (*angles);
	input.scriptWroteAngles = angles->value->wasWrittenByScript ();
    }
    return input;
}

} // namespace

CScene::CScene (
    const Wallpaper& wallpaper, RenderContext& context, AudioContext& audioContext,
    const WallpaperState::TextureUVsScaling& scalingMode, const uint32_t& clampMode,
    Planning::BorrowedPrograms* programs
) :
    CWallpaper (
	wallpaper, context, audioContext, scalingMode, clampMode, programs ? programs->take ("wallpaper/blit") : GL_NONE
    ),
    m_programs (programs) {
    if (m_programs) {
	m_programs->plan ().checkScriptCompatibility ();
    }
    // caller should check this, if not a std::bad_cast is good to throw
    auto scene = wallpaper.as<Scene> ();

    // setup scripting engine
    this->m_scriptEngine = std::make_unique<Scripting::ScriptEngine> (*this, context.getMediaSource ());
    // setup the scene camera
    this->m_camera = std::make_unique<Camera> (*this, scene->camera);

    float width = scene->camera.projection.width;
    float height = scene->camera.projection.height;

    // detect size if the orthogonal project is auto
    if (scene->camera.projection.isAuto) {
	glm::vec2 maxExtent = { 0.0f, 0.0f };

	for (const auto& object : scene->objects) {
	    if (!object->is<Image> ()) {
		continue;
	    }

	    const auto* image = object->as<Image> ();
	    if (!image->origin || !image->origin->value) {
		continue;
	    }

	    const glm::vec3 origin = image->origin->value->getVec3 ();
	    const glm::vec2 halfSize = image->size / 2.0f;

	    maxExtent.x = glm::max (maxExtent.x, glm::abs (origin.x) + halfSize.x);
	    maxExtent.y = glm::max (maxExtent.y, glm::abs (origin.y) + halfSize.y);
	}

	if (maxExtent.x > 0.0f && maxExtent.y > 0.0f) {
	    width = maxExtent.x * 2.0f;
	    height = maxExtent.y * 2.0f;
	} else {
	    width = this->getContext ().getFrame ().outputSize.x;
	    height = this->getContext ().getFrame ().outputSize.y;
	    sLog.debug ("Auto projection: falling back to screen resolution ", width, "x", height);
	}
    }

    this->m_parallaxDisplacement = { 0, 0 };

    const bool hasDirectMesh = std::ranges::any_of (scene->objects, [] (const auto& object) {
	return object->template is<Image> () && object->template as<Image> ()->model->directMesh;
    });
    this->m_camera->setOrthogonalProjection (width, height, hasDirectMesh);

    // setup framebuffers here as they're required for the scene setup
    this->setupFramebuffers ();
    if (hasDirectMesh) {
	this->getFBO ()->attachDepthBuffer ();
    }

    const uint32_t sceneWidth = this->m_camera->getWidth ();
    const uint32_t sceneHeight = this->m_camera->getHeight ();

    this->_rt_shadowAtlas = this->create (
	"_rt_shadowAtlas", TextureFormat_ARGB8888, TextureFlags_ClampUVs, 1.0, { sceneWidth, sceneHeight },
	{ sceneWidth, sceneHeight }, true
    );
    this->alias ("_alias_lightCookie", "_rt_shadowAtlas");

    ScopeGuard rollback ([this] { this->clearObjects (); });
    const auto* order = m_programs ? m_programs->plan ().objectOrder () : nullptr;
    if (order) {
	this->buildImportedObjects (*order);
    } else {
	for (const auto& object : scene->objects) {
	    this->createObject (*object);
	}
	for (const auto& object : scene->objects) {
	    this->addObjectToRenderOrder (*object);
	}
    }

    // create extra framebuffers for the bloom effect
    this->_rt_4FrameBuffer = this->create (
	"_rt_4FrameBuffer", TextureFormat_ARGB8888, TextureFlags_ClampUVs, 1.0, { sceneWidth / 4, sceneHeight / 4 },
	{ sceneWidth / 4, sceneHeight / 4 }, true
    );
    this->_rt_8FrameBuffer = this->create (
	"_rt_8FrameBuffer", TextureFormat_ARGB8888, TextureFlags_ClampUVs, 1.0, { sceneWidth / 8, sceneHeight / 8 },
	{ sceneWidth / 8, sceneHeight / 8 }, true
    );
    this->_rt_Bloom = this->create (
	"_rt_Bloom", TextureFormat_ARGB8888, TextureFlags_ClampUVs, 1.0, { sceneWidth / 8, sceneHeight / 8 },
	{ sceneWidth / 8, sceneHeight / 8 }, true
    );

    //
    // Had to get a little creative with the effects to achieve the same bloom effect without any custom code
    // this custom image loads some effect files from the virtual container to achieve the same bloom effect
    // this approach requires of two extra draw calls due to the way the effect works in official WPE
    // (it renders directly to the screen, whereas here we never do that from a scene)
    //

    // create image for bloom passes
    const Object* bloom = nullptr;
    if (m_programs) {
	bloom = m_programs->plan ().bloomForSize (sceneWidth, sceneHeight);
    } else if (scene->camera.bloom.enabled->value->getBool ()) {
	this->m_bloomObjectData = Planning::bloomObject (*scene, sceneWidth, sceneHeight);
	bloom = this->m_bloomObjectData.get ();
    }
    if (bloom) {
	this->m_bloomObject = this->createObject (*bloom);
	if (this->m_bloomObject) {
	    this->m_objectsByRenderOrder.push_back (this->m_bloomObject);
	}
    }
    if (m_programs) {
	m_programs->validateConsumed ();
    }
    for (auto* object : this->m_objectsByRenderOrder) {
	if (auto* image = dynamic_cast<Objects::CImage*> (object); image && image->hasPuppetClock ()) {
	    this->m_puppetClockImages.push_back (image);
	}
    }
    rollback.cancel ();
}

CScene::~CScene () { this->clearObjects (); }

void CScene::clearObjects () {
    // SceneScript destroy hooks can query the scene while layer objects are released.
    this->m_puppetClockImages.clear ();
    this->m_objectsByRenderOrder.clear ();
    auto objects = std::move (this->m_objects);
}

void CScene::buildImportedObjects (const Evaluation::ImportedObjectOrder& order) {
    const auto& authored = getScene ().objects;
    const bool separateOrder = !order.render.empty ();
    std::vector<CObject*> created (authored.size ());
    for (const auto slot : order.creation) {
	auto object = dispatchObjectType (*authored[slot], separateOrder);
	if (object && (separateOrder || setupObject (*object))) {
	    created[slot] = object.get ();
	    m_objects.emplace (object->getId (), std::move (object));
	}
    }
    if (separateOrder) {
	// Images resolve their primary textures and register FBOs in dependency
	// order, once every parent transform is available.
	for (const auto slot : order.render) {
	    auto* object = created[slot];
	    if (object && object->is<Objects::CImage> ()) {
		object->as<Objects::CImage> ()->prepareResources ();
	    }
	}
	for (const auto slot : order.creation) {
	    auto* object = created[slot];
	    if (object && !setupObject (*object)) {
		created[slot] = nullptr;
		m_objects.erase (object->getId ());
	    }
	}
	if (std::ranges::all_of (created, [] (const auto* object) { return object != nullptr; })) {
	    for (const auto slot : order.render) {
		m_objectsByRenderOrder.push_back (created[slot]);
	    }
	    return;
	}
    }

    // Skip unconstructed layers and their outgoing dependencies just as the
    // legacy walk does when a Particle is disabled or lacks a material.
    struct Cursor {
	uint32_t slot;
	size_t next;
    };
    std::vector<Cursor> stack;
    stack.reserve (created.size ());
    std::vector<bool> visited (created.size ());
    const auto visit = [&] (uint32_t slot) {
	if (created[slot] && !visited[slot]) {
	    visited[slot] = true;
	    stack.push_back ({ slot, 0 });
	}
    };
    for (uint32_t slot = 0; slot < created.size (); ++slot) {
	visit (slot);
	while (!stack.empty ()) {
	    auto& cursor = stack.back ();
	    const auto& edges = order.dependencies[cursor.slot];
	    if (cursor.next < edges.size ()) {
		visit (edges[cursor.next++]);
	    } else {
		m_objectsByRenderOrder.push_back (created[cursor.slot]);
		stack.pop_back ();
	    }
	}
    }
}

Render::CObject* CScene::createObject (const Object& object) {
    if (const auto current = this->m_objects.find (object.id); current != this->m_objects.end ()) {
	return current->second.get ();
    }

    if (!this->m_creatingObjects.insert (object.id).second) {
	sLog.exception ("Circular scene dependency at object ", object.id);
    }
    ScopeGuard clearCreating ([this, id = object.id] { this->m_creatingObjects.erase (id); });

    // check dependencies too!
    for (const auto& cur : object.dependencies) {
	// self-dependency is a possibility...
	if (cur == object.id) {
	    continue;
	}

	const auto dep
	    = std::ranges::find_if (this->getScene ().objects, [&cur] (const auto& o) { return o->id == cur; });

	if (dep != this->getScene ().objects.end ()) {
	    this->createObject (**dep);
	}
    }

    // check if the item has any parent and also create it first
    if (object.parent.has_value ()) {
	int parentId = object.parent.value ();

	const auto dep = std::ranges::find_if (this->getScene ().objects, [&parentId] (const auto& o) {
	    return o->id == parentId;
	});

	if (dep == this->getScene ().objects.end ()) {
	    sLog.exception ("Cannot find parent ", parentId, " for object ", object.id);
	}

	this->createObject (**dep);
    }

    auto renderObject = this->dispatchObjectType (object);
    if (renderObject && !setupObject (*renderObject)) {
	return nullptr;
    }
    auto* result = renderObject.get ();
    if (result != nullptr) {
	this->m_objects.emplace (result->getId (), std::move (renderObject));
    }
    return result;
}

std::unique_ptr<Render::CObject> CScene::dispatchObjectType (const Object& object, bool deferResources) {
    std::unique_ptr<Render::CObject> renderObject;

    if (object.is<Image> ()) {
	auto plan = m_programs ? std::make_optional (m_programs->plan ().takeImage (object.id)) : std::nullopt;
	renderObject
	    = std::make_unique<Objects::CImage> (*this, *object.as<Image> (), std::move (plan), deferResources);
    } else if (object.is<Sound> ()) {
	renderObject = std::make_unique<Objects::CSound> (*this, *object.as<Sound> ());
    } else if (object.is<Text> ()) {
	renderObject = std::make_unique<Objects::CText> (*this, *object.as<Text> ());
    } else if (object.is<Particle> ()) {
	const auto& particleData = *object.as<Particle> ();

	if (this->getContext ().getSettings ().disableParticles && !m_programs) {
	    sLog.debug ("Ignoring particle system (disabled in settings): ", particleData.name);
	    return nullptr;
	}

	if (particleData.material == nullptr || particleData.material->material == nullptr) {
	    sLog.error ("Ignoring particle system without a material: ", particleData.name);
	    return nullptr;
	}

	renderObject = std::make_unique<Objects::CParticle> (*this, particleData);
    } else {
	renderObject = std::make_unique<Scripting::ScriptableObject> (*this, object);
    }

    return renderObject;
}

bool CScene::setupObject (Render::CObject& object) {
    try {
	object.setup ();
    } catch (const std::exception& e) {
	if (m_programs || this->getContext ().getSettings ().failOnObjectSetupError) {
	    throw;
	}
	sLog.error ("Failed to setup object ", object.getId (), ": ", e.what ());
	return false;
    }

    return true;
}

void CScene::addObjectToRenderOrder (const Object& object) {
    const auto obj = this->m_objects.find (object.id);

    // ignores not created objects like particle systems
    if (obj == this->m_objects.end ()) {
	return;
    }

    // take into account any dependency first
    for (const auto& dep : object.dependencies) {
	// self-dependency is possible
	if (dep == object.id) {
	    continue;
	}

	// add the dependency to the list if it's created
	auto depIt = std::ranges::find_if (this->getScene ().objects, [&dep] (const auto& o) { return o->id == dep; });

	if (depIt != this->getScene ().objects.end ()) {
	    this->addObjectToRenderOrder (**depIt);
	} else {
	    sLog.error ("Cannot find dependency ", dep, " for object ", object.id);
	}
    }

    // ensure we're added only once to the render list
    const auto renderIt = std::ranges::find_if (this->m_objectsByRenderOrder, [&object] (const auto& o) {
	return o->getId () == object.id;
    });

    if (renderIt == this->m_objectsByRenderOrder.end ()) {
	this->m_objectsByRenderOrder.emplace_back (obj->second.get ());
    }
}

ScriptEngine& CScene::getScriptEngine () const { return *this->m_scriptEngine; }

std::vector<Evaluation::CrossedPuppetEvent> CScene::collectPuppetEvents () {
    std::vector<Evaluation::CrossedPuppetEvent> events;
    for (auto* image : this->m_puppetClockImages) {
	image->collectPuppetEvents (events, 4096);
    }
    return events;
}
Camera& CScene::getCamera () const { return *this->m_camera; }

void CScene::setEvaluator (Evaluation::AssetLayout layout, EvaluateFrame evaluate) {
    if (m_renderAttempted || m_evaluator || !evaluate) {
	throw std::runtime_error ("external evaluator must be installed once before rendering");
    }
    const auto& objects = this->getScene ().objects;
    if (layout.objects ().size () != objects.size ()) {
	throw std::runtime_error ("external evaluator object count mismatch");
    }
    const auto outputBytes = Evaluation::frameEncodedSize (layout);
    std::map<const Object*, size_t> slots;
    std::set<int> ids;
    for (size_t slot = 0; slot < objects.size (); ++slot) {
	const auto& object = *objects[slot];
	const auto& descriptor = layout.objects ()[slot];
	if (!ids.insert (object.id).second) {
	    throw std::runtime_error ("external evaluator requires unique native object IDs");
	}
	if (object.id != descriptor.id || object.parent != descriptor.parent
	    || !matchesKind (descriptor.kind, evaluationKind (object))) {
	    throw std::runtime_error ("external evaluator object roster mismatch at slot " + std::to_string (slot));
	}
	const auto* consumer = this->getObject (object.id);
	const bool directMesh = object.is<Image> () && object.as<Image> ()->model->directMesh;
	if (descriptor.directMesh != directMesh) {
	    throw std::runtime_error ("external evaluator direct Model layout mismatch");
	}
	if (object.is<Image> ()) {
	    if (!consumer || &consumer->getObject () != &object || !consumer->is<Objects::CImage> ()
		|| !consumer->as<Objects::CImage> ()->acceptsEvaluation ()) {
		throw std::runtime_error ("external evaluator requires a prepared Image consumer");
	    }
	    const auto* image = object.as<Image> ();
	    if (!std::ranges::equal (
		    descriptor.layerAdditive, image->animationLayers, {}, std::identity {},
		    [] (const auto& layer) { return layer->additive; }
		)) {
		throw std::runtime_error ("external evaluator animation layer layout mismatch");
	    }
	    const auto& puppet = consumer->as<Objects::CImage> ()->getPuppet ();
	    const auto& filename = image->model->puppet;
	    const bool expectsPuppet = descriptor.puppet.has_value ();
	    const bool hasMesh = !puppet.mesh.vertices.empty ();
	    if (filename.has_value () != expectsPuppet || hasMesh != expectsPuppet) {
		throw std::runtime_error ("external evaluator puppet presence mismatch");
	    }
	    if (descriptor.puppet) {
		if (puppet.mesh.vertices.size () != descriptor.puppet->vertexCount) {
		    throw std::runtime_error ("external evaluator puppet vertex count mismatch");
		}
		if (puppet.sourceDigest != descriptor.puppet->mdlSha256) {
		    throw std::runtime_error ("external evaluator puppet hash mismatch");
		}
	    }
	} else if (object.is<Text> ()) {
	    if (!consumer || &consumer->getObject () != &object || !consumer->is<Objects::CText> ()
		|| !consumer->as<Objects::CText> ()->acceptsEvaluation ()) {
		throw std::runtime_error ("external evaluator requires a prepared Text consumer");
	    }
	}
	slots.emplace (&object, slot);
    }
    m_evaluator.emplace (
	Evaluator { std::move (layout), std::move (evaluate), std::move (slots), outputBytes, {}, {} }
    );
}

void CScene::setParticleEvaluator (ParticleEvaluator evaluator) {
    if (m_renderAttempted || m_particleEvaluator || !evaluator.evaluate || !evaluator.step || !evaluator.events
	|| !evaluator.follow) {
	throw std::runtime_error ("external Particle evaluator must be installed once before rendering");
    }
    m_particleEvaluator = std::move (evaluator);
}

const Evaluation::FrameObject* CScene::evaluatedObject (const Object& object) const {
    if (!m_evaluator) {
	return nullptr;
    }
    const auto& evaluator = *m_evaluator;
    const auto found = evaluator.slots.find (&object);
    if (found == evaluator.slots.end ()) {
	return nullptr;
    }
    const auto frame = this->getContext ().getFrame ().number;
    const Evaluation::FrameKey key { evaluator.layout.identity (), frame, 0 };
    if (!evaluator.frame || evaluator.frame->key != key) {
	throw std::runtime_error ("external evaluator frame unavailable for authored object");
    }
    return &evaluator.frame->objects[found->second];
}

void CScene::evaluateFrame (uint64_t frame) {
    auto& evaluator = *m_evaluator;
    const auto& authored = this->getScene ().objects;
    const auto& layout = evaluator.layout.objects ();
    const auto& script = this->getScriptEngine ();
    std::vector<Evaluation::InputObject> objects;
    objects.reserve (layout.size ());
    for (size_t slot = 0; slot < layout.size (); ++slot) {
	objects.push_back (snapshotObject (*authored[slot], layout[slot].kind, *this, script));
    }
    const Evaluation::FrameKey key { evaluator.layout.identity (), frame, 0 };
    const auto input = Evaluation::encodeInputSnapshot (evaluator.layout, key, this->getTime (), objects);
    const auto output = evaluator.evaluate (input, evaluator.outputBytes);
    auto result = Evaluation::decodeFrame (output, evaluator.layout, key);
    m_camera->setLayerProjection (
	result.cameraZoom, result.cameraOrigin, result.cameraOrientation, result.cameraSelected
    );
    evaluator.frame = std::move (result);
}

void CScene::renderFrame (const glm::ivec4& viewport) {
    m_renderAttempted = true;
    const auto frame = this->getContext ().getFrame ().number;
    if (m_evaluator) {
	if (m_evaluator->attempted == frame) {
	    throw std::runtime_error ("external evaluator frame already attempted");
	}
	m_evaluator->attempted = frame;
	m_evaluator->frame.reset ();
    }
    ScopeGuard discardFailedEvaluation ([this] {
	if (m_evaluator) {
	    m_evaluator->frame.reset ();
	}
    });
    // ensure the virtual mouse position is up to date
    this->updateMouse (viewport);

    // update the parallax position if required
    if (this->getScene ().camera.parallax.enabled->value->getBool ()
	&& !this->getContext ().getSettings ().disableParallax) {
	const float influence = this->getScene ().camera.parallax.mouseInfluence->value->getFloat ();
	const float amount = this->getScene ().camera.parallax.amount->value->getFloat ();
	const float delay = glm::clamp (
	    this->getScene ().camera.parallax.delay->value->getFloat () * this->getDeltaTime (), 0.0f, 1.0f
	);

	const auto pointer = this->getContext ().getFrame ().mouse.position;
	const glm::vec2 centeredMouse
	    = pointer.x < 0.0f && pointer.y < 0.0f ? glm::vec2 (0.0f) : this->m_mousePosition - glm::vec2 (0.5f);
	this->m_parallaxDisplacement
	    = glm::mix (this->m_parallaxDisplacement, (centeredMouse * amount) * influence, delay);
    } else {
	this->m_parallaxDisplacement = glm::vec2 (0.0f);
    }

    // run a tick in the javascript logic
    this->getScriptEngine ().tick ();
    if (m_evaluator) {
	this->evaluateFrame (frame);
    } else {
	m_camera->setLayerProjection (1.0f);
    }

    // update main textures for images
    for (const auto& cur : this->m_objectsByRenderOrder) {
	if (!cur->is<Objects::CImage> ()) {
	    continue;
	}

	const Objects::CImage* image = cur->as<Objects::CImage> ();

#if !NDEBUG
	const std::string message = "Updating texture " + image->getImage ().model->filename;

	glPushDebugGroup (GL_DEBUG_SOURCE_APPLICATION, 0, -1, message.c_str ());
#endif

	image->getTexture ()->update ();

#if !NDEBUG
	glPopDebugGroup ();
#endif
    }

    // bind the vertex array
    glBindVertexArray (this->m_vaoBuffer);
    // use the scene's framebuffer by default
    glBindFramebuffer (GL_FRAMEBUFFER, this->getWallpaperFramebuffer ());
    // ensure we render over the whole framebuffer
    glViewport (0, 0, this->m_sceneFBO->getRealWidth (), this->m_sceneFBO->getRealHeight ());

    const auto clearColor = this->getScene ().colors.clear->value->getVec3 ();
    glClearColor (clearColor.r, clearColor.g, clearColor.b, 1.0f);
    if (this->getFBO ()->getDepthbuffer () != GL_NONE) {
	glDepthMask (GL_TRUE);
    }
    glClear (GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);

    for (const auto& cur : this->m_objectsByRenderOrder) {
	const auto& debug = this->getContext ().getSettings ().debug;
	if (debug.objectFilter.has_value () && cur->getId () != debug.objectFilter.value ()) {
	    continue;
	}
	if (std::ranges::find (debug.skipObjects, cur->getId ()) != debug.skipObjects.end ()) {
	    continue;
	}

	cur->render ();
    }
    discardFailedEvaluation.cancel ();
}

void CScene::updateMouse (const glm::ivec4& viewport) {
    // update virtual mouse position first
    const glm::dvec2 position = this->getContext ().getFrame ().mouse.position;

    // rollover the position to the last
    this->m_mousePositionLast = this->m_mousePosition;

    // calculate the current position of the mouse in viewport space [0, 1]
    double mouseX = glm::clamp ((position.x - viewport.x) / viewport.z, 0.0, 1.0);
    // Normalize Y coordinate (OpenGL convention: 0=bottom, 1=top)
    // Particle code expects this convention: 0=bottom results in negative Y (down), 1=top results in positive Y (up)
    double normalizedMouseY = glm::clamp ((position.y - viewport.y) / viewport.w, 0.0, 1.0);

    // Account for UV cropping when using fill/fit scaling modes
    // The scene may be rendered larger than viewport and cropped via UVs
    const auto uvs = this->getState ().getTextureUVs ();

    // Map mouse position from viewport space to scene UV space
    // UVs define what portion of the scene texture is visible
    this->m_mousePositionNormalized.x = uvs.ustart + mouseX * (uvs.uend - uvs.ustart);
    this->m_mousePositionNormalized.y = uvs.vstart + normalizedMouseY * (uvs.vend - uvs.vstart);

    m_cursorViewport = viewport;

    // Invert previous normalization of Y to match what the shader expects
    double mouseY = 1.0 - normalizedMouseY;

    this->m_mousePosition.x = this->m_mousePositionNormalized.x;
    this->m_mousePosition.y = uvs.vstart + mouseY * (uvs.vend - uvs.vstart);
}

void CScene::setCursorSamples (std::span<const lwe_scene_pointer_sample> samples) {
    m_cursorSamples.assign (samples.begin (), samples.end ());
}

std::vector<lwe_scene_pointer_sample> CScene::takeCursorSamples () { return std::exchange (m_cursorSamples, {}); }

std::optional<glm::vec3> CScene::cursorWorldPosition (glm::dvec2 position) const {
    const auto& viewport = m_cursorViewport;
    const glm::dvec2 pixel = position - glm::dvec2 (viewport.x, viewport.y);
    if (!m_camera->isOrthogonal () || viewport.z <= 0 || viewport.w <= 0 || pixel.x < 0 || pixel.x >= viewport.z
	|| pixel.y < 0 || pixel.y > viewport.w) {
	return std::nullopt;
    }
    const auto uvs = getState ().getTextureUVs ();
    // Match the final blit. The bottom edge of the output samples vend.
    const glm::vec2 uv { glm::mix (uvs.ustart, uvs.uend, static_cast<float> (pixel.x / viewport.z)),
			 glm::mix (uvs.vend, uvs.vstart, static_cast<float> (pixel.y / viewport.w)) };
    if (uv.x < 0 || uv.x > 1 || uv.y < 0 || uv.y > 1) {
	return std::nullopt;
    }
    const auto inverse = glm::inverse (m_camera->getProjection () * m_camera->getLookAt ());
    const auto ndc = uv * 2.0f - glm::vec2 (1.0f);
    const auto near = inverse * glm::vec4 (ndc, -1.0f, 1.0f);
    const auto far = inverse * glm::vec4 (ndc, 1.0f, 1.0f);
    const auto start = glm::vec3 (near) / near.w;
    const auto ray = glm::vec3 (far) / far.w - start;
    if (ray.z == 0.0f) {
	return std::nullopt;
    }
    const auto point = start - (start.z / ray.z) * ray;
    if (!std::isfinite (point.x) || !std::isfinite (point.y)) {
	return std::nullopt;
    }
    return glm::vec3 { point.x + getWidth () / 2.0f, getHeight () / 2.0f - point.y, 0.0f };
}

const Scene& CScene::getScene () const { return *this->getWallpaperData ().as<Scene> (); }

int CScene::getWidth () const { return this->m_camera->getWidth (); }

int CScene::getHeight () const { return this->m_camera->getHeight (); }

float CScene::getTime () const { return this->getContext ().getFrame ().time; }

float CScene::getDeltaTime () const { return this->getContext ().getFrame ().deltaTime; }

float CScene::getFps () const {
    const float dt = this->getDeltaTime ();
    if (dt <= 1e-6f) {
	return 60.0f;
    }
    return 1.0f / dt;
}

const glm::vec2* CScene::getMousePosition () const { return &this->m_mousePosition; }

const glm::vec2* CScene::getMousePositionLast () const { return &this->m_mousePositionLast; }

const glm::vec2* CScene::getMousePositionNormalized () const { return &this->m_mousePositionNormalized; }

const glm::vec2* CScene::getParallaxDisplacement () const { return &this->m_parallaxDisplacement; }

const std::vector<CObject*>& CScene::getObjectsByRenderOrder () const { return this->m_objectsByRenderOrder; }

const CObject* CScene::getObject (int id) const {
    const auto object = this->m_objects.find (id);
    return object == this->m_objects.end () ? nullptr : object->second.get ();
}

std::shared_ptr<CFBO> CScene::refractFramebuffer () {
    auto framebuffer = m_refractFramebuffer.lock ();
    if (!framebuffer) {
	const auto scene = getFBO ();
	framebuffer = std::make_shared<CFBO> (
	    "_rt_FullFrameBuffer", TextureFormat_ARGB8888, TextureFlags_ClampUVs, 1.0f, scene->getRealWidth (),
	    scene->getRealHeight (), scene->getRealWidth (), scene->getRealHeight (), true
	);
	m_refractFramebuffer = framebuffer;
    }
    return framebuffer;
}
