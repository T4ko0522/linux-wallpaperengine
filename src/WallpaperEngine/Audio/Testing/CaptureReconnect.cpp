#include "WallpaperEngine/Audio/Drivers/Recorders/PulseAudioPlaybackRecorder.h"

#include <chrono>
#include <csignal>
#include <cstdlib>
#include <filesystem>
#include <iostream>
#include <stdexcept>
#include <string>
#include <sys/wait.h>
#include <thread>
#include <unistd.h>

namespace {
using namespace std::chrono_literals;
using WallpaperEngine::Audio::Drivers::Recorders::PulseAudioPlaybackRecorder;

class PulseServer {
public:
    explicit PulseServer (const char* executable) : m_executable (executable) {
	char path[] = "/tmp/lwe-audio-test.XXXXXX";
	if (!mkdtemp (path)) {
	    throw std::runtime_error ("Cannot create the PulseAudio test directory");
	}
	m_directory = path;
	m_socket = (m_directory / "native").string ();
	setenv ("PULSE_SERVER", ("unix:" + m_socket).c_str (), 1);
	setenv ("PULSE_RUNTIME_PATH", m_directory.c_str (), 1);
	setenv ("PULSE_STATE_PATH", m_directory.c_str (), 1);
	setenv ("PULSE_COOKIE", (m_directory / "cookie").c_str (), 1);
	setenv ("DBUS_SESSION_BUS_ADDRESS", ("unix:path=" + (m_directory / "no-session-bus").string ()).c_str (), 1);
    }

    ~PulseServer () {
	stop ();
	std::error_code error;
	std::filesystem::remove_all (m_directory, error);
    }

    void start () {
	const std::string module = "module-native-protocol-unix socket=" + m_socket + " auth-anonymous=1";
	m_pid = fork ();
	if (m_pid < 0) {
	    throw std::runtime_error ("Cannot start the PulseAudio test server");
	}
	if (m_pid == 0) {
	    execl (
		m_executable, m_executable, "--daemonize=no", "--use-pid-file=no", "--exit-idle-time=-1",
		"--log-level=error", "-n", "-L", "module-null-sink sink_name=lwe_test", "-L", module.c_str (), nullptr
	    );
	    _exit (127);
	}
    }

    void stop () {
	if (m_pid <= 0) {
	    return;
	}
	kill (m_pid, SIGTERM);
	while (waitpid (m_pid, nullptr, 0) < 0 && errno == EINTR) { }
	m_pid = -1;
	unlink (m_socket.c_str ());
    }

private:
    const char* m_executable;
    std::filesystem::path m_directory;
    std::string m_socket;
    pid_t m_pid = -1;
};

void waitForCapture (PulseAudioPlaybackRecorder& recorder, bool capturing, const char* failure) {
    const auto deadline = std::chrono::steady_clock::now () + 5s;
    do {
	recorder.update ();
	if (recorder.isCapturing () == capturing) {
	    return;
	}
	std::this_thread::sleep_for (10ms);
    } while (std::chrono::steady_clock::now () < deadline);
    throw std::runtime_error (failure);
}
}

int main (int argc, char** argv) {
    if (argc != 2) {
	return 1;
    }
    try {
	PulseServer server (argv[1]);
	PulseAudioPlaybackRecorder recorder;
	waitForCapture (recorder, false, "Recorder reported capture before the server was available");
	server.start ();
	waitForCapture (recorder, true, "Recorder did not connect to the newly available server");
	server.stop ();
	waitForCapture (recorder, false, "Recorder retained its old capture after the server stopped");
	server.start ();
	waitForCapture (recorder, true, "Recorder did not reconnect after the server restarted");
    } catch (const std::exception& error) {
	std::cerr << error.what () << '\n';
	return 1;
    }
}
