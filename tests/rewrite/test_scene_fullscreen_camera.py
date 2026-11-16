from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest


BINARY = os.environ.get("WALLPAPERENGINE_SHADER_TIMELINE_TEST_BINARY")
ASSETS = Path(__file__).resolve().parent / "fixtures" / "authored-size"
LEFT = (64, 128, 191)
RIGHT = (191, 128, 64)
RECTANGLE = (224, 80, 32)


def write_json(path, value):
    path.write_text(json.dumps(value))


def make_scene(project, *, passthrough):
    shutil.copytree(ASSETS, project)
    metadata = json.loads((project / "project.json").read_text())
    metadata["general"] = {"properties": {"cameraenabled": {"type": "bool", "value": False}}}
    write_json(project / "project.json", metadata)

    scene = json.loads((project / "scene.json").read_text())
    rectangle = scene["objects"][0]
    rectangle["size"] = "24 16"
    fullscreen = dict(rectangle, id=2, name="Fullscreen card", image="models/fullscreen.json")
    if passthrough:
        fullscreen["effects"] = [{"file": "effects/copy.json"}]
        (project / "effects").mkdir()
        write_json(project / "effects/copy.json", {"passes": [{"material": "materials/copy.json"}]})
        write_json(project / "materials/copy.json", {"passes": [{"shader": "rectangle"}]})
    camera = {
        "id": 3, "name": "Camera", "camera": "default", "origin": "24 12 0", "zoom": 0.6,
        "visible": {"value": False, "user": "cameraenabled"},
    }
    scene["objects"] = [fullscreen, rectangle, camera]
    write_json(project / "scene.json", scene)

    model = json.loads((project / "models/rectangle.json").read_text())
    model.update(fullscreen=True, passthrough=passthrough, material="materials/fullscreen.json")
    write_json(project / "models/fullscreen.json", model)
    write_json(project / "materials/fullscreen.json", {
        "passes": [{"shader": "fullscreen", "textures": ["rectangle"]}],
    })
    shutil.copyfile(project / "shaders/rectangle.vert", project / "shaders/fullscreen.vert")
    (project / "shaders/fullscreen.frag").write_text("""
varying vec2 v_TexCoord;
void main() {
    gl_FragColor = (v_TexCoord.x < 0.5 ? vec4(64.0, 128.0, 191.0, 255.0)
                                      : vec4(191.0, 128.0, 64.0, 255.0)) / 255.0;
}
""")


@unittest.skipUnless(BINARY, "Set WALLPAPERENGINE_SHADER_TIMELINE_TEST_BINARY in a Wayland session")
class SceneFullscreenCameraTest(unittest.TestCase):
    def test_fullscreen_image_stays_fixed_when_camera_moves(self):
        self.check_fullscreen(passthrough=False)

    def test_fullscreen_passthrough_fills_copy_and_scene_targets(self):
        self.check_fullscreen(passthrough=True)

    def check_fullscreen(self, *, passthrough):
        binary = Path(BINARY).resolve()
        outer = Path(os.environ["WAYLAND_DISPLAY"])
        if not outer.is_absolute():
            outer = Path(os.environ["XDG_RUNTIME_DIR"]) / outer
        with tempfile.TemporaryDirectory(prefix="lwe-fullscreen-") as temporary, ExitStack() as processes:
            root = Path(temporary)
            project = root / "scene"
            make_scene(project, passthrough=passthrough)
            env = dict(os.environ, XDG_RUNTIME_DIR=temporary, XDG_CONFIG_HOME=str(root / "config"),
                       WAYLAND_DISPLAY=str(outer), XDG_SESSION_ID="fullscreen-camera-test")
            for key in ("DISPLAY", "WAYLAND_SOCKET", "NIRI_SOCKET", "DBUS_SESSION_BUS_ADDRESS"):
                env.pop(key, None)

            def start(name, args):
                log = processes.enter_context((root / f"{name}.log").open("wb"))
                process = subprocess.Popen(args, env=env, stdout=log, stderr=subprocess.STDOUT)

                def stop():
                    if process.poll() is None:
                        process.terminate()
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait(timeout=5)

                processes.callback(stop)
                return process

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
            daemon = start("daemon", [binary, "--daemon"])
            wait_until(lambda: next(root.glob("we-*/control.sock"), None), "daemon control socket")

            def run_cli(*args):
                result = subprocess.run([binary, "--screen-root", "winit", *args], env=env,
                                        capture_output=True, text=True, timeout=25)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

            run_cli("--assets-dir", project, "--bg", project, "--scaling", "stretch",
                    "--layer", "background", "--fps", "60", "--no-fullscreen-pause", "--noautomute",
                    "--no-audio-processing", "--disable-mouse", "--silent")

            points = ((5, 6), (154, 6), (77, 14), (83, 82), (5, 90), (154, 90),
                      (80, 48), (66, 55))
            fullscreen = (LEFT, RIGHT, LEFT, RIGHT, LEFT, RIGHT)
            resting = fullscreen + (RECTANGLE, LEFT)
            camera_moved = fullscreen + (RIGHT, RECTANGLE)

            def expect_frame(expected, description):
                actual = None

                def matches():
                    nonlocal actual
                    shot = root / "frame.png"
                    shot.unlink(missing_ok=True)
                    subprocess.run(
                        ["niri", "msg", "action", "screenshot-screen", "--show-pointer",
                         "false", "--path", shot], env=env, check=True, timeout=5,
                    )
                    wait_until(shot.is_file, "screenshot file")
                    rgb = subprocess.run(
                        ["ffmpeg", "-v", "error", "-i", shot, "-vf", "scale=160:96:flags=neighbor",
                         "-frames:v", "1", "-pix_fmt", "rgb24", "-threads", "1", "-f", "rawvideo", "-"],
                        capture_output=True, check=True, timeout=5,
                    ).stdout
                    offsets = (3 * (160 * y + x) for x, y in points)
                    actual = tuple(tuple(rgb[i:i + 3]) for i in offsets)
                    return actual == expected

                try:
                    wait_until(matches, description)
                except AssertionError as error:
                    raise AssertionError(f"Expected {expected}, got {actual}. {error}") from error

            expect_frame(resting, "fullscreen and rectangle with no selected camera")
            run_cli("--set-property", "cameraenabled=true")
            expect_frame(camera_moved, "fixed fullscreen while the ordinary image moves")
            daemon.terminate()
            self.assertEqual(daemon.wait(timeout=10), 0)
