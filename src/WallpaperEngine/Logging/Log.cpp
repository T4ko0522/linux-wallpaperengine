#include "Log.h"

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

void Log::write (const std::vector<std::ostream*>& streams, const std::string& message) {
    const std::lock_guard lock (this->mMutex);
    for (const auto stream : streams) {
	*stream << message << std::endl;
    }
}
