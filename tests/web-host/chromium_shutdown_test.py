"""CEF subprocesses must return normally after the zygote changes its stack guard."""
import array
import fcntl
import json
import os
from pathlib import Path
import resource
import socket
import struct
import tempfile
import time
import unittest
from unittest.mock import patch

from host_session import Process, build_spawn
from protocol_test import FIXTURE, HOST, packet, read_exact


@unittest.skipUnless(HOST, "Set WALLPAPERENGINE_WEB_HOST")
class ChromiumShutdownTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        build = Path(cls.enterClassContext(tempfile.TemporaryDirectory()))
        cls.spawn = build_spawn(build)

    def setUp(self):
        self.enterContext(patch.dict(os.environ))
        for name in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "WEB_HOST_ACCELERATED_PAINT"):
            os.environ.pop(name, None)
        os.environ["XDG_RUNTIME_DIR"] = self.enterContext(tempfile.TemporaryDirectory())

    def test_subprocess_shutdown_has_no_stack_guard_failure(self):
        # A failing host should report its abort without generating large cores.
        core_limit = resource.getrlimit(resource.RLIMIT_CORE)
        self.addCleanup(resource.setrlimit, resource.RLIMIT_CORE, core_limit)
        resource.setrlimit(resource.RLIMIT_CORE, (0, core_limit[1]))
        memory = os.memfd_create("web-shutdown-image", os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING)
        pcm = os.memfd_create("web-shutdown-pcm", os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING)
        wake = os.eventfd(0, os.EFD_NONBLOCK | os.EFD_CLOEXEC)
        for fd in (memory, pcm, wake):
            self.addCleanup(os.close, fd)
        capacity = 64 * 64 * 4
        size = 256 + 3 * capacity
        os.ftruncate(memory, size)
        os.pwrite(memory, struct.pack("<IIQQI", 0x5745494D, 3, capacity, size, 3), 0)
        os.ftruncate(pcm, 65600)
        os.pwrite(pcm, struct.pack("<IIIIQ", 0x57455043, 1, 16, 4096, 42), 0)
        for fd in (memory, pcm):
            fcntl.fcntl(fd, fcntl.F_ADD_SEALS,
                        fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SEAL)
        worker, worker_peer = socket.socketpair()
        supervision, supervision_peer = socket.socketpair()
        with worker, worker_peer, supervision, supervision_peer:
            process = Process(self.spawn, os.path.abspath(HOST), memory, worker_peer, supervision_peer)
            self.addCleanup(process.close)
            worker_peer.close()
            supervision_peer.close()
            process.acknowledge()
            worker.settimeout(15)
            supervision.settimeout(15)
            magic, _ = struct.unpack("<II", read_exact(supervision, 8))
            self.assertEqual(magic, 0x53545254)
            request = packet(json.dumps({
                "op": "init", "version": 3, "generation": 1,
                "width": 64, "height": 64, "fps": 30, "pcm_session": 42,
                "properties": {}, "root": str(FIXTURE), "entry": "index.html",
            }).encode())
            worker.sendmsg([request[:1]], [
                (socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [pcm, wake]))
            ])
            worker.sendall(request[1:])
            deadline = time.monotonic() + 15
            while True:
                length, = struct.unpack("<I", read_exact(worker, 4))
                event = json.loads(read_exact(worker, length))
                self.assertNotEqual(event["event"], "error", event)
                if event["event"] == "loaded":
                    break
                self.assertLess(time.monotonic(), deadline, "page did not load")
            # Chromium's startup Unzipper utilities retire after an idle delay.
            # Exercise that return path while the browser and renderer stay alive.
            time.sleep(8)
            supervision.sendall(b"S" + struct.pack("<I", 10000))
            worker.sendall(packet(b'{"op":"stop"}'))
            magic, reason, status = struct.unpack("<IIi", read_exact(supervision, 12))
            self.assertEqual((magic, reason, os.waitstatus_to_exitcode(status)),
                             (0x444F4E45, 0, 0), process.diagnostics())
            self.assertEqual(process.wait(timeout=5), 0)
            self.assertNotIn(b"stack smashing detected", process.diagnostics())


if __name__ == "__main__":
    unittest.main()
