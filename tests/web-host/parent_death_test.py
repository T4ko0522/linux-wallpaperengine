import ctypes
import json
import os
from pathlib import Path
import select
import signal
import stat
import subprocess
import tempfile
import time
import unittest

from host_session import by_inner_pid, children_of, pid_of


ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / "tests/rewrite/fixtures/web"
PROBE = os.environ.get("WEB_PARENT_PROBE")
HOST = os.environ.get("WALLPAPERENGINE_WEB_HOST")
PR_SET_CHILD_SUBREAPER = 36
PR_GET_CHILD_SUBREAPER = 37
LIBC = ctypes.CDLL(None, use_errno=True)
PROFILE = Path("/proc/driver")
IMAGE = 256 + 160 * 96 * 4 * 3
PCM = 64 + 16 * 4096
CPU = IMAGE + PCM + 64 * 1024 * 1024


def prctl(option, argument):
    zero = ctypes.c_ulong(0)
    if LIBC.prctl(option, argument, zero, zero, zero) < 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))


def children(pid):
    for path in Path(f"/proc/{pid}/task").glob("*/children"):
        try:
            yield from map(int, path.read_text().split())
        except FileNotFoundError:
            pass


def descendants(pid):
    pending = [pid]
    seen = {pid}
    while pending:
        for child in children(pending.pop()):
            if child not in seen:
                seen.add(child)
                pending.append(child)
    return seen - {pid}


def parent_of(pid):
    status = Path(f"/proc/{pid}/status").read_text().splitlines()
    return next(int(line.split()[1]) for line in status if line.startswith("PPid:"))


def state_of(pid):
    return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]


def has_fd_on_device(pid, device):
    for fd in Path(f"/proc/{pid}/fd").iterdir():
        try:
            if fd.stat().st_dev == device:
                return True
        except FileNotFoundError:
            pass
    return False


def readable(pidfd):
    return bool(select.select([pidfd], [], [], 0)[0])


@unittest.skipUnless(PROBE and HOST, "Set WEB_PARENT_PROBE and WALLPAPERENGINE_WEB_HOST")
class ParentDeathTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        build = Path(cls.enterClassContext(tempfile.TemporaryDirectory()))
        cls.fault_host = build / "fault-host"
        native = ROOT / "native/web-host"
        subprocess.run(
            [os.environ.get("CXX", "c++"), "-std=c++20", "-Wall", "-Wextra", "-Werror",
             "-I", str(native), str(Path(__file__).with_name("fault_host.cpp")),
             str(native / "supervisor.cpp"), "-Wl,--wrap=fork",
             "-o", str(cls.fault_host)],
            check=True,
        )

    def setUp(self):
        previous = ctypes.c_int()
        prctl(PR_GET_CHILD_SUBREAPER, ctypes.byref(previous))
        prctl(PR_SET_CHILD_SUBREAPER, ctypes.c_ulong(1))
        self.addCleanup(prctl, PR_SET_CHILD_SUBREAPER, ctypes.c_ulong(previous.value))
        self.assertEqual(list(children(os.getpid())), [], "run this test in its own process")
        self.dir = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.host_profile = PROFILE.stat()

    def start(self, *, stage=None, poll=False, wrapped_cef=False, sigchld=None, sentinel=False):
        env = os.environ | {
            "DISPLAY": "",
            "WAYLAND_DISPLAY": "",
            "PULSE_SERVER": "unix:/nonexistent/web-host-test-pulse",
            "WEB_HOST_TEST_STAGE": stage or "",
            "WEB_HOST_TEST_MARKER": str(self.dir / "stage"),
        }
        # Production must override both addresses, without contacting the user's bus.
        env["DBUS_SESSION_BUS_ADDRESS"] = "unix:path=/nonexistent/web-host-test-session-bus"
        env["DBUS_SYSTEM_BUS_ADDRESS"] = "unix:path=/nonexistent/web-host-test-system-bus"
        if sentinel:
            env["WEB_HOST_TEST_INHERIT_FD"] = "1"
        if sigchld:
            env["WEB_HOST_TEST_SIGCHLD"] = sigchld
        if wrapped_cef:
            env["WEB_HOST_TEST_CEF"] = os.path.abspath(HOST)
        self.stderr = self.dir / "probe.stderr"
        host = self.fault_host if stage or wrapped_cef else os.path.abspath(HOST)
        with self.stderr.open("wb") as diagnostics:
            self.probe = subprocess.Popen(
                [PROBE, host, FIXTURE, self.dir], env=env, stderr=diagnostics,
            )
        self.probe_fd = self.owned_fd(self.probe.pid, os.getpid())
        self.addCleanup(self.cleanup_probe)
        report = self.report("started")
        self.assertEqual((report["image"], report["cpu"], report["sessions"]), (IMAGE, CPU, 1))
        self.init = report["init"]
        if stage != "profile-enospc":
            self.init_fd = self.owned_fd(self.init, self.probe.pid)
        if poll:
            self.release_poll()

    def release_poll(self):
        (self.dir / "poll").touch()

    def report(self, name):
        path = self.dir / name
        deadline = time.monotonic() + 20
        while not path.exists() and time.monotonic() < deadline:
            if self.probe.poll() is not None:
                break
            time.sleep(0.005)
        self.assertTrue(path.exists(), self.stderr.read_text())
        report = json.loads(path.read_text())
        print(json.dumps({"test": self._testMethodName, name: report}), flush=True)
        return report

    def await_predicate(self, predicate):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            result = predicate()
            if result:
                return result
            time.sleep(0.005)
        self.fail(f"condition timed out\n{self.stderr.read_text()}")

    def owned_fd(self, pid, expected_parent):
        self.assertEqual(parent_of(pid), expected_parent)
        fd = os.pidfd_open(pid)
        self.addCleanup(os.close, fd)
        self.assertEqual(pid_of(fd), pid)
        self.assertEqual(parent_of(pid), expected_parent)
        return fd

    def deliver(self, target, fd, sig):
        self.assertFalse(readable(fd), f"{target} exited before {sig.name}")
        started = time.monotonic_ns()
        signal.pidfd_send_signal(fd, sig)
        print(json.dumps({"test": self._testMethodName, "signal": sig.name,
                          "target": target, "start_ns": started,
                          "end_ns": time.monotonic_ns(), "result": "sent"}), flush=True)

    def obtain_cef(self):
        ready = self.report("ready")
        self.worker = by_inner_pid(self.init, ready["inner_worker"])
        self.worker_fd = self.owned_fd(self.worker, self.init)
        self.cef_pids = descendants(self.worker)
        self.assertTrue(self.cef_pids, "CEF did not fork before first frame")
        self.profile = Path(f"/proc/{self.worker}/root") / PROFILE.relative_to("/")
        info = self.profile.stat()
        self.assertEqual(stat.S_IMODE(info.st_mode), 0o700)
        self.assertEqual(info.st_uid, os.getuid())
        self.assertNotEqual(info.st_dev, self.host_profile.st_dev)
        limits = os.statvfs(self.profile)
        self.assertEqual(limits.f_blocks * limits.f_frsize, 64 * 1024 * 1024)
        self.assertEqual(limits.f_files, 8192)

        memory = Path(f"/proc/{self.worker}/fd/3")
        self.assertIn("memfd:web-images", os.readlink(memory))
        self.assertTrue(has_fd_on_device(self.worker, info.st_dev), "CEF did not hold a profile FD")
        self.memfd_inode = memory.stat().st_ino
        print(json.dumps({"test": self._testMethodName, "init": self.init,
                          "worker": self.worker, "children": sorted(self.cef_pids),
                          "memfd_inode": self.memfd_inode}), flush=True)

    def wait_owned(self, pid, expected):
        def wait():
            try:
                child, status = os.waitpid(pid, os.WNOHANG)
            except ChildProcessError:
                return None
            return (status,) if child == pid else None

        status, = self.await_predicate(wait)
        self.assertEqual(os.waitstatus_to_exitcode(status), expected)
        print(json.dumps({"test": self._testMethodName, "wait_pid": pid,
                          "raw_status": status}), flush=True)

    def expect_reclaimed(self, report=None):
        if report:
            self.assertEqual((report["image"], report["cpu"], report["sessions"]), (0, 0, 0))
            self.assertEqual(report["fd_delta"], 0)
            self.assertEqual(self.probe.wait(timeout=5), 0)
        for fd_name in ("init_fd", "worker_fd"):
            if fd := getattr(self, fd_name, None):
                self.assertTrue(readable(fd), f"{fd_name} still live")
        owned = [getattr(self, name, None) for name in ("init", "worker")]
        for pid in (*owned, *getattr(self, "cef_pids", ())):
            if pid:
                self.assertFalse(Path(f"/proc/{pid}").exists(), f"unreaped process {pid}")
        if hasattr(self, "profile"):
            self.assertFalse(self.profile.exists())
        info = PROFILE.stat()
        self.assertEqual((info.st_dev, info.st_ino), (self.host_profile.st_dev, self.host_profile.st_ino))
        with self.assertRaises(ChildProcessError):
            os.waitpid(-1, os.WNOHANG)

    def stop(self):
        start = time.monotonic()
        (self.dir / "stop").touch()
        report = self.report("done")
        return report, time.monotonic() - start

    def test_normal_stop(self):
        self.start(poll=True)
        self.obtain_cef()
        done, _ = self.stop()
        self.assertEqual((done["reason"], done["worker_status"]), ("Graceful", 0))
        self.expect_reclaimed(done)

    def test_exec_isolated_descriptors_and_privileges(self):
        self.start(poll=True, sentinel=True)
        self.obtain_cef()
        sentinel = (self.dir / "sentinel").stat()

        def holds_sentinel(pid):
            try:
                for fd in Path(f"/proc/{pid}/fd").iterdir():
                    try:
                        opened = fd.stat()
                    except FileNotFoundError:
                        continue
                    if (opened.st_dev, opened.st_ino) == (sentinel.st_dev, sentinel.st_ino):
                        return True
            except FileNotFoundError:
                return False
            return False

        self.assertTrue(holds_sentinel(self.probe.pid), "probe did not hold its inheritable FD")
        with self.subTest(check="descriptors"):
            holders = [pid for pid in (self.init, self.worker, *self.cef_pids) if holds_sentinel(pid)]
            self.assertEqual(holders, [], f"unrelated inherited FD held by {holders}")
        with self.subTest(check="privileges"):
            status = Path(f"/proc/{self.init}/status").read_text().splitlines()
            nnp = next(line.split()[1] for line in status if line.startswith("NoNewPrivs:"))
            self.assertEqual(nnp, "1")
        done, _ = self.stop()
        self.assertEqual(done["reason"], "Graceful")
        self.expect_reclaimed(done)

    def check_automatic_reap(self, sigchld):
        self.start(poll=True, sigchld=sigchld)
        self.obtain_cef()
        done, _ = self.stop()
        self.assertEqual((done["reason"], done["worker_status"]), ("HostFailure", -1))
        self.assertIn("status=None, forced=false", done["failure"])
        self.expect_reclaimed(done)

    def test_pidfd_releases_budget_with_sigchld_ignored(self):
        self.check_automatic_reap("ignore")

    def test_pidfd_releases_budget_with_sa_nocldwait(self):
        self.check_automatic_reap("no-cldwait")

    def test_deadline_reaps_stopped_cef(self):
        self.start(poll=True)
        self.obtain_cef()
        self.deliver("worker", self.worker_fd, signal.SIGSTOP)
        self.await_predicate(lambda: state_of(self.worker) == "T")
        done, elapsed = self.stop()
        self.assertEqual(done["reason"], "Deadline")
        if done["worker_status"] == -1:
            self.assertIn("status=Some(9), forced=true", done["failure"])
            self.assertIn("sent SIGKILL to owned namespace init pidfd", self.stderr.read_text())
        else:
            self.assertEqual(done["worker_status"], signal.SIGKILL)
        self.assertGreaterEqual(elapsed, 5)
        print(json.dumps({"test": self._testMethodName, "stop_seconds": elapsed}), flush=True)
        self.expect_reclaimed(done)

    def test_deadline_reaps_stopped_init(self):
        self.start(poll=True)
        self.obtain_cef()
        self.deliver("init", self.init_fd, signal.SIGSTOP)
        self.await_predicate(lambda: state_of(self.init) == "T")
        done, elapsed = self.stop()
        self.assertEqual((done["reason"], done["worker_status"]), ("Deadline", -1))
        self.assertIn("status=Some(9), forced=true", done["failure"])
        self.assertGreaterEqual(elapsed, 5)
        self.assertIn("sent SIGKILL to owned namespace init pidfd", self.stderr.read_text())
        self.expect_reclaimed(done)

    def test_namespace_init_sigkill(self):
        self.start(poll=True)
        self.obtain_cef()
        self.deliver("init", self.init_fd, signal.SIGKILL)
        done = self.report("done")
        self.assertEqual(done["reason"], "HostFailure")
        self.assertIn("status=Some(9), forced=false", done["failure"])
        self.expect_reclaimed(done)

    def test_init_sigkill_with_detached_profile_holders(self):
        self.start(poll=True, wrapped_cef=True)
        self.obtain_cef()
        holders = []
        for pid in self.cef_pids:
            cwd = Path(f"/proc/{pid}/cwd")
            if cwd.exists() and cwd.readlink() == PROFILE:
                holders.append(pid)
                self.assertTrue(has_fd_on_device(pid, self.profile.stat().st_dev))
                self.assertEqual(Path(f"/proc/{pid}/fd/3").stat().st_ino, self.memfd_inode)
        self.assertEqual(len(holders), 2)
        self.assertEqual(len({os.getsid(pid) for pid in holders}), 1)
        self.assertNotEqual(os.getsid(holders[0]), os.getsid(self.worker))
        self.deliver("init", self.init_fd, signal.SIGKILL)
        done = self.report("done")
        self.assertEqual(done["reason"], "HostFailure")
        self.assertIn("status=Some(9), forced=false", done["failure"])
        self.expect_reclaimed(done)

    def test_rust_parent_and_init_sigkill(self):
        self.start(poll=True)
        self.obtain_cef()
        self.deliver("rust parent", self.probe_fd, signal.SIGSTOP)
        self.await_predicate(lambda: state_of(self.probe.pid) == "T")
        self.deliver("init", self.init_fd, signal.SIGKILL)
        self.deliver("rust parent", self.probe_fd, signal.SIGKILL)
        self.assertEqual(self.probe.wait(timeout=5), -signal.SIGKILL)
        self.wait_owned(self.init, -signal.SIGKILL)
        self.expect_reclaimed()

    def test_real_rust_parent_sigkill(self):
        self.start(poll=True)
        self.obtain_cef()
        # Stopped init cannot observe the supervision socket closing.
        self.deliver("init", self.init_fd, signal.SIGSTOP)
        self.await_predicate(lambda: state_of(self.init) == "T")
        self.deliver("rust parent", self.probe_fd, signal.SIGKILL)
        self.assertEqual(self.probe.wait(timeout=5), -signal.SIGKILL)
        self.wait_owned(self.init, -signal.SIGKILL)
        self.expect_reclaimed()

    def test_sigkill_after_profile_before_worker(self):
        self.start(stage="after-profile", poll=True)
        self.await_predicate((self.dir / "stage").exists)
        self.assertEqual(children_of(self.init), [])
        profile = Path(f"/proc/{self.init}/root") / PROFILE.relative_to("/")
        self.assertNotEqual(profile.stat().st_dev, self.host_profile.st_dev)
        self.deliver("init", self.init_fd, signal.SIGKILL)
        done = self.report("done")
        self.assertEqual(done["reason"], "HostFailure")
        self.assertIn("status=Some(9), forced=false", done["failure"])
        self.expect_reclaimed(done)
        self.assertFalse(profile.exists())

    def test_profile_enospc_during_startup_releases_budget(self):
        self.start(stage="profile-enospc", poll=True)
        done = self.report("done")
        self.assertEqual(done["reason"], "WorkerFailure")
        self.assertEqual(os.waitstatus_to_exitcode(done["worker_status"]), 43)
        self.expect_reclaimed(done)

    def cleanup_probe(self):
        if self.probe.poll() is None:
            try:
                signal.pidfd_send_signal(self.probe_fd, signal.SIGKILL)
            except ProcessLookupError:
                pass
        self.probe.wait(timeout=5)
        deadline = time.monotonic() + 5
        force_after = time.monotonic() + 1
        while time.monotonic() < deadline:
            try:
                child, _ = os.waitpid(-1, os.WNOHANG)
            except ChildProcessError:
                return
            if child:
                continue
            if time.monotonic() >= force_after:
                self.kill_adopted_children()
            time.sleep(0.01)
        self.fail("test process tree cleanup timed out")

    @staticmethod
    def kill_adopted_children():
        for pid in children(os.getpid()):
            try:
                os.waitid(os.P_PID, pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
                pidfd = os.pidfd_open(pid)
            except (ChildProcessError, ProcessLookupError):
                continue
            try:
                if parent_of(pid) == os.getpid() and not readable(pidfd):
                    signal.pidfd_send_signal(pidfd, signal.SIGKILL)
            except (FileNotFoundError, ProcessLookupError):
                pass
            finally:
                os.close(pidfd)


if __name__ == "__main__":
    unittest.main()
