import json
import os
import shutil
import socket
import struct
import subprocess
import tempfile
import time
import unittest
from itertools import pairwise
from pathlib import Path

BINARY = os.getenv("WALLPAPERENGINE_CAPTURE_TEST_BINARY")
FIXTURES = Path(__file__).resolve().parent / "fixtures"


@unittest.skipUnless(BINARY and shutil.which("ffmpeg") and os.getenv("WAYLAND_DISPLAY"),
                     "set WALLPAPERENGINE_CAPTURE_TEST_BINARY in a Wayland session")
class DaemonCaptureTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="lwe-shot-", dir="/tmp")))
        self.binary = Path(BINARY).resolve()
        outer = Path(os.environ["WAYLAND_DISPLAY"])
        if not outer.is_absolute():
            outer = Path(os.environ["XDG_RUNTIME_DIR"]) / outer
        self.env = dict(os.environ, XDG_RUNTIME_DIR=str(self.root), WAYLAND_DISPLAY=str(outer),
                        XDG_CONFIG_HOME=str(self.root / "config"), XDG_STATE_HOME=str(self.root / "state"),
                        XDG_SESSION_ID="capture-test")
        self.env.pop("WAYLAND_SOCKET", None)
        self.presentation_trace = self.root / "presentation.jsonl"
        if os.getenv("WALLPAPERENGINE_CAPTURE_TEST_OUTPUTS"):
            self.env["LWE_PRESENTATION_TRACE"] = str(self.presentation_trace)
        self.assets = self.root / "assets"
        self.assets.mkdir()
        self.log_path = self.root / "daemon.log"
        log = self.enterContext(self.log_path.open("wb"))
        self.daemon = subprocess.Popen([self.binary, "--daemon"], env=self.env, cwd=self.root,
                                       stdout=log, stderr=subprocess.STDOUT)
        self.addCleanup(self.stop_daemon)
        self.control = self.wait_for(lambda: next(self.root.glob("we-*/control.sock"), None))

    def stop_daemon(self):
        if self.daemon.poll() is None:
            self.daemon.terminate()
        try:
            self.daemon.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.daemon.kill()
            self.daemon.wait(timeout=5)
            raise
        self.assertEqual(self.daemon.returncode, 0, self.log_path.read_text(errors="replace"))

    def wait_for(self, probe, seconds=10):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline and self.daemon.poll() is None:
            if result := probe():
                return result
            time.sleep(0.02)
        self.fail(self.log_path.read_text(errors="replace"))

    def cli(self, *args, succeed=True):
        result = subprocess.run([self.binary, *args], env=self.env, cwd=self.root,
                                capture_output=True, text=True, timeout=25, check=False)
        if succeed:
            self.assertEqual(result.returncode, 0, result.stderr + self.log_path.read_text(errors="replace"))
            return json.loads(result.stdout)
        self.assertNotEqual(result.returncode, 0)
        return result.stderr

    def capture(self, project, delay, name, succeed=True):
        return self.cli(project, "--assets-dir", "assets", "--no-audio-processing",
                        "--window", "0x0x160x96", "--screenshot", str(delay),
                        "--screenshot-output", name, succeed=succeed)

    def pixel(self, path, x=80, y=48):
        raw = subprocess.check_output([
            "ffmpeg", "-v", "error", "-i", self.root / path, "-frames:v", "1",
            "-threads", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-",
        ], timeout=10)
        self.assertEqual(len(raw), 160 * 96 * 3)
        offset = (y * 160 + x) * 3
        return tuple(raw[offset:offset + 3])

    def status(self):
        return self.cli("--status")["result"]["snapshot"]

    def mutate(self, operation):
        def exchange(peer, response, identity, operation, scope=None):
            body = json.dumps({"version": 1, "message": {
                "type": "request", "id": identity, "scope": scope, "operation": operation,
            }}).encode()
            peer.sendall(struct.pack("!I", len(body)) + body)
            size, = struct.unpack("!I", response.read(4))
            return json.loads(response.read(size))["message"]

        with socket.socket(socket.AF_UNIX) as peer:
            peer.settimeout(25)
            peer.connect(str(self.control))
            with peer.makefile("rb") as response:
                scope = exchange(peer, response, "lease", {"op": "acquire_client"})["result"]["lease"]["scope"]
                accepted = exchange(peer, response, "mutation", operation, scope)
                self.assertEqual(accepted["type"], "accepted", accepted)
                size, = struct.unpack("!I", response.read(4))
                completed = json.loads(response.read(size))["message"]
                self.assertEqual(completed["type"], "completed", completed)
                self.assertEqual(completed["key"], accepted["key"])
                self.assertEqual(completed["outcome"]["status"], "success", completed)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_OUTPUTS"),
                         "set comma-separated output names for a temporary background playback check")
    def test_capture_preserves_independent_and_span_playback(self):
        outputs = os.environ["WALLPAPERENGINE_CAPTURE_TEST_OUTPUTS"].split(",")
        self.assertGreaterEqual(len(outputs), 2)
        self.assertEqual(len(outputs), len(set(outputs)))
        shutil.copytree(FIXTURES / "authored-size", self.root / "scene")
        options = ["--assets-dir", "assets", "--scaling", "stretch", "--layer", "background",
                   "--no-fullscreen-pause", "--noautomute", "--disable-mouse",
                   "--no-audio-processing", "--silent"]
        for mode in ("independent", "span"):
            with self.subTest(mode=mode):
                selections = ([["--screen-root", output, "./scene"] for output in outputs]
                              if mode == "independent" else
                              [["--screen-span", ",".join(outputs), "./scene"]])
                for selection in selections:
                    self.cli(*options, *selection)
                before = self.status()
                self.assertEqual(len(before["outputs"]), len(outputs))
                self.assertTrue(all(output["connected"] and output["displayed"]
                                    for output in before["outputs"]))
                for delay, name in ((0, f"{mode}-first.png"), (150, f"{mode}-later.bmp")):
                    self.capture("./scene", delay, name)
                    self.assertEqual(self.pixel(name), (224, 80, 32))
                    self.assertEqual(self.status(), before)
                groups = [[output] for output in outputs] if mode == "independent" else [outputs]
                for group in groups:
                    self.mutate({"op": "stop", "targets": {"kind": "outputs", "outputs": group}})

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_OUTPUTS"),
                         "set comma-separated output names on a dedicated Wayland session")
    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA"), "enable patched mpv")
    def test_span_video_submits_only_new_frames_on_each_output(self):
        self.assert_span_video_cadence(source_fps=8, wallpaper_fps=60)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_OUTPUTS"),
                         "set comma-separated output names on a dedicated Wayland session")
    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA"), "enable patched mpv")
    def test_span_video_resumes_at_each_outputs_wallpaper_deadline(self):
        self.assert_span_video_cadence(source_fps=30, wallpaper_fps=5)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_VRAM")
                         and os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA") and shutil.which("grim")
                         and {"HEADLESS-1", "HEADLESS-2"}.issubset(
                             os.getenv("WALLPAPERENGINE_CAPTURE_TEST_OUTPUTS", "").split(",")),
                         "requires isolated headless outputs, GL_NVX_gpu_memory_info and patched mpv")
    def test_low_vram_keeps_the_last_video_frame_until_reselection(self):
        project = self.root / "video"
        project.mkdir()
        (project / "project.json").write_text('{"title":"Video","type":"video","file":"clip.mp4"}')
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=160x96:rate=30:duration=8",
            "-c:v", "mpeg4", project / "clip.mp4",
        ], check=True, timeout=10)
        options = ["--bg", str(project), "--assets-dir", "assets", "--hwdec", "no",
                   "--no-fullscreen-pause", "--no-audio-processing", "--silent"]

        def pixels(name):
            return subprocess.check_output(["grim", "-o", name, "-t", "ppm", "-"], env=self.env, timeout=5)

        def states():
            return {s["outputs"][0]: s["lifecycle"] for s in self.status()["sessions"]}

        # Force a shortage without actually exhausting the test GPU.
        self.cli("--screen-root", "HEADLESS-1", *options, "--suspend-on-low-vram=999999,1,1000000,1")
        self.cli("--screen-root", "HEADLESS-2", *options)
        self.wait_for(lambda: states() == {"HEADLESS-1": "paused", "HEADLESS-2": "running"})
        held = pixels("HEADLESS-1")
        self.assertGreater(len(set(held.split(b"\n", 3)[3])), 8)
        for _ in range(3):
            frame = pixels("HEADLESS-2")
            self.wait_for(lambda previous=frame: pixels("HEADLESS-2") != previous)
        self.assertTrue(pixels("HEADLESS-1") == held)

        # A candidate that fails to load must leave the suspended assignment intact.
        broken = self.root / "broken"
        broken.mkdir()
        (broken / "project.json").write_text('{"title":"Broken","type":"video","file":"missing.mp4"}')
        self.cli("--screen-root", "HEADLESS-1", "--bg", str(broken), "--assets-dir", "assets", succeed=False)
        self.wait_for(lambda: states() == {"HEADLESS-1": "paused", "HEADLESS-2": "running"})
        self.assertTrue(pixels("HEADLESS-1") == held)

        # A new selection without the policy must not wait on the old threshold.
        self.cli("--screen-root", "HEADLESS-1", *options)
        self.wait_for(lambda: states() == {"HEADLESS-1": "running", "HEADLESS-2": "running"})
        frame = pixels("HEADLESS-1")
        self.wait_for(lambda: pixels("HEADLESS-1") != frame)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_OUTPUTS") == "HEADLESS-1"
                         and os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA")
                         and os.getenv("SWAYSOCK") and shutil.which("foot") and shutil.which("grim"),
                         "requires isolated headless Sway, foot, grim and patched mpv")
    def test_fullscreen_release_resumes_video(self):
        project = self.root / "video"
        project.mkdir()
        (project / "project.json").write_text('{"title":"Video","type":"video","file":"clip.mp4"}')
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=160x96:rate=30:duration=8",
            "-f", "lavfi", "-i", "anullsrc=duration=8", "-c:a", "aac", "-c:v", "mpeg4",
            project / "clip.mp4",
        ], check=True, timeout=10)

        def lifecycle():
            snapshot = self.status()
            self.assertTrue(snapshot["sessions"], self.log_path.read_text(errors="replace"))
            return snapshot["sessions"][0]["lifecycle"]

        def pixels():
            return subprocess.check_output(["grim", "-o", "HEADLESS-1", "-t", "ppm", "-"],
                                           env=self.env, timeout=5)

        for audio in (False, True):
            with self.subTest(audio=audio):
                self.cli("--screen-root", "HEADLESS-1", "--bg", str(project), "--assets-dir", "assets",
                         "--fullscreen-pause-per-output", "--fullscreen-release-resources",
                         "--no-audio-processing", "--hwdec", "no", "--scaling", "fill",
                         *([] if audio else ["--silent"]))
                self.wait_for(lambda: lifecycle() == "running")
                playback = self.status()["outputs"][0]["displayed"]["wallpaper"]["playback"]
                self.assertTrue(playback["fullscreen_release_resources"])
                self.assertEqual(playback["audio_enabled"], audio)
                for _ in range(2):
                    window = subprocess.Popen(["foot", "--fullscreen", "sleep", "30"], env=self.env)
                    try:
                        self.wait_for(lambda: lifecycle() == "paused")
                        time.sleep(1)  # Let asynchronous resource release finish.
                    finally:
                        window.terminate()
                        window.wait(timeout=5)
                    self.wait_for(lambda: lifecycle() == "running")
                    # Skip the window disappearing and the first restored image.
                    for _ in range(3):
                        frame = pixels()
                        self.wait_for(lambda previous=frame: pixels() != previous)
                    output = self.status()["outputs"][0]
                    self.assertEqual(output["displayed"]["wallpaper"]["source"]["path"], str(project))
                    self.assertIsNone(output["error"])

    def assert_span_video_cadence(self, source_fps, wallpaper_fps):
        outputs = os.environ["WALLPAPERENGINE_CAPTURE_TEST_OUTPUTS"].split(",")
        self.assertGreaterEqual(len(set(outputs)), 2)
        project = self.root / "video"
        project.mkdir()
        (project / "project.json").write_text('{"title":"Span Video","type":"video","file":"clip.mp4"}')
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i",
            f"testsrc2=size=160x96:rate={source_fps}:duration=8",
            "-c:v", "mpeg4", project / "clip.mp4",
        ], check=True, timeout=10)
        self.cli("--screen-span", ",".join(outputs), "./video", "--assets-dir", "assets",
                 "--scaling", "stretch", "--layer", "background", "--silent",
                 "--no-fullscreen-pause", "--fps", str(wallpaper_fps), "--hwdec", "no")
        time.sleep(1)
        start = time.monotonic_ns()
        time.sleep(3)
        end = time.monotonic_ns()
        self.stop_daemon()
        trace = [json.loads(line) for line in self.presentation_trace.read_text().splitlines()]
        self.assertEqual(trace[-1], {"kind": "end", "queue_dropped": 0})
        submissions = {}
        presented = set()
        for entry in trace:
            if entry["kind"] == "submission" and start <= entry["before_ns"] < end:
                submissions.setdefault(entry["output"], set()).add(entry["sequence"])
            if entry["kind"] == "feedback" and entry["outcome"] == "presented":
                presented.add((entry["output"], entry["sequence"]))
        self.assertEqual(len(submissions), len(outputs))
        duration = (end - start) / 1e9
        expected_fps = min(source_fps, wallpaper_fps)
        for output, sequences in submissions.items():
            with self.subTest(output=output):
                observed = sum((output, sequence) in presented for sequence in sequences)
                self.assertGreaterEqual(observed / duration, expected_fps - 1)
                self.assertLessEqual(len(sequences) / duration, expected_fps + 1)

    def test_capture_filters_only_pointer_bound_particles(self):
        project = self.root / "particles"
        shutil.copytree(FIXTURES.parents[1] / "abi/fixtures/particle", project)
        path = project / "scene.json"
        scene = json.loads(path.read_text())
        ordinary = scene["objects"][0]
        ordinary["origin"] = "40 48 0"
        ordinary["particle"]["initializer"] = [{"name": "lifetimerandom", "min": 10, "max": 10}]
        cursor = dict(ordinary, id=2, origin="120 48 0",
                      particle=dict(ordinary["particle"], controlpoint=[{"id": 0, "flags": 1}]))
        scene["objects"].append(cursor)
        path.write_text(json.dumps(scene))
        white = (255, 255, 255)
        background = (51, 102, 204)
        for flags, expected in [
            ([], (white, white)),
            (["--disable-mouse-trails"], (white, background)),
            (["--disable-mouse-trails", "--disable-particles"], (background, background)),
        ]:
            with self.subTest(flags=flags):
                self.cli("./particles", "--assets-dir", FIXTURES / "authored-size",
                         "--disable-mouse", "--silent", "--no-audio-processing", *flags,
                         "--window", "0x0x160x96", "--screenshot", "200",
                         "--screenshot-output", "particles.png")
                self.assertEqual(tuple(self.pixel("particles.png", x) for x in (40, 120)), expected)

    def test_scene_saves_and_reclaims_after_errors_and_client_disconnect(self):
        project = self.root / "scene"
        shutil.copytree(FIXTURES / "authored-size", project)
        before = self.status()
        for name, delay in [("first.png", 0), ("later.bmp", 150), ("first.jpg", 0)]:
            start = time.monotonic()
            reply = self.capture("./scene", delay, name)
            self.assertGreaterEqual(time.monotonic() - start, delay / 1000)
            self.assertEqual(reply["outcome"]["result"], {
                "kind": "screenshot_saved", "path": str(self.root / name),
            })
            if name.endswith(".jpg"):
                for actual, expected in zip(self.pixel(name), (224, 80, 32)):
                    self.assertAlmostEqual(actual, expected, delta=4)
            else:
                self.assertEqual(self.pixel(name), (224, 80, 32))
        self.assertIn('"code":"io"', self.capture("./scene", 0, "missing/shot.png", succeed=False))
        self.assertFalse(list(self.root.glob(".lwe-capture-*")))

        def request(peer, response, identity, operation, scope=None):
            body = json.dumps({"version": 1, "message": {
                "type": "request", "id": identity, "scope": scope, "operation": operation,
            }}).encode()
            peer.sendall(struct.pack("!I", len(body)) + body)
            size, = struct.unpack("!I", response.read(4))
            return json.loads(response.read(size))["message"]

        with socket.socket(socket.AF_UNIX) as peer:
            peer.settimeout(5)
            peer.connect(str(self.control))
            with peer.makefile("rb") as response:
                scope = request(peer, response, "scope", {"op": "acquire_client"})["result"]["lease"]["scope"]
                accepted = request(peer, response, "disconnect", {
                    "op": "screenshot",
                    "wallpaper": {"source": {"kind": "path", "path": str(project)},
                                  "properties": [], "assets_override": str(self.assets),
                                  "playback": {"audio_processing": False}},
                    "at_ms": 350, "output_path": str(self.root / "disconnected.png"),
                    "size": {"width": 160, "height": 96},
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

        self.assertEqual(self.wait_for(completed)["outcome"]["status"], "success")
        self.assertEqual(self.pixel("disconnected.png"), (224, 80, 32))
        self.assertEqual(self.status(), before)
        self.capture("./scene", 0, "next.png")

    def test_scene_script_positions_image_using_authored_canvas_size(self):
        project = self.root / "scene"
        shutil.copytree(FIXTURES / "authored-size", project)
        scene_path = project / "scene.json"
        scene = json.loads(scene_path.read_text())
        scene["general"]["orthogonalprojection"] = {"width": 320, "height": 192}
        scene["objects"][0]["origin"] = {
            "value": "80 48 0",
            "script": """
export function update(value) {
    const canvas = engine.canvasSize;
    if (!(canvas instanceof Vec2)) throw new Error('Expected canvasSize to be a Vec2');
    value.x = canvas.x * 0.75;
    value.y = canvas.y * 0.75;
    return value;
}
""",
        }
        scene_path.write_text(json.dumps(scene))

        self.capture("./scene", 100, "canvas.png")
        self.assertEqual(self.pixel("canvas.png", x=120, y=24), (224, 80, 32))
        self.assertEqual(self.pixel("canvas.png", x=40, y=72), (51, 102, 204))

    def test_parent_origin_timeline_moves_scaled_child_image(self):
        project = self.root / "scene"
        shutil.copytree(FIXTURES / "authored-size", project)
        scene_path = project / "scene.json"
        scene = json.loads(scene_path.read_text())
        child = scene["objects"][0]
        child.update(parent=2, origin="10 0 0", size="16 16")
        scene["objects"].append({
            "id": 2,
            "name": "Moving parent",
            "scale": "2 1 1",
            "origin": {
                "value": "40 48 0",
                "animation": {
                    "options": {"fps": 30, "length": 30, "mode": "single"},
                    "c0": [{"frame": 0, "value": 40}, {"frame": 30, "value": 100}],
                },
            },
        })
        scene_path.write_text(json.dumps(scene))

        orange = (224, 80, 32)
        background = (51, 102, 204)
        self.capture("./scene", 0, "child-start.png")
        self.assertEqual(self.pixel("child-start.png", x=72), orange)
        self.assertEqual(self.pixel("child-start.png", x=132), background)
        self.capture("./scene", 1000, "child-end.png")
        self.assertEqual(self.pixel("child-end.png", x=72), background)
        self.assertEqual(self.pixel("child-end.png", x=132), orange)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA"), "enable patched mpv and CEF")
    def test_video_first_frame_and_timed_capture(self):
        project = self.root / "video"
        project.mkdir()
        (project / "project.json").write_text('{"title":"Capture video fixture","type":"video","file":"clip.mp4"}')
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=red:s=160x96:r=30:d=0.5",
            "-f", "lavfi", "-i", "color=blue:s=160x96:r=30:d=1.5",
            "-filter_complex", "[0:v][1:v]concat=n=2:v=1:a=0", "-c:v", "mpeg4", project / "clip.mp4",
        ], check=True, timeout=10)
        self.capture("./video", 0, "video-first.png")
        self.capture("./video", 900, "video-later.png")
        self.assertGreater(self.pixel("video-first.png")[0], 240)
        self.assertGreater(self.pixel("video-later.png")[2], 240)

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA"), "enable patched mpv")
    def test_portrait_video_fill_preserves_center_detail(self):
        project = self.root / "video"
        project.mkdir()
        (project / "project.json").write_text('{"title":"Video detail fixture","type":"video","file":"clip.mkv"}')
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "nullsrc=s=320x180:r=30:d=1",
            "-vf", "geq=lum='if(between(X,96,223),if(lt(mod(X,4),2),235,16),126)':cb=128:cr=128",
            "-c:v", "ffv1", project / "clip.mkv",
        ], check=True, timeout=10)
        self.cli("./video", "--assets-dir", "assets", "--silent", "--hwdec", "no", "--scaling", "fill",
                 "--window", "0x0x90x160", "--screenshot", "0", "--screenshot-output", "fill.png")
        raw = subprocess.check_output([
            "ffmpeg", "-v", "error", "-i", self.root / "fill.png", "-frames:v", "1",
            "-threads", "1", "-f", "rawvideo", "-pix_fmt", "gray", "-",
        ], timeout=10)
        self.assertEqual(len(raw), 90 * 160)
        row = raw[80 * 90:81 * 90]
        # The center crop spans about 101.25 source pixels, or 50 stripe edges.
        edges = sum(abs(a - b) > 96 for a, b in pairwise(row))
        self.assertGreaterEqual(edges, 40, f"{edges} high-contrast edges in {list(row)}")

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA"), "enable patched mpv and CEF")
    def test_video_capture_keeps_top_and_bottom_in_source_order(self):
        project = self.root / "video"
        project.mkdir()
        (project / "project.json").write_text('{"title":"Video orientation fixture","type":"video","file":"clip.mp4"}')
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=red:s=160x96:r=30:d=2",
            "-vf", "drawbox=x=0:y=48:w=160:h=48:color=blue:t=fill",
            "-c:v", "mpeg4", project / "clip.mp4",
        ], check=True, timeout=10)
        for name in ("video.png", "video.bmp", "video.jpg"):
            with self.subTest(format=Path(name).suffix):
                self.capture("./video", 0, name)
                top = self.pixel(name, y=20)
                bottom = self.pixel(name, y=75)
                self.assertGreater(top[0], 240, f"video top: {top}")
                self.assertLess(top[2], 16, f"video top: {top}")
                self.assertGreater(bottom[2], 240, f"video bottom: {bottom}")
                self.assertLess(bottom[0], 16, f"video bottom: {bottom}")

    @unittest.skipUnless(os.getenv("WALLPAPERENGINE_CAPTURE_TEST_MEDIA"), "enable patched mpv and CEF")
    def test_web_capture_keeps_top_and_bottom_in_order(self):
        project = self.root / "web"
        project.mkdir()
        (project / "project.json").write_text('{"title":"Capture Web fixture","type":"web","file":"index.html"}')
        (project / "index.html").write_text(
            '<style>html{background:linear-gradient(red 50%, blue 50%)}</style>'
        )
        for attempt in range(4):
            with self.subTest(attempt=attempt):
                name = f"web-{attempt}.png"
                self.capture("./web", 0, name)
                self.assertEqual(
                    (self.pixel(name, y=20), self.pixel(name, y=75)),
                    ((255, 0, 0), (0, 0, 255)),
                )
