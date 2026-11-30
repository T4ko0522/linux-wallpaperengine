#include "EngineObject.h"
#include "ScriptEngine.h"
#include "WallpaperEngine/Audio/AudioContext.h"
#include "WallpaperEngine/Audio/Drivers/Recorders/PlaybackRecorder.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"

#include <cstring>
#include <span>
#include <utility>

using namespace WallpaperEngine::Scripting;
using WallpaperEngine::Audio::Drivers::Recorders::AudioChannel;
using WallpaperEngine::Data::Utils::ScopeGuard;

namespace {
std::span<const float> audioBands (const ScriptEngine& engine, int resolution, AudioChannel channel) {
    const auto& spectrum = engine.getScene ().getAudioContext ().getRecorder ().spectrum (channel);
    switch (resolution) {
	case 16:
	    return spectrum.audio16;
	case 32:
	    return spectrum.audio32;
	case 64:
	    return spectrum.audio64;
	default:
	    return {};
    }
}
}

JSValue engine_set_value (JSContext* ctx, JSValueConst this_val, int argc, JSValueConst* argv) {
    return JS_ThrowTypeError (ctx, "engine property assignment: property is read-only");
}

JSValue engine_open_user_shortcut (JSContext* ctx, JSValueConst this_val, int argc, JSValueConst* argv) {
    return JS_UNDEFINED;
}

JSValue engine_get_frametime (JSContext* ctx, JSValueConst this_val, int argc, JSValueConst* argv) {
    return JS_NewFloat64 (ctx, static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx))->getScene ().getDeltaTime ());
}

JSValue engine_get_runtime (JSContext* ctx, JSValueConst this_val, int argc, JSValueConst* argv) {
    return JS_NewFloat64 (ctx, static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx))->getScene ().getTime ());
}

JSValue engine_get_daytime (JSContext* ctx, JSValueConst this_val, int argc, JSValueConst* argv) {
    const auto& scene = static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx))->getScene ();
    return JS_NewFloat64 (ctx, scene.getContext ().getFrame ().daytime);
}

JSValue engine_get_canvas_size (JSContext* ctx, JSValueConst, int, JSValueConst*) {
    const auto& engine = *static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx));
    const auto& scene = engine.getScene ();
    WallpaperEngine::Data::Model::DynamicValue size (glm::vec2 (scene.getWidth (), scene.getHeight ()));
    return engine.getAdapters ().vec2->instantiate (size, true);
}

EngineObject::EngineObject (ScriptEngine& engine) : m_engine (engine), m_classId (0) {
    this->m_definition = { .class_name = "IEngine" };
    JS_NewClassID (this->m_engine.getRuntime (), &this->m_classId);
    JS_NewClass (this->m_engine.getRuntime (), this->m_classId, &this->m_definition);
    this->m_instance = JS_NewObjectClass (this->m_engine.getContext (), this->m_classId);

    // set properties
    JS_SetOpaque (this->m_instance, this);
    JS_DefinePropertyGetSet (
	this->m_engine.getContext (), this->m_instance, JS_NewAtom (this->m_engine.getContext (), "frametime"),
	JS_NewCFunction (this->m_engine.getContext (), engine_get_frametime, "get", 0),
	JS_NewCFunction (this->m_engine.getContext (), engine_set_value, "set", 1), JS_PROP_ENUMERABLE
    );
    JS_DefinePropertyGetSet (
	this->m_engine.getContext (), this->m_instance, JS_NewAtom (this->m_engine.getContext (), "runtime"),
	JS_NewCFunction (this->m_engine.getContext (), engine_get_runtime, "get", 0),
	JS_NewCFunction (this->m_engine.getContext (), engine_set_value, "set", 1), JS_PROP_ENUMERABLE
    );
    JS_DefinePropertyGetSet (
	this->m_engine.getContext (), this->m_instance, JS_NewAtom (this->m_engine.getContext (), "timeOfDay"),
	JS_NewCFunction (this->m_engine.getContext (), engine_get_daytime, "get", 0),
	JS_NewCFunction (this->m_engine.getContext (), engine_set_value, "set", 1), JS_PROP_ENUMERABLE
    );
    JS_DefinePropertyGetSet (
	this->m_engine.getContext (), this->m_instance, JS_NewAtom (this->m_engine.getContext (), "canvasSize"),
	JS_NewCFunction (this->m_engine.getContext (), engine_get_canvas_size, "get", 0),
	JS_NewCFunction (this->m_engine.getContext (), engine_set_value, "set", 1), JS_PROP_ENUMERABLE
    );
    JS_DefinePropertyValueStr (
	this->m_engine.getContext (), this->m_instance, "AUDIO_RESOLUTION_16",
	JS_NewInt32 (this->m_engine.getContext (), 16), JS_PROP_ENUMERABLE
    );
    JS_DefinePropertyValueStr (
	this->m_engine.getContext (), this->m_instance, "AUDIO_RESOLUTION_32",
	JS_NewInt32 (this->m_engine.getContext (), 32), JS_PROP_ENUMERABLE
    );
    JS_DefinePropertyValueStr (
	this->m_engine.getContext (), this->m_instance, "AUDIO_RESOLUTION_64",
	JS_NewInt32 (this->m_engine.getContext (), 64), JS_PROP_ENUMERABLE
    );
    JS_DefinePropertyValueStr (
	this->m_engine.getContext (), this->m_instance, "openUserShortcut",
	JS_NewCFunction (this->m_engine.getContext (), engine_open_user_shortcut, "openUserShortcut", 0),
	JS_PROP_ENUMERABLE
    );
    auto* ctx = this->m_engine.getContext ();
    const auto global = JS_GetGlobalObject (ctx);
    m_weakRefConstructor = JS_GetPropertyStr (ctx, global, "WeakRef");
    const auto prototype = JS_GetPropertyStr (ctx, m_weakRefConstructor, "prototype");
    m_weakRefDeref = JS_GetPropertyStr (ctx, prototype, "deref");
    JS_FreeValue (ctx, prototype);
    JS_FreeValue (ctx, global);
    const auto registerAudio = [] (JSContext* ctx, JSValueConst, int argc, JSValueConst* argv) -> JSValue {
	auto* engine = static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx));
	return engine->registerAudioBuffers (argc, argv);
    };
    JS_DefinePropertyValueStr (
	ctx, m_instance, "registerAudioBuffers", JS_NewCFunction (ctx, registerAudio, "registerAudioBuffers", 1),
	JS_PROP_ENUMERABLE
    );
}

EngineObject::~EngineObject () {
    auto* ctx = m_engine.getContext ();
    for (const auto& buffer : m_audioBuffers) {
	JS_FreeValue (ctx, buffer.weak);
    }
    JS_FreeValue (ctx, m_weakRefDeref);
    JS_FreeValue (ctx, m_weakRefConstructor);
    JS_FreeValue (ctx, m_instance);
}

JSValue EngineObject::registerAudioBuffers (int argc, JSValueConst* argv) {
    auto* ctx = m_engine.getContext ();
    double resolution = 0;
    if (argc && JS_IsNumber (argv[0]) && JS_ToFloat64 (ctx, &resolution, argv[0]) < 0) {
	return JS_EXCEPTION;
    }
    if (resolution != 16 && resolution != 32 && resolution != 64) {
	return JS_ThrowRangeError (ctx, "audio resolution must be 16, 32 or 64");
    }
    const auto count = static_cast<int> (resolution);
    const auto object = JS_NewObject (ctx);
    if (JS_IsException (object)) {
	return object;
    }
    const auto first = m_audioBuffers.size ();
    ScopeGuard rollback ([&] {
	while (m_audioBuffers.size () > first) {
	    JS_FreeValue (ctx, m_audioBuffers.back ().weak);
	    m_audioBuffers.pop_back ();
	}
	JS_FreeValue (ctx, object);
    });
    for (const auto& [name, channel] : {
	     std::pair { "left", AudioChannel::Left },
	     std::pair { "right", AudioChannel::Right },
	     std::pair { "average", AudioChannel::Average },
	 }) {
	const auto samples = audioBands (m_engine, count, channel);
	auto buffer
	    = JS_NewArrayBufferCopy (ctx, reinterpret_cast<const uint8_t*> (samples.data ()), samples.size_bytes ());
	if (JS_IsException (buffer)) {
	    return JS_EXCEPTION;
	}
	ScopeGuard releaseBuffer ([&] { JS_FreeValue (ctx, buffer); });
	const auto weak = JS_CallConstructor (ctx, m_weakRefConstructor, 1, &buffer);
	if (JS_IsException (weak)) {
	    return JS_EXCEPTION;
	}
	try {
	    m_audioBuffers.push_back ({ weak, count, channel });
	} catch (...) {
	    JS_FreeValue (ctx, weak);
	    return JS_ThrowOutOfMemory (ctx);
	}
	// The vendored constructor reads all three entries, including the optional length.
	JSValue arguments[] { buffer, JS_UNDEFINED, JS_UNDEFINED };
	const auto array = JS_NewTypedArray (ctx, 3, arguments, JS_TYPED_ARRAY_FLOAT32);
	if (JS_IsException (array) || JS_DefinePropertyValueStr (ctx, object, name, array, JS_PROP_ENUMERABLE) < 0) {
	    return JS_EXCEPTION;
	}
    }
    rollback.cancel ();
    return object;
}

void EngineObject::updateAudioBuffers () {
    auto* ctx = m_engine.getContext ();
    std::erase_if (m_audioBuffers, [&] (const AudioBuffer& entry) {
	const auto buffer = JS_Call (ctx, m_weakRefDeref, entry.weak, 0, nullptr);
	ScopeGuard releaseBuffer ([&] { JS_FreeValue (ctx, buffer); });
	if (!JS_IsUndefined (buffer)) {
	    // The script may have transferred the ArrayBuffer since the last frame.
	    size_t length = 0;
	    auto* bytes = JS_GetArrayBuffer (ctx, &length, buffer);
	    const auto samples = audioBands (m_engine, entry.resolution, entry.channel);
	    if (bytes && length == samples.size_bytes ()) {
		std::memcpy (bytes, samples.data (), length);
		return false;
	    }
	    if (JS_HasException (ctx)) {
		JS_FreeValue (ctx, JS_GetException (ctx));
	    }
	}
	JS_FreeValue (ctx, entry.weak);
	return true;
    });
}
