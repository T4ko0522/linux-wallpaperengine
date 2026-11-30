#include <cmath>
#include <glm/glm.hpp>
#include <glm/gtc/matrix_transform.hpp>
#include <limits>
#include <numeric>
#include <optional>

#include "Camera.h"

using namespace WallpaperEngine;
using namespace WallpaperEngine::Render;

namespace {
glm::vec3 reflectY (const glm::vec3& vector) { return { vector.x, -vector.y, vector.z }; }

std::optional<glm::mat4> staticView (const Camera::Transforms& transforms) {
    const auto view
	= glm::lookAt (glm::dvec3 (transforms.eye), glm::dvec3 (transforms.center), glm::dvec3 (transforms.up));
    for (int column = 0; column < 4; ++column) {
	for (int row = 0; row < 4; ++row) {
	    if (!(std::abs (view[column][row]) <= std::numeric_limits<float>::max ())) {
		return std::nullopt;
	    }
	}
    }
    return glm::mat4 (view);
}

std::optional<glm::mat4> scaledProjection (const glm::mat4& base, float zoom) {
    if (!std::isfinite (zoom) || zoom <= 0.0f) {
	return std::nullopt;
    }
    if (zoom == 1.0f) {
	return base;
    }
    const auto scaled = glm::scale (glm::mat4 (1.0f), glm::vec3 (zoom, zoom, 1.0f)) * base;
    if (!std::isnormal (glm::determinant (scaled))) {
	return std::nullopt;
    }
    const auto inverse = glm::inverse (scaled);
    for (int column = 0; column < 4; ++column) {
	for (int row = 0; row < 4; ++row) {
	    if (!std::isfinite (inverse[column][row])) {
		return std::nullopt;
	    }
	}
    }
    return scaled;
}
}

Camera::Camera (Wallpapers::CScene& scene, const SceneData::Camera& camera) :
    m_width (0), m_height (0),
    m_transforms { camera.configuration.eye, camera.configuration.center, camera.configuration.up }, m_camera (camera),
    m_scene (scene) {
    m_baseLookAt = staticView (m_transforms).value_or (glm::mat4 (1.0f));
    m_lookat = m_baseLookAt;
}

Camera::~Camera () = default;

const glm::vec3& Camera::getCenter () const { return this->m_camera.configuration.center; }

const glm::vec3& Camera::getEye () const { return this->m_camera.configuration.eye; }

const glm::vec3& Camera::getUp () const { return this->m_camera.configuration.up; }

const glm::mat4& Camera::getProjection () const { return this->m_projection; }

const glm::mat4& Camera::getLookAt () const { return this->m_lookat; }

bool Camera::isOrthogonal () const { return this->m_isOrthogonal; }

Wallpapers::CScene& Camera::getScene () const { return this->m_scene; }

float Camera::getWidth () const { return this->m_width; }

float Camera::getHeight () const { return this->m_height; }

float Camera::getFov () const { return this->m_camera.projection.fov->value->getFloat (); }

float Camera::getNearZ () const { return this->m_camera.projection.nearz->value->getFloat (); }

float Camera::getFarZ () const { return this->m_camera.projection.farz->value->getFloat (); }

void Camera::setOrthogonalProjection (float width, float height, bool centerDepth) {
    this->m_width = width;
    this->m_height = height;

    float nearz = this->m_camera.projection.nearz->value->getFloat ();
    float farz = this->m_camera.projection.farz->value->getFloat ();
    if (centerDepth) {
	// A scene with 3D models needs room on both sides of the canvas at Z=0.
	const float midpoint = std::midpoint (nearz, farz);
	nearz -= midpoint;
	farz -= midpoint;
    }

    this->m_centeredProjection
	= glm::ortho<float> (-width / 2.0, width / 2.0, -height / 2.0, height / 2.0, nearz, farz);
    this->m_unzoomedProjection = glm::translate (this->m_centeredProjection, getEye ());
    this->m_isOrthogonal = true;
    m_zoom = 1.0f;
    m_projection = baseProjection ();
}

const glm::mat4& Camera::baseProjection () const {
    return m_layerSelected ? m_centeredProjection : m_unzoomedProjection;
}

bool Camera::setStaticTransforms (const Transforms& transforms) {
    if (!scaledProjection (m_unzoomedProjection, transforms.zoom)) {
	return false;
    }
    const auto view = staticView (transforms);
    if (!view) {
	return false;
    }
    m_transforms = transforms;
    m_baseLookAt = *view;
    if (!m_layerSelected) {
	setLayerProjection (1.0f);
    }
    return true;
}

void Camera::setLayerProjection (
    float layerZoom, const glm::vec3& origin, const glm::quat& orientation, bool selected
) {
    if (m_layerSelected != selected) {
	m_layerSelected = selected;
	m_zoom = 1.0f;
	m_projection = baseProjection ();
    }
    const auto& setting = m_camera.projection.zoom;
    const float commonZoom = setting ? setting->value->getFloat () : 1.0f;
    const float zoom = selected ? layerZoom : m_transforms.zoom;
    if (!applyZoom (zoom * commonZoom) && !applyZoom (zoom) && !applyZoom (commonZoom)) {
	applyZoom (1.0f);
    }
    if (!selected) {
	m_lookat = m_baseLookAt;
	return;
    }
    m_lookat = glm::mat4 (1.0f);
    // Invert the authored rotation, conjugated by the renderer's Y reflection.
    const auto rotation
	= glm::mat4_cast (glm::normalize (glm::quat { orientation.w, orientation.x, -orientation.y, orientation.z }));
    const auto view = glm::translate (rotation, -reflectY (origin));
    const auto clip = m_projection * view;
    for (int row = 0; row < 4; ++row) {
	if (!std::isfinite (clip[3][row])) {
	    return;
	}
    }
    m_lookat = view;
}

bool Camera::applyZoom (float zoom) {
    if (zoom == m_zoom) {
	return true;
    }
    const auto projection = scaledProjection (baseProjection (), zoom);
    if (!projection) {
	return false;
    }
    m_zoom = zoom;
    m_projection = *projection;
    return true;
}
