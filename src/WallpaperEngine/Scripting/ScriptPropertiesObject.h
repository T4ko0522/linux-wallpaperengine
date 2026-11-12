#pragma once

#include "quickjs.h"

namespace WallpaperEngine::Scripting {
class ScriptEngine;

class ScriptPropertiesObject {
public:
    explicit ScriptPropertiesObject (ScriptEngine& engine);

    [[nodiscard]] JSClassID getCreatorClassId () const { return m_creatorClassId; }
    [[nodiscard]] JSClassID getPropertiesClassId () const { return m_propertiesClassId; }

private:
    JSClassID m_creatorClassId = 0;
    JSClassID m_propertiesClassId = 0;
};
}
