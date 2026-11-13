import os
import select
from pathlib import Path
import signal
import socket
import struct
import subprocess
import tempfile
import time
import unittest

from host_session import Process, build_spawn, by_inner_pid, children_of, pid_of


ROOT = Path(__file__).resolve().parents[2]
HARNESS = r"""
#include "supervisor.h"
#include <array>
#include <cerrno>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <poll.h>
#include <unistd.h>

int waitForDisconnect() {
    const char* profile = std::getenv("WEB_HOST_PROFILE");
    if (!profile || chdir(profile) < 0 || open(".", O_RDONLY | O_DIRECTORY) < 0) return 42;
    // Give tests a way to release a fixture even when the supervisor is broken.
    pollfd peer{0, POLLRDHUP, 0};
    return poll(&peer, 1, 8000) > 0 ? 0 : 42;
}

int worker() {
    char command;
    while (read(0, &command, 1) == 1) {
        if (command == 'Q') return 0;
        if (command == 'X') return 42;
        if (command == 'E') {
            const char* profile = std::getenv("WEB_HOST_PROFILE");
            if (!profile || chdir(profile) < 0) return 42;
            const int file = open("full", O_CREAT | O_RDWR | O_CLOEXEC, 0600);
            if (file < 0) return 42;
            constexpr off_t max = 64 * 1024 * 1024;
            if (posix_fallocate(file, 0, max) != 0) return 42;
            if (pwrite(file, "x", 1, max) != -1 || errno != ENOSPC) return 42;
            return 43;
        }
        if (command == 'F') {
            const pid_t grouped = fork();
            if (grouped < 0) return 42;
            if (grouped == 0) return waitForDisconnect();
            if (write(0, &grouped, sizeof(grouped)) != sizeof(grouped)) return 42;
            const pid_t detached = fork();
            if (detached < 0) return 42;
            if (detached == 0) {
                const pid_t session = setsid();
                const pid_t nested = fork();
                if (nested == 0) return waitForDisconnect();
                const std::array pids{session, nested};
                if (write(0, pids.data(), sizeof(pids)) != sizeof(pids)) return 42;
                return waitForDisconnect();
            }
        }
        if (command == 'P') {
            const char* profile = std::getenv("WEB_HOST_PROFILE");
            if (!profile) return 42;
            const auto length = static_cast<uint32_t>(std::strlen(profile));
            if (write(0, &length, sizeof(length)) != sizeof(length) ||
                write(0, profile, length) != length) return 42;
        }
    }
    return 42;
}

int main(int argc, char** argv) {
    if (argc == 2 && std::strcmp(argv[1], "--worker") == 0) return worker();
    return namespaceInit(argv[0]);
}
"""


def read_exact(channel, length):
    data = bytearray()
    while len(data) < length:
        chunk = channel.recv(length - len(data))
        if not chunk:
            raise EOFError(f"received {data.hex()} before channel closed")
        data.extend(chunk)
    return bytes(data)


class SupervisorTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        build = Path(cls.enterClassContext(tempfile.TemporaryDirectory()))
        source = build / "harness.cpp"
        source.write_text(HARNESS)
        cls.binary = build / "harness"
        cls.spawn = build_spawn(build)
        native = ROOT / "native/web-host"
        subprocess.run(
            [os.environ.get("CXX", "c++"), "-std=c++20", "-Wall", "-Wextra", "-Werror",
             "-I", str(native), str(source), str(native / "supervisor.cpp"), "-o", str(cls.binary)],
            check=True,
        )

    def start(self, acknowledge=True):
        self.worker, worker_peer = socket.socketpair()
        self.supervisor, supervisor_peer = socket.socketpair()
        self.worker.settimeout(5)
        self.supervisor.settimeout(5)
        memory = os.memfd_create("web-supervisor-test")
        try:
            with worker_peer, supervisor_peer:
                self.process = Process(self.spawn, self.binary, memory, worker_peer, supervisor_peer)
        finally:
            os.close(memory)
        self.addCleanup(self.process.close)
        self.addCleanup(self.worker.close)
        self.addCleanup(self.supervisor.close)
        self.init_fd = self.process.pidfd
        self.init_pid = pid_of(self.init_fd)
        self.assertEqual(self.init_pid, self.process.pid)
        self.assertEqual(children_of(self.init_pid), [], "worker started before ACK")
        if not acknowledge:
            return
        self.process.acknowledge()
        magic, self.worker_inner_pid = struct.unpack("<II", read_exact(self.supervisor, 8))
        self.assertEqual(magic, 0x53545254)
        self.worker_pid = by_inner_pid(self.init_pid, self.worker_inner_pid)

    def start_descendants(self):
        self.worker.sendall(b"F")
        grouped, detached, nested = struct.unpack("<iii", read_exact(self.worker, 12))
        grouped = by_inner_pid(self.worker_pid, grouped)
        detached = by_inner_pid(self.worker_pid, detached)
        nested = by_inner_pid(detached, nested)
        self.assertEqual(os.getpgid(grouped), self.worker_pid)
        self.assertEqual(os.getsid(detached), detached)
        self.assertEqual(os.getsid(nested), detached)
        return grouped, detached, nested

    def expect_done(self, reason, descendants=(), profile=None):
        magic, actual_reason, status = struct.unpack("<IIi", read_exact(self.supervisor, 12))
        self.assertEqual(magic, 0x444F4E45)
        self.assertEqual(actual_reason, reason)
        for pid in (self.worker_pid, *descendants):
            self.assertFalse(Path(f"/proc/{pid}").exists(), f"unreaped process {pid}")
        if profile is not None:
            self.assertFalse(profile.exists())
        self.assertEqual(self.process.wait(timeout=5), 0)
        self.assertEqual(select.select([self.init_fd], [], [], 0)[0], [self.init_fd])
        self.assertFalse(Path(f"/proc/{self.init_pid}").exists())
        return status

    def test_graceful_shutdown_reaps_worker_before_reporting_done(self):
        self.start()
        self.supervisor.sendall(struct.pack("<cI", b"S", 5000))
        self.worker.sendall(b"Q")
        self.assertEqual(self.expect_done(0), 0)

    def test_deadline_reaps_a_stopped_worker_and_descendants(self):
        self.start()
        descendants = self.start_descendants()
        worker = os.pidfd_open(self.worker_pid)
        self.addCleanup(self.resume_worker_if_alive, worker)
        signal.pidfd_send_signal(worker, signal.SIGSTOP)
        start = time.monotonic()
        self.supervisor.sendall(struct.pack("<cI", b"S", 150))
        status = self.expect_done(1, descendants)
        elapsed = time.monotonic() - start
        self.assertGreaterEqual(elapsed, 0.14)
        self.assertLess(elapsed, 1.5)
        self.assertEqual(os.waitstatus_to_exitcode(status), -signal.SIGKILL)

    @staticmethod
    def resume_worker_if_alive(pidfd):
        try:
            signal.pidfd_send_signal(pidfd, signal.SIGCONT)
        except ProcessLookupError:
            pass
        finally:
            os.close(pidfd)

    def test_parent_disconnect_reaps_descendants(self):
        self.start()
        descendants = self.start_descendants()
        self.supervisor.shutdown(socket.SHUT_WR)
        self.assertEqual(os.waitstatus_to_exitcode(self.expect_done(2, descendants)), -signal.SIGKILL)

    def test_worker_failure_reaps_descendants_and_profile(self):
        self.start()
        descendants = self.start_descendants()
        self.worker.sendall(b"P")
        length, = struct.unpack("<I", read_exact(self.worker, 4))
        self.assertLess(length, 1024)
        inner_profile = Path(os.fsdecode(read_exact(self.worker, length)))
        profile = Path(f"/proc/{self.worker_pid}/root") / inner_profile.relative_to("/")
        self.assertTrue(profile.is_dir())
        self.assertEqual(profile.stat().st_mode & 0o777, 0o700)
        (profile / "test-file").write_text("temporary browser state")
        self.worker.sendall(b"X")
        self.assertEqual(os.waitstatus_to_exitcode(self.expect_done(3, descendants, profile)), 42)

    def test_invalid_acknowledgment_never_starts_worker(self):
        self.start(acknowledge=False)
        self.process.acknowledge(b"?")
        self.assertEqual(self.process.wait(timeout=5), 125)
        self.assertEqual(select.select([self.init_fd], [], [], 0)[0], [self.init_fd])
        self.assertEqual(self.supervisor.recv(1), b"")

    def test_pidfd_can_kill_init_before_acknowledgment(self):
        self.start(acknowledge=False)
        self.assertFalse(select.select([self.init_fd], [], [], 0)[0])
        self.assertEqual(pid_of(self.init_fd), self.init_pid)
        signal.pidfd_send_signal(self.init_fd, signal.SIGKILL)
        self.assertEqual(self.process.wait(timeout=5), -signal.SIGKILL)
        self.assertEqual(select.select([self.init_fd], [], [], 0)[0], [self.init_fd])
        self.assertEqual(self.supervisor.recv(1), b"")
        self.assertFalse(Path(f"/proc/{self.init_pid}").exists())

    def test_profile_capacity_enospc_reaps_fd_and_cwd_holders(self):
        self.start()
        descendants = self.start_descendants()
        for pid in (descendants[0], descendants[2]):
            end = time.monotonic() + 5
            while time.monotonic() < end:
                if Path(f"/proc/{pid}/cwd").readlink() == Path("/proc/driver"):
                    break
                time.sleep(0.005)
            else:
                self.fail(f"descendant {pid} did not enter the private profile")
        self.worker.sendall(b"E")
        self.assertEqual(os.waitstatus_to_exitcode(self.expect_done(3, descendants)), 43)

    def test_invalid_command_forces_cleanup(self):
        self.start()
        descendants = self.start_descendants()
        self.supervisor.sendall(b"?")
        self.assertEqual(os.waitstatus_to_exitcode(self.expect_done(5, descendants)), -signal.SIGKILL)


if __name__ == "__main__":
    unittest.main()
