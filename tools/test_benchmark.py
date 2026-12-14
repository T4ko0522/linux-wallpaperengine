import unittest

from benchmark import fingerprint, frame_count, report_html


class BenchmarkTest(unittest.TestCase):
    def test_counts_only_new_buffers(self):
        trace = b"""[ 433091.071] -> wl_surface#10.attach(wl_buffer#16, 0, 0)
[00:27:03.764720] {mesa egl surface queue} -> wl_surface#11.attach(wl_buffer#18, 0, 0)
 -> wl_surface#11.attach(nil, 0, 0)
 -> wl_surface#11.commit()
 wl_buffer#18.release()
"""
        self.assertEqual(frame_count(trace), 2)

    def test_report_preserves_failed_attempt(self):
        row = {
            "folder": "1-1-a&b",
            "wallpaper": "/tmp/a&b",
            "repeat": 1,
            "T4ko": {"error": "failed <startup>"},
            "Almamu": {"error": "timeout"},
        }
        html = report_html([row])
        self.assertIn("a&amp;b", html)
        self.assertIn("failed &lt;startup&gt;", html)
        self.assertNotIn("<img ", html)

    def test_fingerprint_identifies_file_contents_and_paths(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory

        with TemporaryDirectory() as directory:
            root = Path(directory)
            file = root / "scene.pkg"
            file.write_bytes(b"one")
            original = fingerprint(root)
            file.write_bytes(b"two")
            self.assertNotEqual(original, fingerprint(root))
            file.write_bytes(b"one")
            file.rename(root / "other.pkg")
            self.assertNotEqual(original, fingerprint(root))

    def test_report_links_both_captures_and_differences(self):
        row = {
            "folder": "1-1-a#b",
            "wallpaper": "a#b",
            "repeat": 1,
            "T4ko": {"fps": 1},
            "Almamu": {"fps": 2},
            "rgb_mae": [1, 2],
        }
        html = report_html([row])
        for i in (1, 2):
            for name in ("comparison", "T4ko", "Almamu"):
                self.assertIn(f'href="1-1-a%23b/{name}-{i}.png"', html)
