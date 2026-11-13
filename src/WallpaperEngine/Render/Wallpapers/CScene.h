#pragma once

#include <functional>
#include <set>

#include "WallpaperEngine/Render/Camera.h"

#include "WallpaperEngine/Render/CWallpaper.h"
#include "WallpaperEngine/Render/Evaluation/FrameExchange.h"
#include "WallpaperEngine/Scripting/ScriptEngine.h"

namespace WallpaperEngine::Render {
class Camera;
class CObject;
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

    [[nodiscard]] Scripting::ScriptEngine& getScriptEngine () const;
    [[nodiscard]] Camera& getCamera () const;

    [[nodiscard]] const Scene& getScene () const;
    [[nodiscard]] Planning::BorrowedPrograms* getBorrowedPrograms () const { return m_programs; }

    [[nodiscard]] int getWidth () const override;
    [[nodiscard]] int getHeight () const override;

    // Values supplied by the host for the current frame.
    [[nodiscard]] float getTime () const;
    [[nodiscard]] float getDeltaTime () const;
    [[nodiscard]] float getFps () const;

    const glm::vec2* getMousePosition () const;
    const glm::vec2* getMousePositionLast () const;
    const glm::vec2* getMousePositionNormalized () const;
    const glm::vec2* getParallaxDisplacement () const;

    [[nodiscard]] const std::vector<CObject*>& getObjectsByRenderOrder () const;
    [[nodiscard]] const CObject* getObject (int id) const;

    using EvaluateFrame = std::function<std::vector<uint8_t> (const std::vector<uint8_t>&, size_t)>;
    void setEvaluator (Evaluation::AssetLayout layout, EvaluateFrame evaluate);
    // Null denotes a legacy scene or a synthetic object outside the authored roster.
    [[nodiscard]] const Evaluation::FrameObject* evaluatedObject (const Object& object) const;
    void refreshEvaluation ();

protected:
    void renderFrame (const glm::ivec4& viewport) override;
    void updateMouse (const glm::ivec4& viewport);

    friend class CWallpaper;

private:
    Render::CObject* createObject (const Object& object);
    std::unique_ptr<Render::CObject> dispatchObjectType (const Object& object);
    void addObjectToRenderOrder (const Object& object);
    void clearObjects ();
    void evaluateFrame (uint64_t frame, bool refresh);

    struct Evaluator {
        Evaluation::AssetLayout layout;
        EvaluateFrame evaluate;
        std::map<const Object*, size_t> slots;
        size_t outputBytes;
        std::optional<uint64_t> attempted;
        uint64_t revision = 0;
        std::vector<Evaluation::InputObject> input;
        std::optional<Evaluation::EvaluatedFrame> frame;
    };
    std::optional<Evaluator> m_evaluator;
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
    glm::vec2 m_mousePosition = {};
    glm::vec2 m_mousePositionLast = {};
    glm::vec2 m_mousePositionNormalized = {};
    glm::vec2 m_parallaxDisplacement = {};
    std::shared_ptr<const CFBO> _rt_4FrameBuffer = nullptr;
    std::shared_ptr<const CFBO> _rt_8FrameBuffer = nullptr;
    std::shared_ptr<const CFBO> _rt_Bloom = nullptr;
    std::shared_ptr<const CFBO> _rt_shadowAtlas = nullptr;
};
} // namespace WallpaperEngine::Render::Wallpaper
