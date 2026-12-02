#include "ScriptableObjectAdapter.h"

#include <string_view>
#include <utility>

#include "WallpaperEngine/Render/Objects/CImage.h"
#include "WallpaperEngine/Render/Objects/CSound.h"
#include <cmath>
#include <limits>

#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Scripting/HostException.h"
#include "WallpaperEngine/Scripting/ScriptEngine.h"
#include "WallpaperEngine/Scripting/ScriptableObject.h"

using namespace WallpaperEngine::Data::Model;
using namespace WallpaperEngine::Data::Utils;
using namespace WallpaperEngine::Scripting::Adapters;
using WallpaperEngine::Render::Objects::CImage;
using WallpaperEngine::Render::Objects::CSound;
using WallpaperEngine::Scripting::ScriptEngine;

#define SCRIPTABLE_OPAQUE_MAGIC 0xdeadbeef

struct OpaqueScriptableObjectAdapter {
    unsigned int magic;
    ScriptableObjectAdapter& adapter;
    WallpaperEngine::Scripting::ScriptableObject& object;
    std::weak_ptr<const bool> lifetime;
};

void scriptableobject_finalizer (JSRuntime* rt, JSValueConst val);

namespace {
JSValue get_parent (JSContext* ctx, JSValueConst receiver, int, JSValueConst*) {
    auto& adapter = *static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx))->getAdapters ().object;
    const auto* target = static_cast<OpaqueScriptableObjectAdapter*> (JS_GetOpaque (receiver, adapter.getClassId ()));
    if (!target || target->lifetime.expired ()) {
	return JS_UNDEFINED;
    }
    const auto& parentId = target->object.getObject ().parent;
    const auto* parent = parentId ? target->object.getScene ().getObject (*parentId) : nullptr;
    using WallpaperEngine::Scripting::ScriptableObject;
    return parent && parent->is<ScriptableObject> ()
	? adapter.instantiate (const_cast<ScriptableObject&> (*parent->as<ScriptableObject> ()))
	: JS_UNDEFINED;
}

JSValue sound_control (JSContext* ctx, JSValueConst receiver, int, JSValueConst*, int operation) {
    static const char* names[] = { "play", "pause", "stop", "isPlaying" };
    const auto* engine = static_cast<const ScriptEngine*> (JS_GetContextOpaque (ctx));
    auto* target = static_cast<OpaqueScriptableObjectAdapter*> (
	JS_GetOpaque (receiver, engine->getAdapters ().object->getClassId ())
    );
    if (!target || target->lifetime.expired () || !target->object.is<CSound> ()) {
	return JS_ThrowTypeError (ctx, "%s requires a live sound layer", names[operation]);
    }
    try {
	auto* sound = target->object.as<CSound> ();
	switch (operation) {
	    case 0:
		sound->play ();
		break;
	    case 1:
		sound->pause ();
		break;
	    case 2:
		sound->stop ();
		break;
	    case 3:
		return JS_NewBool (ctx, sound->isPlaying ());
	}
    } catch (const std::exception& error) {
	return WallpaperEngine::Scripting::throwHostException (ctx, error, "%s: %s", names[operation], error.what ());
    } catch (...) {
	return JS_ThrowInternalError (ctx, "%s: native callback failed", names[operation]);
    }
    return JS_UNDEFINED;
}

enum TextureOperation {
    TexturePlay,
    TexturePause,
    TextureStop,
    TexturePlaying,
    TextureFrame,
    TextureSetFrame,
    TextureJoin,
    TextureCount,
    TextureDuration,
    TextureRate,
    TextureSetRate
};

JSValue texture_animation_control (
    JSContext* ctx, JSValueConst, int argc, JSValueConst* argv, int operation, JSValueConst* data
) {
    const auto* engine = static_cast<const ScriptEngine*> (JS_GetContextOpaque (ctx));
    auto* target = static_cast<OpaqueScriptableObjectAdapter*> (
	JS_GetOpaque (data[0], engine->getAdapters ().object->getClassId ())
    );
    if (!target || target->lifetime.expired () || !target->object.is<WallpaperEngine::Render::Objects::CImage> ()) {
	return JS_ThrowTypeError (ctx, "texture animation requires a live image layer");
    }
    auto* image = target->object.as<WallpaperEngine::Render::Objects::CImage> ();
    auto& clock = image->textureAnimation ();
    const double now = image->getScene ().getTime ();
    const auto durations = image->getAnimationDurations ();
    switch (operation) {
	case TexturePlay:
	    clock.play (now);
	    break;
	case TexturePause:
	    clock.pause (now);
	    break;
	case TextureStop:
	    clock.stop (now);
	    break;
	case TexturePlaying:
	    return JS_NewBool (ctx, clock.playing ());
	case TextureFrame:
	    return JS_NewUint32 (ctx, clock.frame (now, durations));
	case TextureJoin:
	    clock.join ();
	    break;
	case TextureCount:
	    return JS_NewUint32 (ctx, durations.size ());
	case TextureDuration:
	    return JS_NewFloat64 (ctx, image->getAnimationTime ());
	case TextureRate:
	    return JS_NewFloat64 (ctx, clock.rate ());
	case TextureSetRate:
	case TextureSetFrame:
	    {
		double value = 0;
		if (argc != 1 || !JS_IsNumber (argv[0])) {
		    return JS_ThrowTypeError (
			ctx, "texture animation %s requires a number", operation == TextureSetRate ? "rate" : "setFrame"
		    );
		}
		if (JS_ToFloat64 (ctx, &value, argv[0]) < 0) {
		    return JS_EXCEPTION;
		}
		if (!std::isfinite (value)) {
		    return JS_ThrowRangeError (ctx, "texture animation value must be finite");
		}
		if (operation == TextureSetRate) {
		    clock.setRate (now, value);
		} else {
		    if (value < 0 || value > std::numeric_limits<uint32_t>::max () || std::floor (value) != value) {
			return JS_ThrowRangeError (
			    ctx, "texture animation setFrame requires a nonnegative frame index"
			);
		    }
		    clock.setFrame (now, static_cast<uint32_t> (value), durations);
		}
		break;
	    }
    }
    return JS_UNDEFINED;
}

JSValue get_texture_animation (JSContext* ctx, JSValueConst receiver, int, JSValueConst*) {
    const auto* engine = static_cast<const ScriptEngine*> (JS_GetContextOpaque (ctx));
    auto* target = static_cast<OpaqueScriptableObjectAdapter*> (
	JS_GetOpaque (receiver, engine->getAdapters ().object->getClassId ())
    );
    if (!target || target->lifetime.expired () || !target->object.is<WallpaperEngine::Render::Objects::CImage> ()) {
	return JS_ThrowTypeError (ctx, "getTextureAnimation requires a live image layer");
    }
    const auto* image = target->object.as<WallpaperEngine::Render::Objects::CImage> ();
    if (!image->getTexture () || !image->getTexture ()->isAnimated ()) {
	return JS_UNDEFINED;
    }
    const auto animation = JS_NewObject (ctx);
    if (JS_IsException (animation)) {
	return animation;
    }
    ScopeGuard release ([&] { JS_FreeValue (ctx, animation); });
    JSValue data[] = { receiver };
    using Atom = ScriptEngine::Atom;
    constexpr std::array methods {
	Atom::Play, Atom::Pause, Atom::Stop, Atom::IsPlaying, Atom::GetFrame, Atom::SetFrame, Atom::Join,
    };
    for (int index = 0; index < std::ssize (methods); ++index) {
	const auto name = methods[index];
	auto method = JS_NewCFunctionData2 (
	    ctx, texture_animation_control, engine->atomName (name), index == TextureSetFrame ? 1 : 0, index, 1, data
	);
	if (JS_IsException (method) || JS_SetProperty (ctx, animation, engine->atom (name), method) < 0) {
	    return JS_EXCEPTION;
	}
    }
    constexpr std::array properties { Atom::FrameCount, Atom::Duration, Atom::Rate };
    for (int index = 0; index < std::ssize (properties); ++index) {
	const auto name = properties[index];
	auto getter = JS_NewCFunctionData2 (
	    ctx, texture_animation_control, engine->atomName (name), 0, TextureCount + index, 1, data
	);
	auto setter = name == Atom::Rate
	    ? JS_NewCFunctionData2 (ctx, texture_animation_control, "rate", 1, TextureSetRate, 1, data)
	    : JS_UNDEFINED;
	if (JS_IsException (getter) || JS_IsException (setter)) {
	    JS_FreeValue (ctx, getter);
	    JS_FreeValue (ctx, setter);
	    return JS_EXCEPTION;
	}
	if (JS_DefinePropertyGetSet (ctx, animation, engine->atom (name), getter, setter, JS_PROP_ENUMERABLE) < 0) {
	    return JS_EXCEPTION;
	}
    }
    release.cancel ();
    return animation;
}

JSValue animation_play (JSContext* ctx, JSValueConst, int, JSValueConst*, int, JSValueConst* data) {
    uint32_t id = 0;
    if (JS_ToUint32 (ctx, &id, data[0]) < 0) {
	return JS_EXCEPTION;
    }
    static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx))->playAnimation (id);
    return JS_UNDEFINED;
}

JSValue get_animation (JSContext* ctx, JSValueConst receiver, int argc, JSValueConst* argv) {
    auto* engine = static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx));
    const auto* layer = static_cast<const OpaqueScriptableObjectAdapter*> (
	JS_GetOpaque (receiver, engine->getAdapters ().object->getClassId ())
    );
    if (!layer || layer->lifetime.expired () || argc != 1 || !JS_IsString (argv[0])) {
	return JS_UNDEFINED;
    }
    size_t length = 0;
    const auto* name = JS_ToCStringLen (ctx, &length, argv[0]);
    if (!name) {
	return JS_EXCEPTION;
    }
    ScopeGuard freeName ([&] { JS_FreeCString (ctx, name); });
    const auto id = engine->findAnimation (layer->object.getId (), std::string_view (name, length));
    if (!id) {
	return JS_UNDEFINED;
    }
    const auto animation = JS_NewObject (ctx);
    if (JS_IsException (animation)) {
	return animation;
    }
    JSValue data[] = { JS_NewUint32 (ctx, *id) };
    const auto play = JS_NewCFunctionData2 (ctx, animation_play, "play", 0, 0, 1, data);
    if (JS_IsException (play) || JS_SetPropertyStr (ctx, animation, "play", play) < 0) {
	JS_FreeValue (ctx, animation);
	return JS_EXCEPTION;
    }
    return animation;
}
} // namespace

JSValue scriptableobject_property_get (JSContext* ctx, JSValueConst obj_val, JSAtom atom, JSValueConst receiver) {
    JSClassID classId = 0;

    auto* container = static_cast<OpaqueScriptableObjectAdapter*> (JS_GetAnyOpaque (obj_val, &classId));

    if (!container || container->magic != SCRIPTABLE_OPAQUE_MAGIC) {
	return JS_ThrowTypeError (ctx, "layer property access requires a layer receiver");
    }

    if (container->lifetime.expired ()) {
	return JS_UNDEFINED;
    }

    const char* name = JS_AtomToCString (ctx, atom);

    if (name == nullptr) {
	return JS_EXCEPTION;
    }

    ScopeGuard guard ([=] { JS_FreeCString (ctx, name); });

    if (container->object.is<CSound> ()) {
	constexpr const char* soundMethods[] = { "play", "pause", "stop", "isPlaying" };
	for (int index = 0; index < 4; ++index) {
	    if (std::string_view (name) == soundMethods[index]) {
		return JS_NewCFunctionMagic (ctx, sound_control, name, 0, JS_CFUNC_generic_magic, index);
	    }
	}
    }

    if (std::string_view (name) == "getTextureAnimation"
	&& container->object.is<WallpaperEngine::Render::Objects::CImage> ()) {
	return JS_NewCFunction (ctx, get_texture_animation, "getTextureAnimation", 0);
    }
    if (std::string_view (name) == "getAnimation") {
	return JS_NewCFunction (ctx, get_animation, "getAnimation", 1);
    }
    if (std::string_view (name) == "getParent") {
	return JS_NewCFunction (ctx, get_parent, "getParent", 0);
    }
    if (std::string_view (name) == "name") {
	const auto& layerName = container->object.getObject ().name;
	return JS_NewStringLen (ctx, layerName.data (), layerName.size ());
    }
    if (std::string_view (name) == "alignment" && container->object.is<CImage> ()) {
	const auto& alignment = container->object.as<CImage> ()->getAlignment ();
	return JS_NewStringLen (ctx, alignment.data (), alignment.size ());
    }
    const auto& properties = container->object.getProperties ();
    const auto property = properties.find (name);
    if (property == properties.end ()) {
	return JS_UNDEFINED;
    }
    try {
	return container->adapter.getEngine ().dynamicToJs (property->second.value);
    } catch (const std::exception& error) {
	return WallpaperEngine::Scripting::throwHostException (
	    ctx, error, "layer property %s: %s", name, error.what ()
	);
    } catch (...) {
	return JS_ThrowInternalError (ctx, "layer property %s: native callback failed", name);
    }
}

int scriptableobject_property_set (
    JSContext* ctx, JSValueConst obj_val, JSAtom atom, JSValueConst val, JSValueConst receiver, int flags
) {
    JSClassID classId = 0;

    auto* container = static_cast<OpaqueScriptableObjectAdapter*> (JS_GetAnyOpaque (obj_val, &classId));

    if (!container || container->magic != SCRIPTABLE_OPAQUE_MAGIC || container->lifetime.expired ()) {
	return 0;
    }
    const char* name = JS_AtomToCString (ctx, atom);
    if (name == nullptr) {
	return -1;
    }
    ScopeGuard releaseName ([&] { JS_FreeCString (ctx, name); });
    if (std::string_view (name) == "alignment" && container->object.is<CImage> ()) {
	if (!JS_IsString (val)) {
	    JS_ThrowTypeError (ctx, "alignment must be a string");
	    return -1;
	}
	size_t size = 0;
	const auto* text = JS_ToCStringLen (ctx, &size, val);
	if (!text) {
	    return -1;
	}
	ScopeGuard releaseText ([&] { JS_FreeCString (ctx, text); });
	try {
	    container->object.as<CImage> ()->setAlignment (std::string (text, size));
	} catch (const std::exception& error) {
	    WallpaperEngine::Scripting::throwHostException (ctx, error, "layer alignment: %s", error.what ());
	    return -1;
	}
	return 1;
    }
    const auto& properties = container->object.getProperties ();
    const auto property = properties.find (name);
    if (property == properties.end ()) {
	return JS_DefinePropertyValue (
	    ctx, receiver, atom, JS_DupValue (ctx, val), JS_PROP_C_W_E | (flags & JS_PROP_THROW)
	);
    }
    try {
	container->adapter.getEngine ().writeJsValue (val, property->second.value);
    } catch (const std::exception& error) {
	JS_ThrowTypeError (ctx, "layer property %s assignment: %s", name, error.what ());
	return -1;
    } catch (...) {
	JS_ThrowInternalError (ctx, "layer property %s assignment: native callback failed", name);
	return -1;
    }
    return 1;
}

ScriptableObjectAdapter::ScriptableObjectAdapter (ScriptEngine& engine, std::string name) :
    ObjectAdapter (engine.getContext ()), m_engine (engine),
    m_exoticMethods { .get_property = scriptableobject_property_get, .set_property = scriptableobject_property_set },
    m_name (std::move (name)) {
    this->registerType (
	{
	    .class_name = m_name.c_str (),
	    .finalizer = scriptableobject_finalizer,
	    .exotic = &m_exoticMethods,
	}
    );
}

JSValue ScriptableObjectAdapter::instantiate (ScriptableObject& object) {
    const auto found = m_layers.find (object.getId ());
    if (found != m_layers.end ()) {
	if (!found->second.lifetime.expired ()) {
	    return JS_DupValue (m_engine.getContext (), found->second.value);
	}
	JS_FreeValue (m_engine.getContext (), found->second.value);
	m_layers.erase (found);
    }
    JSValue result = this->ObjectAdapter::instantiate (object);
    if (JS_IsException (result)) {
	return result;
    }
    JS_SetOpaque (
	result,
	new OpaqueScriptableObjectAdapter {
	    .magic = SCRIPTABLE_OPAQUE_MAGIC, .adapter = *this, .object = object, .lifetime = object.lifetime () }
    );

    m_layers.emplace (object.getId (), Layer { object.lifetime (), JS_DupValue (m_engine.getContext (), result) });
    return result;
}

void ScriptableObjectAdapter::clear () {
    for (const auto& [id, layer] : m_layers) {
	JS_FreeValue (m_engine.getContext (), layer.value);
    }
    m_layers.clear ();
}

void scriptableobject_finalizer (JSRuntime* rt, JSValueConst val) {
    JSClassID classId = 0;

    const auto* container = static_cast<OpaqueScriptableObjectAdapter*> (JS_GetAnyOpaque (val, &classId));

    if (container == nullptr || container->magic != SCRIPTABLE_OPAQUE_MAGIC) {
	return;
    }

    delete container;
}

JSValue ScriptableObjectAdapter::instantiate (DynamicValue& value) {
    throw std::runtime_error ("Cannot create a ScriptableObject instance from a DynamicValue");
}
