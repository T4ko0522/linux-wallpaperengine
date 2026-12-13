#include "ColorModule.h"

#include <algorithm>
#include <cmath>
#include <stdexcept>

#include "WallpaperEngine/Scripting/ScriptEngine.h"

using namespace WallpaperEngine::Scripting::Modules;

namespace {
bool readColor (JSContext* ctx, int argc, JSValueConst* argv, bool numericOnly, double& x, double& y, double& z) {
    if (argc != 1 || !JS_IsObject (argv[0])) {
	JS_ThrowTypeError (ctx, "Expected a color vector");
	return false;
    }
    JSValue components[] = { JS_UNDEFINED, JS_UNDEFINED, JS_UNDEFINED };
    WallpaperEngine::Data::Utils::ScopeGuard release ([&] {
	for (const auto component : components) {
	    JS_FreeValue (ctx, component);
	}
    });
    constexpr const char* names[] = { "x", "y", "z" };
    double* values[] = { &x, &y, &z };
    for (size_t i = 0; i < 3; ++i) {
	components[i] = JS_GetPropertyStr (ctx, argv[0], names[i]);
	if (JS_IsException (components[i])) {
	    return false;
	}
	if (numericOnly && !JS_IsNumber (components[i])) {
	    JS_ThrowTypeError (ctx, "Color components must be numbers");
	    return false;
	}
	if (JS_ToFloat64 (ctx, values[i], components[i]) < 0) {
	    return false;
	}
    }
    return true;
}

JSValue newVector (JSContext* ctx) {
    auto* engine = static_cast<WallpaperEngine::Scripting::ScriptEngine*> (JS_GetContextOpaque (ctx));
    return engine->getAdapters ().vec3->instantiate ();
}
}

JSValue wecolor_rgb2hsv (JSContext* ctx, JSValueConst this_val, int argc, JSValueConst* argv) {
    double xVal = 0.0, yVal = 0.0, zVal = 0.0;
    if (!readColor (ctx, argc, argv, false, xVal, yVal, zVal)) {
	return JS_EXCEPTION;
    }

    // conversion code from https://gist.github.com/yoggy/8999625
    double h, s, v; // h:0-360.0, s:0.0-1.0, v:0.0-1.0

    const auto [min, max] = std::minmax ({ xVal, yVal, zVal });

    v = max;

    if (max == 0.0f) {
	s = 0;
	h = 0;
    } else if (max - min == 0.0f) {
	s = 0;
	h = 0;
    } else {
	s = (max - min) / max;

	if (max == xVal) {
	    h = 60 * ((yVal - zVal) / (max - min)) + 0;
	} else if (max == yVal) {
	    h = 60 * ((zVal - xVal) / (max - min)) + 120;
	} else {
	    h = 60 * ((xVal - yVal) / (max - min)) + 240;
	}
    }

    if (h < 0) {
	h += 360.0f;
    }

    JSValue value = newVector (ctx);

    JS_SetPropertyStr (ctx, value, "x", JS_NewFloat64 (ctx, h));
    JS_SetPropertyStr (ctx, value, "y", JS_NewFloat64 (ctx, s));
    JS_SetPropertyStr (ctx, value, "z", JS_NewFloat64 (ctx, v));

    return value;
}

JSValue wecolor_hsv2rgb (JSContext* ctx, JSValueConst this_val, int argc, JSValueConst* argv) {
    double xVal = 0.0, yVal = 0.0, zVal = 0.0;
    if (!readColor (ctx, argc, argv, false, xVal, yVal, zVal)) {
	return JS_EXCEPTION;
    }

    if (!std::isfinite (xVal) || !std::isfinite (yVal) || !std::isfinite (zVal)) {
	return JS_ThrowTypeError (ctx, "HSV components must be finite numbers");
    }
    double hue = std::fmod (xVal, 360.0);
    if (hue < 0) {
	hue += 360.0;
    }
    // Adding a very small negative hue to 360 can round to a full revolution.
    if (hue == 360.0) {
	hue = 0;
    }

    // conversion code from https://gist.github.com/yoggy/8999625
    float r, g, b; // 0.0-1.0

    int hi = static_cast<int> (hue / 60.0);
    float f = (hue / 60.0) - hi;
    float p = zVal * (1.0f - yVal);
    float q = zVal * (1.0f - yVal * f);
    float t = zVal * (1.0f - yVal * (1.0f - f));

    switch (hi) {
	case 0:
	    r = zVal, g = t, b = p;
	    break;
	case 1:
	    r = q, g = zVal, b = p;
	    break;
	case 2:
	    r = p, g = zVal, b = t;
	    break;
	case 3:
	    r = p, g = q, b = zVal;
	    break;
	case 4:
	    r = t, g = p, b = zVal;
	    break;
	case 5:
	    r = zVal, g = p, b = q;
	    break;
	default:
	    r = 0, g = 0, b = 0;
	    break;
    }

    JSValue value = newVector (ctx);

    JS_SetPropertyStr (ctx, value, "x", JS_NewFloat64 (ctx, r));
    JS_SetPropertyStr (ctx, value, "y", JS_NewFloat64 (ctx, g));
    JS_SetPropertyStr (ctx, value, "z", JS_NewFloat64 (ctx, b));

    return value;
}

JSValue wecolor_normalizecolor (JSContext* ctx, JSValueConst this_val, int argc, JSValueConst* argv) {
    double xVal = 0.0, yVal = 0.0, zVal = 0.0;
    if (!readColor (ctx, argc, argv, true, xVal, yVal, zVal)) {
	return JS_EXCEPTION;
    }

    JSValue value = newVector (ctx);

    JS_SetPropertyStr (ctx, value, "x", JS_NewFloat64 (ctx, xVal / 255.0f));
    JS_SetPropertyStr (ctx, value, "y", JS_NewFloat64 (ctx, yVal / 255.0f));
    JS_SetPropertyStr (ctx, value, "z", JS_NewFloat64 (ctx, zVal / 255.0f));

    return value;
}

JSValue wecolor_expandcolor (JSContext* ctx, JSValueConst this_val, int argc, JSValueConst* argv) {
    double xVal = 0.0, yVal = 0.0, zVal = 0.0;
    if (!readColor (ctx, argc, argv, true, xVal, yVal, zVal)) {
	return JS_EXCEPTION;
    }

    JSValue value = newVector (ctx);

    JS_SetPropertyStr (ctx, value, "x", JS_NewFloat64 (ctx, xVal * 255.0f));
    JS_SetPropertyStr (ctx, value, "y", JS_NewFloat64 (ctx, yVal * 255.0f));
    JS_SetPropertyStr (ctx, value, "z", JS_NewFloat64 (ctx, zVal * 255.0f));

    return value;
}

namespace {
const JSCFunctionListEntry exports[] = {
    JS_CFUNC_DEF ("rgb2hsv", 1, wecolor_rgb2hsv),
    JS_CFUNC_DEF ("hsv2rgb", 1, wecolor_hsv2rgb),
    JS_CFUNC_DEF ("normalizeColor", 1, wecolor_normalizecolor),
    JS_CFUNC_DEF ("expandColor", 1, wecolor_expandcolor),
};
constexpr int exportCount = sizeof (exports) / sizeof (*exports);

int initialize (JSContext* context, JSModuleDef* module) {
    return JS_SetModuleExportList (context, module, exports, exportCount);
}
}

ColorModule::ColorModule (ScriptEngine& engine) : ScriptModule (engine, "WEColor", initialize) {
    if (JS_AddModuleExportList (engine.getContext (), getDefinition (), exports, exportCount) < 0) {
	throw std::runtime_error ("Failed to declare WEColor exports");
    }
}
