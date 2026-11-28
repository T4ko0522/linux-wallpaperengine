"""Opt-in product Xwayland window lifecycle check against a private daemon."""

import ctypes
from ctypes import util
import json
import os
import re
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import tempfile
import time
import unittest


BINARY = os.getenv("WALLPAPERENGINE_WINDOW_TEST_BINARY")
FIXTURES = Path(__file__).resolve().parent / "fixtures"


class XWindowAttributes(ctypes.Structure):
    _fields_ = [
        ("x", ctypes.c_int), ("y", ctypes.c_int),
        ("width", ctypes.c_int), ("height", ctypes.c_int),
        ("border_width", ctypes.c_int), ("depth", ctypes.c_int),
        ("visual", ctypes.c_void_p), ("root", ctypes.c_ulong),
        ("window_class", ctypes.c_int), ("bit_gravity", ctypes.c_int),
        ("win_gravity", ctypes.c_int), ("backing_store", ctypes.c_int),
        ("backing_planes", ctypes.c_ulong), ("backing_pixel", ctypes.c_ulong),
        ("save_under", ctypes.c_int), ("colormap", ctypes.c_ulong),
        ("map_installed", ctypes.c_int), ("map_state", ctypes.c_int),
        ("all_event_masks", ctypes.c_long), ("your_event_mask", ctypes.c_long),
        ("do_not_propagate_mask", ctypes.c_long), ("override_redirect", ctypes.c_int),
        ("screen", ctypes.c_void_p),
    ]


class XImage(ctypes.Structure):
    _fields_ = [
        ("width", ctypes.c_int), ("height", ctypes.c_int), ("xoffset", ctypes.c_int),
        ("format", ctypes.c_int), ("data", ctypes.c_void_p),
        ("byte_order", ctypes.c_int), ("bitmap_unit", ctypes.c_int),
        ("bitmap_bit_order", ctypes.c_int), ("bitmap_pad", ctypes.c_int),
        ("depth", ctypes.c_int), ("bytes_per_line", ctypes.c_int),
        ("bits_per_pixel", ctypes.c_int), ("red_mask", ctypes.c_ulong),
        ("green_mask", ctypes.c_ulong), ("blue_mask", ctypes.c_ulong),
    ]


class XClientMessageData(ctypes.Union):
    _fields_ = [("b", ctypes.c_char * 20), ("s", ctypes.c_short * 10), ("l", ctypes.c_long * 5)]


class XClientMessageEvent(ctypes.Structure):
    _fields_ = [
        ("type", ctypes.c_int), ("serial", ctypes.c_ulong), ("send_event", ctypes.c_int),
        ("display", ctypes.c_void_p), ("window", ctypes.c_ulong), ("message_type", ctypes.c_ulong),
        ("format", ctypes.c_int), ("data", XClientMessageData),
    ]


class XEvent(ctypes.Union):
    _fields_ = [("client", XClientMessageEvent), ("padding", ctypes.c_long * 24)]


class X11:
    """Inspect and send WM_DELETE only to windows owned by this test's daemon."""

    def __init__(self, library):
        self.lib = ctypes.CDLL(library)
        self._bind("XOpenDisplay", ctypes.c_void_p, [ctypes.c_char_p])
        self._bind("XCloseDisplay", ctypes.c_int, [ctypes.c_void_p])
        self._bind("XDefaultRootWindow", ctypes.c_ulong, [ctypes.c_void_p])
        self._bind("XInternAtom", ctypes.c_ulong, [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int])
        self._bind("XQueryTree", ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong,
                   ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_ulong),
                   ctypes.POINTER(ctypes.POINTER(ctypes.c_ulong)), ctypes.POINTER(ctypes.c_uint)])
        self._bind("XGetWindowProperty", ctypes.c_int, [
            ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_long, ctypes.c_long,
            ctypes.c_int, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_int),
            ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_ulong),
            ctypes.POINTER(ctypes.POINTER(ctypes.c_ubyte)),
        ])
        self._bind("XFetchName", ctypes.c_int, [
            ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_void_p),
        ])
        self._bind("XGetWindowAttributes", ctypes.c_int, [
            ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XWindowAttributes),
        ])
        self._bind("XGetImage", ctypes.POINTER(XImage), [
            ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.c_uint,
            ctypes.c_uint, ctypes.c_ulong, ctypes.c_int,
        ])
        self._bind("XGetPixel", ctypes.c_ulong, [ctypes.POINTER(XImage), ctypes.c_int, ctypes.c_int])
        self._bind("XDestroyImage", ctypes.c_int, [ctypes.POINTER(XImage)])
        self._bind("XFree", ctypes.c_int, [ctypes.c_void_p])
        self._bind("XSendEvent", ctypes.c_int, [
            ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long, ctypes.POINTER(XEvent),
        ])
        self._bind("XSync", ctypes.c_int, [ctypes.c_void_p, ctypes.c_int])
        self._error_handler_type = ctypes.CFUNCTYPE(ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p)
        self._error_handler = self._error_handler_type(lambda _display, _error: 0)
        self._bind("XSetErrorHandler", ctypes.c_void_p, [ctypes.c_void_p])
        self.previous_handler = self.lib.XSetErrorHandler(ctypes.cast(self._error_handler, ctypes.c_void_p))
        self.display = self.lib.XOpenDisplay(None)
        if not self.display:
            raise RuntimeError("XOpenDisplay failed")
        self.root = self.lib.XDefaultRootWindow(self.display)
        self.pid_atom = self.atom("_NET_WM_PID")

    def _bind(self, name, restype, argtypes):
        function = getattr(self.lib, name)
        function.restype = restype
        function.argtypes = argtypes

    def close(self):
        self.lib.XCloseDisplay(self.display)
        self.lib.XSetErrorHandler(self.previous_handler)

    def atom(self, name):
        return self.lib.XInternAtom(self.display, name.encode(), False)

    def children(self, window):
        root, parent = ctypes.c_ulong(), ctypes.c_ulong()
        children = ctypes.POINTER(ctypes.c_ulong)()
        count = ctypes.c_uint()
        ok = self.lib.XQueryTree(self.display, window, ctypes.byref(root), ctypes.byref(parent),
                                 ctypes.byref(children), ctypes.byref(count))
        if not ok:
            return []
        try:
            return children[:count.value]
        finally:
            if children:
                self.lib.XFree(children)

    def pid(self, window):
        actual, size = ctypes.c_ulong(), ctypes.c_int()
        count, remaining = ctypes.c_ulong(), ctypes.c_ulong()
        data = ctypes.POINTER(ctypes.c_ubyte)()
        status = self.lib.XGetWindowProperty(
            self.display, window, self.pid_atom, 0, 1, False, 0, ctypes.byref(actual),
            ctypes.byref(size), ctypes.byref(count), ctypes.byref(remaining), ctypes.byref(data),
        )
        try:
            if status == 0 and size.value == 32 and count.value == 1 and data:
                return ctypes.cast(data, ctypes.POINTER(ctypes.c_ulong))[0]
            return None
        finally:
            if data:
                self.lib.XFree(data)

    def name(self, window):
        name = ctypes.c_void_p()
        if not self.lib.XFetchName(self.display, window, ctypes.byref(name)) or not name:
            return ""
        try:
            return ctypes.string_at(name).decode(errors="replace")
        finally:
            self.lib.XFree(name)

    def windows_owned_by(self, pid):
        pending = [self.root]
        owned = []
        while pending:
            window = pending.pop()
            pending.extend(self.children(window))
            if self.pid(window) == pid and self.name(window) == "linux-wallpaperengine":
                owned.append(window)
        return owned

    def attrs(self, window):
        attributes = XWindowAttributes()
        if not self.lib.XGetWindowAttributes(self.display, window, ctypes.byref(attributes)):
            return None
        return attributes

    def pixel(self, window, x, y):
        attrs = self.attrs(window)
        if attrs is None or attrs.map_state != 2 or attrs.width <= x or attrs.height <= y:
            return None
        image = self.lib.XGetImage(self.display, window, x, y, 1, 1, ctypes.c_ulong(-1).value, 2)
        if not image:
            return None
        try:
            value = self.lib.XGetPixel(image, 0, 0)
            def channel(mask):
                if not mask:
                    return 0
                shift = (mask & -mask).bit_length() - 1
                maximum = mask >> shift
                return round(((value & mask) >> shift) * 255 / maximum)
            return tuple(channel(mask) for mask in
                         (image.contents.red_mask, image.contents.green_mask, image.contents.blue_mask))
        finally:
            self.lib.XDestroyImage(image)

    def request_close(self, window, pid):
        if window not in self.windows_owned_by(pid):
            raise AssertionError("refusing to close a window outside the test daemon")
        event = XEvent()
        event.client = XClientMessageEvent(
            type=33, serial=0, send_event=1, display=self.display, window=window,
            message_type=self.atom("WM_PROTOCOLS"), format=32,
            data=XClientMessageData(l=(ctypes.c_long * 5)(self.atom("WM_DELETE_WINDOW"), 0, 0, 0, 0)),
        )
        if not self.lib.XSendEvent(self.display, window, False, 0, ctypes.byref(event)):
            raise RuntimeError("WM_DELETE_WINDOW send failed")
        self.lib.XSync(self.display, False)


def x11_library():
    explicit = os.getenv("WALLPAPERENGINE_WINDOW_TEST_X11_LIBRARY")
    return explicit or util.find_library("X11")


@unittest.skipUnless(BINARY and os.getenv("WAYLAND_DISPLAY") and os.getenv("DISPLAY") and x11_library(),
                     "set WALLPAPERENGINE_WINDOW_TEST_BINARY and X11 library in a Wayland/Xwayland session")
class DaemonWindowTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="lwe-window-", dir="/tmp")))
        self.binary = Path(BINARY).resolve()
        outer = Path(os.environ["WAYLAND_DISPLAY"])
        if not outer.is_absolute():
            outer = Path(os.environ["XDG_RUNTIME_DIR"]) / outer
        self.env = dict(os.environ, XDG_RUNTIME_DIR=str(self.root), WAYLAND_DISPLAY=str(outer),
                        XDG_CONFIG_HOME=str(self.root / "config"), XDG_SESSION_ID="window-test")
        self.env.pop("WAYLAND_SOCKET", None)
        if self._testMethodName == "test_audio_enabled_mixed_playlist_accepts_gains_without_an_audio_stream":
            # Exercise the gain path without requiring the user's audio server in this private runtime.
            self.env["SDL_AUDIODRIVER"] = "dummy"
        if self._testMethodName == "test_hidden_workspace_keeps_fade_clock_and_submission_ack_independent":
            diagnostics = self.root / "diagnostics"
            diagnostics.mkdir()
            self.env["LWE_AV_DIAGNOSTICS_DIR"] = str(diagnostics)
        self.assets = self.root / "assets"
        self.assets.mkdir()
        self.project = self.root / "scene"
        shutil.copytree(FIXTURES / "authored-size", self.project)
        self.log_path = self.root / "daemon.log"
        log = self.enterContext(self.log_path.open("wb"))
        self.daemon = subprocess.Popen([self.binary, "--daemon"], env=self.env, cwd=self.root,
                                       stdout=log, stderr=subprocess.STDOUT)
        self.addCleanup(self.stop_daemon)
        self.control = self.wait_for(lambda: next(self.root.glob("we-*/control.sock"), None))
        self.x11 = X11(x11_library())
        self.addCleanup(self.x11.close)

    def stop_daemon(self):
        if self.daemon.poll() is None:
            self.daemon.terminate()
        try:
            self.daemon.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.daemon.kill()
            self.daemon.wait(timeout=5)
            raise
        self.assertEqual(self.daemon.returncode, 0, self.log_path.read_text(errors="replace"))

    def wait_for(self, probe, seconds=25):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline and self.daemon.poll() is None:
            if result := probe():
                return result
            time.sleep(0.02)
        self.fail(f"timeout or daemon exited: {self.log_path.read_text(errors='replace')}")

    def cli(self, *args):
        result = subprocess.run([self.binary, *args], env=self.env, cwd=self.root,
                                capture_output=True, text=True, timeout=40)
        self.assertEqual(result.returncode, 0, result.stderr + self.log_path.read_text(errors="replace"))
        return json.loads(result.stdout)

    def status(self):
        return self.cli("--status")["result"]["snapshot"]

    def presenter_threads(self):
        threads = Path(f"/proc/{self.daemon.pid}/task")
        names = []
        for thread in threads.iterdir():
            try:
                names.append((thread / "comm").read_text().strip())
            except FileNotFoundError:
                continue
        return names.count("xwayland-window")

    def assert_frame(self, window):
        # The fixture uses a blue background and orange rectangle in its center.
        # Read immediately after the successful CLI reply to verify its first presentation.
        attributes = self.x11.attrs(window)
        self.assertIsNotNone(attributes)
        center = self.x11.pixel(window, attributes.width // 2, attributes.height // 2)
        corner = self.x11.pixel(window, attributes.width // 16, attributes.height // 16)
        self.assertIsNotNone(center, "successful reply preceded a viewable X11 window")
        for actual, expected in zip(center, (224, 80, 32)):
            self.assertAlmostEqual(actual, expected, delta=2,
                                   msg=f"initial center={center}, corner={corner}")
        for actual, expected in zip(corner, (51, 102, 204)):
            self.assertAlmostEqual(actual, expected, delta=2,
                                   msg=f"initial center={center}, corner={corner}")

    def opened(self):
        reply = self.cli("./scene", "--assets-dir", "assets", "--window", "10x20x160x96",
                         "--no-audio-processing", "--silent")
        result = reply["outcome"]["result"]
        self.assertEqual(result["kind"], "session_opened")
        session = result["session_id"]
        windows = self.x11.windows_owned_by(self.daemon.pid)
        self.assertEqual(len(windows), 1, windows)
        window = windows[0]
        attributes = self.x11.attrs(window)
        self.assertGreater(attributes.width, 0)
        self.assertGreater(attributes.height, 0)
        self.assert_frame(window)
        current = self.status()
        self.assertTrue(any(s["session_id"] == session and s["purpose"] == "window"
                            and s["lifecycle"] == "running" for s in current["sessions"]), current)
        self.assertEqual(self.presenter_threads(), 1)
        return session, window

    def close_window(self, session, window, *, remaining=0):
        self.x11.request_close(window, self.daemon.pid)
        self.wait_for(lambda: window not in self.x11.windows_owned_by(self.daemon.pid))
        self.wait_for(lambda: all(s["session_id"] != session for s in self.status()["sessions"]))
        self.wait_for(lambda: self.presenter_threads() == remaining)

    def test_cli_window_first_frame_close_and_reopen(self):
        before = self.status()
        session, window = self.opened()
        self.close_window(session, window)
        session2, window2 = self.opened()
        self.assertNotEqual(session, session2)
        self.close_window(session2, window2)
        after = self.status()
        self.assertEqual(before["config_generation"], after["config_generation"])
        self.assertEqual(before["outputs"], after["outputs"])
        self.assertEqual(before["sessions"], after["sessions"])

    def playlist_projects(self, colors=("1.0,0.0,0.0", "0.0,1.0,0.0")):
        app = self.root / "home/.local/share/Steam/steamapps/common/wallpaper_engine"
        app.mkdir(parents=True)
        self.env["HOME"] = str(self.root / "home")
        projects = []
        for index, color in enumerate(colors):
            project = self.root / f"playlist-{index}"
            shutil.copytree(self.project, project)
            (project / "shaders/rectangle.frag").write_text(
                f"void main() {{ gl_FragColor = vec4({color},1.0); }}\n")
            projects.append(project)
        return app, projects

    def open_playlist(self, app, projects, *, delay=2, silent=True):
        (app / "config.json").write_text(json.dumps({"steamuser": {"general": {"playlists": [{
            "name": "window-test", "items": list(map(str, projects)),
            "settings": {"delay": delay, "timeunit": "seconds"},
        }]}}}))
        before = set(self.x11.windows_owned_by(self.daemon.pid))
        reply = self.cli("--playlist", "window-test", "--window", "0x0x160x96",
                         "--assets-dir", "assets", "--no-audio-processing", *(["--silent"] if silent else []))
        result = reply["outcome"]["result"]
        self.assertEqual(result["kind"], "session_opened")
        windows = list(set(self.x11.windows_owned_by(self.daemon.pid)) - before)
        self.assertEqual(len(windows), 1, windows)
        window = windows[0]
        return result["session_id"], window

    def window_center(self, window):
        attrs = self.x11.attrs(window)
        return self.x11.pixel(window, attrs.width // 2, attrs.height // 2) if attrs else None

    def test_playlist_changes_and_wraps_in_the_same_window_after_cli_exit(self):
        app, projects = self.playlist_projects()
        before = self.status()
        session, window = self.open_playlist(app, projects)
        self.assertEqual(self.window_center(window), (255, 0, 0))
        self.wait_for(lambda: self.window_center(window) == (0, 255, 0))
        self.wait_for(lambda: self.window_center(window) == (255, 0, 0))
        self.assertEqual(self.x11.windows_owned_by(self.daemon.pid), [window])
        self.assertEqual(self.presenter_threads(), 1)
        after = self.status()
        self.assertEqual(after["config_generation"], before["config_generation"])
        self.assertEqual(after["outputs"], before["outputs"])
        self.close_window(session, window)

    @unittest.skipUnless(shutil.which("niri") and os.getenv("NIRI_SOCKET"), "requires the niri workspace control socket")
    def test_hidden_workspace_keeps_fade_clock_and_submission_ack_independent(self):
        app, projects = self.playlist_projects()
        session, window = self.open_playlist(app, projects, delay=2)
        self.x11._bind("XStoreName", ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p])
        title = f"lwe-hidden-clock-{self.daemon.pid}-{window}"
        self.x11.lib.XStoreName(self.x11.display, window, title.encode())
        self.x11.lib.XSync(self.x11.display, False)
        def windows():
            return json.loads(subprocess.check_output(["niri", "msg", "-j", "windows"], text=True))
        own = self.wait_for(lambda: next((w for w in windows() if w.get("title") == title), None))
        def move(workspace):
            subprocess.run(["niri", "msg", "action", "move-window-to-workspace", str(workspace["idx"]),
                            "--window-id", str(own["id"]), "--focus", "false"], check=True, capture_output=True, timeout=5)
        workspaces = json.loads(subprocess.check_output(["niri", "msg", "-j", "workspaces"], text=True))
        origin = next(w for w in workspaces if w["id"] == own["workspace_id"])
        hidden = next(w for w in workspaces if w["output"] == origin["output"] and not w["is_active"])
        move(hidden)
        try:
            time.sleep(4)
        finally:
            current = json.loads(subprocess.check_output(["niri", "msg", "-j", "workspaces"], text=True))
            move(next(w for w in current if w["id"] == origin["id"]))
            self.x11.lib.XStoreName(self.x11.display, window, b"linux-wallpaperengine")
            self.x11.lib.XSync(self.x11.display, False)
        self.close_window(session, window)
        self.stop_daemon()  # Flush and join the opt-in diagnostic writers.
        root = self.root / "diagnostics"
        rows = [json.loads(line) for line in (root / "window.jsonl").read_text().splitlines()]
        mixes = [json.loads(line) for line in (root / "render.jsonl").read_text().splitlines()]
        for data in (rows, mixes):
            self.assertEqual(data[-1]["event"], "end")
            self.assertEqual(data[-1]["dropped"], 0)
        fades = [row for row in rows if row["event"] == "fade_started"]
        self.assertGreaterEqual(len(fades), 2, "the hidden candidate did not prepare/start on time")
        fade = fades[1]
        key = f"SessionId({fade['data']['session']})"
        complete = next(row for row in mixes if row["event"] == "render_mix"
                        and row["mono_ns"] >= fade["mono_ns"] and row["data"]["session"] == key
                        and row["data"]["opacity"] == 1)
        self.assertLessEqual(complete["mono_ns"] - fade["mono_ns"], 316_666_667,
                             "the fade clock waited for the hidden window's swap")
        last_ack = None
        for row in rows:
            if row["event"] == "frame_ack":
                last_ack = row["data"]["state"]
            elif row["event"] == "backend_event" and row["data"]["event"].startswith("Presented"):
                identity = int(re.search(r"SessionId\((\d+)\)", row["data"]["event"])[1])
                self.assertIsNotNone(last_ack)
                self.assertTrue(any(frame["session"] == identity and frame["final_requested"] for frame in last_ack),
                                "an intermediate frame completed a newer endpoint")

    def test_failed_playlist_item_keeps_the_old_frame_and_continues_to_the_next_item(self):
        app, projects = self.playlist_projects(("1.0,0.0,0.0", "0.0,0.0,1.0", "0.0,1.0,0.0"))
        (projects[1] / "scene.json").write_text("{")
        session, window = self.open_playlist(app, projects, delay=1)
        self.assertEqual(self.window_center(window), (255, 0, 0))
        colors = []

        def next_item():
            pixel = self.window_center(window)
            colors.append(pixel)
            return pixel == (0, 255, 0)

        self.wait_for(next_item)
        self.assertNotIn((0, 0, 0), colors)
        self.assertNotIn((0, 0, 255), colors)
        self.assertIn("window playlist item failed", self.log_path.read_text(errors="replace"))
        self.assertEqual(self.x11.windows_owned_by(self.daemon.pid), [window])
        self.close_window(session, window)

    def keep_test_window_visible(self, window):
        # niri may scroll an unfocused tiled window out of view. A pixel-based
        # fade test needs an onscreen drawable; hidden progression has its own test.
        if not (shutil.which("niri") and os.getenv("NIRI_SOCKET")):
            return
        self.x11._bind("XStoreName", ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p])
        title = f"lwe-visible-test-{self.daemon.pid}-{window}"
        self.x11.lib.XStoreName(self.x11.display, window, title.encode())
        self.x11.lib.XSync(self.x11.display, False)
        try:
            def own_window():
                windows = json.loads(subprocess.check_output(["niri", "msg", "-j", "windows"], text=True))
                return next((w for w in windows if w.get("title") == title), None)
            own = self.wait_for(own_window)
            for action in [["move-window-to-floating"], ["set-window-width", "320"], ["set-window-height", "192"]]:
                subprocess.run(["niri", "msg", "action", *action, "--id", str(own["id"])], check=True, capture_output=True, timeout=5)
        finally:
            self.x11.lib.XStoreName(self.x11.display, window, b"linux-wallpaperengine")
            self.x11.lib.XSync(self.x11.display, False)

    def test_closing_a_playlist_during_a_fade_reclaims_both_contents_and_allows_reopen(self):
        app, projects = self.playlist_projects()
        session, window = self.open_playlist(app, projects, delay=1)
        self.keep_test_window_visible(window)

        def fading():
            pixel = self.window_center(window)
            return pixel and 20 < pixel[0] < 235 and 20 < pixel[1] < 235

        self.wait_for(fading)
        self.close_window(session, window)
        session, window = self.opened()
        self.close_window(session, window)

    def test_closing_one_playlist_leaves_the_other_window_advancing(self):
        app, projects = self.playlist_projects()
        first, first_window = self.open_playlist(app, projects, delay=1)
        second, second_window = self.open_playlist(app, projects, delay=1)
        self.assertNotEqual(first, second)
        self.assertNotEqual(first_window, second_window)
        self.assertEqual(self.presenter_threads(), 2)
        self.close_window(first, first_window, remaining=1)
        self.wait_for(lambda: self.window_center(second_window) == (0, 255, 0))
        self.wait_for(lambda: self.window_center(second_window) == (255, 0, 0))
        self.close_window(second, second_window)

    def test_invalid_playlist_does_not_open_or_persist_a_window(self):
        app, _ = self.playlist_projects()
        (app / "config.json").write_text("{")
        before = self.status()
        result = subprocess.run([
            self.binary, "--playlist", "window-test", "--assets-dir", "assets",
            "--window", "0x0x160x96", "--no-audio-processing", "--silent",
        ], env=self.env, cwd=self.root, capture_output=True, text=True, timeout=15)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.x11.windows_owned_by(self.daemon.pid), [])
        self.assertEqual(self.presenter_threads(), 0)
        self.assertEqual(self.status(), before)
        session, window = self.opened()
        self.close_window(session, window)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA") and shutil.which("ffmpeg"),
                         "enable patched mpv, CEF and ffmpeg")
    def test_scene_video_web_playlist_preserves_window_and_closes_its_children(self):
        self.check_mixed_playlist(silent=True)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA") and shutil.which("ffmpeg"),
                         "enable patched mpv, CEF and ffmpeg")
    def test_audio_enabled_mixed_playlist_accepts_gains_without_an_audio_stream(self):
        self.check_mixed_playlist(silent=False)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA") and shutil.which("ffmpeg"),
                         "enable patched mpv and ffmpeg")
    def test_prefetched_video_starts_at_its_first_frame_after_the_playlist_dwell(self):
        app, projects = self.playlist_projects()
        (projects[1] / "project.json").write_text('{"title":"Prefetched video","type":"video","file":"clip.mkv"}')
        # The candidate prepares during a 4s dwell. Premature playback would
        # already reach the blue section before its first visible frame.
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=lime:s=160x96:r=30:d=2",
            "-f", "lavfi", "-i", "color=blue:s=160x96:r=30:d=6",
            "-filter_complex", "[0:v][1:v]concat=n=2:v=1:a=0[out]", "-map", "[out]",
            "-c:v", "ffv1", projects[1] / "clip.mkv",
        ], check=True, timeout=10)
        session, window = self.open_playlist(app, projects, delay=4)
        first = self.wait_for(lambda: (p if (p := self.window_center(window)) and p[0] < 220 else None))
        self.assertGreater(first[1], first[2], first)
        self.wait_for(lambda: (p := self.window_center(window)) and p[1] > 245 and p[2] < 10)
        self.wait_for(lambda: (p := self.window_center(window)) and p[2] > 245 and p[1] < 10)
        self.close_window(session, window)

    def check_mixed_playlist(self, *, silent):
        app, projects = self.playlist_projects(("1.0,0.0,0.0", "0.0,1.0,0.0", "0.0,0.0,1.0"))
        (projects[1] / "project.json").write_text('{"title":"Video","type":"video","file":"clip.mp4"}')
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=lime:s=160x96:r=30:d=3",
            "-c:v", "mpeg4", projects[1] / "clip.mp4",
        ], check=True, timeout=10)
        (projects[2] / "project.json").write_text('{"title":"Web","type":"web","file":"index.html"}')
        (projects[2] / "index.html").write_text('<style>html{background:blue}</style>')
        session, window = self.open_playlist(app, projects, silent=silent)
        self.assertEqual(self.window_center(window), (255, 0, 0))
        for expected in ((0, 255, 0), (0, 0, 255), (255, 0, 0)):
            def matches():
                pixel = self.window_center(window)
                return pixel and all(abs(a - b) <= 4 for a, b in zip(pixel, expected))
            self.wait_for(matches)
            self.assertEqual(self.x11.windows_owned_by(self.daemon.pid), [window])
            self.assertEqual(self.presenter_threads(), 1)
        self.close_window(session, window)
        children = Path(f"/proc/{self.daemon.pid}/task/{self.daemon.pid}/children")
        self.wait_for(lambda: not children.read_text().strip())

    @unittest.skipUnless(shutil.which("ffmpeg"), "ffmpeg is required to inspect the saved capture")
    def test_capture_preserves_an_active_xwayland_window(self):
        session, window = self.opened()
        before = self.status()
        reply = self.cli("./scene", "--assets-dir", "assets", "--window", "0x0x160x96",
                         "--no-audio-processing", "--screenshot", "150",
                         "--screenshot-output", "window-coexist.png")
        self.assertEqual(reply["outcome"]["result"], {
            "kind": "screenshot_saved", "path": str(self.root / "window-coexist.png"),
        })
        raw = subprocess.check_output([
            "ffmpeg", "-v", "error", "-i", self.root / "window-coexist.png", "-frames:v", "1",
            "-threads", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-",
        ], timeout=10)
        self.assertEqual(len(raw), 160 * 96 * 3)
        offset = (48 * 160 + 80) * 3
        self.assertEqual(tuple(raw[offset:offset + 3]), (224, 80, 32))
        self.assertEqual(self.status(), before)
        self.assert_frame(window)
        self.assertEqual(self.presenter_threads(), 1)
        self.close_window(session, window)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA") and shutil.which("ffmpeg"),
                         "enable patched mpv and ffmpeg")
    def test_video_window_keeps_top_and_bottom_in_source_order(self):
        project = self.root / "video"
        project.mkdir()
        (project / "project.json").write_text('{"title":"Video orientation fixture","type":"video","file":"clip.mp4"}')
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=red:s=160x96:r=30:d=2",
            "-vf", "drawbox=x=0:y=48:w=160:h=48:color=blue:t=fill",
            "-c:v", "mpeg4", project / "clip.mp4",
        ], check=True, timeout=10)
        reply = self.cli("./video", "--assets-dir", "assets", "--window", "0x0x96x160",
                         "--scaling", "fill", "--no-audio-processing", "--silent")
        result = reply["outcome"]["result"]
        self.assertEqual(result["kind"], "session_opened")
        windows = self.x11.windows_owned_by(self.daemon.pid)
        self.assertEqual(len(windows), 1, windows)
        window = windows[0]
        attributes = self.x11.attrs(window)
        self.assertIsNotNone(attributes)
        top = self.x11.pixel(window, attributes.width // 2, attributes.height // 4)
        bottom = self.x11.pixel(window, attributes.width // 2, attributes.height * 3 // 4)
        self.assertIsNotNone(top)
        self.assertIsNotNone(bottom)
        self.assertGreater(top[0], 240, f"video top: {top}")
        self.assertLess(top[2], 16, f"video top: {top}")
        self.assertGreater(bottom[2], 240, f"video bottom: {bottom}")
        self.assertLess(bottom[0], 16, f"video bottom: {bottom}")
        self.close_window(result["session_id"], window)

    def disconnected_window(self, source):
        def request(peer, response, identity, operation, scope=None):
            body = json.dumps({"version": 1, "message": {
                "type": "request", "id": identity, "scope": scope, "operation": operation,
            }}).encode()
            peer.sendall(struct.pack("!I", len(body)) + body)
            header = response.read(4)
            size, = struct.unpack("!I", header)
            return json.loads(response.read(size))["message"]

        with socket.socket(socket.AF_UNIX) as peer:
            peer.settimeout(5)
            peer.connect(str(self.control))
            with peer.makefile("rb") as response:
                scope = request(peer, response, "scope", {"op": "acquire_client"})["result"]["lease"]["scope"]
                accepted = request(peer, response, "disconnect", {
                    "op": "window",
                    "wallpaper": {"source": source,
                                  "properties": [], "assets_override": str(self.assets),
                                  "playback": {"audio_enabled": False, "audio_processing": False}},
                    "geometry": {"position": {"x": 10, "y": 20},
                                 "size": {"width": 160, "height": 96}},
                }, scope)
                self.assertEqual(accepted["type"], "accepted", accepted)

        def completed():
            with socket.socket(socket.AF_UNIX) as peer:
                peer.settimeout(5)
                peer.connect(str(self.control))
                with peer.makefile("rb") as response:
                    reply = request(peer, response, "result", {"op": "result", "target": accepted["key"]})
            result = reply["result"]["result"]
            return result if result["state"] == "terminal" else None

        result = self.wait_for(completed)
        self.assertEqual(result["outcome"]["status"], "success")
        session = result["outcome"]["result"]["session_id"]
        windows = self.wait_for(lambda: self.x11.windows_owned_by(self.daemon.pid))
        self.assertEqual(len(windows), 1)
        return session, windows[0]

    def test_accepted_window_survives_client_disconnect(self):
        session, window = self.disconnected_window({"kind": "path", "path": str(self.project)})
        self.assert_frame(window)
        self.close_window(session, window)

    def test_accepted_playlist_survives_disconnect_and_keeps_advancing(self):
        app, projects = self.playlist_projects()
        (app / "config.json").write_text(json.dumps({"steamuser": {"general": {"playlists": [{
            "name": "window-test", "items": list(map(str, projects)),
            "settings": {"delay": 1, "timeunit": "seconds"},
        }]}}}))
        before = self.status()
        session, window = self.disconnected_window({
            "kind": "playlist", "name": "window-test", "catalog_path": str(app / "config.json"),
        })
        self.assertEqual(self.window_center(window), (255, 0, 0))
        self.wait_for(lambda: self.window_center(window) == (0, 255, 0))
        after = self.status()
        self.assertEqual(after["config_generation"], before["config_generation"])
        self.assertEqual(after["outputs"], before["outputs"])
        self.close_window(session, window)
