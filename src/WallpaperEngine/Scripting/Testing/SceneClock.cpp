#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "WallpaperEngine/Scripting/Builtins.generated.h"
#include "WallpaperEngine/Scripting/HostException.h"
#include "quickjs.h"

#include <cstdio>
#include <cstring>
#include <limits>
#include <stdexcept>

using WallpaperEngine::Data::Utils::ScopeGuard;
using WallpaperEngine::Scripting::SCENE_SCRIPT_BUILTINS;

namespace {
struct HostClock {
    int64_t unixTimeMs = 1704067200123;
    double elapsedSeconds = 10.0;
};

JSValue readUnixTime (JSContext* ctx, JSValueConst, int, JSValueConst*) {
    return JS_NewInt64 (ctx, static_cast<HostClock*> (JS_GetContextOpaque (ctx))->unixTimeMs);
}

JSValue readElapsedTime (JSContext* ctx, JSValueConst, int, JSValueConst*) {
    return JS_NewFloat64 (ctx, static_cast<HostClock*> (JS_GetContextOpaque (ctx))->elapsedSeconds);
}

JSValue throwHostFailure (JSContext* ctx, JSValueConst, int, JSValueConst*) {
    const std::runtime_error error ("fixture");
    return WallpaperEngine::Scripting::throwHostException (ctx, error, "host failure: %s", error.what ());
}

JSValue throwHostOutOfMemory (JSContext* ctx, JSValueConst, int, JSValueConst*) {
    const std::bad_alloc error;
    return WallpaperEngine::Scripting::throwHostException (ctx, error, "%s", error.what ());
}

void checkResult (JSContext* ctx, JSValueConst result) {
    if (!JS_IsException (result)) {
	return;
    }
    const JSValue exception = JS_GetException (ctx);
    ScopeGuard releaseException ([&] { JS_FreeValue (ctx, exception); });
    const char* message = JS_ToCString (ctx, exception);
    ScopeGuard releaseMessage ([&] { JS_FreeCString (ctx, message); });
    throw std::runtime_error (message ? message : "QuickJS exception");
}

void checkScript (JSContext* ctx, const char* source, const char* failure) {
    const auto result = JS_Eval (ctx, source, std::strlen (source), "<scene-clock-test>", JS_EVAL_TYPE_GLOBAL);
    ScopeGuard release ([&] { JS_FreeValue (ctx, result); });
    checkResult (ctx, result);
    if (JS_ToBool (ctx, result) != 1) {
	throw std::runtime_error (failure);
    }
}

void testHostFailure (JSContext* ctx, JSValueConst global) {
    JS_SetPropertyStr (ctx, global, "throwHostFailure", JS_NewCFunction (ctx, throwHostFailure, "throwHostFailure", 0));
    checkScript (
	ctx,
	"try { throwHostFailure(); false; } catch (error) {"
	"  error instanceof InternalError && error.message === 'host failure: fixture';"
	"}",
	"A host failure must be catchable as InternalError with its original message"
    );

    JS_SetPropertyStr (
	ctx, global, "throwHostOutOfMemory", JS_NewCFunction (ctx, throwHostOutOfMemory, "throwHostOutOfMemory", 0)
    );
    const char* script = "try { throwHostOutOfMemory(); } catch (error) { 'caught'; }";
    const auto result = JS_Eval (ctx, script, std::strlen (script), "<host-oom-test>", JS_EVAL_TYPE_GLOBAL);
    ScopeGuard releaseResult ([&] { JS_FreeValue (ctx, result); });
    if (!JS_IsException (result)) {
	throw std::runtime_error ("A host allocation failure must not be caught by JavaScript");
    }
    const auto error = JS_GetException (ctx);
    ScopeGuard releaseError ([&] { JS_FreeValue (ctx, error); });
    if (!JS_IsUncatchableError (error)) {
	throw std::runtime_error ("A host allocation failure must remain uncatchable");
    }
}

void testHostFailureAllocation (JSContext* ctx) {
    const std::runtime_error error ("fixture");
    JSRuntime* runtime = JS_GetRuntime (ctx);
    JS_SetMemoryLimit (runtime, 1);
    const auto result = WallpaperEngine::Scripting::throwHostException (ctx, error, "%s", error.what ());
    JS_SetMemoryLimit (runtime, std::numeric_limits<size_t>::max ());
    ScopeGuard releaseResult ([&] { JS_FreeValue (ctx, result); });
    if (!JS_IsException (result)) {
	throw std::runtime_error ("Failure to allocate a host error must raise an exception");
    }
    const auto exception = JS_GetException (ctx);
    ScopeGuard releaseException ([&] { JS_FreeValue (ctx, exception); });
    if (!JS_IsNull (exception) && !JS_IsUncatchableError (exception)) {
	throw std::runtime_error ("Failure to allocate a host error must preserve the QuickJS allocation exception");
    }
}

void testDate (JSContext* ctx, HostClock& clock) {
    checkScript (
	ctx,
	"Date.now() === 1704067200123 && new Date().toISOString() === '2024-01-01T00:00:00.123Z'"
	" && Date() === new Date().toString() && Date('ignored') === Date()"
	" && Date.prototype.constructor() === Date()",
	"Date must read the initial wall clock"
    );
    checkScript (
	ctx,
	"new Date(42).getTime() === 42 && Number.isNaN(new Date(undefined).getTime())"
	" && Date.parse('2024-01-01T00:00:00.123Z') === 1704067200123"
	" && Date.UTC(1970, 0, 2) === 86400000",
	"Date must preserve native argument handling and static methods"
    );
    checkScript (
	ctx,
	"(() => { class Child extends Date {} const child = new Child();"
	" return child instanceof Date && child instanceof Child && child.constructor === Child"
	" && child.getTime() === 1704067200123 && new Date().constructor === Date; })()",
	"Date must preserve constructor and prototype behavior"
    );
    clock.unixTimeMs = -123;
    checkScript (
	ctx, "Date.now() === -123 && new Date().getTime() === -123 && Date() === new Date(-123).toString()",
	"Date must reflect a backwards wall clock adjustment"
    );
}

void testTimers (JSContext* ctx, HostClock& clock, JSValueConst tick) {
    checkScript (
	ctx,
	"globalThis.events = [];"
	"let intervalRuns = 0;"
	"const stopInterval = engine.setInterval(() => {"
	"  events.push('interval'); if (++intervalRuns === 2) stopInterval();"
	"}, 100);"
	"engine.setTimeout(() => {"
	"  events.push('timeout'); engine.setTimeout(() => events.push('nested'), 0);"
	"}, 250);"
	"engine.setTimeout(() => events.push('cancelled'), 50)();"
	"true",
	"Timer registration must succeed"
    );
    const auto advance = [&] (double elapsedSeconds, const char* expected, const char* failure) {
	clock.elapsedSeconds = elapsedSeconds;
	const auto result = JS_Call (ctx, tick, JS_UNDEFINED, 0, nullptr);
	ScopeGuard release ([&] { JS_FreeValue (ctx, result); });
	checkResult (ctx, result);
	checkScript (ctx, expected, failure);
    };

    clock.unixTimeMs = 2000000000000;
    advance (10.099, "events.length === 0", "Wall clock changes must not advance timers");
    advance (10.100, "events.join(',') === 'interval'", "The interval must run at its deadline");
    advance (
	10.500, "events.join(',') === 'interval,interval,timeout'",
	"Intervals must run once after skipped frames and nested timers must wait for the next tick"
    );
    advance (10.510, "events.join(',') === 'interval,interval,timeout,nested'", "The nested timer must run once");
    advance (9.0, "events.length === 4", "Reversing elapsed time must not repeat callbacks");
    checkScript (
	ctx, "engine.setTimeout(() => events.push('later'), 100); true",
	"Registration after an elapsed time reversal must succeed"
    );
    advance (10.60, "events.length === 4", "The reversed clock must not shorten the new deadline");
    advance (
	10.61, "events.join(',') === 'interval,interval,timeout,nested,later'",
	"New timers must use the highest observed elapsed time"
    );

    checkScript (
	ctx,
	"engine.setTimeout(() => { throw new Error('fixture callback error'); }, 0);"
	"engine.setTimeout(() => events.push('same-tick'), 0);"
	"engine.setTimeout(() => events.push('next-tick'), 10); true",
	"Timer registration around a throwing callback must succeed"
    );
    {
	const auto result = JS_Call (ctx, tick, JS_UNDEFINED, 0, nullptr);
	ScopeGuard release ([&] { JS_FreeValue (ctx, result); });
	try {
	    checkResult (ctx, result);
	    throw std::runtime_error ("The scheduler must report the callback error");
	} catch (const std::runtime_error& e) {
	    if (!std::strstr (e.what (), "fixture callback error")) {
		throw;
	    }
	}
    }
    checkScript (ctx, "events.at(-1) === 'same-tick'", "A throwing callback must not interrupt due timers");
    advance (10.62, "events.at(-1) === 'next-tick'", "The next tick must run after a callback error");

    // Even at the largest accepted frame time, a positive delay must not fire on the same clock reading.
    clock.elapsedSeconds = std::numeric_limits<float>::max ();
    checkScript (
	ctx, "engine.setTimeout(() => events.push('huge-time'), 1); true",
	"Timer registration at a large elapsed time must succeed"
    );
    advance (clock.elapsedSeconds, "events.length === 7", "A large elapsed time must not erase a positive delay");
}
}

int main () {
    try {
	JSRuntime* runtime = JS_NewRuntime ();
	if (!runtime) {
	    throw std::runtime_error ("Could not allocate a QuickJS runtime");
	}
	ScopeGuard releaseRuntime ([&] { JS_FreeRuntime (runtime); });
	JSContext* ctx = JS_NewContext (runtime);
	if (!ctx) {
	    throw std::runtime_error ("Could not allocate a QuickJS context");
	}
	ScopeGuard releaseContext ([&] { JS_FreeContext (ctx); });
	HostClock clock;
	JS_SetContextOpaque (ctx, &clock);

	const JSValue installer = JS_Eval (
	    ctx, SCENE_SCRIPT_BUILTINS, std::strlen (SCENE_SCRIPT_BUILTINS), "<scene-builtins>", JS_EVAL_TYPE_GLOBAL
	);
	ScopeGuard releaseInstaller ([&] { JS_FreeValue (ctx, installer); });
	checkResult (ctx, installer);
	if (!JS_IsFunction (ctx, installer)) {
	    throw std::runtime_error ("SceneScript builtins did not return the clock installer");
	}

	JSValue args[] = {
	    JS_NewObject (ctx),
	    JS_NewCFunction (ctx, readUnixTime, "now", 0),
	    JS_NewCFunction (ctx, readElapsedTime, "elapsedTime", 0),
	};
	const JSValue global = JS_GetGlobalObject (ctx);
	ScopeGuard releaseGlobal ([&] { JS_FreeValue (ctx, global); });
	JS_SetPropertyStr (ctx, global, "engine", JS_DupValue (ctx, args[0]));
	ScopeGuard releaseArgs ([&] {
	    for (auto value : args) {
		JS_FreeValue (ctx, value);
	    }
	});
	testHostFailure (ctx, global);
	testHostFailureAllocation (ctx);
	const JSValue tick = JS_Call (ctx, installer, JS_UNDEFINED, 3, args);
	ScopeGuard releaseTick ([&] { JS_FreeValue (ctx, tick); });
	checkResult (ctx, tick);

	testDate (ctx, clock);
	testTimers (ctx, clock, tick);
	return 0;
    } catch (const std::exception& e) {
	std::fprintf (stderr, "%s\n", e.what ());
	return 1;
    }
}
