#include "CImage.h"

#include "CRenderable.h"
#include "ImageGeometry.h"
#include "PuppetAnimation.h"

#include <algorithm>
#include <cmath>
#include <cstring>
#include <functional>
#include <iterator>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <utility>

#include <glm/glm.hpp>
#include <glm/gtc/matrix_transform.hpp>
#define GLM_ENABLE_EXPERIMENTAL
#include <glm/gtx/rotate_vector.hpp>
#undef GLM_ENABLE_EXPERIMENTAL

#include "WallpaperEngine/Data/Model/DynamicValue.h"
#include "WallpaperEngine/Data/Model/Material.h"
#include "WallpaperEngine/Data/Model/Object.h"
#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/UserSetting.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Logging/Log.h"
#include "WallpaperEngine/Scripting/ScriptEngine.h"

using namespace WallpaperEngine;
using namespace WallpaperEngine::Render::Objects;
using namespace WallpaperEngine::Render::Objects::Effects;

template <size_t Count>
void CImage::allocateGeometryBuffer (
    GLuint& buffer, const GLfloat (&vertices)[Count], UploadedGeometry<Count>& uploaded
) {
    glGenBuffers (1, &buffer);
    if (buffer == GL_NONE) {
	throw std::runtime_error ("could not create Image geometry buffer");
    }
    glBindBuffer (GL_ARRAY_BUFFER, buffer);
    glBufferData (GL_ARRAY_BUFFER, sizeof (vertices), vertices, GL_STATIC_DRAW);
    GLint allocated = 0;
    glGetBufferParameteriv (GL_ARRAY_BUFFER, GL_BUFFER_SIZE, &allocated);
    if (allocated != static_cast<GLint> (sizeof (vertices))) {
	throw std::runtime_error ("could not allocate Image geometry buffer storage");
    }
    uploaded = { std::to_array (vertices), true };
}

template <size_t Count>
void CImage::uploadChangedGeometry (
    GLuint buffer, const GLfloat (&vertices)[Count], UploadedGeometry<Count>& previous
) {
    if (std::memcmp (previous.vertices.data (), vertices, sizeof (vertices)) != 0) {
	// Replacing the store keeps moving geometry on the ordinary upload path.
	previous = { std::to_array (vertices), false };
	glBindBuffer (GL_ARRAY_BUFFER, buffer);
	glBufferData (GL_ARRAY_BUFFER, sizeof (vertices), vertices, GL_DYNAMIC_DRAW);
	return;
    }
    if (previous.confirmed) {
	return;
    }
    // Verify an unchanged update before relying on it in later frames.
    glBindBuffer (GL_ARRAY_BUFFER, buffer);
    void* mapped
	= glMapBufferRange (GL_ARRAY_BUFFER, 0, sizeof (vertices), GL_MAP_WRITE_BIT | GL_MAP_INVALIDATE_BUFFER_BIT);
    if (!mapped) {
	throw std::runtime_error ("could not map Image geometry buffer");
    }
    std::memcpy (mapped, vertices, sizeof (vertices));
    if (glUnmapBuffer (GL_ARRAY_BUFFER) != GL_TRUE) {
	throw std::runtime_error ("could not unmap Image geometry buffer");
    }
    previous.confirmed = true;
}

CImage::CImage (
    Wallpapers::CScene& scene, const Image& image, std::optional<Planning::ImagePlan> plan, bool deferResources
) :
    CObject (scene, image), CRenderable (scene, image, *image.model->material), ScriptableObject (scene, image, true),
    m_sceneSpacePosition (GL_NONE), m_copySpacePosition (GL_NONE), m_passSpacePosition (GL_NONE),
    m_texcoordCopy (GL_NONE), m_texcoordPass (GL_NONE), m_modelViewProjectionScreen (),
    m_modelViewProjectionPass (glm::mat4 (1.0)), m_modelViewProjectionCopy (), m_modelViewProjectionScreenInverse (),
    m_modelViewProjectionPassInverse (glm::inverse (m_modelViewProjectionPass)), m_modelViewProjectionCopyInverse (),
    m_modelMatrix (), m_viewProjectionMatrix (), m_image (image), m_alignment (image.alignment), m_pos (),
    m_initialized (false) {
    // register any properties in use on this object
    this->registerProperty ("alpha", *image.alpha);
    this->registerProperty ("color", *image.color);
    this->registerProperty ("parallaxDepth", *image.parallaxDepth);

    // Register authored tracks before any module can look them up, including effects with no active passes.
    auto& scripts = scene.getScriptEngine ();
    m_effectVisibility.resize (image.effects.size ());
    for (size_t index = 0; index < image.effects.size (); ++index) {
	const auto& effect = *image.effects[index];
	if (const auto& track = effect.visible->timelineEvents) {
	    const auto timeline
		= scripts.registerTimelineEvents (*track, *this, "effect/" + std::to_string (index) + "/visible");
	    if (track->hasVisibilityKeys && !Planning::usesCompositeTint (effect)) {
		m_effectVisibility[index].timeline = timeline;
	    }
	}
    }

    if (plan) {
	this->m_puppet = std::move (plan->puppet);
	this->m_passPlan.emplace (std::move (plan->passPlan));
    } else {
	this->m_puppet = Planning::loadImagePuppet (image, scene.getScene ().project);
    }
    if (!deferResources) {
	this->prepareResources ();
    }
}

void CImage::prepareResources () {
    auto& scene = this->getScene ();

    if (this->m_image.model->directMesh) {
	if (this->m_puppet.mesh.vertices.empty () || this->m_image.model->material->passes.empty ()) {
	    throw std::runtime_error ("direct Model requires mesh geometry and a material pass");
	}
	this->detectTexture ();
	if (this->m_texture == nullptr) {
	    this->m_texture = std::make_shared<CFBO> ("", TextureFormat_ARGB8888, TextureFlags_NoFlags, 1, 1, 1, 1, 1);
	}
	WallpaperEngine::Data::Utils::ScopeGuard rollback ([this] { this->releaseBuffers (); });
	this->uploadPuppetMesh ();
	this->m_texture->incrementUsageCount ();
	m_textureInUse = true;
	rollback.cancel ();
	return;
    }

    // get scene width and height to calculate positions
    auto scene_width = static_cast<float> (scene.getWidth ());
    auto scene_height = static_cast<float> (scene.getHeight ());

    const auto transform = this->resolveTransform (this->getImage ());
    glm::vec3 origin = transform.origin;
    glm::vec2 size = this->getImage ().size;
    glm::vec3 scale = transform.scale;

    this->detectTexture ();

    // detect texture (if any)
    if (this->m_texture == nullptr) {
	if (this->m_image.model->solidlayer && size.x == 0.0f && size.y == 0.0f) {
	    size.x = scene_width;
	    size.y = scene_height;
	}
	// TODO: create a dummy texture of correct size, fbo constructors should be enough, but this should be properly
	// handled
	this->m_texture = std::make_shared<CFBO> (
	    "", TextureFormat_ARGB8888, TextureFlags_NoFlags, 1, size.x, size.y, size.x, size.y
	);
    }

    size = this->resolveGeometrySize (scene_width, scene_height, origin);
    this->m_size = size;

    this->updateScenePosition (origin, size, scale, scene_width, scene_height);

    // register both FBOs into the scene
    std::ostringstream nameA, nameB;

    // TODO: determine when _rt_imageLayerComposite and _rt_imageLayerAlbedo is used
    nameA << "_rt_imageLayerComposite_" << this->getImage ().id << "_a";
    nameB << "_rt_imageLayerComposite_" << this->getImage ().id << "_b";

    const auto bufferSize = scene.layerExtent (size);
    this->m_mainFBO = scene.create (
	nameA.str (), TextureFormat_ARGB8888, this->m_texture->getFlags (), 1, bufferSize, bufferSize, true
    );
    this->m_subFBO = scene.create (
	nameB.str (), TextureFormat_ARGB8888, this->m_texture->getFlags (), 1, bufferSize, bufferSize, true
    );

    // build a list of vertices, these might need some change later (or maybe invert the camera)
    GLfloat sceneSpacePosition[] = { this->m_pos.x, this->m_pos.y, 0.0f, this->m_pos.x, this->m_pos.w, 0.0f,
				     this->m_pos.z, this->m_pos.y, 0.0f, this->m_pos.z, this->m_pos.y, 0.0f,
				     this->m_pos.x, this->m_pos.w, 0.0f, this->m_pos.z, this->m_pos.w, 0.0f };

    float width = 1.0f;
    float height = 1.0f;

    if (this->getTexture ()->isAnimated ()) {
	// animated images use different coordinates as they're essentially a texture atlas
	width = static_cast<float> (this->getTexture ()->getRealWidth ())
	    / static_cast<float> (this->getTexture ()->getTextureWidth (0));
	height = static_cast<float> (this->getTexture ()->getRealHeight ())
	    / static_cast<float> (this->getTexture ()->getTextureHeight (0));
    }
    // calculate the correct texCoord limits for the texture based on the texture screen size and real size
    else if (
	this->getTexture () != nullptr
	&& (this->getTexture ()->getTextureWidth (0) != this->getTexture ()->getRealWidth ()
	    || this->getTexture ()->getTextureHeight (0) != this->getTexture ()->getRealHeight ())
    ) {
	// Account for padding in non-power-of-two textures: clamp UVs to the real content
	width = static_cast<float> (this->getTexture ()->getRealWidth ())
	    / static_cast<float> (this->getTexture ()->getTextureWidth (0));
	height = static_cast<float> (this->getTexture ()->getRealHeight ())
	    / static_cast<float> (this->getTexture ()->getTextureHeight (0));
    }

    // TODO: RECALCULATE THESE POSITIONS FOR PASSTHROUGH SO THEY TAKE THE RIGHT PART OF THE TEXTURE
    float x = 0.0f;
    float y = 0.0f;

    if (this->getTexture ()->isAnimated ()) {
	// animations should be copied completely
	x = 0.0f;
	y = 0.0f;
	width = 1.0f;
	height = 1.0f;
    }

    GLfloat realWidth = size.x;
    GLfloat realHeight = size.y;
    GLfloat realX = 0.0;
    GLfloat realY = 0.0;

    if (this->getImage ().model->passthrough) {
	// Passthrough shaders fill the destination FBO from texcoords and sample the scene using positions.
	// Keep the destination quad full-screen in local FBO space, but pass scene-space positions through.
	x = 0.0f;
	y = 0.0f;
	width = 1.0f;
	height = 1.0f;
	realX = this->m_pos.x;
	realY = this->m_pos.w;
	realWidth = this->m_pos.z;
	realHeight = this->m_pos.y;

	if (this->getImage ().model->fullscreen) {
	    realX = -1.0;
	    realY = -1.0;
	    realWidth = 1.0;
	    realHeight = 1.0;
	}
    }

    GLfloat texcoordCopy[] = { x, height, x, y, width, height, width, height, x, y, width, y };

    GLfloat copySpacePosition[] = { realX,     realHeight, 0.0f, realX, realY, 0.0f, realWidth, realHeight, 0.0f,
				    realWidth, realHeight, 0.0f, realX, realY, 0.0f, realWidth, realY,      0.0f };

    GLfloat texcoordPass[] = { 0.0f, 1.0f, 0.0f, 0.0f, 1.0f, 1.0f, 1.0f, 1.0f, 0.0f, 0.0f, 1.0f, 0.0f };

    GLfloat passSpacePosition[]
	= { -1.0, 1.0, 0.0f, -1.0, -1.0, 0.0f, 1.0, 1.0, 0.0f, 1.0, 1.0, 0.0f, -1.0, -1.0, 0.0f, 1.0, -1.0, 0.0f };

    WallpaperEngine::Data::Utils::ScopeGuard rollback ([this] { this->releaseBuffers (); });
    // bind vertex list to the openGL buffers
    allocateGeometryBuffer (this->m_sceneSpacePosition, sceneSpacePosition, m_uploadedScenePositions);

    allocateGeometryBuffer (this->m_copySpacePosition, copySpacePosition, m_uploadedCopyPositions);

    // bind pass' vertex list to the openGL buffers
    glGenBuffers (1, &this->m_passSpacePosition);
    glBindBuffer (GL_ARRAY_BUFFER, this->m_passSpacePosition);
    glBufferData (GL_ARRAY_BUFFER, sizeof (passSpacePosition), passSpacePosition, GL_STATIC_DRAW);

    allocateGeometryBuffer (this->m_texcoordCopy, texcoordCopy, m_uploadedCopyUV);

    glGenBuffers (1, &this->m_texcoordPass);
    glBindBuffer (GL_ARRAY_BUFFER, this->m_texcoordPass);
    glBufferData (GL_ARRAY_BUFFER, sizeof (texcoordPass), texcoordPass, GL_STATIC_DRAW);

    if (!this->m_puppet.mesh.vertices.empty ()) {
	this->uploadPuppetMesh ();
    }

    // compute the center of the image in scene space for rotation
    this->m_sceneCenter
	= glm::vec3 ((this->m_pos.x + this->m_pos.z) / 2.0f, (this->m_pos.y + this->m_pos.w) / 2.0f, 0.0f);

    this->m_modelViewProjectionScreen
	= this->getScene ().getCamera ().getProjection () * this->getScene ().getCamera ().getLookAt ();

    if (this->getImage ().model->passthrough) {
	this->m_modelViewProjectionCopy = this->m_modelViewProjectionScreen;
    } else {
	this->m_modelViewProjectionCopy = glm::ortho<float> (0.0, size.x, 0.0, size.y);
    }
    this->m_modelViewProjectionCopyInverse = glm::inverse (this->m_modelViewProjectionCopy);
    this->m_modelMatrix = glm::ortho<float> (0.0, size.x, 0.0, size.y);
    this->m_viewProjectionMatrix = glm::mat4 (1.0);

    // ensure the input texture is marked as used
    // this makes video playback start if it's not already
    this->m_texture->incrementUsageCount ();
    m_textureInUse = true;
    rollback.cancel ();
}

CImage::~CImage () {
    if (m_textureInUse) {
	this->m_texture->decrementUsageCount ();
    }

    this->m_passGroups.clear ();
    this->releaseBuffers ();
}

void CImage::releaseBuffers () {
    for (auto* buffer : {
	     &m_sceneSpacePosition,
	     &m_copySpacePosition,
	     &m_passSpacePosition,
	     &m_texcoordCopy,
	     &m_texcoordPass,
	     &m_puppetSpacePosition,
	     &m_puppetTexCoord,
	     &m_puppetIndices,
	 }) {
	if (*buffer != GL_NONE) {
	    glDeleteBuffers (1, buffer);
	    *buffer = GL_NONE;
	}
    }
}

void CImage::uploadPuppetMesh () {
    std::vector<glm::vec2> texcoords;
    texcoords.reserve (this->m_puppet.mesh.vertices.size ());
    for (const auto& vertex : this->m_puppet.mesh.vertices) {
	texcoords.push_back (vertex.uv);
    }
    glGenBuffers (1, &this->m_puppetSpacePosition);
    this->m_cliplessPuppetUploaded = false;
    glGenBuffers (1, &this->m_puppetTexCoord);
    glBindBuffer (GL_ARRAY_BUFFER, this->m_puppetTexCoord);
    glBufferData (GL_ARRAY_BUFFER, texcoords.size () * sizeof (glm::vec2), texcoords.data (), GL_STATIC_DRAW);
    glGenBuffers (1, &this->m_puppetIndices);
    // Upload without a VAO. The final pass binds the index buffer to its own VAO.
    glBindBuffer (GL_COPY_WRITE_BUFFER, this->m_puppetIndices);
    glBufferData (
	GL_COPY_WRITE_BUFFER, this->m_puppet.mesh.indices.size () * sizeof (uint16_t),
	this->m_puppet.mesh.indices.data (), GL_STATIC_DRAW
    );
    glBindBuffer (GL_COPY_WRITE_BUFFER, 0);
}

void CImage::updatePuppetPositions () {
    this->m_puppetLayers.clear ();
    for (const auto& layer : this->getImage ().animationLayers) {
	const auto clipId = static_cast<uint32_t> (layer->animation->value->getInt ());
	this->m_puppetLayers.push_back (
	    {
		.animationId = clipId,
		.rate = layer->rate->value->getFloat (),
		.blend = layer->blend->value->getFloat (),
		.visible = layer->visible->value->getBool (),
		.additive = layer->additive,
		.clipTime = puppetClipTime (m_puppetLayers.size (), clipId),
	    }
	);
    }

    skinPuppet (this->m_puppet.mesh, this->m_puppetLayers, this->getScene ().getTime (), this->m_puppetPositions);
    this->uploadPuppetPositions (
	this->m_puppetPositions, this->m_puppet.mesh.clips.empty () ? GL_STATIC_DRAW : GL_DYNAMIC_DRAW
    );
}

std::optional<float> CImage::puppetClipTime (size_t layer, uint32_t clipId) const {
    if (!this->hasPuppetClock ()) {
	return std::nullopt;
    }
    if (layer < m_puppetClocks.size () && m_puppetClocks[layer] && m_puppetClocks[layer]->clipId == clipId) {
	return m_puppetClocks[layer]->clock.position ();
    }
    return 0.0f;
}

void CImage::collectPuppetEvents (std::vector<Evaluation::CrossedPuppetEvent>& events, size_t limit) {
    if (!this->hasPuppetClock ()) {
	return;
    }
    const auto frame = getScene ().getContext ().getFrame ().number;
    if (m_lastPuppetFrame == frame) {
	return;
    }
    m_lastPuppetFrame = frame;
    const float delta = getScene ().getDeltaTime ();
    m_puppetClocks.resize (m_image.animationLayers.size ());
    for (size_t index = 0; index < m_image.animationLayers.size (); ++index) {
	const auto& layer = m_image.animationLayers[index];
	const auto id = static_cast<uint32_t> (layer->animation->value->getInt ());
	auto& entry = m_puppetClocks[index];
	if (!entry || entry->clipId != id) {
	    auto& clock = entry.emplace (PuppetClock { id, {} });
	    const auto track = std::ranges::find (m_puppet.eventTracks, id, &Evaluation::PuppetEventTrack::clipId);
	    if (track != m_puppet.eventTracks.end ()) {
		clock.track = &*track;
		clock.duration = track->duration;
		clock.looped = track->looped;
	    } else {
		const auto clip = std::ranges::find (m_puppet.mesh.clips, id, &Data::Model::PuppetClip::id);
		if (clip != m_puppet.mesh.clips.end () && !clip->tracks.empty () && !clip->tracks.front ().empty ()
		    && clip->fps > 0.0f) {
		    const float duration = static_cast<float> (clip->tracks.front ().size () - 1) / clip->fps;
		    if (std::isfinite (duration)) {
			clock.duration = duration;
		    }
		    clock.looped = clip->loop;
		}
	    }
	}
	if (!layer->visible->value->getBool ()) {
	    continue;
	}
	auto& clock = *entry;
	const auto interval
	    = clock.clock.advance (delta * layer->rate->value->getFloat (), clock.duration, clock.looped);
	if (interval && clock.track) {
	    Evaluation::appendPuppetEvents (*clock.track, getId (), interval->first, interval->second, events, limit);
	}
    }
}

void CImage::uploadPuppetPositions (std::span<const glm::vec3> positions, GLenum usage) {
    static_assert (sizeof (glm::vec3) == 3 * sizeof (GLfloat));
    glBindBuffer (GL_ARRAY_BUFFER, this->m_puppetSpacePosition);
    glBufferData (GL_ARRAY_BUFFER, positions.size_bytes (), positions.data (), usage);
}

void CImage::setup () {
    // do not double-init stuff, that's bad!
    if (this->m_initialized) {
	return;
    }

    if (!this->m_passPlan) {
	const auto& scene = this->getScene ();
	this->m_passPlan.emplace (
	    Planning::planImagePasses (
		this->m_image, scene.getScene ().project, scene.getContext ().getSettings (),
		!this->m_puppet.mesh.vertices.empty ()
	    )
	);
    }
    if (!this->m_passPlan->renderable) {
	this->queueDeferredPropertyScripts ();
	return;
    }

    size_t passCount = 0;
    for (auto& group : this->m_passPlan->groups) {
	auto& prepared = this->m_passGroups.emplace_back (PreparedPassGroup { group.effectIndex, {} });
	const auto fboProvider = std::make_shared<FBOProvider> (this);
	if (group.effect != nullptr) {
	    for (const auto& fbo : group.effect->fbos) {
		fboProvider->create (*fbo, this->m_texture->getFlags (), this->getSize ());
	    }
	}
	for (auto& pass : group.passes) {
	    const auto override = pass.override ? std::make_optional (std::cref (*pass.override)) : std::nullopt;
	    const auto binds = pass.binds ? std::make_optional (std::cref (*pass.binds)) : std::nullopt;
	    const auto target = pass.target ? std::make_optional (std::ref (*pass.target)) : std::nullopt;
	    auto renderPass
		= std::make_unique<CPass> (*this, fboProvider, *pass.material, override, binds, target, pass.id);
	    renderPass->finishSetup ();
	    prepared.passes.push_back (std::move (renderPass));
	}
	passCount += prepared.passes.size ();
    }
    m_activePasses.reserve (passCount);
    m_nextPasses.reserve (passCount);

    CRenderable::setup ();

    this->queueDeferredPropertyScripts ();
    auto& scripts = this->getScene ().getScriptEngine ();
    const auto effectKey = "effect_visible_" + std::to_string (this->getId ()) + "_";
    for (size_t index = 0; index < this->m_image.effects.size (); ++index) {
	const auto& effect = *this->m_image.effects[index];
	if (effect.visible->value->getScriptSource () && !Planning::usesCompositeTint (effect)) {
	    scripts.queueScript (
		effectKey + std::to_string (index), *effect.visible->value, *this,
		Scripting::ScriptEngine::Target::Effect
	    );
	}
    }
    this->m_initialized = true;
}

void CImage::updateActivePasses () {
    const auto& scene = this->getScene ();
    const auto& evaluate = scene.evaluateEffectVisibility;
    for (size_t index = 0; index < m_effectVisibility.size (); ++index) {
	const auto& value = *m_image.effects[index]->visible->value;
	auto& visibility = m_effectVisibility[index];
	const bool current = value.getBool ();
	visibility.visible = current;
	if (!evaluate || !visibility.timeline || value.wasWrittenByScript ()) {
	    continue;
	}
	if (const auto elapsed = scene.getScriptEngine ().timelineElapsed (*visibility.timeline)) {
	    visibility.visible
		= evaluate (getId (), static_cast<uint32_t> (index), *elapsed, current).value_or (current);
	}
    }

    m_nextPasses.clear ();
    if (!m_image.model->passthrough || std::ranges::any_of (m_effectVisibility, &EffectVisibility::visible)) {
	for (const auto& group : m_passGroups) {
	    if (!group.effectIndex || m_effectVisibility[*group.effectIndex].visible) {
		for (const auto& pass : group.passes) {
		    m_nextPasses.push_back (pass.get ());
		}
	    }
	}
    }
    if (m_activePasses != m_nextPasses) {
	m_activePasses.swap (m_nextPasses);
	setupPasses ();
    }
}

void CImage::setupPasses () {
    const auto& model = *this->getImage ().model;
    if (model.directMesh) {
	for (auto* pass : m_activePasses) {
	    pass->setBlendingMode (pass->getPass ().blending);
	    pass->setModelMatrix (&this->m_modelMatrix);
	    pass->setViewProjectionMatrix (&this->m_viewProjectionMatrix);
	    pass->setDestination (this->getScene ().getFBO ());
	    pass->setInput (this->getTexture ());
	    this->setMeshGeometry (*pass);
	}
	return;
    }

    auto main = m_mainFBO;
    auto sub = m_subFBO;
    std::shared_ptr<const CFBO> drawTo = main;
    std::shared_ptr<const TextureProvider> asInput = this->getTexture ();

    const auto end = m_activePasses.end ();
    bool first = true;
    bool inTargetEffectSequence = false;
    std::shared_ptr<const TextureProvider> effectInput = nullptr;

    for (auto cur = m_activePasses.begin (); cur != end; ++cur) {
	Effects::CPass* pass = *cur;
	std::shared_ptr<const CFBO> prevDrawTo = drawTo;
	bool writesToTarget = false;
	const bool isFirstPass = first;
	GLuint spacePosition = isFirstPass ? this->getCopySpacePosition () : this->getPassSpacePosition ();
	GLuint texcoord = isFirstPass ? this->getTexCoordCopy () : this->getTexCoordPass ();
	// Fullscreen passthrough copy vertices are already in clip space.
	const bool useCopyProjection = isFirstPass && !(model.fullscreen && model.passthrough);
	const glm::mat4* projection
	    = useCopyProjection ? &this->m_modelViewProjectionCopy : &this->m_modelViewProjectionPass;
	const glm::mat4* inverseProjection
	    = useCopyProjection ? &this->m_modelViewProjectionCopyInverse : &this->m_modelViewProjectionPassInverse;
	first = false;

	pass->setGeometryCallback ({}, {}, {});
	pass->setBlendingMode (pass->getPass ().blending);
	pass->setModelMatrix (&this->m_modelMatrix);
	pass->setViewProjectionMatrix (&this->m_viewProjectionMatrix);

	writesToTarget = this->configurePassTarget (pass, drawTo, asInput, effectInput, inTargetEffectSequence);
	const bool toScene = !writesToTarget && this->shouldRenderFinalPass (std::next (cur) == end);
	if (toScene) {
	    drawTo = this->getScene ().getFBO ();
	    if (model.fullscreen) {
		spacePosition = this->getPassSpacePosition ();
		projection = &this->m_modelViewProjectionPass;
		inverseProjection = &this->m_modelViewProjectionPassInverse;
	    } else {
		spacePosition = this->getSceneSpacePosition ();
		projection = &this->m_modelViewProjectionScreen;
		inverseProjection = &this->m_modelViewProjectionScreenInverse;
	    }
	}

	pass->setDestination (drawTo);
	pass->setInput (asInput);
	pass->setPreviousInput (inTargetEffectSequence ? effectInput : nullptr);
	if (toScene && !this->m_puppet.mesh.vertices.empty ()) {
	    this->setMeshGeometry (*pass);
	} else {
	    pass->setPosition (spacePosition);
	    pass->setTexCoord (texcoord);
	    pass->setModelViewProjectionMatrix (projection);
	    pass->setModelViewProjectionMatrixInverse (inverseProjection);
	}

	if (writesToTarget) {
	    asInput = drawTo;
	    drawTo = prevDrawTo;
	} else {
	    asInput = main;
	    std::swap (main, sub);
	    drawTo = main;
	    inTargetEffectSequence = false;
	    effectInput = nullptr;
	}
    }
    if (m_activePasses.size () > 1) {
	m_activePasses.back ()->setBlendingMode (m_activePasses.front ()->getBlendingMode ());
	m_activePasses.front ()->setBlendingMode (BlendingMode_Normal);
    }
}

void CImage::setMeshGeometry (Effects::CPass& pass) {
    pass.setPosition (this->m_puppetSpacePosition);
    pass.setTexCoord (this->m_puppetTexCoord);
    pass.setModelViewProjectionMatrix (&this->m_modelViewProjectionPuppet);
    pass.setModelViewProjectionMatrixInverse (&this->m_modelViewProjectionPuppetInverse);
    pass.setGeometryCallback (
	{},
	[this] () {
	    glBindBuffer (GL_ELEMENT_ARRAY_BUFFER, this->m_puppetIndices);
	    glDrawElements (
		GL_TRIANGLES, static_cast<GLsizei> (this->m_puppet.mesh.indices.size ()), GL_UNSIGNED_SHORT, nullptr
	    );
	},
	{}
    );
}

bool CImage::shouldRenderFinalPass (bool isLastPass) const {
    // The pass target is set during setup, before a script can show the layer.
    // render() checks the current visibility before issuing any passes.
    if (!isLastPass) {
	return false;
    }

    const auto& debug = this->getScene ().getContext ().getSettings ().debug;
    return !(debug.noSolidFinal && this->getImage ().model->solidlayer);
}

bool CImage::configurePassTarget (
    Effects::CPass* pass, std::shared_ptr<const CFBO>& drawTo, const std::shared_ptr<const TextureProvider>& asInput,
    std::shared_ptr<const TextureProvider>& effectInput, bool& inTargetEffectSequence
) {
    if (!pass->getTarget ().has_value ()) {
	return false;
    }

    const std::string target = pass->getTarget ().value ();
    std::shared_ptr<const CFBO> resolved = pass->getFBOProvider ()->find (target);
    if (resolved == nullptr) {
	resolved = this->getScene ().findFBO (target);
    }
    if (resolved == nullptr) {
	sLog.error (
	    "Pass target FBO '", target, "' could not be resolved for object ", pass->getRenderable ().getId (),
	    " shader=", pass->getPass ().shader
	);
	return false;
    }

    if (!inTargetEffectSequence) {
	effectInput = asInput;
	inTargetEffectSequence = true;
    }
    drawTo = resolved;
    return true;
}

void CImage::render () {
    // do not try to render something that did not initialize successfully
    if (!this->m_initialized) {
	return;
    }

    const auto* evaluated = this->getScene ().evaluatedObject (this->getImage ());
    const auto positions = evaluated ? evaluated->puppetPositions () : std::span<const glm::vec3> {};
    m_renderAlpha = evaluated ? evaluated->alpha : m_image.alpha->value->getFloat ();
    if (this->m_puppet.imported && positions.size () != this->m_puppet.mesh.vertices.size ()) {
	throw std::runtime_error ("imported puppet mesh requires a matching evaluated pose");
    }
    if (!(evaluated ? evaluated->visible : this->getImage ().visible->value->getBool ())) {
	return;
    }
    this->updateActivePasses ();
    if (m_activePasses.empty ()) {
	return;
    }

    glColorMask (true, true, true, true);

    if (this->m_image.model->directMesh) {
	if (!evaluated) {
	    throw std::runtime_error ("direct Model requires an evaluated transform");
	}
	this->updateDirectMeshMatrices (evaluated->modelTransform);
    } else {
	// Update the screen transform for rotation and parallax.
	this->updateScreenSpacePosition ();
    }
    if (evaluated) {
	const bool clipless = static_cast<bool> (evaluated->cliplessPositions);
	if (!positions.empty () && (!clipless || !this->m_cliplessPuppetUploaded)) {
	    this->uploadPuppetPositions (positions, clipless ? GL_STATIC_DRAW : GL_DYNAMIC_DRAW);
	    this->m_cliplessPuppetUploaded = clipless;
	}
    } else if (
	!this->m_puppet.mesh.vertices.empty ()
	&& (this->m_puppetPositions.empty () || !this->m_puppet.mesh.clips.empty ())
    ) {
	this->updatePuppetPositions ();
    }

#if !NDEBUG
    std::string str = "Image ";

    if (this->getScene ().getScene ().camera.bloom.enabled->value->getBool () && this->getId () == -1) {
	str += "bloom";
    } else {
	str += this->getImage ().name + " (" + std::to_string (this->getId ()) + ", "
	    + this->getImage ().model->material->filename + ")";
    }

    glPushDebugGroup (GL_DEBUG_SOURCE_APPLICATION, 0, -1, str.c_str ());
#endif /* DEBUG */

    for (auto cur = m_activePasses.begin (), end = m_activePasses.end (); cur != end; ++cur) {
	if (this->m_image.model->directMesh || std::next (cur) == end) {
	    glColorMask (true, true, true, false);
	}

	(*cur)->render (cur == m_activePasses.begin ());
    }

#if !NDEBUG
    glPopDebugGroup ();
#endif /* DEBUG */
}

void CImage::updateDirectMeshMatrices (const glm::mat4& transform) {
    const auto& camera = this->getScene ().getCamera ();
    const glm::mat4 identity (1.0f);
    const auto reflectY = glm::scale (identity, { 1.0f, -1.0f, 1.0f });
    const auto center = glm::vec3 (-camera.getWidth () / 2.0f, camera.getHeight () / 2.0f, 0.0f);
    // The authored transforms use a top-left canvas. Conjugate the transform to keep mesh winding in GL space.
    this->m_modelMatrix = glm::translate (identity, center + this->parallaxOffset ()) * reflectY * transform * reflectY;
    this->m_viewProjectionMatrix = camera.getProjection () * camera.getLookAt ();
    this->m_modelViewProjectionPuppet = this->m_viewProjectionMatrix * this->m_modelMatrix;
    this->m_modelViewProjectionPuppetInverse = glm::inverse (this->m_modelViewProjectionPuppet);
}

const float& CImage::getBrightness () const { return this->m_image.brightness->value->getFloat (); }

const float& CImage::getUserAlpha () const { return m_renderAlpha; }

const float& CImage::getAlpha () const { return m_renderAlpha; }

const glm::vec3& CImage::getColor () const { return this->m_image.color->value->getVec3 (); }

const glm::vec4& CImage::getColor4 () const { return this->m_image.color->value->getVec4 (); }

const glm::vec3& CImage::getCompositeColor () const { return this->m_image.color->value->getVec3 (); }

glm::vec2 CImage::resolveGeometrySize (float sceneWidth, float sceneHeight, glm::vec3& origin) const {
    if (this->getImage ().model->fullscreen) {
	origin = { sceneWidth / 2.0f, sceneHeight / 2.0f, 0.0f };
	return { sceneWidth, sceneHeight };
    }

    const auto textureSize = this->m_texture != nullptr
	? std::make_optional<glm::vec2> (this->m_texture->getRealWidth (), this->m_texture->getRealHeight ())
	: std::nullopt;
    const auto& model = this->getImage ().model;
    const auto modelSize
	= model->width && model->height ? std::make_optional<glm::vec2> (*model->width, *model->height) : std::nullopt;
    return imageGeometrySize (this->getImage ().size, textureSize, modelSize);
}

namespace {
glm::vec2 alignedCenter (glm::vec2 origin, glm::vec2 scaledSize, std::string_view alignment) {
    if (alignment.find ("top") != std::string_view::npos) {
	origin.y -= scaledSize.y / 2.0f;
    } else if (alignment.find ("bottom") != std::string_view::npos) {
	origin.y += scaledSize.y / 2.0f;
    }
    if (alignment.find ("left") != std::string_view::npos) {
	origin.x += scaledSize.x / 2.0f;
    } else if (alignment.find ("right") != std::string_view::npos) {
	origin.x -= scaledSize.x / 2.0f;
    }
    return origin;
}
}

std::optional<glm::vec3> CImage::cursorLocalPosition (glm::vec3 position) const {
    if (!m_image.solid && !m_image.model->solidlayer) {
	return std::nullopt;
    }
    auto transform = resolveAuthoredTransform (m_image);
    const auto size = resolveGeometrySize (getScene ().getWidth (), getScene ().getHeight (), transform.origin);
    const glm::vec2 scale (transform.scale);
    if (size.x <= 0 || size.y <= 0 || scale.x == 0 || scale.y == 0) {
	return std::nullopt;
    }
    const auto offset = parallaxOffset ();
    const auto center
	= alignedCenter (glm::vec2 (transform.origin), size * scale, m_alignment) + glm::vec2 (offset.x, -offset.y);
    const auto delta = glm::vec2 (position) - center;
    const float sine = std::sin (transform.angle);
    const float cosine = std::cos (transform.angle);
    const glm::vec2 rotated (cosine * delta.x + sine * delta.y, -sine * delta.x + cosine * delta.y);
    return glm::vec3 (rotated / scale + size / 2.0f, 0.0f);
}

void CImage::updateScenePosition (
    const glm::vec3& origin, const glm::vec2& size, const glm::vec3& scale, float sceneWidth, float sceneHeight
) {
    const glm::vec2 scaledSize = size * glm::vec2 (scale);
    const auto center = alignedCenter (glm::vec2 (origin), scaledSize, m_alignment);
    this->m_pos.x = center.x - scaledSize.x / 2.0f;
    this->m_pos.z = center.x + scaledSize.x / 2.0f;
    this->m_pos.y = center.y - scaledSize.y / 2.0f;
    this->m_pos.w = center.y + scaledSize.y / 2.0f;

    this->m_pos.x -= sceneWidth / 2.0f;
    this->m_pos.y = sceneHeight / 2.0f - this->m_pos.y;
    this->m_pos.z -= sceneWidth / 2.0f;
    this->m_pos.w = sceneHeight / 2.0f - this->m_pos.w;
}

void CImage::uploadGeometryBuffers (const glm::vec2& size) {
    GLfloat sceneSpacePosition[] = { this->m_pos.x, this->m_pos.y, 0.0f, this->m_pos.x, this->m_pos.w, 0.0f,
				     this->m_pos.z, this->m_pos.y, 0.0f, this->m_pos.z, this->m_pos.y, 0.0f,
				     this->m_pos.x, this->m_pos.w, 0.0f, this->m_pos.z, this->m_pos.w, 0.0f };

    float width = 1.0f;
    float height = 1.0f;
    if (this->getTexture () != nullptr && !this->getTexture ()->isAnimated ()
	&& (this->getTexture ()->getTextureWidth (0) != this->getTexture ()->getRealWidth ()
	    || this->getTexture ()->getTextureHeight (0) != this->getTexture ()->getRealHeight ())) {
	width = static_cast<float> (this->getTexture ()->getRealWidth ())
	    / static_cast<float> (this->getTexture ()->getTextureWidth (0));
	height = static_cast<float> (this->getTexture ()->getRealHeight ())
	    / static_cast<float> (this->getTexture ()->getTextureHeight (0));
    }

    float x = 0.0f;
    float y = 0.0f;
    GLfloat realWidth = size.x;
    GLfloat realHeight = size.y;
    GLfloat realX = 0.0f;
    GLfloat realY = 0.0f;

    if (this->getImage ().model->passthrough) {
	width = 1.0f;
	height = 1.0f;
	realX = this->m_pos.x;
	realY = this->m_pos.w;
	realWidth = this->m_pos.z;
	realHeight = this->m_pos.y;

	if (this->getImage ().model->fullscreen) {
	    realX = -1.0f;
	    realY = -1.0f;
	    realWidth = 1.0f;
	    realHeight = 1.0f;
	}
    }

    GLfloat texcoordCopy[] = { x, height, x, y, width, height, width, height, x, y, width, y };
    GLfloat copySpacePosition[] = { realX,     realHeight, 0.0f, realX, realY, 0.0f, realWidth, realHeight, 0.0f,
				    realWidth, realHeight, 0.0f, realX, realY, 0.0f, realWidth, realY,      0.0f };

    uploadChangedGeometry (this->m_sceneSpacePosition, sceneSpacePosition, m_uploadedScenePositions);
    uploadChangedGeometry (this->m_copySpacePosition, copySpacePosition, m_uploadedCopyPositions);
    uploadChangedGeometry (this->m_texcoordCopy, texcoordCopy, m_uploadedCopyUV);

    this->m_sceneCenter
	= glm::vec3 ((this->m_pos.x + this->m_pos.z) / 2.0f, (this->m_pos.y + this->m_pos.w) / 2.0f, 0.0f);
    this->m_modelViewProjectionCopy = this->getImage ().model->passthrough
	? this->m_modelViewProjectionScreen
	: glm::ortho<float> (0.0, size.x, 0.0, size.y);
    this->m_modelViewProjectionCopyInverse = glm::inverse (this->m_modelViewProjectionCopy);
    this->m_modelMatrix = glm::ortho<float> (0.0, size.x, 0.0, size.y);
}

CImage::ResolvedTransform CImage::updateGeometryBuffers () {
    auto sceneWidth = static_cast<float> (this->getScene ().getWidth ());
    auto sceneHeight = static_cast<float> (this->getScene ().getHeight ());
    const auto transform = this->resolveTransform (this->getImage ());
    glm::vec3 origin = transform.origin;
    const glm::vec3 scale = transform.scale;
    const glm::vec2 size = this->resolveGeometrySize (sceneWidth, sceneHeight, origin);
    this->m_size = size;

    this->updateScenePosition (origin, size, scale, sceneWidth, sceneHeight);
    this->uploadGeometryBuffers (size);
    return transform;
}

void CImage::updateScreenSpacePosition () {
    const ResolvedTransform transform = this->updateGeometryBuffers ();

    // Build rotation from angles (already in radians from scene.json — see CParticle.cpp:2119)
    // Negate X and Z rotations to account for Y-flipped coordinate system (CParticle.cpp:2120)
    const float angle = transform.angle;
    // The screen-space quad and the final puppet mesh have local Z=0.
    // Place both at the resolved layer depth before applying the camera.
    auto model = glm::translate (glm::mat4 (1.0f), { 0.0f, 0.0f, transform.origin.z });
    if (angle != 0.0f) {
	model = glm::translate (model, this->m_sceneCenter);
	model = glm::rotate (model, -angle, glm::vec3 (0.0f, 0.0f, 1.0f));
	model = glm::translate (model, -this->m_sceneCenter);
    }

    const glm::mat4 viewProjection
	= this->getScene ().getCamera ().getProjection () * this->getScene ().getCamera ().getLookAt ();
    const glm::mat4 mvp = glm::translate (viewProjection, this->parallaxOffset ()) * model;

    this->m_modelViewProjectionScreen = mvp;
    this->m_modelViewProjectionScreenInverse = glm::inverse (mvp);
    if (!this->m_puppet.mesh.vertices.empty ()) {
	// The final pass maps centered mesh coordinates straight to the scene.
	// Animated vertices may extend beyond the authored effect card.
	const auto localToScene = glm::scale (glm::translate (glm::mat4 (1.0f), this->m_sceneCenter), transform.scale);
	this->m_modelViewProjectionPuppet = mvp * localToScene;
	this->m_modelViewProjectionPuppetInverse = glm::inverse (this->m_modelViewProjectionPuppet);
    }
    if (this->getImage ().model->passthrough) {
	this->m_modelViewProjectionCopy = this->m_modelViewProjectionScreen;
	this->m_modelViewProjectionCopyInverse = this->m_modelViewProjectionScreenInverse;
    }
}

const Image& CImage::getImage () const { return this->m_image; }

glm::vec2 CImage::getSize () const {
    if (this->m_size.x > 0.0f && this->m_size.y > 0.0f) {
	return this->m_size;
    }
    if (this->m_texture == nullptr) {
	return this->getImage ().size;
    }

    return { this->m_texture->getRealWidth (), this->m_texture->getRealHeight () };
}

GLuint CImage::getSceneSpacePosition () const { return this->m_sceneSpacePosition; }

GLuint CImage::getCopySpacePosition () const { return this->m_copySpacePosition; }

GLuint CImage::getPassSpacePosition () const { return this->m_passSpacePosition; }

GLuint CImage::getTexCoordCopy () const { return this->m_texcoordCopy; }

GLuint CImage::getTexCoordPass () const { return this->m_texcoordPass; }

void CImage::releaseRenderTargets () const {
    CRenderable::releaseRenderTargets ();
    for (const auto& group : m_passGroups) {
	for (const auto& pass : group.passes) {
	    pass->getFBOProvider ()->releaseAllocations ();
	}
    }
}
