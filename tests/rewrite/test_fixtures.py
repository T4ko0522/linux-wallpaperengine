import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


RUNNER = Path(__file__).resolve().parents[2] / "tools" / "rewrite-fixtures.py"
FIXTURES = RUNNER.parents[1] / "tests" / "rewrite"
WIDTH, HEIGHT = 160, 96
WRITE_SCREENSHOT = f"""
width, height = {WIDTH}, {HEIGHT}
pixels = bytes((204, 102, 51)) * width * height
header = struct.pack("<2sIHHI", b"BM", 54 + len(pixels), 0, 0, 54)
info = struct.pack("<IiiHHIIiiII", 40, width, height, 1, 24, 0, len(pixels), 0, 0, 0, 0)
path.write_bytes(header + info + pixels)
"""


class FixtureRunnerTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.binary = self.directory / "renderer"
        self.output = self.directory / "output"

    def sandbox_runner(self):
        runner = self.directory / "tools" / RUNNER.name
        runner.parent.mkdir()
        shutil.copyfile(RUNNER, runner)
        fixture_root = self.directory / "tests" / "rewrite"
        fixture_root.mkdir(parents=True)
        (fixture_root / "fixtures").symlink_to(FIXTURES / "fixtures", target_is_directory=True)
        return runner, fixture_root / "manifest.json"

    def fake_renderer(self, action):
        self.binary.write_text(
            f"#!{sys.executable}\n"
            """
from pathlib import Path
import signal
import struct
import sys

path = Path(sys.argv[sys.argv.index("--screenshot") + 1])
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
"""
            + action
        )
        self.binary.chmod(0o755)

    def run_capture(self, *options, fixture="scene", runner=RUNNER):
        return subprocess.run(
            [
                sys.executable, os.fspath(runner), "capture", fixture,
                "--binary", os.fspath(self.binary),
                "--output", os.fspath(self.output),
                "--timeout", "2",
                *options,
            ],
            capture_output=True,
            text=True,
            timeout=10,
        )

    def test_captures_expected_pixels_and_records_actual_output(self):
        self.fake_renderer(WRITE_SCREENSHOT + "signal.pause()")
        result = self.run_capture()
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads((self.output / "capture.json").read_text())
        self.assertEqual(manifest["exit_code"], 0)
        self.assertEqual(manifest["screenshot"]["resolution"], [WIDTH, HEIGHT])
        self.assertEqual(manifest["screenshot"]["samples"][0]["actual_rgb"], [51, 102, 204])
        self.assertRegex(manifest["wallpaper"]["files"]["project.json"], "^[0-9a-f]{64}$")

    def test_failed_shutdown_keeps_capture_evidence(self):
        self.fake_renderer(
            'signal.signal(signal.SIGTERM, lambda *_: sys.exit(7))\n'
            + WRITE_SCREENSHOT
            + "signal.pause()"
        )
        result = self.run_capture()
        self.assertEqual(result.returncode, 1)
        report = json.loads((self.output / "capture.json").read_text())
        self.assertEqual(report["exit_code"], 7)
        self.assertTrue(report["screenshot"]["samples"][0]["matches"])

    def test_passes_and_records_additional_renderer_arguments(self):
        self.fake_renderer(
            'assert sys.argv[-3:-1] == ["--disable-software-rasterizer", "--example=one value"]\n'
            + WRITE_SCREENSHOT
            + "signal.pause()"
        )
        result = self.run_capture(
            "--renderer-arg=--disable-software-rasterizer", "--renderer-arg=--example=one value"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads((self.output / "capture.json").read_text())
        self.assertEqual(
            report["command"][-3:-1], ["--disable-software-rasterizer", "--example=one value"]
        )

    def test_applies_and_records_a_screenshot_delay_override(self):
        self.fake_renderer(
            'assert sys.argv[sys.argv.index("--screenshot-delay") + 1] == "15"\n'
            + WRITE_SCREENSHOT
            + "signal.pause()"
        )
        result = self.run_capture("--screenshot-delay-frames", "15")
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads((self.output / "capture.json").read_text())
        self.assertEqual(report["capture_settings"]["screenshot_delay_frames"], 15)

    def test_shutdown_timeout_keeps_capture_evidence(self):
        self.fake_renderer(
            "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
            + WRITE_SCREENSHOT
            + "signal.pause()"
        )
        result = self.run_capture()
        self.assertEqual(result.returncode, 1)
        report = json.loads((self.output / "capture.json").read_text())
        self.assertIn("did not exit after SIGTERM", report["error"])
        self.assertTrue(report["screenshot"]["samples"][0]["matches"])

    def test_missing_screenshot_fails_even_when_the_renderer_exits_cleanly(self):
        self.fake_renderer("sys.exit(0)")
        result = self.run_capture()
        self.assertEqual(result.returncode, 1)
        self.assertIn("without a complete screenshot", result.stderr)

    def test_wrong_fixture_pixels_fail(self):
        self.fake_renderer(
            WRITE_SCREENSHOT.replace("204, 102, 51", "0, 0, 0") + "signal.pause()"
        )
        result = self.run_capture()
        self.assertEqual(result.returncode, 1)
        self.assertIn("did not match the expected fixture pixels", result.stderr)

    def test_baseline_records_known_pixel_differences(self):
        self.fake_renderer(
            WRITE_SCREENSHOT.replace("204, 102, 51", "0, 0, 0") + "signal.pause()"
        )
        for fixture in ("puppet-effects", "parented-text", "web"):
            with self.subTest(fixture=fixture):
                self.output = self.directory / fixture
                result = self.run_capture("--comparison", "baseline", fixture=fixture)
                self.assertEqual(result.returncode, 0, result.stderr)
                report = json.loads((self.output / "capture.json").read_text())
                self.assertEqual(report["result_policy"]["comparison"], "baseline")
                self.assertEqual(report["result_policy"]["pixels"], "record")
                sample = report["screenshot"]["samples"][0]
                self.assertIn("rgb", sample)
                self.assertEqual(sample["actual_rgb"], [0, 0, 0])
                self.assertFalse(sample["matches"])
                self.assertIsNone(report["error"])

    def test_baseline_still_enforces_authored_size_pixels(self):
        self.fake_renderer(WRITE_SCREENSHOT + "signal.pause()")
        result = self.run_capture("--comparison", "baseline", fixture="authored-size")
        self.assertEqual(result.returncode, 1)
        report = json.loads((self.output / "capture.json").read_text())
        self.assertEqual(report["result_policy"]["pixels"], "strict")
        self.assertIn("did not match the expected fixture pixels", report["error"])

    def test_baseline_pixel_recording_still_requires_a_valid_capture(self):
        nonzero_exit = 'signal.signal(signal.SIGTERM, lambda *_: sys.exit(7))\n'
        wrong_resolution = WRITE_SCREENSHOT.replace(f"width, height = {WIDTH}", "width, height = 164")
        cases = (
            ("sys.exit(0)", "without a complete screenshot"),
            (WRITE_SCREENSHOT.replace('b"BM"', 'b"XX"') + "sys.exit(0)", "24-bit uncompressed BMP"),
            (wrong_resolution + "signal.pause()", "Screenshot is 164x96, expected 160x96"),
            (nonzero_exit + WRITE_SCREENSHOT + "signal.pause()", "Renderer exited with status 7"),
        )
        for index, (action, expected_error) in enumerate(cases):
            with self.subTest(expected_error=expected_error):
                self.output = self.directory / f"baseline-error-{index}"
                self.fake_renderer(action)
                result = self.run_capture("--comparison", "baseline", fixture="web")
                self.assertEqual(result.returncode, 1, result.stderr)
                report = json.loads((self.output / "capture.json").read_text())
                self.assertEqual(report["result_policy"]["pixels"], "record")
                self.assertIn(expected_error, report["error"])

    def test_sample_outside_screenshot_fails(self):
        runner, manifest_path = self.sandbox_runner()
        manifest = json.loads((FIXTURES / "manifest.json").read_text())
        sample = manifest["fixtures"]["scene"]["expected_pixels"][0]
        self.fake_renderer(WRITE_SCREENSHOT + "signal.pause()")

        for index, position in enumerate(([WIDTH, 0], [0, HEIGHT], [-1, 1], [0, -1])):
            with self.subTest(position=position):
                self.output = self.directory / f"out-of-bounds-{index}"
                sample["position"] = position
                manifest_path.write_text(json.dumps(manifest))
                result = self.run_capture(runner=runner)
                self.assertEqual(result.returncode, 1, result.stderr)
                report = json.loads((self.output / "capture.json").read_text())
                self.assertIn("outside the screenshot", report["error"])

    def test_lists_fixtures_from_the_manifest(self):
        runner, manifest_path = self.sandbox_runner()
        manifest_path.write_text(json.dumps({"fixtures": {"added-one": {}, "added-two": {}}}))
        result = subprocess.run(
            [sys.executable, str(runner), "list"], capture_output=True, text=True, timeout=5,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), ["added-one", "added-two"])

    def test_web_property_must_be_applied(self):
        for property_pixel, expected_status in (([80, 160, 40], 0), ([160, 80, 40], 1)):
            with self.subTest(property_pixel=property_pixel):
                self.output = self.directory / str(expected_status)
                screenshot = WRITE_SCREENSHOT.replace(
                    "bytes((204, 102, 51)) * width * height",
                    f"(bytes((32, 128, 223)) * (width // 2) + bytes({property_pixel}) * (width // 2)) * height",
                )
                self.fake_renderer(screenshot + "signal.pause()")
                result = self.run_capture(fixture="web")
                self.assertEqual(result.returncode, expected_status, result.stderr)

    def test_steam_capture_records_external_asset_hashes(self):
        self.fake_renderer(WRITE_SCREENSHOT + "signal.pause()")
        project = self.directory / "1234567"
        project.mkdir()
        (project / "project.json").write_text('{"type": "scene"}')
        assets = self.directory / "assets"
        assets.mkdir()
        asset = assets / "asset.txt"
        asset.write_bytes(b"hello")
        result = self.run_capture(
            "--wallpaper-dir", str(project), "--assets-dir", str(assets),
            "--property", "example=1", fixture="steam",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads((self.output / "capture.json").read_text())
        self.assertEqual(report["wallpaper"]["workshop_id"], "1234567")
        self.assertEqual(report["wallpaper"]["properties"], {"example": "1"})
        self.assertEqual(
            report["global_asset_files"]["asset.txt"],
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        )
        self.assertEqual(asset.read_bytes(), b"hello")


if __name__ == "__main__":
    unittest.main()
