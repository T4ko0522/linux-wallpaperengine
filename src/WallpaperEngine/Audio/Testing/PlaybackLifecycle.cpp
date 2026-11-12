#include "WallpaperEngine/Audio/AudioContext.h"
#include "WallpaperEngine/Audio/AudioStream.h"
#include "WallpaperEngine/Audio/Drivers/Recorders/PlaybackRecorder.h"
#include "WallpaperEngine/Audio/Drivers/SDLAudioDriver.h"

#include <algorithm>
#include <array>
#include <fstream>
#include <iostream>
#include <sstream>
#include <stdexcept>
#include <unistd.h>

namespace {
using namespace WallpaperEngine::Audio;
using namespace WallpaperEngine::Audio::Drivers;

void require (bool condition, const char* message) {
    if (!condition) {
	throw std::runtime_error (message);
    }
}

auto wave () {
    // 20 ms of mono, signed 16-bit PCM at 48000 Hz.
    constexpr std::array<uint8_t, 44> header = {
	'R', 'I', 'F',  'F',  0xa4, 0x07, 0, 0,    'W', 'A', 'V', 'E', 'f', 'm', 't', ' ', 16,  0,   0,    0,    1, 0,
	1,   0,   0x80, 0xbb, 0,    0,    0, 0x77, 1,   0,   2,   0,   16,  0,   'd', 'a', 't', 'a', 0x80, 0x07, 0, 0,
    };
    std::string wav (reinterpret_cast<const char*> (header.data ()), header.size ());
    for (int i = 0; i < 960; ++i) {
	wav.append ("\x10\x27", 2);
    }
    return std::make_shared<std::istringstream> (std::move (wav));
}

class AudioFile {
public:
    AudioFile () {
	const int file = mkstemp (path);
	require (file >= 0, "cannot create an SDL output file");
	close (file);
    }

    ~AudioFile () { unlink (path); }

    char path[sizeof ("/tmp/lwe-sdl-test.XXXXXX")] = "/tmp/lwe-sdl-test.XXXXXX";
};

bool hasAudio (const AudioFile& file) {
    std::ifstream output (file.path, std::ios::binary);
    float sample = 0.0f;
    while (output.read (reinterpret_cast<char*> (&sample), sizeof (sample))) {
	if (sample > 0.1f && sample < 1.0f) {
	    return true;
	}
    }
    return false;
}

bool endsWithSilence (const AudioFile& file) {
    std::ifstream output (file.path, std::ios::binary);
    // One SDL output buffer of stereo float samples.
    std::array<float, 4096 * 2> samples;
    output.seekg (-static_cast<std::streamoff> (sizeof (samples)), std::ios::end);
    if (!output.read (reinterpret_cast<char*> (samples.data ()), sizeof (samples))) {
	return false;
    }
    return std::ranges::all_of (samples, [] (float sample) { return sample == 0.0f; });
}
}

int main () {
    try {
	Detectors::AudioPlayingDetector detector;
	Recorders::PlaybackRecorder recorder;

	SDL_setenv ("SDL_AUDIODRIVER", "disk", 1);
	SDL_setenv ("SDL_DISKAUDIOFILE", "/dev/null/audio", 1);
	{
	    SDLAudioDriver driver ({}, detector, recorder);
	    require (!driver.isPlaybackAvailable (), "unwritable SDL disk output accepted");
	}
	require (SDL_WasInit (SDL_INIT_AUDIO) == 0, "failed device open left the SDL audio subsystem initialized");

	AudioFile output;
	SDL_setenv ("SDL_DISKAUDIOFILE", output.path, 1);
	{
	    SDLAudioDriver driver ({}, detector, recorder);
	    require (driver.isPlaybackAvailable (), "SDL could not reopen after a failed device open");
	    AudioContext audio (driver);
	    for (int i = 0; i < 4; ++i) {
		bool validStarted = false;
		bool rejected = false;
		try {
		    AudioStream first (audio, wave (), true);
		    validStarted = true;
		    AudioStream invalid (audio, std::make_shared<std::istringstream> ("invalid audio"), false);
		} catch (const std::runtime_error&) {
		    rejected = true;
		}
		require (validStarted && rejected, "the valid stream did not start or invalid audio was accepted");

		AudioStream first (audio, wave (), true);
		AudioStream second (audio, wave (), false);
		SDL_Delay (100);
	    }
	    SDL_Delay (300);
	}
	require (SDL_WasInit (SDL_INIT_AUDIO) == 0, "SDL audio subsystem remained initialized after teardown");
	require (hasAudio (output), "SDL output did not contain the decoded waveform");
	require (endsWithSilence (output), "SDL continued mixing streams after destruction");
    } catch (const std::exception& error) {
	std::cerr << error.what () << '\n';
	return 1;
    }
}
