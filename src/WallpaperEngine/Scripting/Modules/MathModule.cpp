#include "MathModule.h"

#include <stdexcept>

#include "WallpaperEngine/Scripting/ScriptEngine.h"

using namespace WallpaperEngine::Scripting::Modules;

JSValue wemath_smoothstep (JSContext* ctx, JSValueConst this_val, int argc, JSValueConst* argv) {
    if (argc != 3) {
	return JS_EXCEPTION;
    }

    if (!JS_IsNumber (argv[0]) || !JS_IsNumber (argv[1]) || !JS_IsNumber (argv[2])) {
	return JS_EXCEPTION;
    }

    double edge0 = 0.0f;
    double edge1 = 1.0f;
    double x = 0.0f;

    JS_ToFloat64 (ctx, &edge0, argv[0]);
    JS_ToFloat64 (ctx, &edge1, argv[1]);
    JS_ToFloat64 (ctx, &x, argv[2]);

    return JS_NewFloat64 (ctx, glm::smoothstep (edge0, edge1, x));
}

JSValue wemath_mix (JSContext* ctx, JSValueConst this_val, int argc, JSValueConst* argv) {
    if (argc != 3) {
	return JS_EXCEPTION;
    }

    if (!JS_IsNumber (argv[0]) || !JS_IsNumber (argv[1]) || !JS_IsNumber (argv[2])) {
	return JS_EXCEPTION;
    }

    double a = 0.0f;
    double b = 1.0f;
    double value = 0.0f;

    JS_ToFloat64 (ctx, &a, argv[0]);
    JS_ToFloat64 (ctx, &b, argv[1]);
    JS_ToFloat64 (ctx, &value, argv[2]);

    return JS_NewFloat64 (ctx, glm::mix (a, b, value));
}

namespace {
const JSCFunctionListEntry exports[] = {
    JS_CFUNC_DEF ("smoothStep", 3, wemath_smoothstep),
    JS_CFUNC_DEF ("mix", 3, wemath_mix),
    JS_PROP_DOUBLE_DEF ("deg2rad", 0.01745329251994329576923690768489, 0),
    JS_PROP_DOUBLE_DEF ("rad2deg", 57.295779513082320876798154814105, 0),
};
constexpr int exportCount = sizeof (exports) / sizeof (*exports);

int initialize (JSContext* context, JSModuleDef* module) {
    return JS_SetModuleExportList (context, module, exports, exportCount);
}
}

MathModule::MathModule (ScriptEngine& engine) : ScriptModule (engine, "WEMath", initialize) {
    if (JS_AddModuleExportList (engine.getContext (), getDefinition (), exports, exportCount) < 0) {
	throw std::runtime_error ("Failed to declare WEMath exports");
    }
}
