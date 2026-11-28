#include "MediaSource.h"

#include <ranges>
#include <utility>

using namespace WallpaperEngine::Media;

MediaSource::~MediaSource () {
    if (this->m_aliveFlag) {
	*m_aliveFlag = false;
    }

    m_albumArtListeners.clear ();
    m_metadataListeners.clear ();
}

std::function<void ()> MediaSource::addMetadataListener (std::function<void (const MediaInfo&)> listener) {
    int listenerId = ++m_metadataListenerId;

    m_metadataListeners.emplace (listenerId, listener);

    auto alive = m_aliveFlag;

    return [this, listenerId, alive] () {
	if (!alive || !*alive) {
	    return;
	}

	m_metadataListeners.erase (listenerId);
    };
}

std::function<void ()> MediaSource::addAlbumArtListener (std::function<void (const MediaInfo&)> listener) {
    int listenerId = ++m_albumArtListenerId;

    m_albumArtListeners.emplace (listenerId, listener);

    auto alive = m_aliveFlag;

    return [this, listenerId, alive] () {
	if (!alive || !*alive) {
	    return;
	}

	m_albumArtListeners.erase (listenerId);
    };
}

void MediaSource::publishMediaInfo (MediaInfo info) {
    const bool metadataChanged = m_mediaInfo.playbackState != info.playbackState || m_mediaInfo.title != info.title
	|| m_mediaInfo.artist != info.artist || m_mediaInfo.album != info.album || m_mediaInfo.duration != info.duration
	|| m_mediaInfo.position != info.position || m_mediaInfo.available != info.available;
    const bool albumArtChanged = m_mediaInfo.url != info.url
	|| (info.url
	    && (m_mediaInfo.trackId != info.trackId || m_mediaInfo.album != info.album
		|| m_mediaInfo.title != info.title || m_mediaInfo.artist != info.artist));
    m_mediaInfo = std::move (info);

    if (metadataChanged) {
	for (const auto& listener : m_metadataListeners | std::views::values) {
	    listener (m_mediaInfo);
	}
    }

    if (albumArtChanged) {
	for (const auto& listener : m_albumArtListeners | std::views::values) {
	    listener (m_mediaInfo);
	}
    }
}
