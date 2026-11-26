#include "CSound.h"

#include "WallpaperEngine/Audio/AudioContext.h"
#include "WallpaperEngine/Audio/AudioStream.h"
#include "WallpaperEngine/Render/Wallpapers/CScene.h"

using namespace WallpaperEngine::Render::Objects;

CSound::CSound (Wallpapers::CScene& scene, const Sound& sound) :
    CObject (scene, sound), ScriptableObject (scene, sound) {
    if (!sound.startSilent) {
	play ();
    }
}

void CSound::play () {
    if (m_paused) {
	m_stream->setPaused (false);
	m_paused = false;
	return;
    }
    const auto& sound = *this->getObject ().as<Sound> ();
    if (isPlaying () || sound.sounds.empty () || !getScene ().getAudioContext ().isPlaybackAvailable ()) {
	return;
    }
    startTrack (0);
}

void CSound::startTrack (std::size_t track) {
    const auto& sound = *this->getObject ().as<Sound> ();
    m_stream = std::make_unique<Audio::AudioStream> (
	getScene ().getAudioContext (), getAssetLocator ().read (sound.sounds.at (track)),
	sound.sounds.size () == 1 && sound.playbackmode == "loop"
    );
    m_track = track;
}

bool CSound::isPlaying () const {
    if (!m_stream || m_paused) {
	return false;
    }
    const auto& sound = *getObject ().as<Sound> ();
    return !m_stream->finished () || m_track + 1 < sound.sounds.size ()
	|| (sound.sounds.size () > 1 && sound.playbackmode == "loop");
}

void CSound::pause () {
    if (isPlaying ()) {
	m_stream->setPaused (true);
	m_paused = true;
    }
}

void CSound::stop () {
    m_stream.reset ();
    m_track = 0;
    m_paused = false;
}

CSound::~CSound () = default;

void CSound::render () {
    if (!m_stream || m_paused || !m_stream->finished ()) {
	return;
    }
    const auto& sound = *getObject ().as<Sound> ();
    auto next = m_track + 1;
    if (next == sound.sounds.size () && sound.playbackmode == "loop" && sound.sounds.size () > 1) {
	next = 0;
    }
    stop ();
    if (next < sound.sounds.size ()) {
	startTrack (next);
    }
}
