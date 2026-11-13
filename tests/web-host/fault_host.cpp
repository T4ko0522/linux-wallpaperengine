#include "supervisor.h"

#include <cerrno>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <unistd.h>

namespace {
bool at (const char* stage) {
    const char* wanted = std::getenv ("WEB_HOST_TEST_STAGE");
    return wanted && std::strcmp (wanted, stage) == 0;
}

[[noreturn]] void holdProfile () {
    const char* profile = std::getenv ("WEB_HOST_PROFILE");
    if (!profile || chdir (profile) < 0 || open (".", O_RDONLY | O_DIRECTORY) < 0) {
	_exit (91);
    }
    for (;;) {
	pause ();
    }
}

int fillProfile () {
    const char* profile = std::getenv ("WEB_HOST_PROFILE");
    if (!profile || chdir (profile) < 0) {
	return 92;
    }
    const int file = open ("full", O_CREAT | O_RDWR | O_CLOEXEC, 0600);
    if (file < 0) {
	return 93;
    }
    constexpr off_t capacity = 64 * 1024 * 1024;
    if (posix_fallocate (file, 0, capacity) != 0) {
	return 94;
    }
    return pwrite (file, "x", 1, capacity) == -1 && errno == ENOSPC ? 43 : 95;
}

int wrappedWorker () {
    if (at ("profile-enospc")) {
	return fillProfile ();
    }
    const char* cef = std::getenv ("WEB_HOST_TEST_CEF");
    if (!cef) {
	return 96;
    }
    const pid_t detached = fork ();
    if (detached < 0) {
	return 97;
    }
    if (detached == 0) {
	if (setsid () < 0 || fork () < 0) {
	    _exit (98);
	}
	holdProfile ();
    }
    execl (cef, cef, "--worker", static_cast<char*> (nullptr));
    return 99;
}
} // namespace

extern "C" pid_t __real_fork ();
extern "C" pid_t __wrap_fork () {
    if (getpid () == 1 && at ("after-profile")) {
	const char* marker = std::getenv ("WEB_HOST_TEST_MARKER");
	const int fd = marker ? open (marker, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600) : -1;
	if (fd < 0) {
	    _exit (90);
	}
	close (fd);
	for (;;) {
	    pause ();
	}
    }
    return __real_fork ();
}

int main (int argc, char** argv) {
    if (argc != 2) {
	return 100;
    }
    if (std::strcmp (argv[1], "--worker") == 0) {
	return wrappedWorker ();
    }
    if (std::strcmp (argv[1], "--namespace-init") == 0) {
	return namespaceInit (argv[0]);
    }
    return 101;
}
