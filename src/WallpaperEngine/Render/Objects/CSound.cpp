#include "CSound.h"

#include "WallpaperEngine/Audio/AudioContext.h"
#include "WallpaperEngine/Audio/AudioStream.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"

#include <algorithm>

using namespace WallpaperEngine::Render::Objects;

CSound::CSound (Wallpapers::CScene& scene, const Sound& sound) :
    CObject (scene, sound), ScriptableObject (scene, sound) {
    if (!sound.startSilent) {
	play ();
    }
}

void CSound::play () {
    auto& audio = this->getScene ().getAudioContext ();
    if (!audio.isPlaybackAvailable ()) {
	return;
    }

    if (std::ranges::any_of (m_audioStreams, [](const auto& stream) { return !stream->finished (); })) {
	return;
    }

    const auto& sound = *this->getObject ().as<Sound> ();
    const bool repeat = sound.playbackmode == "loop";
    decltype (m_audioStreams) streams;
    for (const auto& path : sound.sounds) {
	streams.push_back (
	    std::make_unique<Audio::AudioStream> (audio, this->getAssetLocator ().read (path), repeat)
	);
    }
    m_audioStreams = std::move (streams);
}

CSound::~CSound () = default;

void CSound::render () { }
