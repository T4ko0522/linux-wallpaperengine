#pragma once

#include "Adapters/VectorAdapter.h"
#include "ConsoleObject.h"
#include "EngineObject.h"
#include "InputObject.h"
#include "Modules/ScriptModule.h"
#include "SceneObject.h"

#include <array>
#include <cstdint>
#include <future>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <variant>
#include <vector>

#include "WallpaperEngine/Data/Model/DynamicValue.h"
#include "WallpaperEngine/Data/Model/Types.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Media/MediaSource.h"

namespace WallpaperEngine::Media {
class MediaSource;
}
extern "C" {
#include "quickjs.h"
}

namespace WallpaperEngine::Render::Wallpapers {
class CScene;
}

namespace WallpaperEngine::Scripting {
class ScriptPropertiesObject;
namespace Adapters {
    class ScriptableObjectAdapter;
}
using namespace WallpaperEngine::Data::Model;

// Opaque handle returned by createLayerScript. 0 means invalid / not created.
using ScriptLayerHandle = int;
static constexpr ScriptLayerHandle kInvalidLayerHandle = 0;

class ScriptEngine {
public:
    enum class Target { Layer, Effect };
    enum class Atom : size_t {
	Update,
	TextLayers,
	Init,
	Tick,
	Destroy,
	ThisLayer,
	Text,
	Play,
	Pause,
	Stop,
	IsPlaying,
	GetFrame,
	SetFrame,
	Join,
	FrameCount,
	Duration,
	Rate,
	Count
    };

    static constexpr const char* atomName (Atom name) { return s_atomNames[static_cast<size_t> (name)]; }
    JSAtom atom (Atom name) const { return m_atoms[static_cast<size_t> (name)]; }

    struct LoadedModule {
	DynamicValue& value;
	JSValue module;
	std::weak_ptr<const bool> layerLifetime;
	int layerId;
	std::optional<uint64_t> propertyRevision;
    };
    struct JSObjectAdapters {
	std::unique_ptr<Adapters::VectorAdapter<4>> vec4;
	std::unique_ptr<Adapters::VectorAdapter<3>> vec3;
	std::unique_ptr<Adapters::VectorAdapter<2>> vec2;
	std::unique_ptr<Adapters::ScriptableObjectAdapter> object;
    };

    ~ScriptEngine ();
    ScriptEngine (Render::Wallpapers::CScene& scene, Media::MediaSource& mediaSource);
    ScriptEngine (const ScriptEngine&) = delete;
    ScriptEngine& operator= (const ScriptEngine&) = delete;

    JSRuntime* getRuntime () const { return m_runtime; }
    JSContext* getContext () const { return m_context; }
    JSValue getGlobalThis () const { return m_globalThis; }
    LoadedModule* getRunningModule () const { return m_runningModule; }
    const ScriptPropertiesObject* getScriptPropertiesObject () const { return m_scriptPropertiesObject.get (); }
    JSValue dynamicToJs (DynamicValue& value) const;
    void writeJsValue (JSValueConst value, DynamicValue& destination) const;

    /**
     * Load a property script and keep its current value for subsequent callbacks.
     * The Effect target binds thisObject.visible to that value.
     */
    void queueScript (
	const std::string& key, DynamicValue& currentValue, ScriptableObject& object, Target target = Target::Layer
    );

    /**
     * Runs a frame tick in the javascript engine. Dispatches any pending events,
     * timeouts, intervals AND calls any update() functions.
     */
    void tick ();
    glm::vec3 inputCursorWorldPosition () const { return m_cursorWorld.value_or (glm::vec3 (0)); }
    bool inputCursorLeftDown () const { return m_cursorDown; }
    JSValue registerAudioBuffers (int argc, JSValueConst* argv);
    void userPropertyChanged (const std::string& name);
    uint32_t
    registerTimelineEvents (const TimelineEvents& track, const ScriptableObject& layer, const std::string& key);
    std::map<std::string, uint32_t> registerShaderTimelines (
	const ScriptableObject& layer, const ShaderConstantMap& material, const ShaderConstantMap& overrides
    );
    std::optional<uint32_t> findAnimation (int layerId, std::string_view name) const;
    void playAnimation (uint32_t id);
    std::optional<float> timelineElapsed (const TimelineEvents& track) const;
    std::optional<float> timelineElapsed (uint32_t id) const;

    // -------------------------------------------------------------------
    // Layer-script API (Phase 2 — dynamic text)
    // -------------------------------------------------------------------
    //
    // Wallpaper Engine text-object scripts follow a lifecycle pattern that
    // cannot be evaluated with the simple `update(value) -> value` contract
    // above. They typically look like:
    //
    //   'use strict';
    //   export var scriptProperties = createScriptProperties()…finish();
    //   export function init()   { /* subscribe to events, cache data    */ }
    //   export function update() { thisLayer.text = computeCurrentText(); }
    //
    // The script mutates a `thisLayer` object in place instead of returning
    // a value, and lifecycle functions are optional. The API below keeps
    // per-layer state alive across frames so `init()` runs once and
    // `update()` re-runs every tick.

    /**
     * Create a persistent "layer script" from a WE text-object script.
     *
     * @param scriptSource The full JS script text.
     * @param initialScriptProps Initial values for scriptProperties entries.
     *        Ownership stays with the caller; we only snapshot current values.
     * @param initialText Initial value of `thisLayer.text` (usually the
     *        static placeholder carried in the JSON).
     * @return A positive handle, or kInvalidLayerHandle if evaluation failed.
     */
    ScriptLayerHandle createLayerScript (
	const std::string& scriptSource, std::map<std::string, UserSettingUniquePtr>& initialScriptProps,
	const std::string& initialText, ScriptableObject& object
    );

    /**
     * Advance a layer by one frame.
     *
     * On the first call, invokes `init()` (if defined) before `update()`.
     * Layer clock reads use the current scene frame.
     * Silently no-ops if the handle is invalid.
     */
    void tickLayer (ScriptLayerHandle handle);

    /**
     * Read the current value of `thisLayer.text` for the given layer.
     * Returns an empty string if the handle is invalid.
     */
    std::string layerText (ScriptLayerHandle handle);

    /**
     * Tear down a layer: invokes `destroy()` (if defined) and frees state.
     */
    void destroyLayer (ScriptLayerHandle handle);

    const JSObjectAdapters& getAdapters () const { return m_adapters; }
    const Render::Wallpapers::CScene& getScene () const { return m_scene; }
    const std::map<std::string, std::unique_ptr<Modules::ScriptModule>>& getModules () const { return m_modules; }

private:
    static constexpr size_t s_atomCount = static_cast<size_t> (Atom::Count);
    static constexpr std::array s_atomNames { "update",    "__textLayers", "_init",    "_tick", "_destroy",
					      "thisLayer", "text",         "play",     "pause", "stop",
					      "isPlaying", "getFrame",     "setFrame", "join",  "frameCount",
					      "duration",  "rate" };
    static_assert (s_atomNames.size () == s_atomCount);
    static JSValue effectVisibility (
	JSContext* ctx, JSValueConst receiver, int argc, JSValueConst* argv, int write, JSValueConst* data
    );
    JSValue effectObject (const std::string& key) const;

    JSValue call (JSValue module, int argc, JSValueConst argv[], const char* name);

    void installBuiltins ();
    void releaseScript ();

    struct LayerUpdates;
    LayerUpdates& scheduleLayer (int layerId);
    void refreshLayerOrder ();
    void dispatchTimelineEvents ();
    void dispatchCursorEvents ();
    void dispatchCursorSample (glm::dvec2 position, bool leftDown);
    void callPropertyScript (LoadedModule& module, const char* hook);
    template <typename VisitModule, typename VisitText>
    void visitLayerScripts (int layerId, const VisitModule& visitModule, const VisitText& visitText);
    template <typename VisitModule, typename VisitText>
    void visitLayerScripts (const LayerUpdates& updates, const VisitModule& visitModule, const VisitText& visitText);
    void applyUserProperties (JSValue script, std::optional<uint64_t>& revision);
    JSValue userPropertyValue (Property& property) const;

    void notifyMediaUpdate (const Media::MediaSource::MediaInfo& media);
    void notifyMediaThumbnail ();
    void dispatchMediaEvent (const char* name, JSValue event);

    // Installs globalThis.__layers and related helpers. Called lazily.
    void ensureLayerRegistry ();

    JSRuntime* m_runtime = nullptr;
    JSContext* m_context = nullptr;
    JSValue m_globalThis = JS_UNDEFINED;
    JSValue m_tickTimers = JS_UNDEFINED;
    Render::Wallpapers::CScene& m_scene;
    Media::MediaSource::MediaInfo m_mediaInfo;
    std::unique_ptr<EngineObject> m_engineObject;
    std::unique_ptr<InputObject> m_inputObject;
    std::unique_ptr<SceneObject> m_sceneObject;
    std::unique_ptr<ConsoleObject> m_consoleObject;
    std::unique_ptr<ScriptPropertiesObject> m_scriptPropertiesObject;

    std::map<std::string, std::unique_ptr<Modules::ScriptModule>> m_modules = {};
    std::map<std::string, LoadedModule, std::less<>> m_scriptModules = {};
    using ScheduledScript = std::variant<LoadedModule*, ScriptLayerHandle>;
    struct LayerUpdates {
	std::map<std::string_view, ScheduledScript> properties;
	std::vector<LoadedModule*> effects;
    };
    std::map<int, LayerUpdates> m_layerUpdates;
    std::vector<const LayerUpdates*> m_scriptLayerOrder;
    bool m_layerOrderDirty = false;

    struct TimelineCursor {
	const TimelineEvents& track;
	std::weak_ptr<const bool> layerLifetime;
	int layerId;
	std::optional<float> started;
	std::string key;
	bool shaderConstant = false;
	std::optional<uint32_t> shaderParent = std::nullopt;
	double cycle = 0;
	size_t next = 0;
	std::vector<uint64_t> dueFrames {};
    };
    const TimelineCursor* timelineParent (const TimelineCursor& child) const;
    const TimelineCursor* timelineClock (const TimelineCursor& cursor) const;
    std::vector<TimelineCursor> m_timelineCursors;
    std::multimap<const TimelineEvents*, uint32_t> m_shaderOverrideCursors;
    LoadedModule* m_runningModule = nullptr;
    std::vector<LoadedModule*> m_pendingInitializers;

    struct CursorLayer {
	bool hovered = false;
	bool pressed = false;
	glm::vec3 local = {};
    };
    std::map<int, CursorLayer> m_cursorLayers;
    std::optional<glm::vec3> m_cursorWorld;
    bool m_cursorDown = false;

    ScriptLayerHandle m_nextLayerId = 1;
    bool m_layerRegistryReady = false;
    struct LayerState {
	int layerId;
	bool initialized = false;
	std::optional<uint64_t> propertyRevision;
    };
    std::map<ScriptLayerHandle, LayerState> m_layers;
    bool m_userPropertiesPending = false;
    uint64_t m_propertyRevision = 0;
    std::map<std::string, uint64_t> m_userPropertyRevisions;
    Media::MediaSource& m_mediaSource;
    using MediaSubscription = Data::Utils::ScopeGuard<std::function<void ()>>;
    std::optional<MediaSubscription> m_mediaSubscription;
    std::optional<MediaSubscription> m_albumArtSubscription;

    JSObjectAdapters m_adapters;
    std::array<JSAtom, s_atomCount> m_atoms {};
};
} // namespace WallpaperEngine::Scripting
