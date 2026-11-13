"""Kill the real Rust test parent while its reaper is paused during startup."""

import ctypes
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time
import unittest

import parent_death_test as parent_probe
from host_session import pid_of
from parent_death_test import (
    PROFILE, PR_GET_CHILD_SUBREAPER, PR_SET_CHILD_SUBREAPER,
    children, descendants, parent_of, prctl, readable,
)


PROBE = os.environ.get("WEB_UNIT_PROBE")
HOST = os.environ.get("WALLPAPERENGINE_WEB_HOST")


@unittest.skipUnless(PROBE and HOST, "Set WEB_UNIT_PROBE and WALLPAPERENGINE_WEB_HOST")
class StartupParentDeathTest(unittest.TestCase):
    def test_parent_sigkill_at_each_startup_stage(self):
        previous = ctypes.c_int()
        prctl(PR_GET_CHILD_SUBREAPER, ctypes.byref(previous))
        prctl(PR_SET_CHILD_SUBREAPER, ctypes.c_ulong(1))
        self.addCleanup(prctl, PR_SET_CHILD_SUBREAPER, ctypes.c_ulong(previous.value))
        baseline = len(os.listdir("/proc/self/fd"))
        host_profile = PROFILE.stat()
        for stage in range(6):
            with self.subTest(stage=stage):
                self.assertEqual(list(children(os.getpid())), [])
                self.exercise_stage(stage)
                self.assertEqual(len(os.listdir("/proc/self/fd")), baseline)
                info = PROFILE.stat()
                self.assertEqual((info.st_dev, info.st_ino), (host_profile.st_dev, host_profile.st_ino))

    def exercise_stage(self, stage):
        with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryFile() as stderr:
            marker = Path(directory) / "marker"
            env = os.environ | {
                "WEB_STARTUP_STAGE": str(stage),
                "WEB_STARTUP_MARKER": str(marker),
                "DISPLAY": "",
                "WAYLAND_DISPLAY": "",
                "PULSE_SERVER": "unix:/nonexistent/web-host-test-pulse",
                "DBUS_SESSION_BUS_ADDRESS": "unix:path=/nonexistent/web-host-test-session-bus",
                "DBUS_SYSTEM_BUS_ADDRESS": "unix:path=/nonexistent/web-host-test-system-bus",
            }
            probe = subprocess.Popen(
                [PROBE, "--exact", "web::reaper::tests::startup_parent_probe", "--ignored", "--nocapture"],
                env=env, stdout=subprocess.DEVNULL, stderr=stderr,
            )
            probe_fd = os.pidfd_open(probe.pid)
            try:
                self.assertEqual(pid_of(probe_fd), probe.pid)
                self.assertEqual(parent_of(probe.pid), os.getpid())
                init = self.await_init(probe, marker, stderr)
                self.assertEqual(parent_of(init), probe.pid)
                init_fd = os.pidfd_open(init)
                try:
                    self.assertEqual(pid_of(init_fd), init)
                    self.assertEqual(parent_of(init), probe.pid)
                    self.assertFalse(readable(init_fd))
                    self.assertFalse(readable(probe_fd))
                    observed = descendants(init)
                    began = time.monotonic_ns()
                    signal.pidfd_send_signal(probe_fd, signal.SIGKILL)
                    ended = time.monotonic_ns()
                    self.assertEqual(probe.wait(timeout=5), -signal.SIGKILL)
                    status = self.wait_adopted(init)
                    code = os.waitstatus_to_exitcode(status)
                    stderr.seek(0)
                    diagnostics = stderr.read()
                    if code == 125:
                        # The inherited pidfd can observe parent death before
                        # PDEATHSIG is installed. EOF also cancels the gate.
                        self.assertTrue(
                            b"web host parent process unavailable" in diagnostics or (
                                stage < 5 and b"web host namespace startup gate closed" in diagnostics
                            ),
                            diagnostics.decode(errors="replace"),
                        )
                    else:
                        self.assertEqual(code, -signal.SIGKILL, diagnostics.decode(errors="replace"))
                    self.assertTrue(readable(init_fd))
                    for pid in (probe.pid, init, *observed):
                        self.assertFalse(Path(f"/proc/{pid}").exists(), f"unreaped process {pid}")
                    with self.assertRaises(ChildProcessError):
                        os.waitpid(-1, os.WNOHANG)
                    print(json.dumps({
                        "stage": stage, "probe": probe.pid, "init": init,
                        "children": sorted(observed), "signal": "SIGKILL",
                        "target": "rust parent", "start_ns": began, "end_ns": ended,
                        "result": "sent", "parent_exit": probe.returncode,
                        "init_raw_status": status,
                    }), flush=True)
                finally:
                    os.close(init_fd)
            finally:
                try:
                    self.cleanup_probe(probe, probe_fd)
                finally:
                    os.close(probe_fd)

    def await_init(self, probe, marker, stderr):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and probe.poll() is None:
            try:
                return int(marker.read_text())
            except (FileNotFoundError, ValueError):
                time.sleep(0.001)
        stderr.seek(0)
        self.fail(f"Rust startup stage marker unavailable: {stderr.read().decode(errors='replace')}")

    def wait_adopted(self, pid):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            result, status = os.waitpid(pid, os.WNOHANG)
            if result == pid:
                return status
            time.sleep(0.001)
        self.fail(f"test-owned adopted namespace init {pid} did not exit")

    def cleanup_probe(self, probe, probe_fd):
        if probe.poll() is None:
            try:
                signal.pidfd_send_signal(probe_fd, signal.SIGKILL)
            except ProcessLookupError:
                pass
        probe.wait(timeout=5)
        deadline = time.monotonic() + 5
        force_after = time.monotonic() + 1
        while time.monotonic() < deadline:
            try:
                pid, _ = os.waitpid(-1, os.WNOHANG)
            except ChildProcessError:
                return
            if pid:
                continue
            if time.monotonic() >= force_after:
                parent_probe.ParentDeathTest.kill_adopted_children()
            time.sleep(0.01)
        self.fail("test process tree cleanup timed out")


if __name__ == "__main__":
    unittest.main()
