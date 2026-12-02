#pragma once

#include "quickjs.h"

#include <exception>
#include <new>

namespace WallpaperEngine::Scripting {
template <typename... Args>
JSValue throwHostException (JSContext* ctx, const std::exception& error, const char* format, Args... args) {
    if (dynamic_cast<const std::bad_alloc*> (&error)) {
	return JS_ThrowOutOfMemory (ctx);
    }
    JSValue value = JS_NewInternalError (ctx, format, args...);
    if (JS_IsException (value)) {
	return value;
    }
    JS_ClearUncatchableError (ctx, value);
    return JS_Throw (ctx, value);
}
}
