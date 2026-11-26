#pragma once

#include "ObjectAdapter.h"

namespace WallpaperEngine::Scripting::Adapters {
class ScriptableObjectAdapter : public ObjectAdapter {
public:
    explicit ScriptableObjectAdapter (ScriptEngine& engine, std::string name);

    ScriptEngine& getEngine () const { return m_engine; }
    JSValue instantiate (ScriptableObject& object) override;
    JSValue instantiate (Data::Model::DynamicValue& value) override;

private:
    ScriptEngine& m_engine;
    JSClassExoticMethods m_exoticMethods;
    std::string m_name;
};
}