#pragma once

#include "WallpaperEngine/Render/Wallpapers/CScene.h"
#include <glm/gtc/quaternion.hpp>
#include <glm/mat4x4.hpp>
#include <glm/vec2.hpp>
#include <glm/vec3.hpp>

#include "WallpaperEngine/Data/Model/Wallpaper.h"

namespace WallpaperEngine::Render::Wallpapers {
class CScene;
}

namespace WallpaperEngine::Render {
using namespace WallpaperEngine::Data::Model;

class Camera {
public:
    struct Transforms {
	glm::vec3 eye;
	glm::vec3 center;
	glm::vec3 up;
	float zoom = 1.0f;
    };

    Camera (Wallpapers::CScene& scene, const SceneData::Camera& camera);
    ~Camera ();

    void setOrthogonalProjection (float width, float height, bool centerDepth);
    void setLayerProjection (
	float zoom, const glm::vec3& origin = {}, const glm::quat& orientation = { 1, 0, 0, 0 }, bool selected = false
    );
    [[nodiscard]] Transforms getStaticTransforms () const { return m_transforms; }
    bool setStaticTransforms (const Transforms& transforms);

    [[nodiscard]] const glm::vec3& getCenter () const;
    [[nodiscard]] const glm::vec3& getEye () const;
    [[nodiscard]] const glm::vec3& getUp () const;
    [[nodiscard]] const glm::mat4& getProjection () const;
    [[nodiscard]] const glm::mat4& getLookAt () const;
    [[nodiscard]] Wallpapers::CScene& getScene () const;
    [[nodiscard]] bool isOrthogonal () const;
    [[nodiscard]] float getWidth () const;
    [[nodiscard]] float getHeight () const;
    [[nodiscard]] float getFov () const;
    [[nodiscard]] float getNearZ () const;
    [[nodiscard]] float getFarZ () const;

private:
    bool applyZoom (float zoom);
    [[nodiscard]] const glm::mat4& baseProjection () const;

    float m_width;
    float m_height;
    bool m_isOrthogonal = false;
    glm::mat4 m_projection = {};
    glm::mat4 m_unzoomedProjection = {};
    glm::mat4 m_centeredProjection = {};
    bool m_layerSelected = false;
    float m_zoom = 1.0f;
    glm::mat4 m_baseLookAt = {};
    glm::mat4 m_lookat = {};
    Transforms m_transforms;
    const SceneData::Camera& m_camera;
    Wallpapers::CScene& m_scene;
};
} // namespace WallpaperEngine::Render
