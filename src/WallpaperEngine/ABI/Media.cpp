#include "wallpaperengine/media.h"

#include "WallpaperEngine/Audio/Drivers/Detectors/PulseAudioPlayingDetector.h"
#include "WallpaperEngine/Media/DBusMediaSource.h"

#include <algorithm>
#include <atomic>
#include <condition_variable>
#include <cstdio>
#include <string_view>
#include <syslog.h>
#include <thread>

using namespace std::chrono_literals;

namespace {
lwe_string text (std::string_view value) { return { value.data (), value.size () }; }

void mprisUnavailable (std::string_view message) {
    const auto size = static_cast<int> (std::min<size_t> (message.size (), 3800));
    std::fprintf (stderr, "MPRIS unavailable: %.*s\n", size, message.data ());
    syslog (LOG_USER | LOG_WARNING, "wallpaperengine: MPRIS unavailable: %.*s", size, message.data ());
}
}

struct lwe_media_monitor {
    WallpaperEngine::Media::DBusMediaSource source { 2s, mprisUnavailable };
};

lwe_media_monitor* lwe_media_monitor_create () {
    try {
	return new lwe_media_monitor;
    } catch (...) {
	return nullptr;
    }
}

int32_t lwe_media_monitor_poll (lwe_media_monitor* monitor, lwe_media_snapshot* out) {
    if (!monitor || !out) {
	return 0;
    }
    try {
	if (!monitor->source.refresh ()) {
	    return 0;
	}
	const auto& info = monitor->source.getMediaInfo ();
	*out = { info.available,      info.playbackState, text (info.title),
		 text (info.artist),  text (info.album),  info.url ? text (*info.url) : lwe_string {},
		 text (info.trackId), info.duration,      info.position };
	return 1;
    } catch (...) {
	return 0;
    }
}

void lwe_media_monitor_destroy (lwe_media_monitor* monitor) { delete monitor; }

struct lwe_audio_activity {
    lwe_audio_activity (lwe_audio_activity_wake notify, const void* context) : notify (notify), context (context) { }

    void publish (bool value) {
	if (playing.exchange (value, std::memory_order_release) != value) {
	    notify (context);
	}
    }

    const lwe_audio_activity_wake notify;
    const void* const context;
    std::atomic<bool> playing = false;
    std::jthread worker { [this] (std::stop_token stop) {
	std::mutex mutex;
	std::condition_variable_any wake;
	std::unique_lock lock (mutex);
	try {
	    WallpaperEngine::Audio::Drivers::Detectors::PulseAudioPlayingDetector detector (true);
	    while (!stop.stop_requested ()) {
		detector.update ();
		publish (detector.anythingPlaying ());
		wake.wait_for (lock, stop, 250ms, [] { return false; });
	    }
	} catch (...) {
	    publish (false);
	}
    } };
};

lwe_audio_activity* lwe_audio_activity_create_with_wakeup (lwe_audio_activity_wake wake, const void* context) {
    if (!wake) {
	return nullptr;
    }
    try {
	return new lwe_audio_activity (wake, context);
    } catch (...) {
	return nullptr;
    }
}

uint32_t lwe_audio_activity_playing (const lwe_audio_activity* activity) {
    return activity && activity->playing.load (std::memory_order_acquire);
}

void lwe_audio_activity_destroy (lwe_audio_activity* activity) { delete activity; }
