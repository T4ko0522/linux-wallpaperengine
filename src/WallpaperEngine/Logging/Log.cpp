#include "Log.h"
#include <algorithm>
#include <syslog.h>

using namespace WallpaperEngine::Logging;

Log& Log::get () {
    static Log instance;
    return instance;
}

void Log::addOutput (std::ostream* stream) {
    const std::lock_guard lock (this->mMutex);
    this->mOutputs.push_back (stream);
}

void Log::addError (std::ostream* stream) {
    const std::lock_guard lock (this->mMutex);
    this->mErrors.push_back (stream);
}

void Log::writeSystem (const std::string& message) {
    // Diagnostics use the system's bounded log transport, including when the
    // detached daemon has no stderr. Keep authored names from growing a row.
    static constexpr char prefix[] = "linux-wallpaperengine: ";
    const auto bytes = static_cast<int> (std::min<size_t> (message.size (), 4096 - (sizeof (prefix) - 1)));
    syslog (LOG_USER | LOG_DEBUG, "%s%.*s", prefix, bytes, message.data ());
}

void Log::write (const std::vector<std::ostream*>& streams, const std::string& message) {
    const std::lock_guard lock (this->mMutex);
    for (const auto stream : streams) {
	*stream << message << std::endl;
    }
}
