#include "CObject.h"

#include <cmath>
#include <utility>

#include "WallpaperEngine/Data/Model/Object.h"
#include "WallpaperEngine/Logging/Log.h"

using namespace WallpaperEngine;
using namespace WallpaperEngine::Render;
using namespace WallpaperEngine::Render::Wallpapers;

namespace {
constexpr int kMaxParentDepth = 32;

// angles are already in radians in scene.json — see CParticle.cpp
glm::vec2 rotateVec2 (const glm::vec2& value, const float angle) {
    const float cosAngle = std::cos (angle);
    const float sinAngle = std::sin (angle);
    return { value.x * cosAngle - value.y * sinAngle, value.x * sinAngle + value.y * cosAngle };
}
} // namespace

CObject::CObject (Wallpapers::CScene& scene, const Object& object) :
    Helpers::ContextAware (scene), m_scene (scene), m_object (object) { }

CObject::ResolvedTransform CObject::localTransform (const Object& object) {
    glm::vec3 origin = object.origin->value->getVec3 ();
    glm::vec3 scale = glm::vec3 (1.0f);
    float angle = 0.0f;

    if (object.is<Image> ()) {
	const auto* image = object.as<Image> ();
	scale = image->scale->value->getVec3 ();
	angle = image->angles->value->getVec3 ().z;
    } else if (object.is<Text> ()) {
	const auto* text = object.as<Text> ();
	scale = text->scale->value->getVec3 ();
    } else {
	scale = object.groupScale->value->getVec3 ();
	angle = object.groupAngles->value->getVec3 ().z;
    }

    return { origin, scale, angle };
}

CObject::ResolvedTransform CObject::resolveTransform (const Object& object) const {
    if (const auto* state = this->getScene ().evaluatedObject (object)) {
	return { state->origin, state->scale, state->angle };
    }
    return resolveAuthoredTransform (object);
}

CObject::ResolvedTransform CObject::resolveAuthoredTransform (const Object& object) const {
    // Walk up the parent chain leaf-first, bounded by kMaxParentDepth to guard
    // against cycles. chain[0] is the requested object; the last entry is the root.
    const Object* chain[kMaxParentDepth + 1];
    int count = 0;
    const Object* current = &object;
    chain[count++] = current;

    while (current->parent.has_value ()) {
	if (count > kMaxParentDepth) {
	    sLog.error ("Parent transform chain is too deep; possible cycle at object id=", current->id);
	    break;
	}
	const auto* parentObject = this->getScene ().getObject (current->parent.value ());
	if (parentObject == nullptr) {
	    break;
	}
	current = &parentObject->getObject ();
	chain[count++] = current;
    }

    // Accumulate top-down: the root's local transform is already its resolved
    // transform, then fold each child onto its already-resolved parent.
    ResolvedTransform resolved = localTransform (*chain[count - 1]);
    for (int i = count - 2; i >= 0; --i) {
	ResolvedTransform local = localTransform (*chain[i]);
	const glm::vec2 offset
	    = rotateVec2 ({ local.origin.x * resolved.scale.x, local.origin.y * resolved.scale.y }, resolved.angle);
	local.origin.x = resolved.origin.x + offset.x;
	local.origin.y = resolved.origin.y + offset.y;
	local.origin.z = resolved.origin.z + local.origin.z * resolved.scale.z;
	resolved = { local.origin, local.scale * resolved.scale, local.angle + resolved.angle };
    }

    return resolved;
}

glm::vec3 CObject::parallaxOffset () const {
    const auto& scene = getScene ();
    const auto& parallax = scene.getScene ().camera.parallax;
    if (!parallax.enabled->value->getBool () || scene.getContext ().getSettings ().disableParallax) {
	return glm::vec3 (0.0f);
    }

    // Parallax moves the whole hierarchy according to its root layer's depth.
    const Object* root = &getObject ();
    for (int level = 0; root->parent && level < kMaxParentDepth; ++level) {
	const auto* parent = scene.getObject (*root->parent);
	if (!parent) {
	    break;
	}
	root = &parent->getObject ();
    }
    const auto* depth = root->groupParallaxDepth.get ();
    if (root->is<Image> ()) {
	depth = root->as<Image> ()->parallaxDepth.get ();
    } else if (root->is<Particle> ()) {
	depth = root->as<Particle> ()->parallaxDepth.get ();
    }
    if (!depth) {
	return glm::vec3 (0.0f);
    }
    const auto offset
	= depth->value->getVec2 () * *scene.getParallaxDisplacement () * static_cast<float> (scene.getWidth ());
    return { offset, 0.0f };
}

void CObject::setup () { }
void CObject::render () { }

Wallpapers::CScene& CObject::getScene () const { return this->m_scene; }

const AssetLocator& CObject::getAssetLocator () const { return this->getScene ().getAssetLocator (); }

int CObject::getId () const { return this->m_object.id; }

const Object& CObject::getObject () const { return this->m_object; }
