#include "ScriptableObjectAdapter.h"

#include <string_view>
#include <utility>

#include "WallpaperEngine/Render/Objects/CSound.h"

#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Scripting/ScriptEngine.h"
#include "WallpaperEngine/Scripting/ScriptableObject.h"

using namespace WallpaperEngine::Data::Model;
using namespace WallpaperEngine::Data::Utils;
using namespace WallpaperEngine::Scripting::Adapters;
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
JSValue sound_play (JSContext* ctx, JSValueConst receiver, int, JSValueConst*) {
    const auto* engine = static_cast<const ScriptEngine*> (JS_GetContextOpaque (ctx));
    auto* target = static_cast<OpaqueScriptableObjectAdapter*> (
	JS_GetOpaque (receiver, engine->getAdapters ().object->getClassId ())
    );
    if (!target || target->lifetime.expired () || !target->object.is<CSound> ()) {
	return JS_ThrowTypeError (ctx, "play requires a sound layer");
    }
    try {
	target->object.as<CSound> ()->play ();
    } catch (const std::exception& error) {
	return JS_ThrowInternalError (ctx, "%s", error.what ());
    }
    return JS_UNDEFINED;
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
	return JS_EXCEPTION;
    }

    if (container->lifetime.expired ()) {
	return JS_UNDEFINED;
    }

    const char* name = JS_AtomToCString (ctx, atom);

    if (name == nullptr) {
	return JS_EXCEPTION;
    }

    ScopeGuard guard ([=] { JS_FreeCString (ctx, name); });

    if (std::string_view (name) == "play" && container->object.is<CSound> ()) {
	return JS_NewCFunction (ctx, sound_play, "play", 0);
    }

    if (std::string_view (name) == "getAnimation") {
	return JS_NewCFunction (ctx, get_animation, "getAnimation", 1);
    }
    try {
	// find the property inside, otherwise return undefined
	auto& property = container->object.getProperty (name);

	return container->adapter.getEngine ().dynamicToJs (property);
    } catch (const std::exception& e) {
	return JS_UNDEFINED;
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
    const auto& properties = container->object.getProperties ();
    const auto property = properties.find (name);
    if (property == properties.end ()) {
	return JS_DefinePropertyValue (
	    ctx, receiver, atom, JS_DupValue (ctx, val), JS_PROP_C_W_E | (flags & JS_PROP_THROW)
	);
    }
    container->adapter.getEngine ().writeJsValue (val, property->second.value);
    return 1;
}

ScriptableObjectAdapter::ScriptableObjectAdapter (ScriptEngine& engine, std::string name) :
    ObjectAdapter (engine), m_exoticMethods {
	.get_property = scriptableobject_property_get, .set_property = scriptableobject_property_set
    },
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
    JSValue result = this->ObjectAdapter::instantiate (object);
    JS_SetOpaque (
	result,
	new OpaqueScriptableObjectAdapter {
	    .magic = SCRIPTABLE_OPAQUE_MAGIC, .adapter = *this, .object = object, .lifetime = object.lifetime () }
    );

    return result;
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
