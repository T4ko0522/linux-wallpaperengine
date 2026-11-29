#include "ScriptableObject.h"

#include "ScriptEngine.h"
#include "WallpaperEngine/Data/Model/UserSetting.h"
#include "WallpaperEngine/Data/Utils/ScopeGuard.h"

#include <ranges>

using namespace WallpaperEngine::Render;
using namespace WallpaperEngine::Scripting;

ScriptableObject::ScriptableObject (Wallpapers::CScene& scene, const Object& object, bool deferPropertyScripts) :
    CObject (scene, object), m_deferPropertyScripts (deferPropertyScripts) {
    this->registerProperty ("origin", *object.origin);
    const auto* scale = object.groupScale.get ();
    const auto* angles = object.groupAngles.get ();
    const auto* visible = object.groupVisible.get ();
    if (const auto* image = dynamic_cast<const Image*> (&object)) {
	scale = image->scale.get ();
	angles = image->angles.get ();
	visible = image->visible.get ();
    } else if (const auto* text = dynamic_cast<const Text*> (&object)) {
	scale = text->scale.get ();
	visible = text->visible.get ();
    } else if (const auto* particle = dynamic_cast<const Particle*> (&object)) {
	scale = particle->scale.get ();
	angles = particle->angles.get ();
	visible = particle->visible.get ();
    }
    this->registerProperty ("scale", *scale);
    this->registerProperty ("angles", *angles);
    this->registerProperty ("visible", *visible);
    if (object.cameraZoom) {
	this->registerProperty ("zoom", *object.cameraZoom);
    }
    if (object.groupParallaxDepth) {
	this->registerProperty ("parallaxDepth", *object.groupParallaxDepth);
    }
}

DynamicValue& ScriptableObject::getProperty (const std::string& name) {
    const auto it = this->m_properties.find (name);

    if (it == this->m_properties.end ()) {
	sLog.exception ("Property '" + name + "' not found on object '" + this->getObject ().name + "'");
    }

    return it->second.value;
}

const std::map<std::string, ScriptableObject::PropertyEntry>& ScriptableObject::getProperties () const {
    return this->m_properties;
}

void ScriptableObject::registerProperty (const std::string& name, const UserSetting& setting, bool queueScript) {
    auto inserted = this->m_properties.emplace (
	name, PropertyEntry { .key = name + "_" + std::to_string (this->getId ()), .value = *setting.value }
    );

    if (!inserted.second) {
	return;
    }

    auto& engine = this->getScene ().getScriptEngine ();
    if (setting.timelineEvents) {
	engine.registerTimelineEvents (*setting.timelineEvents, *this, name);
    }
    if (queueScript && this->m_deferPropertyScripts && setting.value->getScriptSource ().has_value ()) {
	this->m_deferredPropertyScripts.push_back (&inserted.first->second);
    } else if (queueScript && !this->m_deferPropertyScripts) {
	engine.queueScript (inserted.first->second.key, inserted.first->second.value, *this);
    }
}

void ScriptableObject::queueDeferredPropertyScripts () {
    this->m_deferPropertyScripts = false;
    auto& engine = this->getScene ().getScriptEngine ();
    for (auto* entry : this->m_deferredPropertyScripts) {
	engine.queueScript (entry->key, entry->value, *this);
    }
    this->m_deferredPropertyScripts.clear ();
}
