#ifndef LWE_AUDIO_RUNTIME_H
#define LWE_AUDIO_RUNTIME_H

#include <stdint.h>

struct lwe_audio_runtime_stats {
    uint64_t native_calls;
    uint64_t wrong_thread_calls;
    int32_t last_native_tid;
};

struct lwe_audio_runtime_device;
typedef void (*lwe_audio_runtime_callback) (void*, unsigned char*, int);

/* All operations run on the Linux process main thread. The audio subsystem
 * outlives all devices, and close waits for callback quiescence. */
int lwe_audio_runtime_init (struct lwe_audio_runtime_stats* stats);
const char* lwe_audio_runtime_error (void);
void lwe_audio_runtime_quit (struct lwe_audio_runtime_stats* stats);
struct lwe_audio_runtime_device*
lwe_audio_runtime_open (struct lwe_audio_runtime_stats* stats, lwe_audio_runtime_callback callback, void* user);
void lwe_audio_runtime_start (struct lwe_audio_runtime_stats* stats, struct lwe_audio_runtime_device* device);
void lwe_audio_runtime_lock (struct lwe_audio_runtime_stats* stats, struct lwe_audio_runtime_device* device);
void lwe_audio_runtime_unlock (struct lwe_audio_runtime_stats* stats, struct lwe_audio_runtime_device* device);
void lwe_audio_runtime_close (struct lwe_audio_runtime_stats* stats, struct lwe_audio_runtime_device* device);

#endif
