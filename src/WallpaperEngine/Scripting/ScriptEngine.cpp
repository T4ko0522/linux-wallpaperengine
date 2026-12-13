#include "ScriptEngine.h"

#include "Adapters/ScriptableObjectAdapter.h"
#include "Modules/ColorModule.h"
#include "Modules/MathModule.h"
#include "Modules/ScriptModule.h"
#include "ScriptPropertiesObject.h"
#include "ScriptableObject.h"
#include "WallpaperEngine/Audio/AudioContext.h"
#include "WallpaperEngine/Audio/Drivers/Recorders/PlaybackRecorder.h"
#include "WallpaperEngine/Data/Model/Project.h"
#include "WallpaperEngine/Data/Model/Property.h"
#include "WallpaperEngine/Data/Model/UserSetting.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Logging/Log.h"
#include "WallpaperEngine/Render/AlbumTexture.h"
#include "WallpaperEngine/Render/CObject.h"
#include "WallpaperEngine/Render/Objects/CImage.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"
#include "WallpaperEngine/Scripting/Builtins.generated.h"
#include "quickjs.h"

#include <algorithm>
#include <array>
#include <cerrno>
#include <cmath>
#include <cstring>
#include <ctime>
#include <future>
#include <limits>
#include <optional>
#include <poll.h>
#include <ranges>
#include <signal.h>
#include <spawn.h>
#include <sstream>
#include <string_view>
#include <sys/wait.h>
#include <type_traits>
#include <unistd.h>
#include <utility>
#include <vector>

namespace WallpaperEngine::Render::Objects {
class CSound;
}
using namespace WallpaperEngine::Scripting;
using namespace WallpaperEngine::Data::Model;

extern char** environ;

namespace {
constexpr std::array cursorHooks {
    "cursorEnter", "cursorLeave", "cursorMove", "cursorDown", "cursorUp", "cursorClick"
};
}

void scriptengine_dump (JSContext* ctx, JSValueConst obj) {
    JSPropertyEnum* props;
    uint32_t len;

    if (JS_GetOwnPropertyNames (ctx, &props, &len, obj, JS_GPN_STRING_MASK | JS_GPN_SYMBOL_MASK) < 0) {
	return;
    }

    for (uint32_t i = 0; i < len; ++i) {
	const char* name = JS_AtomToCString (ctx, props[i].atom);

	JSValue val = JS_GetProperty (ctx, obj, props[i].atom);

	const char* value_str = JS_ToCString (ctx, val);

	printf ("%s = %s\n", name, value_str ? value_str : "<non-string>");

	JS_FreeCString (ctx, value_str);
	JS_FreeValue (ctx, val);
	JS_FreeCString (ctx, name);
    }

    js_free (ctx, props);
}

JSModuleDef* scriptengine_module_loader (JSContext* ctx, const char* module, void* opaque) {
    const auto* scriptEngine = static_cast<ScriptEngine*> (opaque);

    const auto& modules = scriptEngine->getModules ();
    const auto it = modules.find (module);

    if (it == modules.end ()) {
	return nullptr;
    }

    return it->second->getDefinition ();
}

JSValue ScriptEngine::dynamicToJs (DynamicValue& value) const {
    switch (value.getType ()) {
	case DynamicValue::Null:
	    return JS_NULL;
	case DynamicValue::String:
	    return JS_NewString (this->m_context, value.getString ().c_str ());
	case DynamicValue::Float:
	    return JS_NewFloat64 (this->m_context, value.getFloat ());
	case DynamicValue::Int:
	    return JS_NewInt32 (this->m_context, value.getInt ());
	case DynamicValue::Boolean:
	    return JS_NewBool (this->m_context, value.getBool ());
	case DynamicValue::Vec2:
	    return this->m_adapters.vec2->instantiate (value);
	case DynamicValue::Vec3:
	    return this->m_adapters.vec3->instantiate (value);
	case DynamicValue::Vec4:
	    return this->m_adapters.vec4->instantiate (value);
	default:
	    return JS_UNDEFINED;
    }
}

void ScriptEngine::writeJsValue (JSValueConst val, DynamicValue& source) const {
    auto* ctx = this->m_context;
    if (JS_IsException (val)) {
	return;
    }

    // scalar types returned directly
    int tag = JS_VALUE_GET_TAG (val);

    if (tag == JS_TAG_UNDEFINED) {
	return; // Scripts can update the property in place without returning a value.
    }
    if (tag == JS_TAG_UNINITIALIZED || tag == JS_TAG_NULL) {
	source.update (DynamicValue::UpdateSource::Script);
	return;
    }

    if (tag == JS_TAG_INT) {
	source.update (JS_VALUE_GET_INT (val), DynamicValue::UpdateSource::Script);
	return;
    }

    if (tag == JS_TAG_BOOL) {
	source.update (static_cast<bool> (JS_VALUE_GET_BOOL (val)), DynamicValue::UpdateSource::Script);
	return;
    }

    const auto fitsInt = [] (double value) {
	return value >= std::numeric_limits<int>::min () && value <= std::numeric_limits<int>::max ();
    };
    if (JS_TAG_IS_FLOAT64 (tag)) {
	const auto value = JS_VALUE_GET_FLOAT64 (val);
	if (fitsInt (value)) {
	    const auto converted = static_cast<float> (value);
	    if (fitsInt (converted)) {
		source.update (converted, DynamicValue::UpdateSource::Script);
	    }
	}
	return;
    }

    if (tag == JS_TAG_STRING) {
	const char* str = JS_ToCString (ctx, val);
	source.update (str == nullptr ? "" : str, DynamicValue::UpdateSource::Script);
	JS_FreeCString (ctx, str);
	return;
    }

    if (tag == JS_TAG_OBJECT) {
	JSValue x = JS_GetPropertyStr (ctx, val, "x");
	JSValue y = JS_GetPropertyStr (ctx, val, "y");
	JSValue z = JS_GetPropertyStr (ctx, val, "z");
	JSValue w = JS_GetPropertyStr (ctx, val, "w");
	ScopeGuard guard ([=] {
	    JS_FreeValue (ctx, x);
	    JS_FreeValue (ctx, y);
	    JS_FreeValue (ctx, z);
	    JS_FreeValue (ctx, w);
	});

	if (JS_IsException (x) || JS_IsException (y) || JS_IsException (z) || JS_IsException (w)) {
	    JS_FreeValue (ctx, JS_GetException (ctx));
	    return;
	}
	if (!JS_IsNumber (x) || !JS_IsNumber (y)) {
	    return;
	}

	const auto component = [] (JSValue value) -> double {
	    return JS_VALUE_GET_TAG (value) == JS_TAG_INT ? JS_VALUE_GET_INT (value) : JS_VALUE_GET_FLOAT64 (value);
	};
	const auto fitsFloat = [] (double value) { return std::abs (value) <= std::numeric_limits<float>::max (); };
	const auto xValue = component (x);
	const auto yValue = component (y);
	if (!fitsInt (xValue) || !fitsInt (static_cast<float> (xValue)) || !fitsFloat (yValue)) {
	    return;
	}
	if (!JS_IsNumber (z)) {
	    source.update (glm::vec2 (xValue, yValue), DynamicValue::Script);
	    return;
	}
	const auto zValue = component (z);
	if (!fitsFloat (zValue)) {
	    return;
	}
	if (!JS_IsNumber (w)) {
	    source.update (glm::vec3 (xValue, yValue, zValue), DynamicValue::Script);
	    return;
	}
	const auto wValue = component (w);
	if (fitsFloat (wValue)) {
	    source.update (glm::vec4 (xValue, yValue, zValue, wValue), DynamicValue::Script);
	}
    }
}

ScriptEngine::ScriptEngine (Wallpapers::CScene& scene, Media::MediaSource& mediaSource) :
    m_scene (scene), m_mediaSource (mediaSource) {
    WallpaperEngine::Data::Utils::ScopeGuard rollback ([this] { this->releaseScript (); });
    this->m_runtime = JS_NewRuntime ();

    if (!this->m_runtime) {
	sLog.exception ("ScriptEngine: Failed to create JS runtime");
    }

    // debug leaks on termination
    JS_SetDumpFlags (this->m_runtime, JS_DUMP_LEAKS);

    this->m_context = JS_NewContext (this->m_runtime);

    if (!this->m_context) {
	sLog.exception ("ScriptEngine: Failed to create JS context");
    }

    JS_SetContextOpaque (this->m_context, this);
    this->m_globalThis = JS_GetGlobalObject (this->m_context);
    for (size_t i = 0; i < s_atomNames.size (); ++i) {
	this->m_atoms[i] = JS_NewAtom (this->m_context, s_atomNames[i]);
	if (this->m_atoms[i] == JS_ATOM_NULL) {
	    sLog.exception ("ScriptEngine: Failed to intern property name ", s_atomNames[i]);
	}
    }

    this->m_adapters = {
	.vec4 = std::unique_ptr<Adapters::VectorAdapter<4>> (new Adapters::VectorAdapter<4> (this->m_context)),
	.vec3 = std::unique_ptr<Adapters::VectorAdapter<3>> (new Adapters::VectorAdapter<3> (this->m_context)),
	.vec2 = std::unique_ptr<Adapters::VectorAdapter<2>> (new Adapters::VectorAdapter<2> (this->m_context)),
	.object
	= std::unique_ptr<Adapters::ScriptableObjectAdapter> (new Adapters::ScriptableObjectAdapter (*this, "ILayer")),
    };

    this->m_engineObject = std::make_unique<EngineObject> (*this);
    this->m_inputObject = std::make_unique<InputObject> (*this, scene);
    this->m_sceneObject = std::make_unique<SceneObject> (*this, scene);
    this->m_consoleObject = std::make_unique<ConsoleObject> (*this, scene);
    this->m_scriptPropertiesObject = std::make_unique<ScriptPropertiesObject> (*this);

    auto wemath = std::make_unique<Modules::MathModule> (*this);
    auto wecolor = std::make_unique<Modules::ColorModule> (*this);

    this->m_modules.emplace (wemath->getName (), std::move (wemath));
    this->m_modules.emplace (wecolor->getName (), std::move (wecolor));

    JS_SetModuleLoaderFunc (this->m_runtime, nullptr, scriptengine_module_loader, this);
    // setup scene objects and other things
    this->installBuiltins ();
    // getInstance() borrows the wrapper's reference. The global property consumes its own.
    const auto publishInstance = [this] (const char* name, JSValueConst instance) {
	if (!JS_IsObject (instance)
	    || JS_DefinePropertyValueStr (
		   this->m_context, this->m_globalThis, name, JS_DupValue (this->m_context, instance),
		   JS_PROP_ENUMERABLE
	       ) != 1) {
	    sLog.exception ("ScriptEngine: Could not publish ", name);
	}
    };
    publishInstance ("engine", this->m_engineObject->getInstance ());
    publishInstance ("input", this->m_inputObject->getInstance ());
    publishInstance ("thisScene", this->m_sceneObject->getInstance ());
    publishInstance ("console", this->m_consoleObject->getInstance ());
    JS_DefinePropertyValueStr (
	this->m_context, this->m_globalThis, "shared", JS_NewObject (this->m_context), JS_PROP_ENUMERABLE
    );

    this->m_mediaSubscription.emplace (mediaSource.addMetadataListener (
	[this] (const Media::MediaSource::MediaInfo& info) { this->notifyMediaUpdate (info); }
    ));
    this->m_albumArtSubscription.emplace (mediaSource.addAlbumArtListener (
	[this] (const Media::MediaSource::MediaInfo&) { this->notifyMediaThumbnail (); }
    ));
    rollback.cancel ();
}

ScriptEngine::~ScriptEngine () { this->releaseScript (); }

void ScriptEngine::releaseScript () {
    this->m_mediaSubscription.reset ();
    this->m_albumArtSubscription.reset ();

    for (const auto& module : this->m_scriptModules | std::views::values) {
	JS_FreeValue (this->m_context, module.module);
    }

    if (this->m_context) {
	JS_FreeValue (this->m_context, this->m_tickTimers);
	JS_FreeValue (this->m_context, this->m_globalThis);
	for (const auto name : this->m_atoms) {
	    JS_FreeAtom (this->m_context, name);
	}
    }

    this->m_consoleObject.reset ();
    this->m_engineObject.reset ();
    this->m_inputObject.reset ();
    this->m_sceneObject.reset ();
    this->m_scriptPropertiesObject.reset ();
    this->m_modules.clear ();
    this->m_scriptLayerOrder.clear ();
    this->m_layerUpdates.clear ();
    this->m_scriptModules.clear ();
    if (m_adapters.object) {
	m_adapters.object->clear ();
    }

    if (this->m_context) {
	JS_FreeContext (this->m_context);
    }
    if (this->m_runtime) {
	JS_FreeRuntime (this->m_runtime);
    }

    // Vector finalizers access their adapter to release temporary values.
    this->m_adapters.vec4.reset ();
    this->m_adapters.vec3.reset ();
    this->m_adapters.vec2.reset ();
    this->m_adapters.object.reset ();
}

/// Helper to check for and log JS exceptions
static void logJSException (JSContext* ctx, const char* context) {
    const auto exception = JS_GetException (ctx);
    ScopeGuard release ([&] { JS_FreeValue (ctx, exception); });
    const char* message = JS_ToCString (ctx, exception);
    ScopeGuard releaseMessage ([&] { JS_FreeCString (ctx, message); });
    if (!message) {
	// A thrown object's toString can itself throw.
	JS_FreeValue (ctx, JS_GetException (ctx));
    }
    sLog.error ("ScriptEngine [", context, "]: ", message ? message : "<unprintable exception>");
}

namespace {
JSValue readSceneUnixTime (JSContext* ctx, JSValueConst, int, JSValueConst*) {
    const auto& scene = static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx))->getScene ();
    return JS_NewInt64 (ctx, scene.getContext ().getFrame ().unixTimeMs);
}

JSValue readSceneElapsedTime (JSContext* ctx, JSValueConst, int, JSValueConst*) {
    const auto& scene = static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx))->getScene ();
    return JS_NewFloat64 (ctx, scene.getTime ());
}
}

void ScriptEngine::installBuiltins () {
    const auto installer = JS_Eval (
	this->m_context, SCENE_SCRIPT_BUILTINS, strlen (SCENE_SCRIPT_BUILTINS), "<scene-script-builtins>",
	JS_EVAL_TYPE_GLOBAL
    );
    ScopeGuard releaseInstaller ([&] { JS_FreeValue (this->m_context, installer); });
    if (JS_IsException (installer)) {
	logJSException (this->m_context, "installBuiltins");
	sLog.exception ("ScriptEngine: Could not load builtins");
    }

    JSValue args[] = {
	this->m_engineObject->getInstance (),
	JS_NewCFunction (this->m_context, readSceneUnixTime, "now", 0),
	JS_NewCFunction (this->m_context, readSceneElapsedTime, "elapsedTime", 0),
    };
    ScopeGuard releaseClockReaders ([&] {
	JS_FreeValue (this->m_context, args[1]);
	JS_FreeValue (this->m_context, args[2]);
    });
    this->m_tickTimers = JS_Call (this->m_context, installer, JS_UNDEFINED, 3, args);
    if (JS_IsException (this->m_tickTimers)) {
	logJSException (this->m_context, "installClock");
    }
    if (!JS_IsFunction (this->m_context, this->m_tickTimers)) {
	sLog.exception ("ScriptEngine: Could not install the scene clock");
    }
}

// ---------------------------------------------------------------------------
// Layer-script API (Phase 2)
// ---------------------------------------------------------------------------

void ScriptEngine::ensureLayerRegistry () {
    if (this->m_layerRegistryReady || !this->m_context) {
	return;
    }
    JSContext* ctx = this->m_context;
    JS_SetProperty (ctx, this->m_globalThis, atom (Atom::TextLayers), JS_NewObject (ctx));
    this->m_layerRegistryReady = true;
}

ScriptLayerHandle ScriptEngine::createLayerScript (
    const std::string& scriptSource, std::map<std::string, UserSettingUniquePtr>& initialScriptProps,
    const std::string& initialText, ScriptableObject& object
) {
    if (!this->m_context) {
	sLog.error ("ScriptEngine: No JS context available");
	return kInvalidLayerHandle;
    }

    this->ensureLayerRegistry ();

    JSContext* ctx = this->m_context;
    JSValue globalObj = JS_GetGlobalObject (ctx);

    // Seed initial scriptProperties and text as temporary globals the IIFE reads.
    JSValue seedProps = JS_NewObject (ctx);

    for (auto& [name, dynVal] : initialScriptProps) {
	JS_SetPropertyStr (ctx, seedProps, name.c_str (), this->dynamicToJs (*dynVal->value));
    }

    JS_SetPropertyStr (ctx, globalObj, "__layerSeedProps", seedProps);
    JS_SetPropertyStr (ctx, globalObj, "__layerSeedText", JS_NewString (ctx, initialText.c_str ()));
    JS_SetPropertyStr (ctx, globalObj, "__layerSeedObject", this->m_adapters.object->instantiate (object));

    const ScriptLayerHandle id = this->m_nextLayerId++;

    // Same stripping logic as evaluate(): WE scripts come as ES6 modules but
    // QuickJS is easier to drive as plain script evaluation.
    std::string body = scriptSource;
    size_t pos;
    while ((pos = body.find ("'use strict';")) != std::string::npos) {
	body.erase (pos, 13);
    }
    while ((pos = body.find ("\"use strict\";")) != std::string::npos) {
	body.erase (pos, 13);
    }
    while ((pos = body.find ("export ")) != std::string::npos) {
	body.erase (pos, 7);
    }

    // The IIFE gives every layer its own closure for top-level vars and
    // functions, so two layers that both define `function update()` or a
    // top-level `var scriptProperties` don't clobber each other. Lifecycle
    // hooks are captured into globalThis.__textLayers[id] so tick/destroy can
    // reach them later. `typeof init === 'function'` is safe even when
    // `init` was never declared — bare-identifier `typeof` never throws.
    std::ostringstream wrapper;
    wrapper
	<< "(function() {\n"
	<< "  var __id = " << id << ";\n"
	<< "  var __props = Object.assign({}, globalThis.__layerSeedProps || {});\n"
	<< "  var thisLayer = { text: String(globalThis.__layerSeedText || '') };\n"
	<< "  var __object = globalThis.__layerSeedObject;\n"
	<< "  thisLayer.getAnimation = __object.getAnimation.bind(__object);\n"
	// Text scripts retain their existing time alias and inherit the scene engine, including timers.
	<< "  var engine = Object.create(globalThis.engine, {\n"
	<< "    time: { get: function() { return globalThis.engine.runtime; }, enumerable: true }\n"
	<< "  });\n"
	<< "  var thisScene = {\n"
	<< "    getLayer: globalThis.thisScene.getLayer.bind(globalThis.thisScene),\n"
	<< "    getCameraTransforms: globalThis.thisScene.getCameraTransforms.bind(globalThis.thisScene),\n"
	<< "    setCameraTransforms: globalThis.thisScene.setCameraTransforms.bind(globalThis.thisScene),\n"
	<< "    get time()        { return globalThis.engine.runtime; },\n"
	<< "    get currentTime() { return globalThis.engine.runtime; },\n"
	<< "    get dt()          { return globalThis.engine.frametime; },\n"
	<< "    get fps()         { var dt = globalThis.engine.frametime; return dt > 1e-6 ? 1 / dt : 60; },\n"
	<< "  };\n"
	<< "  function createScriptProperties() {\n"
	<< "    var builder = {\n"
	<< "      addSlider:   function(o){ if (!(o.name in __props)) __props[o.name] = o.value; return builder; },\n"
	<< "      addCheckbox: function(o){ if (!(o.name in __props)) __props[o.name] = o.value; return builder; },\n"
	<< "      addCombo:    function(o){ if (!(o.name in __props)) __props[o.name] = o.value; return builder; },\n"
	<< "      addColor:    function(o){ if (!(o.name in __props)) __props[o.name] = o.value; return builder; },\n"
	<< "      addText:     function(o){ if (!(o.name in __props)) __props[o.name] = o.value; return builder; },\n"
	<< "      finish:      function(){ return __props; }\n"
	<< "    };\n"
	<< "    return builder;\n"
	<< "  }\n"
	<< body
	<< "\n"
	// `_tick` wraps the user's `update()` so both WE text conventions work:
	//   A) `export function update() { thisLayer.text = …; }` (mutates in place)
	//   B) `export function update(value) { …; return value; }` (returns new text)
	// We pass the current text in, and if the return value is a string we
	// adopt it as the new `thisLayer.text`. Non-string / undefined return
	// leaves `thisLayer.text` as whatever the function assigned itself.
	<< "  globalThis.__textLayers[__id] = {\n"
	<< "    thisLayer: thisLayer,\n"
	<< "    thisScene: thisScene,\n"
	<< "    _init:    (typeof init    === 'function') ? init    : null,\n"
	<< "    applyUserProperties: (typeof applyUserProperties === 'function') ? applyUserProperties : null,\n"
	<< "    animationEvent: (typeof animationEvent === 'function') ? animationEvent : null,\n"
	<< "    _destroy: (typeof destroy === 'function') ? destroy : null,\n"
	<< "    _tick:    (typeof update  === 'function')\n"
	<< "              ? function() {\n"
	<< "                  var r = update(thisLayer.text);\n"
	<< "                  if (typeof r === 'string') thisLayer.text = r;\n"
	<< "                }\n"
	<< "              : null,\n"
	<< "    _scriptProperties: (typeof scriptProperties !== 'undefined') ? scriptProperties : __props\n"
	<< "  };\n"
	<< "})();\n";

    const std::string evalScript = wrapper.str ();
    JSValue result = JS_Eval (ctx, evalScript.c_str (), evalScript.size (), "<layer-script>", JS_EVAL_TYPE_GLOBAL);

    // Unset seeds so they don't leak into the next createLayerScript call.
    JS_SetPropertyStr (ctx, globalObj, "__layerSeedProps", JS_UNDEFINED);
    JS_SetPropertyStr (ctx, globalObj, "__layerSeedText", JS_UNDEFINED);
    JS_SetPropertyStr (ctx, globalObj, "__layerSeedObject", JS_UNDEFINED);
    JS_FreeValue (ctx, globalObj);

    if (JS_IsException (result)) {
	logJSException (ctx, "createLayerScript");
	JS_FreeValue (ctx, result);
	return kInvalidLayerHandle;
    }
    JS_FreeValue (ctx, result);

    this->m_layers.emplace (id, LayerState { .layerId = object.getId () });
    this->scheduleLayer (object.getId ()).properties.emplace ("text", id);
    return id;
}

void ScriptEngine::tickLayer (ScriptLayerHandle handle) {
    if (!this->m_context || handle == kInvalidLayerHandle) {
	return;
    }
    JSContext* ctx = this->m_context;
    JSValue layers = JS_GetProperty (ctx, this->m_globalThis, atom (Atom::TextLayers));
    JSValue layerObj = JS_GetPropertyUint32 (ctx, layers, static_cast<uint32_t> (handle));
    JS_FreeValue (ctx, layers);

    if (JS_IsUndefined (layerObj) || JS_IsNull (layerObj)) {
	JS_FreeValue (ctx, layerObj);
	return;
    }

    auto callHook = [&] (Atom prop, const char* tag) {
	JSValue fn = JS_GetProperty (ctx, layerObj, atom (prop));
	if (JS_IsFunction (ctx, fn)) {
	    JSValue ret = JS_Call (ctx, fn, layerObj, 0, nullptr);
	    if (JS_IsException (ret)) {
		logJSException (ctx, tag);
	    }
	    JS_FreeValue (ctx, ret);
	}
	JS_FreeValue (ctx, fn);
    };

    auto it = this->m_layers.find (handle);
    if (it != this->m_layers.end () && !it->second.initialized) {
	callHook (Atom::Init, "layer.init");
	it->second.initialized = true;
    }
    callHook (Atom::Tick, "layer.update");

    JS_FreeValue (ctx, layerObj);
}

std::string ScriptEngine::layerText (ScriptLayerHandle handle) {
    if (!this->m_context || handle == kInvalidLayerHandle) {
	return {};
    }
    JSContext* ctx = this->m_context;
    JSValue layers = JS_GetProperty (ctx, this->m_globalThis, atom (Atom::TextLayers));
    JSValue layerObj = JS_GetPropertyUint32 (ctx, layers, static_cast<uint32_t> (handle));

    std::string result;
    if (!JS_IsUndefined (layerObj) && !JS_IsNull (layerObj)) {
	JSValue thisLayer = JS_GetProperty (ctx, layerObj, atom (Atom::ThisLayer));
	JSValue textVal = JS_GetProperty (ctx, thisLayer, atom (Atom::Text));
	if (!JS_IsUndefined (textVal) && !JS_IsNull (textVal)) {
	    const char* cstr = JS_ToCString (ctx, textVal);
	    if (cstr) {
		result.assign (cstr);
		JS_FreeCString (ctx, cstr);
	    }
	}
	JS_FreeValue (ctx, textVal);
	JS_FreeValue (ctx, thisLayer);
    }

    JS_FreeValue (ctx, layerObj);
    JS_FreeValue (ctx, layers);
    return result;
}

void ScriptEngine::destroyLayer (ScriptLayerHandle handle) {
    if (!this->m_context || handle == kInvalidLayerHandle) {
	return;
    }
    JSContext* ctx = this->m_context;
    JSValue layers = JS_GetProperty (ctx, this->m_globalThis, atom (Atom::TextLayers));
    JSValue layerObj = JS_GetPropertyUint32 (ctx, layers, static_cast<uint32_t> (handle));

    if (!JS_IsUndefined (layerObj) && !JS_IsNull (layerObj)) {
	JSValue fn = JS_GetProperty (ctx, layerObj, atom (Atom::Destroy));
	if (JS_IsFunction (ctx, fn)) {
	    JSValue ret = JS_Call (ctx, fn, layerObj, 0, nullptr);
	    if (JS_IsException (ret)) {
		logJSException (ctx, "layer.destroy");
	    }
	    JS_FreeValue (ctx, ret);
	}
	JS_FreeValue (ctx, fn);
    }
    JS_FreeValue (ctx, layerObj);
    JS_FreeValue (ctx, layers);

    // Remove the entry from globalThis.__textLayers so GC can reclaim its closures.
    const std::string delScript = "delete globalThis.__textLayers[" + std::to_string (handle) + "];";
    JSValue delResult = JS_Eval (ctx, delScript.c_str (), delScript.size (), "<layer-destroy>", JS_EVAL_TYPE_GLOBAL);
    if (JS_IsException (delResult)) {
	logJSException (ctx, "layer.destroy.delete");
    }
    JS_FreeValue (ctx, delResult);

    if (const auto layer = this->m_layers.find (handle); layer != this->m_layers.end ()) {
	this->m_layerUpdates.at (layer->second.layerId).properties.erase ("text");
	this->m_layers.erase (layer);
	this->m_layerOrderDirty = true;
    }
}

JSValue ScriptEngine::call (JSValue module, int argc, JSValue argv[], const char* name) {
    // check if there's an update method and run it
    JSValue function = JS_GetPropertyStr (this->m_context, module, name);
    ScopeGuard guard ([&] () { JS_FreeValue (this->m_context, function); });

    if (!JS_IsFunction (this->m_context, function)) {
	return JS_UNDEFINED;
    }

    return JS_Call (this->m_context, function, module, argc, argv);
}

JSValue ScriptEngine::effectVisibility (
    JSContext* ctx, JSValueConst, int argc, JSValueConst* argv, int write, JSValueConst* data
) {
    size_t length = 0;
    const auto* key = JS_ToCStringLen (ctx, &length, data[0]);
    if (!key) {
	return JS_EXCEPTION;
    }
    ScopeGuard releaseKey ([&] { JS_FreeCString (ctx, key); });
    const auto& modules = static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx))->m_scriptModules;
    const auto module = modules.find (std::string_view (key, length));
    if (module == modules.end () || module->second.layerLifetime.expired ()) {
	return JS_UNDEFINED;
    }
    auto& visibility = module->second.value;
    if (!write) {
	return JS_NewBool (ctx, visibility.getBool ());
    }
    if (argc > 0) {
	visibility.update (JS_ToBool (ctx, argv[0]) != 0, DynamicValue::UpdateSource::Script);
    }
    return JS_UNDEFINED;
}

JSValue ScriptEngine::effectObject (const std::string& key) const {
    auto* ctx = this->m_context;
    auto id = JS_NewStringLen (ctx, key.data (), key.size ());
    if (JS_IsException (id)) {
	return JS_EXCEPTION;
    }
    ScopeGuard releaseId ([&] { JS_FreeValue (ctx, id); });
    const auto visible = JS_NewAtom (ctx, "visible");
    if (visible == JS_ATOM_NULL) {
	return JS_EXCEPTION;
    }
    ScopeGuard releaseAtom ([&] { JS_FreeAtom (ctx, visible); });
    const auto object = JS_NewObject (ctx);
    if (JS_IsException (object)) {
	return JS_EXCEPTION;
    }
    const auto get = JS_NewCFunctionData (ctx, effectVisibility, 0, 0, 1, &id);
    const auto set = JS_NewCFunctionData (ctx, effectVisibility, 1, 1, 1, &id);
    if (JS_IsException (get) || JS_IsException (set)) {
	JS_FreeValue (ctx, get);
	JS_FreeValue (ctx, set);
	JS_FreeValue (ctx, object);
	return JS_EXCEPTION;
    }
    if (JS_DefinePropertyGetSet (ctx, object, visible, get, set, JS_PROP_ENUMERABLE) < 0) {
	JS_FreeValue (ctx, object);
	return JS_EXCEPTION;
    }
    return object;
}

void ScriptEngine::queueScript (
    const std::string& key, DynamicValue& currentValue, ScriptableObject& object, Target target
) {
    const auto source = currentValue.getScriptSource ();

    if (!source.has_value ()) {
	return;
    }

    if (this->m_scriptModules.contains (key)) {
	return;
    }

    auto* ctx = this->m_context;
    // Keep the layer and effect bound to this module even inside delayed callbacks.
    std::string moduleSource = "const thisLayer = import.meta.layer;\n";
    if (target == Target::Effect) {
	moduleSource += "const thisObject = import.meta.object;\n";
    }
    moduleSource += *source;
    JSValue compiled = JS_Eval (
	ctx, moduleSource.data (), moduleSource.size (), key.c_str (), JS_EVAL_TYPE_MODULE | JS_EVAL_FLAG_COMPILE_ONLY
    );
    if (JS_IsException (compiled)) {
	logJSException (ctx, "compile SceneScript");
	return;
    }
    ScopeGuard releaseCompiled ([&] { JS_FreeValue (ctx, compiled); });

    auto* definition = static_cast<JSModuleDef*> (JS_VALUE_GET_PTR (compiled));
    const JSValue meta = JS_GetImportMeta (ctx, definition);
    ScopeGuard releaseMeta ([&] { JS_FreeValue (ctx, meta); });
    if (JS_IsException (meta)
	|| JS_DefinePropertyValueStr (ctx, meta, "layer", this->m_adapters.object->instantiate (object), 0) < 0) {
	logJSException (ctx, "bind SceneScript layer");
	return;
    }
    if (target == Target::Effect) {
	const auto effect = this->effectObject (key);
	if (JS_IsException (effect) || JS_DefinePropertyValueStr (ctx, meta, "object", effect, 0) < 0) {
	    logJSException (ctx, "bind SceneScript effect");
	    return;
	}
    }
    const auto entry
	= this->m_scriptModules
	      .emplace (
		  key, LoadedModule { currentValue, JS_UNDEFINED, object.lifetime (), object.getId (), std::nullopt }
	      )
	      .first;
    auto& module = entry->second;
    this->m_runningModule = &module;
    ScopeGuard clearRunningModule ([&] { this->m_runningModule = nullptr; });

    JSValue evaluated = JS_EvalFunction (ctx, JS_DupValue (ctx, compiled));
    ScopeGuard releaseEvaluation ([&] { JS_FreeValue (ctx, evaluated); });
    if (JS_IsException (evaluated)) {
	logJSException (ctx, "evaluate SceneScript");
	return;
    }
    if (JS_PromiseState (ctx, evaluated) == JS_PROMISE_REJECTED) {
	JS_Throw (ctx, JS_PromiseResult (ctx, evaluated));
	logJSException (ctx, "evaluate SceneScript");
	return;
    }
    module.module = JS_GetModuleNamespace (ctx, definition);
    if (JS_IsException (module.module)) {
	logJSException (ctx, "read SceneScript exports");
	module.module = JS_UNDEFINED;
	return;
    }
    m_pendingInitializers.push_back (&module);
    if (std::ranges::any_of (cursorHooks, [&] (const char* name) {
	    const auto hook = JS_GetPropertyStr (ctx, module.module, name);
	    const bool present = JS_IsFunction (ctx, hook);
	    JS_FreeValue (ctx, hook);
	    return present;
	})) {
	m_cursorLayers.try_emplace (object.getId ());
    }
    auto& updates = this->scheduleLayer (object.getId ());
    if (target == Target::Effect) {
	updates.effects.push_back (&module);
    } else {
	updates.properties.emplace (entry->first, &module);
    }
}

void ScriptEngine::userPropertyChanged (const std::string& name) {
    this->m_userPropertyRevisions[name] = ++this->m_propertyRevision;
    this->m_userPropertiesPending = true;
}

JSValue ScriptEngine::userPropertyValue (Property& property) const {
    auto* ctx = this->m_context;
    if (const auto* combo = dynamic_cast<PropertyCombo*> (&property)) {
	if (const auto* option = combo->getSelectedOption ()) {
	    return std::visit (
		[ctx] (const auto& value) {
		    if constexpr (std::is_same_v<std::decay_t<decltype (value)>, std::string>) {
			return JS_NewStringLen (ctx, value.data (), value.size ());
		    } else {
			return JS_NewFloat64 (ctx, static_cast<double> (value));
		    }
		},
		option->selection.value
	    );
	}
    }
    if (property.is<PropertyColor> ()) {
	DynamicValue rgb (property.getVec3 ());
	return this->m_adapters.vec3->instantiate (rgb, true);
    }
    return this->dynamicToJs (property);
}

void ScriptEngine::applyUserProperties (JSValue script, std::optional<uint64_t>& revision) {
    if (revision == this->m_propertyRevision) {
	return;
    }
    const auto previous = std::exchange (revision, this->m_propertyRevision);
    auto* ctx = this->m_context;
    JSValue hook = JS_GetPropertyStr (ctx, script, "applyUserProperties");
    ScopeGuard releaseHook ([&] { JS_FreeValue (ctx, hook); });
    if (JS_IsException (hook)) {
	logJSException (ctx, "applyUserProperties");
	return;
    }
    if (!JS_IsFunction (ctx, hook)) {
	return;
    }

    JSValue properties = JS_NewObject (ctx);
    ScopeGuard releaseProperties ([&] { JS_FreeValue (ctx, properties); });
    if (JS_IsException (properties)) {
	logJSException (ctx, "applyUserProperties");
	return;
    }
    for (const auto& [name, property] : this->m_scene.getScene ().project.properties) {
	const auto changed = this->m_userPropertyRevisions.find (name);
	if (property->is<PropertyText> ()
	    || (previous && (changed == this->m_userPropertyRevisions.end () || changed->second <= *previous))) {
	    continue;
	}
	if (JS_DefinePropertyValueStr (
		ctx, properties, name.c_str (), this->userPropertyValue (*property), JS_PROP_C_W_E
	    )
	    < 0) {
	    logJSException (ctx, "applyUserProperties");
	    return;
	}
    }
    const auto result = JS_Call (ctx, hook, script, 1, &properties);
    if (JS_IsException (result)) {
	logJSException (ctx, "applyUserProperties");
    }
    JS_FreeValue (ctx, result);
}

uint32_t ScriptEngine::registerTimelineEvents (
    const TimelineEvents& track, const ScriptableObject& layer, const std::string& key
) {
    m_timelineCursors.push_back (
	{ track, layer.lifetime (), layer.getId (), track.startPaused ? std::nullopt : std::optional { 0.0f }, key }
    );
    return static_cast<uint32_t> (m_timelineCursors.size () - 1);
}

namespace {
bool sameTimelineLayer (const std::weak_ptr<const bool>& a, const std::weak_ptr<const bool>& b) {
    return !a.owner_before (b) && !b.owner_before (a);
}

bool validTimelineParent (const TimelineEvents& parent, const TimelineEvents& child, std::string_view key) {
    return &parent != &child && parent.fps == child.fps && parent.length == child.length
	&& parent.playback == child.playback && parent.wrapLoop == child.wrapLoop
	&& std::ranges::find (parent.childKeys, key) != parent.childKeys.end ();
}
}

std::map<std::string, uint32_t> ScriptEngine::registerShaderTimelines (
    const ScriptableObject& layer, const ShaderConstantMap& material, const ShaderConstantMap& overrides
) {
    struct Constant {
	const TimelineEvents& track;
	bool overridden;
	bool visited = false;
    };
    std::map<std::string, Constant> pending;
    for (const auto& [key, setting] : material) {
	if (setting->timelineEvents && !overrides.contains (key)) {
	    pending.emplace (key, Constant { *setting->timelineEvents, false });
	}
    }
    for (const auto& [key, setting] : overrides) {
	if (setting->timelineEvents) {
	    pending.emplace (key, Constant { *setting->timelineEvents, true });
	}
    }

    std::map<std::string, uint32_t> cursors;
    std::vector<decltype (pending)::iterator> chain;
    const auto layerLifetime = layer.lifetime ();
    for (auto entry = pending.begin (); entry != pending.end (); ++entry) {
	auto current = entry;
	std::optional<uint32_t> parent;
	while (!current->second.visited) {
	    current->second.visited = true;
	    chain.push_back (current);
	    const auto& [key, constant] = *current;
	    const auto candidate = pending.find (constant.track.parentKey);
	    if (constant.track.parentKey.empty () || candidate == pending.end ()
		|| !validTimelineParent (candidate->second.track, constant.track, key)) {
		break;
	    }
	    current = candidate;
	    if (const auto found = cursors.find (current->first); found != cursors.end ()) {
		parent = found->second;
		break;
	    }
	}
	for (const auto& link : chain | std::views::reverse) {
	    const auto& [key, constant] = *link;
	    std::optional<uint32_t> cursor;
	    // Reuse an authored override only when this pass resolves the same parent clock.
	    const auto [begin, end] = m_shaderOverrideCursors.equal_range (&constant.track);
	    for (auto it = begin; constant.overridden && it != end; ++it) {
		const auto& existing = m_timelineCursors[it->second];
		if (existing.shaderParent == parent && sameTimelineLayer (existing.layerLifetime, layerLifetime)) {
		    cursor = it->second;
		    break;
		}
	    }
	    if (!cursor) {
		cursor = registerTimelineEvents (constant.track, layer, key);
		auto& added = m_timelineCursors[*cursor];
		added.shaderConstant = true;
		added.shaderParent = parent;
		if (constant.overridden) {
		    m_shaderOverrideCursors.emplace (&constant.track, *cursor);
		}
	    }
	    cursors.emplace (key, *cursor);
	    parent = cursor;
	}
	chain.clear ();
    }
    return cursors;
}

const ScriptEngine::TimelineCursor* ScriptEngine::timelineParent (const TimelineCursor& child) const {
    if (child.layerLifetime.expired () || child.track.parentKey.empty ()) {
	return nullptr;
    }
    if (child.shaderConstant) {
	return child.shaderParent ? &m_timelineCursors[*child.shaderParent] : nullptr;
    }
    const auto& track = child.track;
    const auto parent = std::ranges::find_if (m_timelineCursors, [&] (const auto& candidate) {
	return !candidate.shaderConstant && candidate.key == track.parentKey
	    && sameTimelineLayer (candidate.layerLifetime, child.layerLifetime);
    });
    if (parent == m_timelineCursors.end () || !validTimelineParent (parent->track, track, child.key)) {
	return nullptr;
    }
    return &*parent;
}

const ScriptEngine::TimelineCursor* ScriptEngine::timelineClock (const TimelineCursor& cursor) const {
    if (cursor.layerLifetime.expired ()) {
	return nullptr;
    }
    const auto* root = &cursor;
    const auto* fast = &cursor;
    while (!root->track.parentKey.empty ()) {
	root = timelineParent (*root);
	if (!root) {
	    return nullptr;
	}
	// Detect cycles without retaining pointers across cursor registrations.
	if (fast) {
	    fast = timelineParent (*fast);
	    fast = fast ? timelineParent (*fast) : nullptr;
	    if (fast == root) {
		return nullptr;
	    }
	}
    }
    return root;
}

std::optional<uint32_t> ScriptEngine::findAnimation (int layerId, std::string_view name) const {
    if (name.empty ()) {
	return std::nullopt;
    }
    for (uint32_t id = 0; id < m_timelineCursors.size (); ++id) {
	const auto& cursor = m_timelineCursors[id];
	if (cursor.layerId == layerId && !cursor.layerLifetime.expired () && cursor.track.name == name) {
	    return id;
	}
    }
    return std::nullopt;
}

void ScriptEngine::playAnimation (uint32_t id) {
    const auto& requested = m_timelineCursors.at (id);
    const auto start = [&] (const TimelineCursor& cursor) {
	const auto* clock = timelineClock (cursor);
	if (clock && !clock->started) {
	    m_timelineCursors[clock - m_timelineCursors.data ()].started = m_scene.getTime ();
	}
    };
    start (requested);
    const auto [begin, end] = m_shaderOverrideCursors.equal_range (&requested.track);
    for (auto it = begin; it != end; ++it) {
	const auto& cursor = m_timelineCursors[it->second];
	if (it->second != id && sameTimelineLayer (requested.layerLifetime, cursor.layerLifetime)) {
	    start (cursor);
	}
    }
}

std::optional<float> ScriptEngine::timelineElapsed (const TimelineEvents& track) const {
    const auto found = std::ranges::find_if (m_timelineCursors, [&] (const auto& cursor) {
	return &cursor.track == &track && !cursor.layerLifetime.expired ();
    });
    if (found == m_timelineCursors.end ()) {
	return std::nullopt;
    }
    return timelineElapsed (static_cast<uint32_t> (found - m_timelineCursors.begin ()));
}

std::optional<float> ScriptEngine::timelineElapsed (uint32_t id) const {
    const auto* clock = timelineClock (m_timelineCursors.at (id));
    return clock && clock->started ? std::optional { std::max (0.0f, m_scene.getTime () - *clock->started) }
				   : std::nullopt;
}

ScriptEngine::LayerUpdates& ScriptEngine::scheduleLayer (int layerId) {
    this->m_layerOrderDirty = true;
    // A new script still needs its initial properties at the current revision.
    this->m_userPropertiesPending = true;
    return this->m_layerUpdates[layerId];
}

void ScriptEngine::refreshLayerOrder () {
    if (!this->m_layerOrderDirty) {
	return;
    }
    this->m_scriptLayerOrder.clear ();
    this->m_scriptLayerOrder.reserve (this->m_layerUpdates.size ());
    for (const auto& object : this->m_scene.getScene ().objects) {
	const auto entry = this->m_layerUpdates.find (object->id);
	if (entry != this->m_layerUpdates.end ()
	    && (!entry->second.properties.empty () || !entry->second.effects.empty ())) {
	    this->m_scriptLayerOrder.push_back (&entry->second);
	}
    }
    this->m_layerOrderDirty = false;
}

template <typename VisitModule, typename VisitText>
void ScriptEngine::visitLayerScripts (int layerId, const VisitModule& visitModule, const VisitText& visitText) {
    const auto entry = this->m_layerUpdates.find (layerId);
    if (entry != this->m_layerUpdates.end ()) {
	this->visitLayerScripts (entry->second, visitModule, visitText);
    }
}

template <typename VisitModule, typename VisitText>
void ScriptEngine::visitLayerScripts (
    const LayerUpdates& updates, const VisitModule& visitModule, const VisitText& visitText
) {
    const auto visitLiveModule = [&] (LoadedModule* module) {
	if (!module->layerLifetime.expired ()) {
	    visitModule (*module);
	}
    };
    for (const auto& script : updates.properties | std::views::values) {
	if (const auto* module = std::get_if<LoadedModule*> (&script)) {
	    visitLiveModule (*module);
	} else {
	    visitText (std::get<ScriptLayerHandle> (script));
	}
    }
    for (auto* module : updates.effects) {
	visitLiveModule (module);
    }
}

void ScriptEngine::dispatchCursorEvents () {
    for (const auto& sample : m_scene.takeCursorSamples ()) {
	dispatchCursorSample ({ sample.x, sample.y }, (sample.buttons & 1) != 0);
    }
    const auto& mouse = m_scene.getContext ().getFrame ().mouse;
    dispatchCursorSample (mouse.position, mouse.leftClick == WallpaperEngine::Input::Clicked);
}

void ScriptEngine::dispatchCursorSample (glm::dvec2 position, bool leftDown) {
    const auto world = m_scene.cursorWorldPosition (position);
    const bool down = world && leftDown;
    const bool pressed = down && !m_cursorDown;
    const bool released = !down && m_cursorDown;
    const bool moved = world && world != m_cursorWorld;
    const auto previousWorld = std::exchange (m_cursorWorld, world);
    m_cursorDown = down;

    if (m_cursorLayers.empty () || (!world && !previousWorld)) {
	return;
    }

    for (auto& [layerId, layer] : m_cursorLayers) {
	const auto* object = m_scene.getObject (layerId);
	if (!object || !object->is<WallpaperEngine::Render::Objects::CImage> ()) {
	    continue;
	}
	const auto& image = *object->as<WallpaperEngine::Render::Objects::CImage> ();
	const auto local = world ? image.cursorLocalPosition (*world) : std::nullopt;
	const auto size = image.getSize ();
	const bool hovered = local && local->x >= 0 && local->x < size.x && local->y >= 0 && local->y < size.y;
	layer.local = local.value_or (layer.local);

	const auto send = [&] (const char* hook) {
	    visitLayerScripts (
		layerId,
		[&] (LoadedModule& module) {
		    const auto function = JS_GetPropertyStr (m_context, module.module, hook);
		    ScopeGuard freeFunction ([&] { JS_FreeValue (m_context, function); });
		    if (!JS_IsFunction (m_context, function)) {
			return;
		    }
		    auto event = JS_NewObject (m_context);
		    const auto vector = [&] (glm::vec3 position) {
			DynamicValue value (position);
			return m_adapters.vec3->instantiate (value, true);
		    };
		    JS_SetPropertyStr (m_context, event, "worldPosition", vector (world ? *world : *previousWorld));
		    JS_SetPropertyStr (m_context, event, "localPosition", vector (layer.local));
		    m_runningModule = &module;
		    ScopeGuard clearRunningModule ([&] { m_runningModule = nullptr; });
		    const auto result = JS_Call (m_context, function, module.module, 1, &event);
		    if (JS_IsException (result)) {
			logJSException (m_context, hook);
		    }
		    JS_FreeValue (m_context, result);
		    JS_FreeValue (m_context, event);
		},
		[] (ScriptLayerHandle) { }
	    );
	};

	if (hovered != layer.hovered) {
	    send (hovered ? "cursorEnter" : "cursorLeave");
	    layer.hovered = hovered;
	}
	// Keep delivering motion and the release to the layer that started a drag.
	if (moved && (hovered || layer.pressed)) {
	    send ("cursorMove");
	}
	if (pressed && hovered) {
	    layer.pressed = true;
	    send ("cursorDown");
	}
	if (released) {
	    if (hovered || layer.pressed) {
		send ("cursorUp");
	    }
	    if (hovered && layer.pressed) {
		send ("cursorClick");
	    }
	    layer.pressed = false;
	}
    }
}

void ScriptEngine::dispatchTimelineEvents () {
    struct Cue {
	double time;
	int layerId;
	const TimelineEvent* event;
    };
    std::vector<Cue> crossed;
    const auto puppetEvents = m_scene.collectPuppetEvents ();
    for (auto& cursor : m_timelineCursors) {
	if (cursor.layerLifetime.expired () || cursor.track.events.empty ()) {
	    continue;
	}
	const auto* clock = timelineClock (cursor);
	if (!clock || !clock->started) {
	    continue;
	}
	const auto started = clock->started;
	const auto time = m_scene.getTime () - *started;
	const auto& track = cursor.track;
	const bool mirror = track.playback == TimelinePlayback::Mirror;
	const bool repeats = track.playback != TimelinePlayback::Single;
	const auto cycleFrames = static_cast<double> (track.length) * (mirror ? 2 : 1);
	if (const auto& select = m_scene.selectTimelineEvents) {
	    if (cursor.dueFrames.empty ()) {
		cursor.dueFrames.reserve (track.events.size ());
		for (const auto& event : track.events) {
		    cursor.dueFrames.push_back (event.dueFrame);
		}
	    }
	    lwe_scene_timeline_event_cursor position { cursor.cycle, cursor.next };
	    std::array<lwe_scene_timeline_event_range, 10> ranges {};
	    const auto count = select (
		static_cast<uint32_t> (track.playback), track.fps, track.length, time, cursor.dueFrames, position,
		ranges
	    );
	    for (const auto& range : std::span (ranges).first (count)) {
		for (size_t index = range.first; index < range.first + range.count; ++index) {
		    const auto& event = track.events[index];
		    const auto due = (range.cycle * cycleFrames + event.dueFrame) / track.fps;
		    crossed.push_back ({ *started + due, cursor.layerId, &event });
		}
	    }
	    cursor.cycle = position.cycle;
	    cursor.next = position.next;
	    continue;
	}
	const auto duration = cycleFrames / track.fps;
	// Limit catch-up after a large clock jump. A suspend must not queue
	// every cue from hours of missed playback on the render thread.
	if (repeats && time > (cursor.cycle + 8) * duration) {
	    cursor.cycle = std::floor (time / duration) - 1;
	    cursor.next = 0;
	}
	while (cursor.next < track.events.size ()) {
	    const auto& event = track.events[cursor.next];
	    if (mirror && cursor.cycle > 0 && event.dueFrame == 0) {
		// The preceding return leg already delivered the first frame.
		++cursor.next;
		continue;
	    }
	    const auto due = (cursor.cycle * cycleFrames + event.dueFrame) / track.fps;
	    if (time < static_cast<float> (due)) {
		break;
	    }
	    crossed.push_back ({ *started + due, cursor.layerId, &event });
	    ++cursor.next;
	    if (repeats && cursor.next == track.events.size ()) {
		// A double no longer represents every cycle at this scale.
		if (cursor.cycle + 1 == cursor.cycle) {
		    break;
		}
		++cursor.cycle;
		cursor.next = 0;
	    }
	}
    }
    if (crossed.empty () && puppetEvents.empty ()) {
	return;
    }
    std::stable_sort (crossed.begin (), crossed.end (), [] (const auto& a, const auto& b) { return a.time < b.time; });

    auto* ctx = m_context;
    std::map<int, std::vector<ScheduledScript>> listeners;
    const auto textLayers
	= m_layers.empty () ? JS_UNDEFINED : JS_GetProperty (ctx, m_globalThis, atom (Atom::TextLayers));
    ScopeGuard releaseTextLayers ([&] { JS_FreeValue (ctx, textLayers); });
    const auto dispatchEvent = [&] (int layerId, JSValueConst event) {
	const auto dispatch = [&] (JSValue listener, JSValue value) {
	    JSValue args[] = { event, value };
	    const auto result = call (listener, 2, args, "animationEvent");
	    if (JS_IsException (result)) {
		logJSException (ctx, "animationEvent");
	    }
	    JS_FreeValue (ctx, result);
	    JS_FreeValue (ctx, value);
	};
	const auto [entry, inserted] = listeners.try_emplace (layerId);
	if (inserted) {
	    const auto hasListener = [&] (JSValue script) {
		const auto hook = JS_GetPropertyStr (ctx, script, "animationEvent");
		const bool present = JS_IsFunction (ctx, hook);
		JS_FreeValue (ctx, hook);
		return present;
	    };
	    this->visitLayerScripts (
		layerId,
		[&] (LoadedModule& module) {
		    if (hasListener (module.module)) {
			entry->second.emplace_back (&module);
		    }
		},
		[&] (ScriptLayerHandle handle) {
		    const auto script = JS_GetPropertyUint32 (ctx, textLayers, static_cast<uint32_t> (handle));
		    ScopeGuard releaseScript ([&] { JS_FreeValue (ctx, script); });
		    if (hasListener (script)) {
			entry->second.emplace_back (handle);
		    }
		}
	    );
	}
	for (const auto& listener : entry->second) {
	    if (const auto* loaded = std::get_if<LoadedModule*> (&listener)) {
		auto& module = **loaded;
		if (!module.layerLifetime.expired ()) {
		    m_runningModule = &module;
		    ScopeGuard clearRunningModule ([&] { m_runningModule = nullptr; });
		    dispatch (module.module, dynamicToJs (module.value));
		}
		continue;
	    }
	    const auto handle = std::get<ScriptLayerHandle> (listener);
	    if (!m_layers.contains (handle)) {
		continue;
	    }
	    const auto script = JS_GetPropertyUint32 (ctx, textLayers, static_cast<uint32_t> (handle));
	    ScopeGuard releaseScript ([&] { JS_FreeValue (ctx, script); });
	    const auto thisLayer = JS_GetProperty (ctx, script, atom (Atom::ThisLayer));
	    ScopeGuard releaseLayer ([&] { JS_FreeValue (ctx, thisLayer); });
	    dispatch (script, JS_GetProperty (ctx, thisLayer, atom (Atom::Text)));
	}
    };
    constexpr size_t maxPayloadPerSource = 1024 * 1024;
    const auto dispatchJson = [&] (int layerId, std::string_view payload, const char* source, bool acceptsPrimitives) {
	const auto event = JS_ParseJSON (ctx, payload.data (), payload.size (), source);
	ScopeGuard releaseEvent ([&] { JS_FreeValue (ctx, event); });
	if (JS_IsException (event)) {
	    logJSException (ctx, "animationEvent");
	} else if (acceptsPrimitives || JS_IsObject (event)) {
	    dispatchEvent (layerId, event);
	}
    };
    size_t remainingPayload = maxPayloadPerSource;
    for (const auto& cue : crossed) {
	const auto& payload = *cue.event->payload;
	if (payload.size () > remainingPayload) {
	    break;
	}
	remainingPayload -= payload.size ();
	dispatchJson (cue.layerId, payload, "<timeline event>", false);
    }
    remainingPayload = maxPayloadPerSource;
    for (const auto& cue : puppetEvents) {
	if (cue.payload.size () > remainingPayload) {
	    break;
	}
	remainingPayload -= cue.payload.size ();
	dispatchJson (cue.layerId, cue.payload, "<puppet event>", true);
    }
}

JSValue ScriptEngine::registerAudioBuffers (int argc, JSValueConst* argv) {
    return this->m_engineObject->registerAudioBuffers (argc, argv);
}

void ScriptEngine::callPropertyScript (LoadedModule& module, const char* hook) {
    this->m_runningModule = &module;
    ScopeGuard clearPropertyModule ([this] { this->m_runningModule = nullptr; });
    JSValue update = JS_GetPropertyStr (this->m_context, module.module, hook);
    ScopeGuard releaseUpdate ([&] { JS_FreeValue (this->m_context, update); });
    if (!JS_IsFunction (this->m_context, update)) {
	return;
    }

    JSValue args[] = { this->dynamicToJs (module.value) };
    JSValue result = JS_Call (this->m_context, update, module.module, 1, args);
    ScopeGuard guard ([result, args, this] () {
	JS_FreeValue (this->m_context, result);
	JS_FreeValue (this->m_context, args[0]);
    });

    if (JS_IsException (result)) {
	logJSException (this->m_context, hook);
	return;
    }

    this->writeJsValue (result, module.value);
}

void ScriptEngine::tick () {
    for (auto* module : std::exchange (m_pendingInitializers, {})) {
	if (!module->layerLifetime.expired ()) {
	    callPropertyScript (*module, "init");
	}
    }
    this->m_engineObject->updateAudioBuffers ();
    const auto timerResult = JS_Call (this->m_context, this->m_tickTimers, JS_UNDEFINED, 0, nullptr);
    if (JS_IsException (timerResult)) {
	logJSException (this->m_context, "timer");
    }
    JS_FreeValue (this->m_context, timerResult);

    const auto visitSceneScripts = [this] (const auto& visitModule, const auto& visitText) {
	this->refreshLayerOrder ();
	for (const auto* updates : this->m_scriptLayerOrder) {
	    this->visitLayerScripts (*updates, visitModule, visitText);
	}
    };
    {
	auto* ctx = this->m_context;
	const auto layers = this->m_layers.empty () ? JS_UNDEFINED
						    : JS_GetProperty (ctx, this->m_globalThis, atom (Atom::TextLayers));
	ScopeGuard releaseLayers ([&] { JS_FreeValue (ctx, layers); });
	if (std::exchange (this->m_userPropertiesPending, false)) {
	    ScopeGuard retryProperties ([this] { this->m_userPropertiesPending = true; });
	    visitSceneScripts (
		[this] (LoadedModule& module) {
		    this->m_runningModule = &module;
		    ScopeGuard clearRunningModule ([this] { this->m_runningModule = nullptr; });
		    this->applyUserProperties (module.module, module.propertyRevision);
		},
		[&] (ScriptLayerHandle handle) {
		    auto& revision = this->m_layers.at (handle).propertyRevision;
		    if (revision != this->m_propertyRevision) {
			const auto script = JS_GetPropertyUint32 (ctx, layers, static_cast<uint32_t> (handle));
			ScopeGuard releaseScript ([&] { JS_FreeValue (ctx, script); });
			this->applyUserProperties (script, revision);
		    }
		}
	    );
	    retryProperties.cancel ();
	}
    }
    dispatchCursorEvents ();
    dispatchTimelineEvents ();

    // Scripts read earlier writes in authored layer order. Drawing uses the snapshot
    // taken after this pass, including writes to layers earlier in the scene.
    visitSceneScripts (
	[this] (LoadedModule& module) { callPropertyScript (module, "update"); },
	[this] (ScriptLayerHandle handle) { this->tickLayer (handle); }
    );

    // Run promise reactions after all synchronous updates. A job can enqueue
    // itself indefinitely, so defer excess work to the next frame.
    constexpr int maxJobsPerTick = 256;
    for (int i = 0; i < maxJobsPerTick; ++i) {
	JSContext* context = nullptr;
	const int status = JS_ExecutePendingJob (m_runtime, &context);
	if (status == 0) {
	    break;
	}
	if (status < 0) {
	    logJSException (context, "pending job");
	}
    }
}

void ScriptEngine::notifyMediaUpdate (const Media::MediaSource::MediaInfo& media) {
    this->m_engineObject->updateAudioBuffers ();
    JSContext* ctx = this->m_context;
    const bool properties
	= m_mediaInfo.title != media.title || m_mediaInfo.artist != media.artist || m_mediaInfo.album != media.album;
    const bool playback = m_mediaInfo.playbackState != media.playbackState;
    const bool timeline = m_mediaInfo.position != media.position || m_mediaInfo.duration != media.duration;
    m_mediaInfo = media;

    if (properties) {
	const auto event = JS_NewObject (ctx);
	JS_SetPropertyStr (ctx, event, "title", JS_NewString (ctx, media.title.c_str ()));
	JS_SetPropertyStr (ctx, event, "artist", JS_NewString (ctx, media.artist.c_str ()));
	JS_SetPropertyStr (ctx, event, "albumTitle", JS_NewString (ctx, media.album.c_str ()));
	this->dispatchMediaEvent ("mediaPropertiesChanged", event);
    }
    if (playback) {
	const auto event = JS_NewObject (ctx);
	JS_SetPropertyStr (ctx, event, "state", JS_NewInt32 (ctx, media.playbackState));
	this->dispatchMediaEvent ("mediaPlaybackChanged", event);
    }
    if (timeline) {
	const auto event = JS_NewObject (ctx);
	JS_SetPropertyStr (ctx, event, "position", JS_NewFloat64 (ctx, media.position));
	JS_SetPropertyStr (ctx, event, "duration", JS_NewFloat64 (ctx, media.duration));
	this->dispatchMediaEvent ("mediaTimelineChanged", event);
    }
}

void ScriptEngine::notifyMediaThumbnail () {
    // TextureCache subscribes first and has already prepared the current palette.
    const auto& texture = m_scene.getContext ().currentAlbumThumbnail ();
    const auto& palette = texture.palette ();
    JSContext* ctx = this->m_context;
    const auto event = JS_NewObject (ctx);
    const auto color = [this] (glm::vec3 value) {
	DynamicValue source (value);
	return this->m_adapters.vec3->instantiate (source, true);
    };
    JS_SetPropertyStr (ctx, event, "hasThumbnail", JS_NewBool (ctx, texture.isReady ()));
    JS_SetPropertyStr (ctx, event, "primaryColor", color (palette.primary));
    JS_SetPropertyStr (ctx, event, "secondaryColor", color (palette.secondary));
    JS_SetPropertyStr (ctx, event, "tertiaryColor", color (palette.tertiary));
    JS_SetPropertyStr (ctx, event, "highContrastColor", color (palette.highContrast));
    this->dispatchMediaEvent ("mediaThumbnailChanged", event);
}

void ScriptEngine::dispatchMediaEvent (const char* name, JSValue event) {
    ScopeGuard clearRunningModule ([&] { this->m_runningModule = nullptr; });
    for (auto& module : this->m_scriptModules | std::views::values) {
	if (JS_IsUndefined (module.module) || module.layerLifetime.expired ()) {
	    continue;
	}
	this->m_runningModule = &module;
	const auto result = this->call (module.module, 1, &event, name);
	if (JS_IsException (result)) {
	    logJSException (m_context, name);
	}
	JS_FreeValue (m_context, result);
    }
    JS_FreeValue (m_context, event);
}
