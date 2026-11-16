from contextlib import ExitStack
import os
from pathlib import Path
import re
import shutil
import signal
from struct import pack
import subprocess
import tempfile
import time
import unittest


BINARY = os.environ.get("WALLPAPERENGINE_SCENE_PKG_TEST_BINARY")
STRACE = shutil.which("strace")
ASSETS = Path(__file__).resolve().parent / "fixtures" / "authored-size"
BACKGROUND = (51, 102, 204)
SWAPPED = (32, 80, 224)
WITH_DEFAULT_TEXTURE = (32, 184, 224)


def make_package(project, *, shader_default):
    project.mkdir()
    shutil.copyfile(ASSETS / "project.json", project / "project.json")
    entries = {
        name: (ASSETS / name).read_bytes() for name in (
            "scene.json", "models/rectangle.json", "materials/rectangle.tex",
        )
    }
    entries["materials/rectangle.json"] = b'{"passes":[{"shader":"pkg-only","textures":["rectangle"]}]}'
    entries["shaders/pkg-only.vert"] = (ASSETS / "shaders" / "rectangle.vert").read_bytes()
    entries["shaders/pkg-only.frag"] = b"""
#include "pkg-only-color.h"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() { gl_FragColor = pkgColor(texSample2D(g_Texture0, v_TexCoord)); }
"""
    entries["shaders/pkg-only-color.h"] = b"vec4 pkgColor(vec4 color) { return color.bgra; }\n"
    if shader_default:
        entries["materials/pkg-only-default.tex"] = (
            ASSETS.parent / "puppet-effects" / "materials" / "stripes.tex"
        ).read_bytes()
        entries["shaders/pkg-only-color.h"] = b"""
uniform sampler2D g_Texture1; // {"default":"pkg-only-default"}
vec4 pkgColor(vec4 color) {
    vec4 accent = texSample2D(g_Texture1, vec2(0.75, 0.5));
    return vec4(accent.rg, color.r, color.a);
}
"""
    index = bytearray(pack("<I", 8) + b"PKGV0001" + pack("<I", len(entries)))
    payload = bytearray()
    for name, content in entries.items():
        key = name.encode()
        index.extend(pack("<I", len(key)) + key + pack("<II", len(payload), len(content)))
        payload.extend(content)
    package = project / "scene.pkg"
    package.write_bytes(index + payload)
    return package


@unittest.skipUnless(BINARY and STRACE, "Set WALLPAPERENGINE_SCENE_PKG_TEST_BINARY with strace in a Wayland session")
class ScenePackageTest(unittest.TestCase):
    def test_draws_package_only_assets_with_one_package_read_open(self):
        self.check_package(shader_default=False)

    def test_reads_shader_default_texture_without_reopening_package(self):
        self.check_package(shader_default=True)

    def check_package(self, *, shader_default):
        binary = Path(BINARY).resolve()
        outer = Path(os.environ["WAYLAND_DISPLAY"])
        if not outer.is_absolute():
            outer = Path(os.environ["XDG_RUNTIME_DIR"]) / outer
        with tempfile.TemporaryDirectory(prefix="lwe-pkg-") as temporary, ExitStack() as processes:
            root = Path(temporary).resolve()
            project = root / "project"
            package = make_package(project, shader_default=shader_default)
            common = root / "assets"
            common.mkdir()
            env = dict(os.environ, XDG_RUNTIME_DIR=temporary, XDG_CONFIG_HOME=str(root / "config"),
                       WAYLAND_DISPLAY=str(outer), XDG_SESSION_ID="scene-pkg-test")
            for key in ("DISPLAY", "WAYLAND_SOCKET", "NIRI_SOCKET", "DBUS_SESSION_BUS_ADDRESS"):
                env.pop(key, None)

            def start(name, args):
                log = processes.enter_context((root / f"{name}.log").open("wb"))
                child = subprocess.Popen(args, env=env, cwd=root, start_new_session=True,
                                         stdout=log, stderr=subprocess.STDOUT)

                def stop():
                    if child.poll() is None:
                        try:
                            os.killpg(child.pid, signal.SIGTERM)
                        except ProcessLookupError:
                            pass
                    try:
                        child.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        try:
                            os.killpg(child.pid, signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                        child.wait(timeout=5)

                processes.callback(stop)

            def wait_until(probe, description):
                deadline = time.monotonic() + 6
                while time.monotonic() < deadline:
                    value = probe()
                    if value:
                        return value
                    time.sleep(0.02)
                logs = {p.name: p.read_text(errors="replace") for p in root.glob("*.log")}
                self.fail(f"{description}: {logs}")

            config = root / "niri.kdl"
            config.write_text("hotkey-overlay { skip-at-startup; }\nanimations { off; }\n")
            start("niri", ["niri", "-c", config])
            niri = wait_until(lambda: next(root.glob("niri.*.sock"), None), "niri socket")
            display = wait_until(lambda: next((p for p in root.glob("wayland-*") if p.is_socket()), None),
                                 "Wayland socket")
            env.update(NIRI_SOCKET=str(niri), WAYLAND_DISPLAY=display.name)
            trace = root / "package.strace"
            start("daemon", [STRACE, "-f", "-yy", "-e", "trace=open,openat,openat2",
                             "-e", "status=successful", "-o", trace, "--", binary, "--daemon"])
            wait_until(lambda: next(root.glob("we-*/control.sock"), None), "daemon control socket")
            result = subprocess.run(
                [binary, "--screen-root", "winit", "--assets-dir", common, "--bg", project,
                 "--scaling", "stretch", "--layer", "background", "--fps", "60",
                 "--no-fullscreen-pause", "--noautomute", "--no-audio-processing",
                 "--disable-mouse", "--silent"],
                env=env, cwd=root, capture_output=True, text=True, timeout=25,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr
                             + (root / "daemon.log").read_text(errors="replace"))

            actual = None
            expected_color = WITH_DEFAULT_TEXTURE if shader_default else SWAPPED

            def package_pixels_visible():
                nonlocal actual
                shot = root / "frame.png"
                shot.unlink(missing_ok=True)
                subprocess.run(["niri", "msg", "action", "screenshot-screen", "--show-pointer",
                                "false", "--path", shot], env=env, check=True, timeout=5)
                wait_until(shot.is_file, "screenshot file")
                frame = subprocess.run(
                    ["ffmpeg", "-v", "error", "-i", shot, "-vf", "scale=160:96:flags=neighbor",
                     "-frames:v", "1", "-pix_fmt", "rgb24", "-threads", "1", "-f", "rawvideo", "-"],
                    capture_output=True, check=True, timeout=5,
                ).stdout
                offsets = (3 * (160 * 48 + x) for x in (30, 80, 130))
                actual = tuple(tuple(frame[i:i + 3]) for i in offsets)
                return actual == (BACKGROUND, expected_color, BACKGROUND)

            try:
                wait_until(package_pixels_visible, "the package texture and shader include are visible")
            except AssertionError as error:
                error.add_note(f"Last capture: {actual}")
                raise

            result_path = re.compile(rf"=\s*\d+<{re.escape(str(package))}>$")
            opens = [line for line in trace.read_text(errors="replace").splitlines() if result_path.search(line)]
            # Rust uses O_PATH to pin the inode before reopening it for reads.
            readable = [line for line in opens if "O_PATH" not in line]
            self.assertEqual(len(readable), 1, "\n".join(opens))
