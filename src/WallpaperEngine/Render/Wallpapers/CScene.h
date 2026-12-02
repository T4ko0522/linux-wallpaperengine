#pragma once

#include <functional>
#include <set>
#include <span>

#include "WallpaperEngine/Render/Camera.h"
#include "wallpaperengine/scene.h"

#include "WallpaperEngine/Render/CWallpaper.h"
#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"
#include "WallpaperEngine/Scripting/ScriptEngine.h"

namespace WallpaperEngine::Render {
class Camera;
class CObject;
namespace Objects {
    class CImage;
}
namespace Planning {
    class BorrowedPrograms;
}
}

namespace WallpaperEngine::Render::Wallpapers {
using namespace WallpaperEngine::Data::Model;

class CScene final : public CWallpaper {
public:
    CScene (
	const Wallpaper& wallpaper, RenderContext& context, AudioContext& audioContext,
	const WallpaperState::TextureUVsScaling& scalingMode, const uint32_t& clampMode,
	Planning::BorrowedPrograms* programs = nullptr
    );

    ~CScene () override;
    std::shared_ptr<CFBO> refractFramebuffer ();

    [[nodiscard]] Scripting::ScriptEngine& getScriptEngine () const;
    [[nodiscard]] Camera& getCamera () const;

    [[nodiscard]] const Scene& getScene () const;
    [[nodiscard]] Planning::BorrowedPrograms* getBorrowedPrograms () const { return m_programs; }

    [[nodiscard]] int getWidth () const override;
    [[nodiscard]] int getHeight () const override;

    // Values supplied by the host for the current frame.
    [[nodiscard]] float getTime () const;
    [[nodiscard]] std::vector<Evaluation::CrossedPuppetEvent> collectPuppetEvents ();
    [[nodiscard]] float getDeltaTime () const;
    [[nodiscard]] float getFps () const;

    const glm::vec2* getMousePosition () const;
    const glm::vec2* getMousePositionLast () const;
    const glm::vec2* getMousePositionNormalized () const;
    const glm::vec2* getParallaxDisplacement () const;

    [[nodiscard]] const std::vector<CObject*>& getObjectsByRenderOrder () const;
    [[nodiscard]] const CObject* getObject (int id) const;
    [[nodiscard]] std::optional<glm::vec3> cursorWorldPosition (glm::dvec2 position) const;
    void setCursorSamples (std::span<const lwe_scene_pointer_sample> samples);
    std::vector<lwe_scene_pointer_sample> takeCursorSamples ();

    // Returned bytes remain valid until the next evaluation or callback destruction.
    using EvaluateFrame = std::function<std::span<const uint8_t> (const std::vector<uint8_t>&, size_t)>;
    void setEvaluator (Evaluation::AssetLayout layout, EvaluateFrame evaluate);
    using EvaluateUniform
	= std::function<std::optional<std::array<float, 4>> (int32_t, std::string_view, std::string_view, float)>;
    EvaluateUniform evaluateUniform;
    using EvaluateEffectVisibility = std::function<std::optional<bool> (int32_t, uint32_t, float, bool)>;
    EvaluateEffectVisibility evaluateEffectVisibility;
    using SelectTimelineEvents = std::function<size_t (
	uint32_t mode, uint32_t fps, uint32_t length, float elapsed, std::span<const uint64_t> dueFrames,
	lwe_scene_timeline_event_cursor& cursor, std::span<lwe_scene_timeline_event_range> ranges
    )>;
    SelectTimelineEvents selectTimelineEvents;
    struct ParticleEvaluator {
	std::function<lwe_scene_particle_output (const lwe_scene_particle_input&)> evaluate;
	std::function<void (const lwe_scene_particle_step&, std::span<lwe_scene_particle_row>)> step;
	std::function<void (const lwe_scene_particle_curve&, std::span<lwe_scene_particle_curve_row>)> curve;
	std::function<void (const lwe_scene_particle_oscillation&, std::span<lwe_scene_particle_oscillation_row>)>
	    oscillate;
	std::function<void (bool, std::span<lwe_scene_particle_event_row>, lwe_scene_particle_draw_random, void*)>
	    events;
	std::function<
	    void (std::span<const lwe_scene_particle_follow_source>, std::span<lwe_scene_particle_follow_row>)>
	    follow;
	std::function<std::array<float, 3> (const lwe_scene_particle_initializer&)> initialize;
    };
    void setParticleEvaluator (ParticleEvaluator evaluator);
    [[nodiscard]] const std::optional<ParticleEvaluator>& particleEvaluator () const { return m_particleEvaluator; }
    using EvaluateParticleAnimation
	= std::function<void (const lwe_scene_particle_animation&, std::span<lwe_scene_particle_animation_row>)>;
    EvaluateParticleAnimation evaluateParticleAnimation;
    using EvaluateTextureAnimation = std::function<uint32_t (double, std::span<const float>, std::span<const float>)>;
    EvaluateTextureAnimation evaluateTextureAnimation;
    // Null denotes a legacy scene or a synthetic object outside the authored roster.
    [[nodiscard]] const Evaluation::FrameObject* evaluatedObject (const Object& object) const;

protected:
    void renderFrame (const glm::ivec4& viewport) override;
    void updateMouse (const glm::ivec4& viewport);

    friend class CWallpaper;

private:
    Render::CObject* createObject (const Object& object);
    void buildImportedObjects (const Evaluation::ImportedObjectOrder& order);
    std::unique_ptr<Render::CObject> dispatchObjectType (const Object& object, bool deferResources = false);
    bool setupObject (Render::CObject& object);
    void addObjectToRenderOrder (const Object& object);
    void clearObjects ();
    void evaluateFrame (uint64_t frame);

    struct Evaluator {
	Evaluation::AssetLayout layout;
	EvaluateFrame evaluate;
	std::map<const Object*, size_t> slots;
	size_t outputBytes;
	std::optional<uint64_t> attempted;
	std::optional<Evaluation::EvaluatedFrame> frame;
    };
    std::optional<Evaluator> m_evaluator;
    std::optional<ParticleEvaluator> m_particleEvaluator;
    bool m_renderAttempted = false;

    std::unique_ptr<Scripting::ScriptEngine> m_scriptEngine;
    Planning::BorrowedPrograms* m_programs;
    std::unique_ptr<Camera> m_camera;
    ObjectUniquePtr m_bloomObjectData;
    CObject* m_bloomObject = nullptr;
    std::set<int> m_creatingObjects;
    std::map<int, std::unique_ptr<CObject>> m_objects;
    std::vector<CObject*> m_objectsByRenderOrder = {};
    std::vector<DynamicValue*> m_scriptedValues = {};
    glm::ivec4 m_cursorViewport { 0, 0, 0, 0 };
    std::vector<lwe_scene_pointer_sample> m_cursorSamples;
    glm::vec2 m_mousePosition = {};
    glm::vec2 m_mousePositionLast = {};
    glm::vec2 m_mousePositionNormalized = {};
    glm::vec2 m_parallaxDisplacement = {};
    std::shared_ptr<const CFBO> _rt_4FrameBuffer = nullptr;
    std::shared_ptr<const CFBO> _rt_8FrameBuffer = nullptr;
    std::shared_ptr<const CFBO> _rt_Bloom = nullptr;
    std::shared_ptr<const CFBO> _rt_shadowAtlas = nullptr;
    std::vector<Objects::CImage*> m_puppetClockImages;
    // Particles own the shared snapshot only while a refraction pass is alive.
    std::weak_ptr<CFBO> m_refractFramebuffer;
};
} // namespace WallpaperEngine::Render::Wallpaper
