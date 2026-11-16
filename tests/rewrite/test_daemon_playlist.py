"""Opt-in timer playlist checks in an isolated nested niri and daemon."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest


BINARY = os.getenv("WALLPAPERENGINE_PLAYLIST_TEST_BINARY")
FIXTURE = Path(__file__).resolve().parent / "fixtures/authored-size"


@unittest.skipUnless(BINARY and os.getenv("WAYLAND_DISPLAY") and shutil.which("niri")
                     and shutil.which("ffmpeg"), "set WALLPAPERENGINE_PLAYLIST_TEST_BINARY in Wayland")
class DaemonPlaylistTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="lwe-playlist-", dir="/tmp")))
        self.binary = Path(BINARY).resolve()
        outer = Path(os.environ["WAYLAND_DISPLAY"])
        if not outer.is_absolute():
            outer = Path(os.environ["XDG_RUNTIME_DIR"]) / outer
        self.env = dict(os.environ, XDG_RUNTIME_DIR=str(self.root), WAYLAND_DISPLAY=str(outer),
                        XDG_CONFIG_HOME=str(self.root / "config"), XDG_CACHE_HOME=str(self.root / "cache"),
                        XDG_SESSION_ID="playlist-test", HOME=str(self.root / "home"))
        for key in ("DISPLAY", "NIRI_SOCKET", "WAYLAND_SOCKET"):
            self.env.pop(key, None)
        app = self.root / "home/.local/share/Steam/steamapps/common/wallpaper_engine"
        app.mkdir(parents=True)
        self.catalog = app / "config.json"
        self.projects = []
        for index, color in enumerate(("1.0,0.0,0.0", "0.0,1.0,0.0")):
            project = self.root / f"scene-{index}"
            shutil.copytree(FIXTURE, project)
            (project / "shaders/rectangle.frag").write_text(
                f"void main() {{ gl_FragColor = vec4({color},1.0); }}\n")
            self.projects.append(project)
        config = self.root / "niri.kdl"
        config.write_text("hotkey-overlay { skip-at-startup; }\nanimations { off; }\n")
        self.compositor = self.start("niri", ["niri", "-c", str(config)])
        display = self.wait_for(lambda: next((p for p in self.root.glob("wayland-*") if p.is_socket()), None))
        self.env["WAYLAND_DISPLAY"] = str(display)
        self.env["NIRI_SOCKET"] = str(self.wait_for(lambda: next(self.root.glob("niri.*.sock"), None)))
        self.daemon = self.start("daemon", [str(self.binary), "--daemon"])
        self.wait_for(lambda: next(self.root.glob("we-*/control.sock"), None))
        self.images = 0

    def start(self, name, args):
        log = self.enterContext((self.root / f"{name}.log").open("wb"))
        process = subprocess.Popen(args, env=self.env, stdout=log, stderr=subprocess.STDOUT)

        def stop():
            if process.poll() is None:
                process.terminate()
            try:
                process.wait(timeout=12)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
                self.fail(f"{name} required SIGKILL")
            if name == "daemon":
                self.assertEqual(process.returncode, 0, self.logs())

        self.addCleanup(stop)
        return process

    def logs(self):
        return {p.name: p.read_text(errors="replace") for p in self.root.glob("*.log")}

    def wait_for(self, probe, seconds=15):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            result = probe()
            if result:
                return result
            time.sleep(0.03)
        self.fail(self.logs())

    def cli(self, *args):
        result = subprocess.run([self.binary, *map(str, args)], env=self.env,
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr + str(self.logs()))
        return json.loads(result.stdout)

    def pixel(self):
        path = self.root / f"screen-{self.images}.png"
        self.images += 1
        subprocess.run(["niri", "msg", "action", "screenshot-screen", "--show-pointer", "false",
                        "--path", str(path)], env=self.env, check=True, capture_output=True, timeout=10)
        self.wait_for(lambda: path.exists())
        raw = subprocess.check_output([
            "ffmpeg", "-v", "error", "-i", path, "-vf", "crop=1:1:iw/2:ih/2,format=rgb24",
            "-frames:v", "1", "-threads", "1", "-f", "rawvideo", "-",
        ], timeout=10)
        return tuple(raw)

    def check_timer(self, unit, delay, *, tolerance=0):
        def color_matches(expected):
            actual = self.pixel()
            return len(actual) == 3 and all(abs(a - b) <= tolerance for a, b in zip(actual, expected))

        self.catalog.write_text(json.dumps({"steamuser": {"general": {"playlists": [{
            "name": "test", "items": list(map(str, self.projects)),
            "settings": {"delay": delay, "timeunit": unit},
        }]}}}))
        reply = self.cli("--screen-root", "winit", "--playlist", "test", "--assets-dir", self.projects[0],
                         "--scaling", "stretch", "--layer", "background", "--no-fullscreen-pause",
                         "--noautomute", "--disable-mouse", "--no-audio-processing", "--silent")
        self.assertEqual(reply["outcome"]["status"], "success")
        start = time.monotonic()
        before = self.cli("--status")["result"]["snapshot"]
        source = before["outputs"][0]["saved"]["wallpaper"]["source"]
        self.assertEqual(source["kind"], "playlist")
        self.assertEqual(source["name"], "test")
        self.assertTrue(color_matches((255, 0, 0)))
        interval = delay * (60 if unit == "minutes" else 1)
        # Do not wait on or retain the CLI connection; the daemon owns the timer.
        while time.monotonic() - start < interval - 0.5:
            self.assertTrue(color_matches((255, 0, 0)))
            time.sleep(min(1, max(0, interval - 0.5 - (time.monotonic() - start))))
        self.wait_for(lambda: color_matches((0, 255, 0)), seconds=15)
        elapsed = time.monotonic() - start
        self.assertGreaterEqual(elapsed, interval - 0.5)
        after = self.cli("--status")["result"]["snapshot"]
        self.assertEqual(after["config_generation"], before["config_generation"])
        self.assertEqual(after["outputs"][0]["saved"], before["outputs"][0]["saved"])
        print(f"{unit}: red to green in {elapsed:.3f}s; saved playlist/generation unchanged", flush=True)
        if unit == "seconds":
            self.wait_for(lambda: color_matches((255, 0, 0)), seconds=15)
            wrapped = self.cli("--status")["result"]["snapshot"]
            self.assertEqual(wrapped["config_generation"], before["config_generation"])
            self.assertEqual(wrapped["outputs"][0]["saved"], before["outputs"][0]["saved"])

    def test_seconds_timer_changes_pixels_after_the_cli_exits(self):
        self.check_timer("seconds", 2)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA"), "enable CEF host")
    def test_web_playlist_changes_and_wraps_after_the_cli_exits(self):
        for project, color in zip(self.projects, ("red", "lime")):
            (project / "project.json").write_text(json.dumps({
                "type": "web", "title": color, "file": "index.html",
            }))
            (project / "index.html").write_text(f"<style>html{{background:{color}}}</style>")
        self.check_timer("seconds", 2)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA"), "enable patched mpv")
    def test_video_playlist_changes_and_wraps_after_the_cli_exits(self):
        for project, color in zip(self.projects, ("red", "lime")):
            (project / "project.json").write_text(json.dumps({
                "type": "video", "title": color, "file": "clip.mp4",
            }))
            subprocess.run([
                "ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"color={color}:s=160x96:r=30:d=3",
                "-c:v", "mpeg4", project / "clip.mp4",
            ], check=True, timeout=10)
        # Video's YUV/RGB conversion can differ by a few channel values.
        self.check_timer("seconds", 2, tolerance=4)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_PLAYLIST_TEST_MINUTES"), "enable the real one-minute timer check")
    def test_minutes_timer_changes_pixels_after_one_minute(self):
        self.check_timer("minutes", 1)
