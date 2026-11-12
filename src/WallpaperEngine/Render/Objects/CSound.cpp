#include "CSound.h"

#include "WallpaperEngine/Audio/AudioContext.h"
#include "WallpaperEngine/Audio/AudioStream.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"

using namespace WallpaperEngine::Render::Objects;

CSound::CSound (Wallpapers::CScene& scene, const Sound& sound) : CObject (scene, sound) {
    auto& audio = scene.getAudioContext ();
    if (!audio.isPlaybackAvailable ()) {
	return;
    }

    const bool repeat = sound.playbackmode == "loop";
    for (const auto& path : sound.sounds) {
	this->m_audioStreams.push_back (
	    std::make_unique<Audio::AudioStream> (audio, this->getAssetLocator ().read (path), repeat)
	);
    }
}

CSound::~CSound () = default;

void CSound::render () { }
