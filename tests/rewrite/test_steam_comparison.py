import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from steam_wallpaper_comparison import (
    compare_sequences,
    measure_sequence,
    wallpaper_window,
)


class SteamComparisonTest(unittest.TestCase):
    def test_black_and_flat_placeholders_are_rejected(self):
        for value in (0, 1, 125):
            with self.subTest(value=value):
                frames = [bytes([value] * 12)] * 4
                result = measure_sequence(frames, (2, 2), 2, 0.001, 1)
                self.assertEqual(result["blank_frames"], [0, 1, 2, 3])
                self.assertFalse(result["usable"])

    def test_static_pattern_and_single_paint_do_not_count_as_motion(self):
        first = bytes([255, 0, 0] + [0, 0, 0] * 3)
        second = bytes([0, 0, 0] + [255, 0, 0] + [0, 0, 0] * 2)
        for frames, expected in (
            ([first] * 4, 0),
            ([first, second, second, second], 1),
        ):
            with self.subTest(expected=expected):
                result = measure_sequence(frames, (2, 2), 2, 0.001, 1)
                self.assertEqual(result["blank_frames"], [])
                self.assertEqual(result["motion_transitions"], expected)
                self.assertFalse(result["usable"])

    def test_noise_at_two_rgb_code_values_does_not_count_as_motion(self):
        first = bytes([200, 0, 0] + [0, 0, 0] * 3)
        second = bytes([198, 2, 2] + [2, 2, 2] * 3)
        result = measure_sequence([first, second, first], (2, 2), 2, 0.001, 1)
        self.assertEqual(result["motion_transitions"], 0)
        self.assertFalse(result["usable"])

    def test_a_pixel_moving_between_two_positions_is_detected(self):
        first = bytes([255, 0, 0] + [0, 0, 0] * 3)
        second = bytes([0, 0, 0] + [255, 0, 0] + [0, 0, 0] * 2)
        result = measure_sequence([first, second, first], (2, 2), 2, 0.001, 1)
        self.assertEqual(result["motion_transitions"], 2)
        self.assertEqual(result["median_changed_pixel_fraction"], 0.5)
        self.assertTrue(result["usable"])

    def test_incomplete_frame_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "RGB frame size"):
            measure_sequence([bytes(12), bytes(11), bytes(12)], (2, 2), 2, 0.001, 1)

    def test_compares_corresponding_frames_in_order(self):
        black, red = bytes((0, 0, 0)), bytes((255, 0, 0))
        comparison = compare_sequences([red, black], [black, black], 2)
        self.assertEqual(
            comparison["same_index_frame_differences"],
            [
                {"rgb_mean_absolute_error": 85, "changed_pixel_fraction": 1},
                {"rgb_mean_absolute_error": 0, "changed_pixel_fraction": 0},
            ],
        )
        self.assertEqual(comparison["median_rgb_mean_absolute_error"], 42.5)

    def test_compare_rejects_missing_and_differently_sized_frames(self):
        black = bytes(3)
        with self.assertRaisesRegex(ValueError, "same non-zero length"):
            compare_sequences([black, black], [black], 2)
        with self.assertRaisesRegex(ValueError, "dimensions differ"):
            compare_sequences([black], [black * 2], 2)

    def test_startup_only_changes_do_not_count_as_sustained_motion(self):
        first = bytes([255, 0, 0] + [0, 0, 0] * 3)
        second = bytes([0, 0, 0] + [255, 0, 0] + [0, 0, 0] * 2)
        result = measure_sequence(
            [first, second, first, first, first], (2, 2), 2, 0.001, 1
        )
        self.assertEqual(result["motion_transitions"], 2)
        self.assertFalse(result["usable"])

    def test_an_appearance_only_case_can_use_a_static_pattern(self):
        frame = bytes([255, 0, 0] + [0, 0, 0] * 3)
        result = measure_sequence(
            [frame] * 3, (2, 2), 2, 0.001, 1, requires_motion=False
        )
        self.assertTrue(result["usable"])
        self.assertFalse(result["motion_required"])

    def test_window_selection_targets_the_renderer_pid_and_exact_title(self):
        geometry = "WINDOW=42\nX=0\nY=0\nWIDTH=640\nHEIGHT=384\nSCREEN=0\n"
        with patch(
            "subprocess.check_output",
            side_effect=["42\n", geometry, "wallpaperengine\n"],
        ) as run:
            result = wallpaper_window("xdotool", 114, (640, 384))
        self.assertEqual(
            run.call_args_list[0].args[0],
            [
                "xdotool",
                "search",
                "--all",
                "--onlyvisible",
                "--pid",
                "114",
                "--name",
                "^wallpaperengine$",
            ],
        )
        self.assertEqual(result["xid"], "0x2a")
        self.assertEqual(result["resolution"], [640, 384])

    def test_window_selection_rejects_ambiguity_and_unexpected_size(self):
        with patch("subprocess.check_output", return_value="42\n43\n"):
            with self.assertRaisesRegex(ValueError, "found 2"):
                wallpaper_window("xdotool", 114, (640, 384))
        geometry = "WINDOW=42\nX=0\nY=0\nWIDTH=320\nHEIGHT=192\nSCREEN=0\n"
        with patch("subprocess.check_output", side_effect=["42\n", geometry]):
            with self.assertRaisesRegex(ValueError, "does not match"):
                wallpaper_window("xdotool", 114, (640, 384))
