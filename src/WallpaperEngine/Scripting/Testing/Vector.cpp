#include "WallpaperEngine/Data/Model/DynamicValue.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Scripting/Adapters/VectorAdapter.h"
#include "quickjs.h"

#include <cstdio>
#include <cstring>
#include <stdexcept>

using WallpaperEngine::Data::Model::DynamicValue;
using WallpaperEngine::Data::Utils::ScopeGuard;
using WallpaperEngine::Scripting::Adapters::VectorAdapter;

void check (JSContext* context, const char* source) {
    auto result = JS_Eval (context, source, std::strlen (source), "<vector-test>", JS_EVAL_TYPE_GLOBAL);
    ScopeGuard release ([&] { JS_FreeValue (context, result); });
    if (JS_IsException (result)) {
	auto error = JS_GetException (context);
	ScopeGuard releaseError ([&] { JS_FreeValue (context, error); });
	auto message = JS_ToCString (context, error);
	ScopeGuard releaseMessage ([&] { JS_FreeCString (context, message); });
	throw std::runtime_error (message ? message : "missing JavaScript error");
    }
    if (JS_ToBool (context, result) != 1) {
	throw std::runtime_error (source);
    }
}

extern JSValue engine_set_value (JSContext*, JSValueConst, int, JSValueConst*);
extern JSValue input_set_value (JSContext*, JSValueConst, int, JSValueConst*);
extern JSValue scene_set_value (JSContext*, JSValueConst, int, JSValueConst*);

void checkAdapterRecreation () {
    for (unsigned i = 0; i < 10930; ++i) {
	auto* runtime = JS_NewRuntime ();
	auto* context = JS_NewContext (runtime);
	ScopeGuard release ([&] {
	    JS_FreeContext (context);
	    JS_FreeRuntime (runtime);
	});
	VectorAdapter<4> vec4 (context);
	VectorAdapter<3> vec3 (context);
	VectorAdapter<2> vec2 (context);
	if (i >= 10920) {
	    check (context, "new Vec4(1).add(2).x === 3 && new Vec3(1).add(2).x === 3 && new Vec2(1).add(2).x === 3");
	}
    }
    auto* firstRuntime = JS_NewRuntime ();
    auto* first = JS_NewContext (firstRuntime);
    auto* second = JS_NewContext (firstRuntime);
    ScopeGuard release ([&] {
	JS_FreeContext (first);
	JS_FreeContext (second);
	JS_FreeRuntime (firstRuntime);
    });
    VectorAdapter<4> first4 (first), second4 (second);
    VectorAdapter<3> first3 (first), second3 (second);
    VectorAdapter<2> first2 (first), second2 (second);
    for (auto* context : { first, second }) {
	check (context, R"JS((() => {
            for (const C of [Vec2, Vec3, Vec4]) {
                const value = new C(1);
                if (Object.getPrototypeOf(value) !== C.prototype ||
                    Object.getPrototypeOf(value.add(2)) !== C.prototype) return false;
            }
            return true;
        })())JS");
    }
    for (const auto* script :
	 { "new Vec4(1).add(2).x === 3 && new Vec3(1).add(2).x === 3 && new Vec2(1).add(2).x === 3",
	   "new Vec4(4).subtract(1).x === 3 && new Vec3(4).subtract(1).x === 3 && new Vec2(4).subtract(1).x === 3" }) {
	check (first, script);
	check (second, script);
    }
}

int main () {
    try {
	checkAdapterRecreation ();
    } catch (const std::exception& error) {
	std::fprintf (stderr, "%s\n", error.what ());
	return 1;
    }
    auto runtime = JS_NewRuntime ();
    auto context = JS_NewContext (runtime);
    VectorAdapter<2> vec2 (context);
    VectorAdapter<3> vec3 (context);
    VectorAdapter<4> vec4 (context);
    DynamicValue callbackValue (glm::vec3 (1));
    callbackValue.listen ([] (const DynamicValue&, DynamicValue::UpdateSource) {
	throw std::runtime_error ("fixture listener failure");
    });
    ScopeGuard release ([&] {
	JS_FreeContext (context);
	JS_FreeRuntime (runtime);
    });
    auto global = JS_GetGlobalObject (context);
    JS_SetPropertyStr (context, global, "callbackValue", vec3.instantiate (callbackValue));
    JS_SetPropertyStr (context, global, "engineSet", JS_NewCFunction (context, engine_set_value, "engineSet", 1));
    JS_SetPropertyStr (context, global, "inputSet", JS_NewCFunction (context, input_set_value, "inputSet", 1));
    JS_SetPropertyStr (context, global, "sceneSet", JS_NewCFunction (context, scene_set_value, "sceneSet", 1));
    JS_FreeValue (context, global);
    try {
	check (context, R"JS((() => {
            try { callbackValue.x = 2; } catch(error) {
                return error instanceof InternalError && /Vec3.*assignment.*fixture listener failure/.test(error.message);
            }
            return false;
        })())JS");
	check (context, R"JS((() => {
            for (const write of [engineSet, inputSet, sceneSet]) {
                let caught = false;
                try { write(1); } catch(error) {
                    caught = error instanceof TypeError && /read.only/i.test(error.message);
                }
                if (!caught) return false;
            }
            return true;
        })())JS");
	check (context, R"JS((() => { "use strict";
            for (const C of [Vec2, Vec3, Vec4]) {
                const v = new C(2);
                for (const name of ['copy', 'equals', 'length', 'lengthSqr', 'normalize',
                    'add', 'subtract', 'multiply', 'divide', 'dot', 'mix', 'min', 'max',
                    'abs', 'sign', 'round', 'floor', 'ceil', 'toString']) {
                    if (typeof v[name] !== 'function') throw Error(C.name + '.' + name);
                }
                v.x = 3;
                if (v.x !== 3 || v.copy().x !== 3 || v.add(2).x !== 5) return false;
                if (v.subtract(1).x !== 2 || v.divide(3).x !== 1) return false;
                if (Math.abs(v.normalize().length() - 1) > 1e-6) return false;
                const expectedSquaredLength = C === Vec2 ? 13 : C === Vec3 ? 17 : 21;
                if (v.lengthSqr() !== expectedSquaredLength || v.dot(v) !== expectedSquaredLength) return false;
                if (v.mix(new C(10), 0).x !== 3 || v.mix(new C(10), 1).x !== 10) return false;
                if (v.min(new C(1)).x !== 1 || v.max(new C(9)).x !== 9) return false;
                if (v.multiply(2).x !== 6 || !v.equals(v.copy())) return false;
                const fractional = new C(-1.6);
                if (fractional.abs().x !== Math.fround(1.6) || fractional.sign().x !== -1) return false;
                if (fractional.round().x !== -2 || fractional.floor().x !== -2 || fractional.ceil().x !== -1) return false;
                if (typeof v.toString() !== 'string') return false;
                const original = new C(1);
                const copy = original.copy(); copy.x = 9;
                if (original.x !== 1) return false;
            }
            const x = new Vec3(0); x.x = 1;
            const y = new Vec3(0); y.y = 1;
            return x.cross(y).z === 1;
        })())JS");
	check (context, R"JS((() => { "use strict";
            const operations = [
                () => Vec3.prototype.length.call({}),
                () => Vec3.prototype.add.call(new Vec2(1), 2),
                () => new Vec3('bad'),
                () => new Vec3(1).add('bad'),
                () => new Vec2(1).add(new Vec4(1)),
                () => { new Vec3(1).x = 'bad'; },
                () => new Vec3(1).mix(2, 'bad')
            ];
            for (const operation of operations) {
                let caught = false;
                try { operation(); } catch (error) {
                    caught = error instanceof TypeError && /Vec[234]/.test(error.message);
                }
                if (!caught) return false;
            }
            return new Vec3(2).add(3).x === 5;
        })())JS");
    } catch (const std::exception& error) {
	std::fprintf (stderr, "%s\n", error.what ());
	return 1;
    }
    return 0;
}
