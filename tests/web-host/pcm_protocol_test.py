"""PCM v3 init/descriptor failures must terminate and reap before DONE."""
import array
import fcntl
import json
import os
from pathlib import Path
import socket
import struct
import tempfile
import unittest
import protocol_test as protocol
from host_session import Process, build_spawn, by_inner_pid


@unittest.skipUnless(protocol.HOST, "Set WALLPAPERENGINE_WEB_HOST")
class PcmProtocolTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.spawn = build_spawn(Path(cls.enterClassContext(tempfile.TemporaryDirectory())))

    def reject(self, *, version=3, size=65600, session=42, fds=2, late=False, width=4,
               diagnostic=b"invalid sealed PCM descriptor"):
        memory = os.memfd_create("pcm-test-image", os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING)
        pcm = os.memfd_create("pcm-test-audio", os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING)
        wake = os.eventfd(0, os.EFD_NONBLOCK | os.EFD_CLOEXEC)
        worker, peer = socket.socketpair()
        supervision, supervision_peer = socket.socketpair()
        with worker, peer, supervision, supervision_peer:
            try:
                for fd, length in [(memory, 448), (pcm, size)]:
                    os.ftruncate(fd, length)
                os.pwrite(memory, struct.pack("<IIQQI", 0x5745494D, 3, 64, 448, 3), 0)
                os.pwrite(pcm, struct.pack("<IIIIQ", 0x57455043, 1, 16, 4096, session), 0)
                for fd in (memory, pcm):
                    fcntl.fcntl(fd, fcntl.F_ADD_SEALS, fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SEAL)
                process = Process(self.spawn, os.path.abspath(protocol.HOST), memory, peer, supervision_peer)
                self.addCleanup(process.close)
                peer.close()
                supervision_peer.close()
                process.acknowledge()
                worker.settimeout(5)
                supervision.settimeout(5)
                magic, inner = struct.unpack("<II", protocol.read_exact(supervision, 8))
                self.assertEqual(magic, 0x53545254)
                pid = by_inner_pid(process.pid, inner)
                request = protocol.init(version=version, pcm_session=42, width=width)
                descriptors = [pcm, wake] if fds == 2 else [pcm] * fds
                ancillary = [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", descriptors))] if fds else []
                if late:
                    worker.sendall(request[:1])
                    worker.sendmsg([request[1:]], ancillary)
                else:
                    worker.sendmsg([request[:1]], ancillary)
                    worker.sendall(request[1:])
                magic, reason, status = struct.unpack("<IIi", protocol.read_exact(supervision, 12))
                self.assertEqual((magic, reason, os.waitstatus_to_exitcode(status)), (0x444F4E45, 3, 1))
                self.assertEqual(process.wait(timeout=5), 0)
                self.assertFalse(Path(f"/proc/{pid}").exists())
                self.assertIn(diagnostic, process.diagnostics())
            finally:
                os.close(memory)
                os.close(pcm)
                os.close(wake)

    def test_v3_rejects_stride_overflow_before_pcm_start(self):
        self.reject(width=2**29, diagnostic=b"integer out of range: width")

    def test_v3_rejects_image_larger_than_slot_before_pcm_start(self):
        self.reject(width=5, diagnostic=b"invalid init settings")

    def test_rejects_old_init_version(self):
        self.reject(version=2, diagnostic=b"invalid init version")

    def test_rejects_missing_pcm_descriptor(self):
        self.reject(fds=0, diagnostic=b"invalid init descriptor data")

    def test_rejects_multiple_descriptors(self):
        self.reject(fds=3, diagnostic=b"invalid init descriptor data")

    def test_rejects_descriptor_after_first_init_byte(self):
        self.reject(late=True, diagnostic=b"invalid init descriptor data")

    def test_rejects_oversized_pcm_memfd(self):
        self.reject(size=65601)

    def test_rejects_session_mismatch(self):
        self.reject(session=41, diagnostic=b"invalid PCM mapping header")


if __name__ == "__main__":
    unittest.main()
