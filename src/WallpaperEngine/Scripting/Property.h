#pragma once

#include "WallpaperEngine/Data/Utils/ScopeGuard.h"
#include "quickjs.h"

namespace WallpaperEngine::Scripting {
inline int definePropertyGetSet (
    JSContext* context, JSValueConst object, const char* name, JSValue getter, JSValue setter, int flags
) {
    const auto atom = JS_NewAtom (context, name);
    if (atom == JS_ATOM_NULL) {
	JS_FreeValue (context, getter);
	JS_FreeValue (context, setter);
	return -1;
    }
    Data::Utils::ScopeGuard release ([&] { JS_FreeAtom (context, atom); });
    return JS_DefinePropertyGetSet (context, object, atom, getter, setter, flags);
}
}
