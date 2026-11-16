from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest


BINARY = os.environ.get("WALLPAPERENGINE_SCENE_COMPOSE_TEST_BINARY")
ASSETS = Path(__file__).resolve().parent / "fixtures" / "authored-size"
BACKGROUND = (51, 102, 204)
CHILD = (64, 128, 191)
PARENT = (191, 128, 64)
CHILD_FBO = "_rt_imageLayerComposite_411_a"


def write_json(path, value):
    path.write_text(json.dumps(value))


def make_compose_scene(project, *, primary_texture):
    shutil.copytree(ASSETS, project)
    scene = json.loads((project / "scene.json").read_text())
    rectangle = scene["objects"][0]
    parent = dict(rectangle, id=1111, name="Composition", origin="65 48 0", size="48 24")
    child = dict(rectangle, id=411, name="Source", origin="30 0 0", size="48 24",
                 parent=1111, image="models/source.json")
    parent["dependencies"] = [411]
    if primary_texture:
        # The parent inherits its dimensions from the source framebuffer.
        del parent["size"]
    else:
        parent["effects"] = [{
            "file": "effects/composite.json",
            "passes": [{"id": 0, "textures": [None, CHILD_FBO]}],
        }]
    # The source's base pass fills _a, then its copy pass draws the source to the screen.
    child["effects"] = [{"file": "effects/source.json"}]
    scene["objects"] = [parent, child]
    write_json(project / "scene.json", scene)

    model = json.loads((project / "models/rectangle.json").read_text())
    model["material"] = "materials/source.json"
    write_json(project / "models/source.json", model)
    write_json(project / "materials/source.json", {
        "passes": [{"shader": "source", "textures": ["rectangle"]}],
    })
    write_json(project / "materials/copy.json", {"passes": [{"shader": "rectangle"}]})
    (project / "effects").mkdir()
    write_json(project / "effects/source.json", {"passes": [{"material": "materials/copy.json"}]})
    if primary_texture:
        write_json(project / "materials/rectangle.json", {
            "passes": [{"shader": "composite", "textures": [CHILD_FBO]}],
        })
    else:
        write_json(project / "materials/composite.json", {
            "passes": [{"shader": "composite", "textures": [None, "rectangle"]}],
        })
        write_json(project / "effects/composite.json", {
            "passes": [{"material": "materials/composite.json"}],
        })
    for shader in ("source", "composite"):
        shutil.copyfile(project / "shaders/rectangle.vert", project / f"shaders/{shader}.vert")
    (project / "shaders/source.frag").write_text("""
void main() { gl_FragColor = vec4(64.0, 128.0, 191.0, 255.0) / 255.0; }
""")
    sampler = "g_Texture0" if primary_texture else "g_Texture1"
    (project / "shaders/composite.frag").write_text(f"""
uniform sampler2D {sampler};
void main() {{ gl_FragColor = texSample2D({sampler}, vec2(0.5)).bgra; }}
""")


@unittest.skipUnless(BINARY, "Set WALLPAPERENGINE_SCENE_COMPOSE_TEST_BINARY in a Wayland session")
class SceneComposeDependencyTest(unittest.TestCase):
    def test_parent_composites_its_child_in_draw_dependency_order(self):
        self.check_composite(primary_texture=False)

    def test_parent_gets_geometry_and_texture_from_its_child(self):
        self.check_composite(primary_texture=True)

    def check_composite(self, *, primary_texture):
        binary = Path(BINARY).resolve()
        outer = Path(os.environ["WAYLAND_DISPLAY"])
        if not outer.is_absolute():
            outer = Path(os.environ["XDG_RUNTIME_DIR"]) / outer
        with tempfile.TemporaryDirectory(prefix="lwe-compose-") as temporary, ExitStack() as processes:
            root = Path(temporary)
            project = root / "scene"
            make_compose_scene(project, primary_texture=primary_texture)
            env = dict(os.environ, XDG_RUNTIME_DIR=temporary, XDG_CONFIG_HOME=str(root / "config"),
                       WAYLAND_DISPLAY=str(outer), XDG_SESSION_ID="compose-test")
            for key in ("DISPLAY", "WAYLAND_SOCKET", "NIRI_SOCKET", "DBUS_SESSION_BUS_ADDRESS"):
                env.pop(key, None)

            def start(name, args):
                log = processes.enter_context((root / f"{name}.log").open("wb"))
                child = subprocess.Popen(args, env=env, stdout=log, stderr=subprocess.STDOUT)

                def stop():
                    if child.poll() is None:
                        child.terminate()
                    try:
                        child.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        child.kill()
                        child.wait(timeout=5)

                processes.callback(stop)
                return child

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
            result = subprocess.run(
                [binary, "--screen-root", "winit", "--assets-dir", project, "--bg", project,
                 "--scaling", "stretch", "--layer", "background", "--fps", "60",
                 "--no-fullscreen-pause", "--noautomute", "--no-audio-processing",
                 "--disable-mouse", "--silent"],
                env=env, capture_output=True, text=True, timeout=25,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr
                             + (root / "daemon.log").read_text(errors="replace"))

            expected = (PARENT, PARENT, CHILD, BACKGROUND)
            actual = None

            def composite_visible():
                nonlocal actual
                shot = root / "frame.png"
                shot.unlink(missing_ok=True)
                subprocess.run(["niri", "msg", "action", "screenshot-screen", "--show-pointer",
                                "false", "--path", shot], env=env, check=True, timeout=5)

                def read_frame():
                    rgb = subprocess.run(
                        ["ffmpeg", "-v", "error", "-i", shot, "-vf", "scale=160:96:flags=neighbor",
                         "-frames:v", "1", "-pix_fmt", "rgb24", "-threads", "1", "-f", "rawvideo", "-"],
                        capture_output=True, timeout=5,
                    )
                    return rgb.stdout if rgb.returncode == 0 else None

                frame = wait_until(read_frame, "screenshot pixels")
                # The overlap must show the parent's remapping, with the child still visible to its right.
                offsets = (3 * (160 * 48 + x) for x in (53, 80, 105, 128))
                actual = tuple(tuple(frame[i:i + 3]) for i in offsets)
                return actual == expected

            try:
                wait_until(composite_visible, "composited child pixels")
            except AssertionError as error:
                raise AssertionError(f"Expected {expected}, got {actual}. {error}") from error
            daemon.terminate()
            self.assertEqual(daemon.wait(timeout=10), 0)
