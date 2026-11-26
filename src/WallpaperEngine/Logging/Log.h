#pragma once

#include <iostream>
#include <mutex>
#include <ostream>
#include <sstream>
#include <utility>
#include <vector>

namespace WallpaperEngine::Logging {
/**
 * Singleton class, simplifies logging for the whole app
 */
class Log {
public:
    void addOutput (std::ostream* stream);
    void addError (std::ostream* stream);
    template <typename... Data> void diagnostic (Data... data) {
	const auto message = this->buildBuffer (data...);
	this->write (this->mOutputs, message);
	this->writeSystem (message);
    }

    template <typename... Data> void out (Data... data) { this->write (this->mOutputs, this->buildBuffer (data...)); }

    template <typename... Data> void debug (Data... data) {
#if (!NDEBUG) && (!ERRORONLY)
	this->write (this->mOutputs, this->buildBuffer (data...));
#endif /* DEBUG */
    }

    template <typename... Data> void debugerror (Data... data) {
#if (!NDEBUG) && (ERRORONLY)
	this->write (this->mOutputs, this->buildBuffer (data...));
#endif /* DEBUG */
    }

    template <typename... Data> void error (Data... data) { this->write (this->mErrors, this->buildBuffer (data...)); }

    template <class EX, typename... Data> [[noreturn]] void exception (Data... data) {
	std::string str = this->buildBuffer (data...);
	this->write (this->mErrors, str);
	throw EX (str);
    }

    template <typename... Data> [[noreturn]] void exception (Data... data) {
	this->exception<std::runtime_error> (data...);
    }

    static Log& get ();

private:
    Log () = default;

    void write (const std::vector<std::ostream*>& streams, const std::string& message);
    void writeSystem (const std::string& message);

    template <typename... Data> std::string buildBuffer (Data... data) {
	// buffer the string first
	std::stringbuf buffer;
	std::ostream bufferStream (&buffer);

	((bufferStream << std::forward<Data> (data)), ...);

	return buffer.str ();
    }

    std::vector<std::ostream*> mOutputs = {};
    std::vector<std::ostream*> mErrors = {};
    // Output and error streams may share a buffer. Permit same-thread reentry.
    std::recursive_mutex mMutex;
};
} // namespace WallpaperEngine::Logging

#define sLog (WallpaperEngine::Logging::Log::get ())
