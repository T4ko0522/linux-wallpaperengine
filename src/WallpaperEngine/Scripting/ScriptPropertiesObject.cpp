#include "ScriptPropertiesObject.h"

#include "HostException.h"
#include "ScriptEngine.h"
#include "WallpaperEngine/Data/Model/UserSetting.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Logging/Log.h"

#include <exception>
#include <initializer_list>

using WallpaperEngine::Data::Utils::ScopeGuard;
using namespace WallpaperEngine::Scripting;

namespace {
ScriptEngine& engineFor (JSContext* ctx) { return *static_cast<ScriptEngine*> (JS_GetContextOpaque (ctx)); }

JSValue scriptproperties_property_get (JSContext* ctx, JSValueConst object, JSAtom atom, JSValueConst) {
    auto& engine = engineFor (ctx);
    const auto* properties = engine.getScriptPropertiesObject ();
    if (!properties) {
	return JS_UNDEFINED;
    }

    auto* value = static_cast<DynamicValue*> (JS_GetOpaque (object, properties->getPropertiesClassId ()));
    if (!value) {
	return JS_UNDEFINED;
    }

    const char* name = JS_AtomToCString (ctx, atom);
    if (!name) {
	return JS_EXCEPTION;
    }
    ScopeGuard releaseName ([&] { JS_FreeCString (ctx, name); });

    try {
	const auto& values = value->getProperties ();
	const auto it = values.find (name);
	return it != values.end () ? engine.dynamicToJs (*it->second->value) : JS_UNDEFINED;
    } catch (const std::exception& e) {
	return throwHostException (ctx, e, "%s", e.what ());
    } catch (...) {
	return JS_ThrowInternalError (ctx, "Could not read script property");
    }
}

int scriptproperties_property_set (JSContext* ctx, JSValueConst, JSAtom, JSValueConst, JSValueConst, int) {
    JS_ThrowTypeError (ctx, "scriptProperties assignment: properties are read-only");
    return -1;
}

JSValue scriptpropertiescreator_add (JSContext* ctx, JSValueConst creator, int, JSValueConst*) {
    // Values are supplied by the wallpaper's DynamicValue. Return the builder for chaining.
    return JS_DupValue (ctx, creator);
}

JSValue scriptpropertiescreator_finish (JSContext* ctx, JSValueConst creator, int, JSValueConst*) {
    auto& engine = engineFor (ctx);
    const auto* properties = engine.getScriptPropertiesObject ();
    if (!properties || JS_GetClassID (creator) != properties->getCreatorClassId ()) {
	return JS_ThrowTypeError (ctx, "Invalid script properties builder");
    }

    const auto* module = engine.getRunningModule ();
    if (!module) {
	return JS_UNDEFINED;
    }

    const JSValue result = JS_NewObjectClass (ctx, properties->getPropertiesClassId ());
    if (!JS_IsException (result)) {
	// The scene project owns the DynamicValue for the lifetime of this JS context.
	JS_SetOpaque (result, &module->value);
    }
    return result;
}

JSValue scriptpropertiescreator_create (JSContext* ctx, JSValueConst, int, JSValueConst*) {
    const auto* properties = engineFor (ctx).getScriptPropertiesObject ();
    return properties ? JS_NewObjectClass (ctx, properties->getCreatorClassId ()) : JS_UNDEFINED;
}

// QuickJS keeps this pointer until the runtime is freed.
JSClassExoticMethods propertiesMethods {
    .get_property = scriptproperties_property_get,
    .set_property = scriptproperties_property_set,
};
}

ScriptPropertiesObject::ScriptPropertiesObject (ScriptEngine& engine) {
    auto* const ctx = engine.getContext ();
    auto* const runtime = engine.getRuntime ();
    const JSClassDef creatorDefinition { .class_name = "IScriptPropertiesCreator" };
    const JSClassDef propertiesDefinition {
	.class_name = "IScriptProperties",
	.exotic = &propertiesMethods,
    };
    JS_NewClassID (runtime, &m_creatorClassId);
    JS_NewClassID (runtime, &m_propertiesClassId);
    if (JS_NewClass (runtime, m_creatorClassId, &creatorDefinition) < 0
	|| JS_NewClass (runtime, m_propertiesClassId, &propertiesDefinition) < 0) {
	sLog.exception ("ScriptEngine: Could not register script property classes");
    }

    const JSValue creatorPrototype = JS_NewObject (ctx);
    ScopeGuard releaseCreator ([&] { JS_FreeValue (ctx, creatorPrototype); });
    const JSValue propertiesPrototype = JS_NewObject (ctx);
    ScopeGuard releaseProperties ([&] { JS_FreeValue (ctx, propertiesPrototype); });
    if (JS_IsException (creatorPrototype) || JS_IsException (propertiesPrototype)) {
	sLog.exception ("ScriptEngine: Could not create script property prototypes");
    }

    const auto defineMethod = [ctx] (JSValueConst target, const char* name, JSCFunction* callback) {
	const JSValue method = JS_NewCFunction (ctx, callback, name, 0);
	if (JS_IsException (method) || JS_DefinePropertyValueStr (ctx, target, name, method, JS_PROP_ENUMERABLE) != 1) {
	    sLog.exception ("ScriptEngine: Could not define ", name);
	}
    };
    for (const auto* name : { "addSlider", "addCheckbox", "addText", "addCombo", "addColor" }) {
	defineMethod (creatorPrototype, name, scriptpropertiescreator_add);
    }
    defineMethod (creatorPrototype, "finish", scriptpropertiescreator_finish);
    defineMethod (engine.getGlobalThis (), "createScriptProperties", scriptpropertiescreator_create);

    JS_SetClassProto (ctx, m_creatorClassId, creatorPrototype);
    releaseCreator.cancel ();
    JS_SetClassProto (ctx, m_propertiesClassId, propertiesPrototype);
    releaseProperties.cancel ();
}
