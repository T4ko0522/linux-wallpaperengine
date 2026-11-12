#pragma once
#include "quickjs.h"

namespace WallpaperEngine::Scripting {
class ScriptEngine;
class EngineObject {
public:
    explicit EngineObject (ScriptEngine& engine);
    ~EngineObject ();

    JSValue getInstance () const { return m_instance; }

private:
    ScriptEngine& m_engine;
    JSClassID m_classId;
    JSClassDef m_definition;
    JSValue m_instance;
};
}