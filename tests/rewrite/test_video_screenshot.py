import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import time
import unittest


BINARY = os.environ.get("WALLPAPERENGINE_VIDEO_TEST_BINARY")
OUTPUT_SIZE = (160, 96)
FPS = 10


@unittest.skipUnless(BINARY, "Set WALLPAPERENGINE_VIDEO_TEST_BINARY in a running comparison session")
class VideoScreenshotTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.wallpaper = self.directory / "wallpaper"
        self.wallpaper.mkdir()
        self.assets = self.directory / "assets"
        self.assets.mkdir()
        self.video = self.wallpaper / "bars.mp4"
        (self.wallpaper / "project.json").write_text(
            json.dumps({"title": "Video screenshot fixture", "type": "video", "file": self.video.name})
        )

    def generate_video(self):
        # Deliberately differ from the output dimensions. The screenshot is of the viewport.
        subprocess.run(
            [
                "ffmpeg", "-hide_banner", "-loglevel", "error", "-nostdin",
                "-f", "lavfi", "-i", "color=c=blue:s=80x48:r=10:d=3",
                "-vf", "drawbox=x=40:y=0:w=40:h=48:color=lime:t=fill",
                "-an", "-c:v", "mpeg4", "-pix_fmt", "yuv420p", "-threads", "1", str(self.video),
            ],
            check=True,
            timeout=10,
        )

    def start_renderer(self, delay):
        width, height = OUTPUT_SIZE
        image = self.directory / f"capture-{delay}.bmp"
        log = self.directory / f"renderer-{delay}.log"
        started = time.monotonic()
        with log.open("wb") as stream:
            process = subprocess.Popen(
                [
                    BINARY, "--window", f"0x0x{width}x{height}", "--fps", str(FPS),
                    "--scaling", "stretch", "--assets-dir", str(self.assets), "--hwdec", "no",
                    "--silent", "--noautomute", "--no-audio-processing", "--disable-mouse",
                    "--no-fullscreen-pause", "--screenshot-delay", str(delay),
                    "--screenshot", str(image), str(self.wallpaper),
                ],
                env={**os.environ, "SDL_AUDIODRIVER": "dummy"},
                stdout=stream,
                stderr=subprocess.STDOUT,
            )

        def cleanup():
            if process.poll() is None:
                process.kill()
            process.wait(timeout=5)

        self.addCleanup(cleanup)
        return process, image, log, started

    def wait_for_image(self, process, image, log):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and process.poll() is None:
            if image.is_file():
                bitmap = image.read_bytes()
                if len(bitmap) >= 54 and len(bitmap) == struct.unpack_from("<I", bitmap, 2)[0]:
                    return bitmap
            time.sleep(0.02)
        self.fail(log.read_text(errors="replace"))

    def assert_video_pixels(self, bitmap):
        width, height = struct.unpack_from("<ii", bitmap, 18)
        self.assertEqual((width, abs(height)), OUTPUT_SIZE)
        offset, = struct.unpack_from("<I", bitmap, 10)
        stride = (width * 3 + 3) & ~3
        for x, expected in ((40, (0, 0, 255)), (120, (0, 255, 0))):
            pixel = offset + (abs(height) // 2) * stride + x * 3
            rgb = tuple(reversed(bitmap[pixel:pixel + 3]))
            self.assertTrue(all(abs(a - b) <= 8 for a, b in zip(rgb, expected)), (rgb, expected))

    def test_honors_frame_delays_and_captures_viewport_pixels(self):
        self.generate_video()
        for delay in (5, 10, 20):
            with self.subTest(delay=delay):
                process, image, log, started = self.start_renderer(delay)
                bitmap = self.wait_for_image(process, image, log)
                self.assertGreaterEqual(time.monotonic() - started, (delay - 1) / FPS)
                self.assert_video_pixels(bitmap)
                process.terminate()
                self.assertEqual(process.wait(timeout=5), 0, log.read_text(errors="replace"))

    def test_waits_for_video_even_without_a_frame_delay(self):
        self.generate_video()
        process, image, log, _ = self.start_renderer(delay=0)
        self.assert_video_pixels(self.wait_for_image(process, image, log))
        process.terminate()
        self.assertEqual(process.wait(timeout=5), 0, log.read_text(errors="replace"))

    def test_does_not_capture_if_video_cannot_be_decoded(self):
        self.video.write_bytes(b"Invalid video")
        process, image, log, _ = self.start_renderer(delay=0)
        with self.assertRaises(subprocess.TimeoutExpired):
            process.wait(timeout=1)
        self.assertFalse(image.exists(), log.read_text(errors="replace"))
        process.terminate()
        self.assertEqual(process.wait(timeout=5), 0, log.read_text(errors="replace"))
