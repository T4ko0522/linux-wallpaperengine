from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time
import unittest


ROOT = Path(__file__).resolve().parents[2]
RUNNER = ROOT / "tools" / "rewrite-fixtures.py"
FIXTURES = ROOT / "tests" / "rewrite" / "fixtures"
BINARY = os.environ.get("WALLPAPERENGINE_WEB_TEST_BINARY")


@unittest.skipUnless(BINARY, "Set WALLPAPERENGINE_WEB_TEST_BINARY in a running comparison session")
class WebRuntimeTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.output = self.directory / "capture"

    def capture_web(self, *options, fixture="web"):
        result = subprocess.run(
            [
                sys.executable, str(RUNNER), "capture", fixture,
                "--binary", BINARY, "--output", str(self.output), "--timeout", "15",
                "--screenshot-delay-frames", "15",
                "--renderer-arg=--disable-software-rasterizer",
                *options,
            ],
            capture_output=True,
            text=True,
            timeout=25,
        )
        self.assertTrue((self.output / "capture.json").is_file(), result.stderr)
        self.log = (self.output / "renderer.log").read_text(errors="replace")
        return json.loads((self.output / "capture.json").read_text())

    def test_draws_the_html_page_and_exits_after_sigterm(self):
        capture = self.capture_web()
        self.assertEqual(capture["exit_code"], 0, self.log)
        samples = capture["screenshot"]["samples"]
        self.assertEqual(len(samples), 2, self.log)
        for sample in samples:
            self.assertTrue(sample["matches"], f"{sample}\n{self.log}")

    def test_cef_applies_the_requested_frame_rate_within_its_limits(self):
        assets = self.directory / "assets"
        assets.mkdir()
        for requested, expected in ((15, 15), (30, 30), (60, 60), (120, 60), (-1, 1)):
            with self.subTest(requested=requested):
                process, log = self.start_wallpaper(assets, str(FIXTURES / "web"), fps=requested)
                marker = "Web wallpaper frame rate limit:"
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline and process.poll() is None:
                    if marker in log.read_text(errors="replace"):
                        break
                    time.sleep(0.02)
                renderer_log = log.read_text(errors="replace")
                self.assertIn(marker, renderer_log, f"CEF did not report its frame rate limit\n{renderer_log}")
                process.terminate()
                status = process.wait(timeout=5)
                renderer_log = log.read_text(errors="replace")
                self.assertEqual(status, 0, renderer_log)
                self.assertIn(
                    f"{marker} {expected} FPS", renderer_log.splitlines(), renderer_log,
                )

    def test_screenshot_waits_for_the_web_document_to_finish_loading(self):
        screenshot = self.directory / "web.bmp"
        captured_while_loading = []

        class SlowImage(BaseHTTPRequestHandler):
            def do_GET(self):
                deadline = time.monotonic() + 1.5
                while time.monotonic() < deadline and not screenshot.exists():
                    time.sleep(0.02)
                captured_while_loading.append(screenshot.exists())
                self.send_response(204)
                self.end_headers()

            def log_message(self, format, *args):
                pass

        with HTTPServer(("127.0.0.1", 0), SlowImage) as server:
            wallpaper, assets = self.prepare_custom_entry("index.html", "")
            index = wallpaper / "index.html"
            image = f'<img src="http://127.0.0.1:{server.server_port}/slow-image" hidden>'
            index.write_text(index.read_text().replace("</html>", f"{image}</html>"))
            process, log = self.start_wallpaper(
                assets, "--screenshot", str(screenshot), "--screenshot-delay", "0", str(wallpaper), fps=15,
            )
            server.timeout = 10
            server.handle_request()
            self.assertEqual(captured_while_loading, [False], log.read_text(errors="replace"))

            deadline = time.monotonic() + 10
            while time.monotonic() < deadline and process.poll() is None and not screenshot.exists():
                time.sleep(0.02)
            process.terminate()
            status = process.wait(timeout=5)
            renderer_log = log.read_text(errors="replace")
            self.assertEqual(status, 0, renderer_log)
            self.assertTrue(screenshot.is_file(), renderer_log)

    def prepare_custom_entry(self, entry, extra_script, properties=None):
        wallpaper = self.directory / "wallpaper"
        shutil.copytree(FIXTURES / "web", wallpaper)
        project_path = wallpaper / "project.json"
        project = json.loads(project_path.read_text())
        project["file"] = entry
        if properties is not None:
            project["general"]["properties"].update(properties)
        project_path.write_text(json.dumps(project))
        if extra_script:
            index = wallpaper / "index.html"
            html = index.read_text()
            index.write_text(html.replace("</html>", f"<script>{extra_script}</script></html>"))
        assets = self.directory / "assets"
        assets.mkdir()
        return wallpaper, assets

    def capture_custom_entry(self, entry, extra_script="", *, properties=None, overrides=("fixturetoggle=1",)):
        wallpaper, assets = self.prepare_custom_entry(entry, extra_script, properties)
        property_options = [option for override in overrides for option in ("--property", override)]
        return self.capture_web(
            "--wallpaper-dir", str(wallpaper), "--assets-dir", str(assets),
            *property_options, fixture="steam",
        )

    def assert_pixel(self, capture, x, y, expected):
        self.assertEqual(capture["exit_code"], 0, self.log)
        self.assertIsNotNone(capture["screenshot"], self.log)
        bitmap = (self.output / "screenshot.bmp").read_bytes()
        offset, = struct.unpack_from("<I", bitmap, 10)
        width, height = struct.unpack_from("<ii", bitmap, 18)
        stride = (width * 3 + 3) & ~3
        row = height - 1 - y if height > 0 else y
        pixel = offset + row * stride + x * 3
        self.assertEqual(tuple(reversed(bitmap[pixel:pixel + 3])), expected, self.log)

    def test_applies_declared_false_without_an_override(self):
        capture = self.capture_custom_entry("index.html", overrides=())
        self.assert_pixel(capture, 120, 48, (160, 40, 80))

    def test_false_override_replaces_a_true_default(self):
        capture = self.capture_custom_entry(
            "index.html",
            properties={"fixturetoggle": {"type": "bool", "value": True}},
            overrides=("fixturetoggle=0",),
        )
        self.assert_pixel(capture, 120, 48, (160, 40, 80))

    def test_preserves_property_types_and_escaped_text(self):
        text = "'\"\\\n\u2028\u2029</script> 日本語"
        expected_text = json.dumps(text).replace("<", "\\u003c")
        capture = self.capture_custom_entry(
            "index.html",
            """
            window.wallpaperPropertyListener = {
              applyUserProperties(properties) {
                const color = properties.tint?.value;
                if (properties.amount?.value === 2.5 &&
                    properties.caption?.value === EXPECTED_TEXT &&
                    properties.image?.value === "" &&
                    typeof color === "string" &&
                    color.split(" ").map(Number).join(",") === "0.25,0.5,1") {
                  property.dataset.value = "true";
                }
              }
            };
            """.replace("EXPECTED_TEXT", expected_text),
            properties={
                "amount": {"type": "slider", "value": 1.0},
                "caption": {"type": "textinput", "value": "original"},
                "image": {"type": "file"},
                "tint": {"type": "color", "value": "0.25 0.5 1.0"},
            },
            overrides=("amount=2.5", f"caption={text}"),
        )
        self.assert_pixel(capture, 120, 48, (40, 160, 80))

    def test_reapplies_initial_properties_once_after_reload(self):
        received = []

        class ReloadProbe(BaseHTTPRequestHandler):
            def do_GET(self):
                received.append(self.path)
                self.send_response(204)
                self.end_headers()

            def log_message(self, format, *args):
                pass

        with HTTPServer(("127.0.0.1", 0), ReloadProbe) as server:
            wallpaper, assets = self.prepare_custom_entry(
                "index.html",
                """
                const reloaded = window.name === "reload-requested";
                let calls = 0;
                window.wallpaperPropertyListener = {
                  applyUserProperties(properties) {
                    if (properties.fixturetoggle?.value !== true) return;
                    if (!reloaded) {
                      window.name = "reload-requested";
                      location.reload();
                      return;
                    }
                    new Image().src = PROBE_URL + "/" + ++calls;
                  }
                };
                """.replace("PROBE_URL", json.dumps(f"http://127.0.0.1:{server.server_port}")),
            )
            process, log = self.start_wallpaper(assets, "--set-property", "fixturetoggle=1", str(wallpaper))
            server.timeout = 15
            server.handle_request()
            self.assertEqual(received, ["/1"], log.read_text(errors="replace"))
            server.timeout = 1
            server.handle_request()
            self.assertEqual(received, ["/1"], log.read_text(errors="replace"))
            process.terminate()
            self.assertEqual(process.wait(timeout=5), 0, log.read_text(errors="replace"))

    def test_combo_keeps_the_selected_value_and_label_after_an_invalid_override(self):
        capture = self.capture_custom_entry(
            "index.html",
            """
            window.wallpaperPropertyListener = {
              applyUserProperties(properties) {
                if (properties.mode?.value === "fill" && properties.mode.text === "Fill screen") {
                  property.dataset.value = "true";
                }
              }
            };
            """,
            properties={
                "mode": {
                    "type": "combo", "value": "fill", "options": [
                        {"value": "fill", "label": "Fill screen"},
                        {"value": "fit", "label": "Fit screen"},
                    ],
                },
            },
            overrides=("mode=unknown",),
        )
        self.assert_pixel(capture, 120, 48, (40, 160, 80))

    def test_combo_preserves_integer_decimal_and_string_values(self):
        capture = self.capture_custom_entry(
            "index.html",
            """
            window.wallpaperPropertyListener = {
              applyUserProperties(properties) {
                if (properties.integer?.value === 2 && properties.integer.text === "Number" &&
                    properties.decimal?.value === 3.75 && properties.decimal.text === "Fraction" &&
                    properties.text?.value === "2" && properties.text.text === "String") {
                  property.dataset.value = "true";
                }
              }
            };
            """,
            properties={
                "integer": {
                    "type": "combo", "value": 2, "options": [
                        {"value": "2", "label": "String"},
                        {"value": 2, "label": "Number"},
                    ],
                },
                "decimal": {
                    "type": "combo", "value": 2.5, "options": [
                        {"value": 2.5, "label": "Default"},
                        {"value": 3.75, "label": "Fraction"},
                    ],
                },
                "text": {
                    "type": "combo", "value": "2", "options": [
                        {"value": 2, "label": "Number"},
                        {"value": "2", "label": "String"},
                    ],
                },
            },
            overrides=("decimal=3.75",),
        )
        self.assert_pixel(capture, 120, 48, (40, 160, 80))

    def test_entry_point_url_keeps_query_and_fragment(self):
        reference = self.capture_web()
        self.assertEqual(reference["exit_code"], 0, self.log)
        self.output = self.directory / "entry-url"
        capture = self.capture_custom_entry(
            "index.html?mode=preview#intro",
            """
            if (location.search !== "?mode=preview" || location.hash !== "#intro") {
              document.querySelector("div").style.background = "black";
            }
            """,
        )
        self.assertEqual(capture["exit_code"], 0, self.log)
        self.assertEqual(
            capture["screenshot"]["sha256"], reference["screenshot"]["sha256"], self.log
        )

    def test_missing_entry_point_fails_before_a_frame_is_rendered(self):
        capture = self.capture_custom_entry("missing.html")
        self.assertEqual(capture["exit_code"], 1, self.log)
        self.assertIsNone(capture["screenshot"], self.log)
        self.assertIn("Could not read web wallpaper entry point missing.html", self.log)
        self.assertIn("Shutting down CEF", self.log)

    def start_wallpaper(self, assets, *options, env=None, fps=5):
        log = self.directory / "wallpaper.log"
        with log.open("wb") as stream:
            process = subprocess.Popen(
                [
                    BINARY, "--window", "0x0x160x96", f"--fps={fps}", "--assets-dir", str(assets),
                    "--silent", "--no-audio-processing", "--disable-mouse", "--no-fullscreen-pause",
                    "--disable-software-rasterizer", *options,
                ],
                env=env,
                stdout=stream,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )

        def cleanup():
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()

        self.addCleanup(cleanup)
        return process, log

    @unittest.skipUnless(
        os.environ.get("WALLPAPERENGINE_WEB_TEST_PLAYLIST") == "1",
        "Set WALLPAPERENGINE_WEB_TEST_PLAYLIST=1 for the one-minute playlist test",
    )
    def test_sigterm_after_the_first_web_playlist_item(self):
        home = self.directory / "home"
        steam = home / ".steam" / "steam" / "steamapps" / "common" / "wallpaper_engine"
        steam.mkdir(parents=True)
        playlist = {
            "name": "fixture",
            "items": [str(FIXTURES / "scene"), str(FIXTURES / "web")],
            "settings": {"delay": 1},
        }
        (steam / "config.json").write_text(
            json.dumps({"steamuser": {"general": {"playlists": [playlist]}}})
        )
        assets = self.directory / "assets"
        assets.mkdir()
        process, log = self.start_wallpaper(assets, "--playlist", "fixture", env={**os.environ, "HOME": str(home)})
        with self.assertRaises(subprocess.TimeoutExpired):
            process.wait(timeout=70)
        process.terminate()
        status = process.wait(timeout=5)
        renderer_log = log.read_text(errors="replace")
        self.assertEqual(status, 0, renderer_log)
        self.assertNotIn("Failed to advance playlist", renderer_log)
        self.assertIn("Shutting down CEF", renderer_log)
