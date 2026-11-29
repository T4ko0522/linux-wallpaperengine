#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include "audio_runtime.h"

#include <SDL.h>
#include <stdlib.h>
#include <unistd.h>

struct lwe_audio_runtime_device {
    SDL_AudioDeviceID id;
};

static void record_call (struct lwe_audio_runtime_stats* stats) {
    const pid_t tid = gettid ();
    stats->last_native_tid = tid;
    ++stats->native_calls;
    if (tid != getpid ()) {
	++stats->wrong_thread_calls;
	abort ();
    }
}

int lwe_audio_runtime_init (struct lwe_audio_runtime_stats* stats) {
    record_call (stats);
    return SDL_InitSubSystem (SDL_INIT_AUDIO);
}

const char* lwe_audio_runtime_error (void) { return SDL_GetError (); }

void lwe_audio_runtime_quit (struct lwe_audio_runtime_stats* stats) {
    record_call (stats);
    SDL_QuitSubSystem (SDL_INIT_AUDIO);
}

struct lwe_audio_runtime_device*
lwe_audio_runtime_open (struct lwe_audio_runtime_stats* stats, lwe_audio_runtime_callback callback, void* user) {
    struct lwe_audio_runtime_device* device = malloc (sizeof (*device));
    if (!device) {
	SDL_SetError ("could not allocate audio device state");
	return NULL;
    }

    SDL_AudioSpec wanted = { 0 }, obtained = { 0 };
    wanted.freq = 48000;
    wanted.format = AUDIO_F32SYS;
    wanted.channels = 2;
    wanted.samples = 512;
    wanted.callback = callback;
    wanted.userdata = user;
    record_call (stats);
    device->id = SDL_OpenAudioDevice (NULL, 0, &wanted, &obtained, 0);
    if (!device->id || obtained.freq != wanted.freq || obtained.format != wanted.format
	|| obtained.channels != wanted.channels || obtained.samples == 0
	|| obtained.size != (Uint32)obtained.samples * 2 * sizeof (float)) {
	if (device->id) {
	    record_call (stats);
	    SDL_CloseAudioDevice (device->id);
	    SDL_SetError (
		"audio device format rejected: obtained %d Hz, format %u, %u channels, %u samples, %u bytes",
		obtained.freq, (unsigned)obtained.format, (unsigned)obtained.channels, (unsigned)obtained.samples,
		(unsigned)obtained.size
	    );
	}
	free (device);
	return NULL;
    }
    return device;
}

void lwe_audio_runtime_start (struct lwe_audio_runtime_stats* stats, struct lwe_audio_runtime_device* device) {
    record_call (stats);
    SDL_PauseAudioDevice (device->id, 0);
}

void lwe_audio_runtime_lock (struct lwe_audio_runtime_stats* stats, struct lwe_audio_runtime_device* device) {
    record_call (stats);
    SDL_LockAudioDevice (device->id);
}

void lwe_audio_runtime_unlock (struct lwe_audio_runtime_stats* stats, struct lwe_audio_runtime_device* device) {
    record_call (stats);
    SDL_UnlockAudioDevice (device->id);
}

void lwe_audio_runtime_close (struct lwe_audio_runtime_stats* stats, struct lwe_audio_runtime_device* device) {
    record_call (stats);
    SDL_PauseAudioDevice (device->id, 1);
    record_call (stats);
    SDL_CloseAudioDevice (device->id);
    free (device);
}
