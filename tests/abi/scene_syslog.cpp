#include "WallpaperEngine/Logging/Log.h"

#include <cassert>
#include <cstdarg>
#include <cstdio>
#include <string>
#include <syslog.h>

namespace {
std::string received;
int priority = -1;
}

static void record (int value, const char* format, va_list args) {
    char buffer[8192];
    std::vsnprintf (buffer, sizeof (buffer), format, args);
    received = buffer;
    priority = value;
}
extern "C" void syslog (int value, const char* format, ...) {
    va_list args;
    va_start (args, format);
    record (value, format, args);
    va_end (args);
}
extern "C" void __syslog_chk (int value, int, const char* format, ...) {
    va_list args;
    va_start (args, format);
    record (value, format, args);
    va_end (args);
}

int main () {
    sLog.out ("not enabled");
    assert (received.empty ());
    sLog.diagnostic ("Render pass object=", -7, " shader=fixture");
    assert (priority == (LOG_USER | LOG_DEBUG));
    assert (received == "linux-wallpaperengine: Render pass object=-7 shader=fixture");
    sLog.diagnostic (std::string (8192, 'x'));
    assert (received.size () == 4096);
}
