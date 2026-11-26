#pragma once

#include <cstdint>
#include <functional>
#include <map>
#include <memory>
#include <optional>
#include <string>

namespace WallpaperEngine::Media {
class MediaSource {
public:
    enum PlaybackState {
	Stopped = 0,
	Playing = 1,
	Paused = 2,
    };

    struct MediaInfo {
	PlaybackState playbackState = Stopped;
	std::string title;
	std::string artist;
	std::string album;
	std::string trackId;
	std::optional<std::string> url;
	double duration = 0;
	double position = 0;
	bool available = false;

	bool operator== (const MediaInfo&) const = default;
    };

    virtual ~MediaSource ();

    virtual void update () = 0;

    /**
     * @param listener The callback to call when media info changes
     *
     * @return A function that can be called to remove the listener
     */
    std::function<void ()> addMetadataListener (std::function<void (const MediaInfo&)> listener);
    /**
     * @param listener The callback to call when media info changes
     *
     * @return A function that can be called to remove the listener
     */
    std::function<void ()> addAlbumArtListener (std::function<void (const MediaInfo&)> listener);

    [[nodiscard]] const MediaInfo& getMediaInfo () const { return m_mediaInfo; }

protected:
    void publishMediaInfo (MediaInfo info);

private:
    std::shared_ptr<bool> m_aliveFlag = std::make_shared<bool> (true);
    uint32_t m_metadataListenerId = 0;
    std::map<uint32_t, std::function<void (const MediaInfo&)>> m_metadataListeners;
    uint32_t m_albumArtListenerId = 0;
    std::map<uint32_t, std::function<void (const MediaInfo&)>> m_albumArtListeners;
    MediaInfo m_mediaInfo;
};
}
