#pragma once
#include "quickjs.h"
#include <vector>

namespace WallpaperEngine::Audio::Drivers::Recorders {
enum class AudioChannel;
}

namespace WallpaperEngine::Scripting {
class ScriptEngine;
class EngineObject {
public:
    explicit EngineObject (ScriptEngine& engine);
    ~EngineObject ();

    JSValue getInstance () const { return m_instance; }
    JSValue registerAudioBuffers (int argc, JSValueConst* argv);
    void updateAudioBuffers ();

private:
    struct AudioBuffer {
	JSValue weak;
	int resolution;
	Audio::Drivers::Recorders::AudioChannel channel;
    };
    ScriptEngine& m_engine;
    JSClassID m_classId;
    JSClassDef m_definition;
    JSValue m_instance;
    JSValue m_weakRefConstructor = JS_UNDEFINED;
    JSValue m_weakRefDeref = JS_UNDEFINED;
    std::vector<AudioBuffer> m_audioBuffers;
};
}
