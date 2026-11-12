from pathlib import Path
import subprocess
import tempfile
import unittest


MODULES = Path(__file__).resolve().parents[2] / "CMakeModules"


class MpvTests(unittest.TestCase):
    def configure(self, render_param, valid_library=True):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            headers = root / "include/mpv"
            headers.mkdir(parents=True)
            (headers / "client.h").write_text('extern "C" unsigned long mpv_client_api_version();\n')
            (headers / "render.h").write_text(f"enum mpv_render_param_type {{ {render_param} }};\n")
            library = root / "libmpv.so"
            if valid_library:
                stub = root / "mpv.cpp"
                stub.write_text('extern "C" unsigned long mpv_client_api_version() { return 1; }\n')
                subprocess.run(["c++", "-shared", "-fPIC", str(stub), "-o", str(library)], check=True)
            else:
                library.touch()
            (root / "CMakeLists.txt").write_text(
                "cmake_minimum_required(VERSION 3.22.1)\n"
                "project(check_mpv LANGUAGES CXX)\n"
                f'set(CMAKE_MODULE_PATH "{MODULES}")\n'
                f'set(MPV_INCLUDE_DIR "{headers.parent}" CACHE PATH "")\n'
                f'set(MPV_LIBRARY_mpv "{library}" CACHE FILEPATH "")\n'
                "find_package(MPV REQUIRED MODULE)\n"
            )
            return subprocess.run(
                ["cmake", "-S", str(root), "-B", str(root / "build")],
                text=True,
                capture_output=True,
                timeout=30,
            )

    def test_configure_accepts_required_render_api(self):
        result = self.configure("MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_configure_rejects_missing_render_api(self):
        result = self.configure("MPV_RENDER_PARAM_INVALID")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME", result.stderr)

    def test_configure_rejects_unlinkable_library(self):
        result = self.configure("MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME", valid_library=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("MPV", result.stderr)
