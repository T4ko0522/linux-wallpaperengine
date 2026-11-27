#ifndef WALLPAPERENGINE_MEDIA_H
#define WALLPAPERENGINE_MEDIA_H

#include "scene.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct lwe_media_monitor lwe_media_monitor;

typedef struct lwe_media_snapshot {
    uint32_t available;
    uint32_t playback_state;
    lwe_string title;
    lwe_string artist;
    lwe_string album;
    lwe_string artwork_url;
    lwe_string track_id;
    double duration_us;
    double position_us;
} lwe_media_snapshot;

/* All calls belong to the thread that created the monitor. */
lwe_media_monitor* lwe_media_monitor_create (void);
/* Returns 1 on a change; strings are borrowed until the next poll or destroy. */
int32_t lwe_media_monitor_poll (lwe_media_monitor*, lwe_media_snapshot*);
void lwe_media_monitor_destroy (lwe_media_monitor*);

typedef struct lwe_audio_activity lwe_audio_activity;
typedef void (*lwe_audio_activity_wake) (const void* context);
/* The worker calls wake on a state change, possibly before create returns.
 * Wake must not block, unwind, or destroy the monitor.
 * Context is borrowed until creation fails or destroy joins the worker. */
lwe_audio_activity* lwe_audio_activity_create_with_wakeup (lwe_audio_activity_wake wake, const void* context);
uint32_t lwe_audio_activity_playing (const lwe_audio_activity*);
void lwe_audio_activity_destroy (lwe_audio_activity*);

#ifdef __cplusplus
}
#endif

#endif
