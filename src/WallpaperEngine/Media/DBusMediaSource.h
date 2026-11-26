#pragma once

#include "MediaSource.h"

#include <chrono>
#include <mutex>
#include <string_view>
#include <thread>

namespace WallpaperEngine::Media {
class DBusMediaSource : public MediaSource {
public:
    using Diagnostic = std::function<void (std::string_view)>;
    explicit DBusMediaSource (std::chrono::milliseconds updateInterval, Diagnostic diagnostic = {});

    void update () override;
    bool refresh ();

private:
    void run (std::stop_token stop, std::chrono::milliseconds updateInterval);

    std::mutex m_pendingMutex;
    std::optional<MediaInfo> m_pendingInfo;
    std::optional<std::string> m_pendingError;
    Diagnostic m_diagnostic;

    // Destroyed first so the worker joins before its mailbox is destroyed.
    std::jthread m_worker;
};
}
