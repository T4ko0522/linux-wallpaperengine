"""Exercise the native clone3 launcher without constructing a Rust session."""

import ctypes
import fcntl
import os
from pathlib import Path
import select
import signal
import socket
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[2]


def build_spawn(build):
    library = build / "web-spawn.so"
    subprocess.run(
        [os.environ.get("CC", "cc"), "-std=c11", "-Wall", "-Wextra", "-Werror",
         "-shared", "-fPIC", str(ROOT / "crates/media/src/web/spawn.c"),
         "-o", str(library)],
        check=True,
    )
    spawn = ctypes.CDLL(str(library), use_errno=True).lwe_web_spawn
    strings = ctypes.POINTER(ctypes.c_char_p)
    spawn.argtypes = [ctypes.c_char_p, strings, strings, *([ctypes.c_int] * 6),
                      ctypes.POINTER(ctypes.c_int)]
    spawn.restype = ctypes.c_int
    return spawn


class Process:
    def __init__(self, spawn, host, memory, control, supervision):
        host = os.fsencode(host)
        argv = (ctypes.c_char_p * 3)(host, b"--namespace-init", None)
        env = [key + b"=" + value for key, value in os.environb.items()]
        envp = (ctypes.c_char_p * (len(env) + 1))(*env, None)
        parent, child = socket.socketpair()
        self.gate = parent
        self.pid = None
        self.pidfd = None
        self.stderr = tempfile.TemporaryFile()
        self.returncode = None
        sources = []
        try:
            parent_pidfd = os.pidfd_open(os.getpid())
            try:
                for fd in (control.fileno(), supervision.fileno(), memory,
                           parent_pidfd):
                    sources.append(fcntl.fcntl(fd, fcntl.F_DUPFD_CLOEXEC, 10))
                stderr = os.dup(2)
                try:
                    os.dup2(self.stderr.fileno(), 2)
                    pidfd = ctypes.c_int(-1)
                    pid = spawn(host, argv, envp, *sources, child.fileno(), parent.fileno(),
                                ctypes.byref(pidfd))
                    if pid < 0:
                        error = ctypes.get_errno()
                        raise OSError(error, os.strerror(error))
                    self.pid = pid
                    self.pidfd = pidfd.value
                finally:
                    os.dup2(stderr, 2)
                    os.close(stderr)
            finally:
                os.close(parent_pidfd)
            maps = Path(f"/proc/{self.pid}")
            (maps / "setgroups").write_text("deny\n")
            (maps / "uid_map").write_text(f"{os.getuid()} {os.getuid()} 1\n")
            (maps / "gid_map").write_text(f"{os.getgid()} {os.getgid()} 1\n")
        except BaseException:
            self.close()
            raise
        finally:
            child.close()
            for fd in sources:
                os.close(fd)

    def acknowledge(self, message=b"A"):
        self.gate.sendall(message)
        self.gate.close()

    def wait(self, timeout=5):
        if self.returncode is None:
            if not select.select([self.pidfd], [], [], timeout)[0]:
                raise subprocess.TimeoutExpired(str(self.pid), timeout)
            _, status = os.waitpid(self.pid, 0)
            self.returncode = os.waitstatus_to_exitcode(status)
        return self.returncode

    def diagnostics(self):
        self.stderr.seek(0)
        return self.stderr.read()

    def close(self):
        self.gate.close()
        try:
            if self.pid is not None and self.returncode is None:
                try:
                    self.wait()
                except subprocess.TimeoutExpired:
                    signal.pidfd_send_signal(self.pidfd, signal.SIGKILL)
                    self.wait()
        finally:
            if self.pidfd is not None:
                os.close(self.pidfd)
            self.stderr.close()


def pid_of(pidfd):
    for line in Path(f"/proc/self/fdinfo/{pidfd}").read_text().splitlines():
        if line.startswith("Pid:"):
            return int(line.split()[1])
    raise AssertionError("missing pidfd identity")


def children_of(pid):
    return [int(child) for child in Path(f"/proc/{pid}/task/{pid}/children").read_text().split()]


def by_inner_pid(parent_pid, inner_pid):
    for pid in children_of(parent_pid):
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("NSpid:") and int(line.split()[-1]) == inner_pid:
                return pid
    raise AssertionError(f"inner PID {inner_pid} is not owned by parent {parent_pid}")
