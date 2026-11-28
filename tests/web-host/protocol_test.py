import array
import fcntl
import json
import os
from pathlib import Path
import socket
import struct
import tempfile
import time
import unittest

from host_session import Process, build_spawn, by_inner_pid


HOST = os.environ.get("WALLPAPERENGINE_WEB_HOST")
FIXTURE = Path(__file__).resolve().parents[1] / "rewrite/fixtures/web"


def read_exact(channel, length):
    data = bytearray()
    while len(data) < length:
        chunk = channel.recv(length - len(data))
        if not chunk:
            raise EOFError(f"host closed the channel after {len(data)} of {length} bytes")
        data.extend(chunk)
    return data


def packet(body):
    return struct.pack("<I", len(body)) + body


def init(**changes):
    config = {
        "op": "init", "version": 3, "generation": 1, "width": 4, "height": 4,
        "fps": 30, "properties": {}, "root": str(FIXTURE), "entry": "index.html",
        "pcm_session": 42,
    }
    return packet(json.dumps(config | changes).encode())


@unittest.skipUnless(HOST, "Set WALLPAPERENGINE_WEB_HOST")
class ProtocolTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        build = Path(cls.enterClassContext(tempfile.TemporaryDirectory()))
        cls.spawn = build_spawn(build)

    def test_rejects_excessive_packet_length_without_waiting_for_body(self):
        self.reject(struct.pack("<I", 65537), b"control length invalid")

    def test_rejects_non_object(self):
        self.reject(packet(b"[]"), b"control must be object")

    def test_rejects_wrong_version(self):
        self.reject(init(version=0), b"invalid init version")

    def test_rejects_width_that_would_overflow_stride(self):
        self.reject(init(width=2**29), b"integer out of range: width")

    def test_rejects_frame_larger_than_slot(self):
        self.reject(init(width=5), b"invalid init settings")

    def reject(self, request, diagnostic):
        memory = os.memfd_create("web-protocol-test", os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING)
        pcm = os.memfd_create("web-protocol-pcm", os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING)
        wake = os.eventfd(0, os.EFD_NONBLOCK | os.EFD_CLOEXEC)
        self.addCleanup(os.close, pcm)
        self.addCleanup(os.close, wake)
        worker, worker_peer = socket.socketpair()
        supervisor, supervisor_peer = socket.socketpair()
        with worker, worker_peer, supervisor, supervisor_peer:
            try:
                os.ftruncate(memory, 448)
                os.pwrite(memory, struct.pack("<IIQQI", 0x5745494D, 3, 64, 448, 3), 0)
                fcntl.fcntl(memory, fcntl.F_ADD_SEALS, fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SEAL)
                os.ftruncate(pcm, 65600)
                os.pwrite(pcm, struct.pack("<IIIIQ", 0x57455043, 1, 16, 4096, 42), 0)
                fcntl.fcntl(pcm, fcntl.F_ADD_SEALS, fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SEAL)
                process = Process(self.spawn, os.path.abspath(HOST), memory, worker_peer, supervisor_peer)
            finally:
                os.close(memory)
            self.addCleanup(process.close)
            worker_peer.close()
            supervisor_peer.close()
            process.acknowledge()
            worker.settimeout(5)
            supervisor.settimeout(5)
            magic, inner_pid = struct.unpack("<II", read_exact(supervisor, 8))
            self.assertEqual(magic, 0x53545254)
            worker_pid = by_inner_pid(process.pid, inner_pid)
            profile = self.wait_for_profile(worker_pid)

            worker.sendmsg([request[:1]], [
                (socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [pcm, wake]))
            ])
            worker.sendall(request[1:])
            magic, reason, status = struct.unpack("<IIi", read_exact(supervisor, 12))
            self.assertEqual((magic, reason, os.waitstatus_to_exitcode(status)), (0x444F4E45, 3, 1))
            self.assertFalse(Path(f"/proc/{worker_pid}").exists(), "worker remained after Done")
            self.assertFalse(profile.exists(), "profile remained after Done")
            self.assertEqual(process.wait(timeout=5), 0)
            self.assertIn(diagnostic, process.diagnostics())

    def wait_for_profile(self, worker_pid):
        deadline = time.monotonic() + 5
        environment = Path(f"/proc/{worker_pid}/environ")
        prefix = b"WEB_HOST_PROFILE="
        while time.monotonic() < deadline:
            for entry in environment.read_bytes().split(b"\0"):
                if entry.startswith(prefix):
                    path = Path(os.fsdecode(entry[len(prefix):]))
                    scoped = Path(f"/proc/{worker_pid}/root") / path.relative_to("/")
                    self.assertTrue(scoped.is_dir())
                    self.assertNotEqual(scoped.stat().st_dev, path.stat().st_dev)
                    return scoped
            time.sleep(0.01)
        self.fail("worker did not inherit its dedicated profile")

if __name__ == "__main__":
    unittest.main()
