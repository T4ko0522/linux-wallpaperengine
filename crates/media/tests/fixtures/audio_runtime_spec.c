/* Isolated shim boundary test: no SDL subsystem or audio device is created. */
#include "../../src/audio_runtime.h"
#include <SDL.h>
#include <assert.h>
#include <string.h>

static int mode, closes;
int SDL_InitSubSystem (Uint32 flags) {
    (void)flags;
    return 0;
}
void SDL_QuitSubSystem (Uint32 flags) { (void)flags; }
SDL_AudioDeviceID
SDL_OpenAudioDevice (const char* name, int capture, const SDL_AudioSpec* wanted, SDL_AudioSpec* got, int changes) {
    (void)name;
    (void)capture;
    assert (changes == 0);
    *got = *wanted;
    got->size = got->samples * 8;
    switch (mode) {
	case 1:
	    got->freq = 44100;
	    break;
	case 2:
	    got->format = AUDIO_S16SYS;
	    break;
	case 3:
	    got->channels = 1;
	    break;
	case 4:
	    got->samples = 0;
	    got->size = 0;
	    break;
	case 5:
	    got->size = 7;
	    break;
	case 6:
	    got->samples = 1024;
	    got->size = 8192;
	    break;
    }
    return 1;
}
void SDL_PauseAudioDevice (SDL_AudioDeviceID id, int pause) {
    (void)id;
    (void)pause;
}
void SDL_LockAudioDevice (SDL_AudioDeviceID id) { (void)id; }
void SDL_UnlockAudioDevice (SDL_AudioDeviceID id) { (void)id; }
void SDL_CloseAudioDevice (SDL_AudioDeviceID id) {
    assert (id == 1);
    closes++;
}
static void callback (void* user, unsigned char* stream, int bytes) {
    (void)user;
    (void)stream;
    (void)bytes;
    assert (0);
}
int main (void) {
    struct lwe_audio_runtime_stats stats = { 0 };
    for (mode = 0; mode <= 6; mode++) {
	int before = closes;
	struct lwe_audio_runtime_device* device = lwe_audio_runtime_open (&stats, callback, NULL);
	if (mode == 0 || mode == 6) {
	    assert (device);
	    lwe_audio_runtime_close (&stats, device);
	} else {
	    assert (!device);
	}
	assert (closes == before + 1);
    }
    assert (stats.wrong_thread_calls == 0);
}
