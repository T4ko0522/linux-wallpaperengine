#pragma once
#include "WallpaperEngine/Data/Model/Types.h"
#include "WallpaperEngine/Render/CObject.h"

namespace WallpaperEngine::Render::Wallpapers {
class CScene;
}

namespace WallpaperEngine::Scripting {
class ScriptableObject : virtual public CObject {
public:
    struct PropertyEntry {
	std::string key;
	DynamicValue& value;
    };

    ScriptableObject (Wallpapers::CScene& scene, const Object& object, bool deferPropertyScripts = false);
    virtual ~ScriptableObject () = default;

    [[nodiscard]] std::weak_ptr<const bool> lifetime () const { return m_lifetime; }

    DynamicValue& getProperty (const std::string& name);

    const std::map<std::string, PropertyEntry>& getProperties () const;

protected:
    void registerProperty (const std::string& name, const UserSetting& setting, bool queueScript = true);
    void queueDeferredPropertyScripts ();

private:
    std::map<std::string, PropertyEntry> m_properties;
    bool m_deferPropertyScripts;
    std::vector<PropertyEntry*> m_deferredPropertyScripts;
    std::shared_ptr<const bool> m_lifetime = std::make_shared<const bool> (true);
};
}
