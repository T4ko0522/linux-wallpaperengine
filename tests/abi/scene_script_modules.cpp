#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Scripting/ScriptEngine.h"

#include <cstring>
#include <stdexcept>

using WallpaperEngine::Data::Utils::ScopeGuard;
using WallpaperEngine::Scripting::ScriptEngine;

namespace {
void evaluate (JSContext* context, const char* source, int type) {
    const auto result = JS_Eval (context, source, std::strlen (source), "<scene-script-modules>", type);
    ScopeGuard release ([&] { JS_FreeValue (context, result); });
    const auto rejected = JS_PromiseState (context, result) == JS_PROMISE_REJECTED;
    if (JS_IsException (result) || rejected) {
	const auto error = rejected ? JS_PromiseResult (context, result) : JS_GetException (context);
	ScopeGuard releaseError ([&] { JS_FreeValue (context, error); });
	const auto* message = JS_ToCString (context, error);
	ScopeGuard releaseMessage ([&] { JS_FreeCString (context, message); });
	throw std::runtime_error (message ? message : "SceneScript module evaluation failed");
    }
}

int64_t heapSize (JSRuntime* runtime) {
    JS_RunGC (runtime);
    JSMemoryUsage usage {};
    JS_ComputeMemoryUsage (runtime, &usage);
    return usage.malloc_size;
}
}

void checkScriptModules (ScriptEngine& engine) {
    auto* context = engine.getContext ();
    evaluate (
	context, R"JS(
        import { rgb2hsv, hsv2rgb, normalizeColor, expandColor } from 'WEColor';
        import { smoothStep, mix, deg2rad, rad2deg } from 'WEMath';
        const hsv = rgb2hsv({ x: 1, y: 0, z: 0 });
        const orange = rgb2hsv({ x: 0.8, y: 0.5, z: 0.2 });
        if (Math.abs(orange.x - 30) > 1e-5) throw Error("Incorrect hue for fractional RGB");
        const rgb = hsv2rgb({ x: 120, y: 1, z: 1 });
        const normalized = normalizeColor({ x: 255, y: 0, z: 0 });
        const expanded = expandColor({ x: 0, y: 1, z: 0 });
        if (hsv.x !== 0 || hsv.y !== 1 || hsv.z !== 1 ||
            rgb.x !== 0 || rgb.y !== 1 || rgb.z !== 0 ||
            normalized.x !== 1 || normalized.y !== 0 || normalized.z !== 0 ||
            expanded.x !== 0 || expanded.y !== 255 || expanded.z !== 0 ||
            smoothStep(0, 1, 0.5) !== 0.5 || mix(2, 6, 0.25) !== 3 ||
            Math.abs(deg2rad * 180 - Math.PI) > 1e-12 ||
            Math.abs(rad2deg * Math.PI - 180) > 1e-12) {
            throw Error('Unexpected SceneScript module result');
        }
        for (const component of ['x', 'y', 'z']) {
            for (const invalid of [NaN, Infinity, -Infinity]) {
                let threw = false;
                try { hsv2rgb({ x: 120, y: 1, z: 1, [component]: invalid }); }
                catch (error) { threw = true; }
                if (!threw) throw Error('Non-finite HSV input must throw');
            }
        }
        for (const hue of [480, -240]) {
            const green = hsv2rgb({ x: hue, y: 1, z: 1 });
            if (green.x !== 0 || green.y !== 1 || green.z !== 0)
                throw Error('HSV hue must wrap by a full revolution');
        }
        for (const hue of [1e300, -1e300]) {
            const result = hsv2rgb({ x: hue, y: 1, z: 1 });
            if (![result.x, result.y, result.z].every(Number.isFinite))
                throw Error('Finite HSV hue must produce finite RGB');
        }
        globalThis.checkColorReferences = () => {
            for (let i = 0; i < 10000; ++i) {
                const text = (0.123456789 + i * 1e-12).toFixed(12);
                const input = { x: text, y: text, z: text };
                rgb2hsv(input);
                hsv2rgb(input);
                normalizeColor({ x: i, y: i, z: i });
                expandColor({ x: i, y: i, z: i });
                for (const fn of [normalizeColor, expandColor]) {
                    for (const component of ['x', 'y', 'z']) {
                        let threw = false;
                        try { fn({ x: i, y: i, z: i, [component]: text }); }
                        catch (error) { threw = true; }
                        if (!threw) throw Error('Invalid color must throw');
                    }
                }
                for (const fn of [rgb2hsv, hsv2rgb]) {
                    for (const component of ['x', 'y', 'z']) {
                        let threw = false;
                        try { fn({ x: text, y: text, z: text, [component]: Symbol() }); }
                        catch (error) { threw = true; }
                        if (!threw) throw Error('Invalid conversion must throw');
                        threw = false;
                        const throwing = { x: text, y: text, z: text };
                        Object.defineProperty(throwing, component, {
                            get() { throw Error('fixture getter failure'); }
                        });
                        try { fn(throwing); } catch (error) { threw = true; }
                        if (!threw) throw Error('Color getter error must propagate');
                    }
                }
            }
        };
    )JS",
	JS_EVAL_TYPE_MODULE
    );
    evaluate (context, "checkColorReferences()", JS_EVAL_TYPE_GLOBAL);
    const auto before = heapSize (engine.getRuntime ());
    evaluate (context, "checkColorReferences()", JS_EVAL_TYPE_GLOBAL);
    const auto after = heapSize (engine.getRuntime ());
    if (after > before + 16384) {
	throw std::runtime_error ("SceneScript color conversions retain input references");
    }
    evaluate (context, "delete globalThis.checkColorReferences", JS_EVAL_TYPE_GLOBAL);
}
