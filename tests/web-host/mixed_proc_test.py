"""An inherited ancestor procfs cannot supply the local child PID mapping paths."""

import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
PROBE = os.environ.get("WEB_PARENT_PROBE")
LAUNCH = r"""
import ctypes
import os
from pathlib import Path
import select
import signal
import sys

libc = ctypes.CDLL(None, use_errno=True)

def check(result):
    if result < 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))

uid, gid = os.getuid(), os.getgid()
launcher = os.pidfd_open(os.getpid())
check(libc.unshare(0x10000000))  # CLONE_NEWUSER
Path("/proc/self/setgroups").write_text("deny\n")
Path("/proc/self/uid_map").write_text(f"{uid} {uid} 1\n")
Path("/proc/self/gid_map").write_text(f"{gid} {gid} 1\n")
check(libc.unshare(0x20000000))  # CLONE_NEWPID
child = os.fork()
if child == 0:
    check(libc.prctl(1, signal.SIGKILL, 0, 0, 0))  # PR_SET_PDEATHSIG
    if select.select([launcher], [], [], 0)[0]:
        os._exit(125)
    os.close(launcher)
    assert os.getpid() == 1 and Path("/proc/self").readlink() != Path("1")
    os.execv(sys.argv[1], sys.argv[1:])
os.close(launcher)
_, status = os.waitpid(child, 0)
code = os.waitstatus_to_exitcode(status)
sys.exit(code if code >= 0 else 128 - code)
"""


@unittest.skipUnless(PROBE, "Set WEB_PARENT_PROBE")
class MixedProcTest(unittest.TestCase):
    def test_rejects_ancestor_procfs_before_launch(self):
        with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryFile() as stderr:
            root = Path(directory)
            marker = root / "helper-executed"
            helper = root / "helper"
            helper.write_text(f"#!{sys.executable}\nfrom pathlib import Path\nPath({str(marker)!r}).touch()\n")
            helper.chmod(0o700)
            launch = subprocess.Popen(
                [sys.executable, "-c", LAUNCH, PROBE, helper,
                 ROOT / "tests/rewrite/fixtures/web", root],
                stderr=stderr,
            )
            launcher_fd = os.pidfd_open(launch.pid)
            try:
                self.assertNotEqual(launch.wait(timeout=5), 0)
                stderr.seek(0)
                diagnostic = stderr.read()
                self.assertIn(b"procfs PID namespace does not match caller", diagnostic)
                self.assertFalse((root / "started").exists())
                self.assertFalse(marker.exists())
                print(diagnostic.decode(errors="replace").strip(), flush=True)
            finally:
                if launch.poll() is None:
                    signal.pidfd_send_signal(launcher_fd, signal.SIGKILL)
                    launch.wait(timeout=5)
                os.close(launcher_fd)


if __name__ == "__main__":
    unittest.main()
