#pragma once

#include "WallpaperEngine/Data/Utils/TypeCaster.h"
#include "quickjs.h"

namespace WallpaperEngine::Data::Model {
class DynamicValue;
}
namespace WallpaperEngine::Scripting {
class ScriptEngine;
class ScriptableObject;
}

namespace WallpaperEngine::Scripting::Adapters {
class ObjectAdapter : public Data::Utils::TypeCaster {
public:
    explicit ObjectAdapter (JSContext* context);
    ~ObjectAdapter () override = default;

    virtual JSValue instantiate (ScriptableObject& object);
    virtual JSValue instantiate (Data::Model::DynamicValue& value);

    JSClassID getClassId () const { return m_classId; }

protected:
    void registerType (const JSClassDef& definition);

    JSContext* m_context;
    JSClassID m_classId;
    JSClassDef m_definition;
};
}