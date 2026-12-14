#pragma once

#include "CRenderable.h"
#include "PuppetAnimation.h"
#include "WallpaperEngine/Render/CObject.h"
#include "WallpaperEngine/Render/Objects/Effects/CPass.h"
#include "WallpaperEngine/Render/Planning/ImagePlan.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"

#include "WallpaperEngine/Render/Shaders/Shader.h"

#include "../TextureProvider.h"
#include "WallpaperEngine/Scripting/ScriptableObject.h"

#include <array>
#include <glm/vec3.hpp>
#include <span>
#include <vector>

using namespace WallpaperEngine;
using namespace WallpaperEngine::Render;
using namespace WallpaperEngine::Scripting;
namespace WallpaperEngine::Render::Objects::Effects {
class CMaterial;
class CPass;
} // namespace WallpaperEngine::Render::Objects::Effects

namespace WallpaperEngine::Render::Objects {
class CImage final : public CRenderable, public ScriptableObject {
public:
    CImage (
	Wallpapers::CScene& scene, const Image& image, std::optional<Planning::ImagePlan> plan = std::nullopt,
	bool deferResources = false
    );
    ~CImage () override;

    void prepareResources ();
    void setup () override;
    void render () override;
    void releaseRenderTargets () const override;

    [[nodiscard]] const Image& getImage () const;
    [[nodiscard]] bool acceptsEvaluation () const { return m_initialized || (m_passPlan && !m_passPlan->renderable); }
    [[nodiscard]] const Planning::LoadedImagePuppet& getPuppet () const { return m_puppet; }
    [[nodiscard]] bool hasPuppetClock () const {
	// An imported track can carry a clock without any event markers.
	return !m_puppet.mesh.clips.empty () || !m_puppet.eventTracks.empty ();
    }
    void collectPuppetEvents (std::vector<Evaluation::CrossedPuppetEvent>& events, size_t limit);
    [[nodiscard]] std::optional<float> puppetClipTime (size_t layer, uint32_t clipId) const;
    [[nodiscard]] glm::vec2 getSize () const;
    [[nodiscard]] const std::string& getAlignment () const { return m_alignment; }
    void setAlignment (std::string alignment) { m_alignment = std::move (alignment); }
    [[nodiscard]] std::optional<glm::vec3> cursorLocalPosition (glm::vec3 position) const;

    [[nodiscard]] GLuint getSceneSpacePosition () const;
    [[nodiscard]] GLuint getCopySpacePosition () const;
    [[nodiscard]] GLuint getPassSpacePosition () const;
    [[nodiscard]] GLuint getTexCoordCopy () const;
    [[nodiscard]] GLuint getTexCoordPass () const;

    [[nodiscard]] const float& getBrightness () const override;
    [[nodiscard]] const float& getUserAlpha () const override;
    [[nodiscard]] const float& getAlpha () const override;
    [[nodiscard]] const glm::vec3& getColor () const override;
    [[nodiscard]] const glm::vec4& getColor4 () const override;
    [[nodiscard]] const glm::vec3& getCompositeColor () const override;

protected:
    void updateScreenSpacePosition ();

private:
    void uploadPuppetMesh ();
    void releaseBuffers ();
    void updatePuppetPositions ();
    void uploadPuppetPositions (std::span<const glm::vec3> positions, GLenum usage);
    void setMeshGeometry (Effects::CPass& pass);
    void updateDirectMeshMatrices (const glm::mat4& transform);
    ResolvedTransform updateGeometryBuffers ();
    [[nodiscard]] glm::vec2 resolveGeometrySize (float sceneWidth, float sceneHeight, glm::vec3& origin) const;
    void updateScenePosition (
	const glm::vec3& origin, const glm::vec2& size, const glm::vec3& scale, float sceneWidth, float sceneHeight
    );
    void uploadGeometryBuffers (const glm::vec2& size);
    void updateActivePasses ();
    void setupPasses ();
    [[nodiscard]] bool shouldRenderFinalPass (bool isLastPass) const;
    bool configurePassTarget (
	Effects::CPass* pass, std::shared_ptr<const CFBO>& drawTo,
	const std::shared_ptr<const TextureProvider>& asInput, std::shared_ptr<const TextureProvider>& effectInput,
	bool& inTargetEffectSequence
    );

    GLuint m_sceneSpacePosition = GL_NONE;
    GLuint m_copySpacePosition = GL_NONE;
    GLuint m_passSpacePosition = GL_NONE;
    GLuint m_texcoordCopy = GL_NONE;
    GLuint m_texcoordPass = GL_NONE;
    GLuint m_puppetSpacePosition = GL_NONE;
    GLuint m_puppetTexCoord = GL_NONE;
    GLuint m_puppetIndices = GL_NONE;
    Planning::LoadedImagePuppet m_puppet;
    std::vector<PuppetLayer> m_puppetLayers;
    std::vector<glm::vec3> m_puppetPositions;
    bool m_cliplessPuppetUploaded = false;
    std::optional<uint64_t> m_lastPuppetFrame;
    struct PuppetClock {
	uint32_t clipId;
	Evaluation::PuppetPlaybackClock clock;
	const Evaluation::PuppetEventTrack* track = nullptr;
	std::optional<float> duration = std::nullopt;
	bool looped = false;
    };
    std::vector<std::optional<PuppetClock>> m_puppetClocks;

    glm::mat4 m_modelViewProjectionScreen = {};
    glm::mat4 m_modelViewProjectionPuppet = {};
    glm::mat4 m_modelViewProjectionPass = {};
    glm::mat4 m_modelViewProjectionCopy = {};
    glm::mat4 m_modelViewProjectionScreenInverse = {};
    glm::mat4 m_modelViewProjectionPuppetInverse = {};
    glm::mat4 m_modelViewProjectionPassInverse = {};
    glm::mat4 m_modelViewProjectionCopyInverse = {};

    glm::mat4 m_modelMatrix = {};
    glm::mat4 m_viewProjectionMatrix = {};

    std::shared_ptr<const CFBO> m_mainFBO = nullptr;
    std::shared_ptr<const CFBO> m_subFBO = nullptr;
    bool m_textureInUse = false;

    const Image& m_image;
    std::string m_alignment;
    float m_renderAlpha = 1.0f;

    struct EffectVisibility {
	std::optional<uint32_t> timeline;
	bool visible = false;
    };
    std::vector<EffectVisibility> m_effectVisibility;
    std::optional<Planning::ImagePassPlan> m_passPlan;
    struct PreparedPassGroup {
	std::optional<size_t> effectIndex;
	std::vector<std::unique_ptr<Effects::CPass>> passes;
    };
    std::vector<PreparedPassGroup> m_passGroups;
    std::vector<Effects::CPass*> m_activePasses;
    std::vector<Effects::CPass*> m_nextPasses;

    glm::vec4 m_pos = {};
    glm::vec3 m_sceneCenter = {};
    glm::vec2 m_size = {};

    bool m_initialized = false;

    template <size_t Count> struct UploadedGeometry {
	std::array<GLfloat, Count> vertices;
	bool confirmed = false;
    };
    template <size_t Count>
    static void
    allocateGeometryBuffer (GLuint& buffer, const GLfloat (&vertices)[Count], UploadedGeometry<Count>& uploaded);
    template <size_t Count>
    static void
    uploadChangedGeometry (GLuint buffer, const GLfloat (&vertices)[Count], UploadedGeometry<Count>& previous);

    UploadedGeometry<18> m_uploadedScenePositions;
    UploadedGeometry<18> m_uploadedCopyPositions;
    UploadedGeometry<12> m_uploadedCopyUV;
};
} // namespace WallpaperEngine::Render::Objects
