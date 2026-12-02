#pragma once

#include "ObjectAdapter.h"

#include <map>
#include <memory>

namespace WallpaperEngine::Scripting::Adapters {
class ScriptableObjectAdapter : public ObjectAdapter {
public:
    explicit ScriptableObjectAdapter (ScriptEngine& engine, std::string name);

    ScriptEngine& getEngine () const { return m_engine; }
    JSValue instantiate (ScriptableObject& object) override;
    JSValue instantiate (Data::Model::DynamicValue& value) override;
    void clear ();

private:
    struct Layer {
	std::weak_ptr<const bool> lifetime;
	JSValue value;
    };
    std::map<int, Layer> m_layers;
    ScriptEngine& m_engine;
    JSClassExoticMethods m_exoticMethods;
    std::string m_name;
};
}