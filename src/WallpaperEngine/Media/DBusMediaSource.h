#pragma once

#include "MediaSource.h"

#include <chrono>
#include <mutex>
#include <thread>

namespace WallpaperEngine::Media {
class DBusMediaSource : public MediaSource {
public:
    explicit DBusMediaSource (std::chrono::milliseconds updateInterval);

    void update () override;

private:
    void run (std::stop_token stop, std::chrono::milliseconds updateInterval);

    std::mutex m_pendingMutex;
    std::optional<MediaInfo> m_pendingInfo;
    std::optional<std::string> m_pendingError;

    // Destroyed first so the worker joins before its mailbox is destroyed.
    std::jthread m_worker;
};
}
