from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest


BINARY = os.environ.get("WALLPAPERENGINE_SCENE_PARTICLE_SEQUENCE_TEST_BINARY")
TESTS = Path(__file__).resolve().parent.parent
ASSETS = TESTS / "rewrite" / "fixtures" / "authored-size"
PARTICLE = TESTS / "abi" / "fixtures" / "particle"
COMPILED_SHEET = (TESTS.parent / "crates" / "scene" / "tests" / "fixtures" / "input_tex"
                  / "original-compiler-two-sequences.tex")


def write_json(path, value):
    path.write_text(json.dumps(value))


def make_scene(project, compiled_sheet):
    shutil.copytree(PARTICLE, project)
    scene = json.loads((project / "scene.json").read_text())
    base = scene["objects"][0]
    scene["objects"] = []
    for layer_id, x, texture, duration in ((1, 45, "short", 2), (2, 115, "long", 8)):
        definition = dict(base["particle"], material=f"materials/{texture}.json", initializer=[
            {"name": "lifetimerandom", "min": 6, "max": 6},
        ])
        scene["objects"].append(dict(base, id=layer_id, name=texture, origin=f"{x} 48 0",
                                     particle=definition))
        source = COMPILED_SHEET if compiled_sheet else ASSETS / "materials" / "rectangle.tex"
        shutil.copyfile(source, project / "materials" / f"{texture}.tex")
        write_json(project / "materials" / f"{texture}.json", {
            "passes": [{"shader": "particle", "textures": [texture]}],
        })
        write_json(project / "materials" / f"{texture}.tex-json", {
            "spritesheetsequences": [{"frames": 2, "width": 4, "height": 4, "duration": duration}],
        })
    write_json(project / "scene.json", scene)

    (project / "shaders" / "particle.vert").write_text("""
attribute vec3 a_Position;
attribute vec4 a_TexCoordVec4;
attribute vec4 a_TexCoordVec4C1;
uniform mat4 g_ModelViewProjectionMatrix;
varying float v_Sequence;
void main() {
    vec2 corner = (a_TexCoordVec4.xy - vec2(0.5)) * a_TexCoordVec4.w;
    gl_Position = g_ModelViewProjectionMatrix * vec4(a_Position + vec3(corner, 0.0), 1.0);
    v_Sequence = a_TexCoordVec4C1.w;
}
""")
    compiled = "#define CHECK_COMPILED_FRAMES 1\n" if compiled_sheet else ""
    (project / "shaders" / "particle.frag").write_text(compiled + """
varying float v_Sequence;
uniform vec4 g_RenderVar1;
void main() {
#if SPRITESHEET
    float frameCountMatches = 1.0;
#if CHECK_COMPILED_FRAMES
    frameCountMatches = float(g_RenderVar1.z == 3.0);
#endif
    gl_FragColor = vec4(v_Sequence, frameCountMatches, 0.0, 1.0);
#else
    gl_FragColor = vec4(v_Sequence, 0.0, 0.0, 1.0);
#endif
}
""")


@unittest.skipUnless(BINARY, "Set WALLPAPERENGINE_SCENE_PARTICLE_SEQUENCE_TEST_BINARY in a Wayland session")
class ParticleSequenceTest(unittest.TestCase):
    def test_different_sheet_durations_share_the_same_lifetime_progress(self):
        self.check_sequence(compiled_sheet=False)

    def test_compiler_generated_frame_table_supplies_all_frames(self):
        self.check_sequence(compiled_sheet=True)

    def check_sequence(self, compiled_sheet):
        binary = Path(BINARY).resolve()
        outer = Path(os.environ["WAYLAND_DISPLAY"])
        if not outer.is_absolute():
            outer = Path(os.environ["XDG_RUNTIME_DIR"]) / outer
        with tempfile.TemporaryDirectory(prefix="lwe-sequence-") as temporary, ExitStack() as processes:
            root = Path(temporary)
            project = root / "scene"
            make_scene(project, compiled_sheet)
            env = dict(os.environ, XDG_RUNTIME_DIR=temporary, XDG_CONFIG_HOME=str(root / "config"),
                       WAYLAND_DISPLAY=str(outer), XDG_SESSION_ID="particle-sequence-test")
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
                    result = probe()
                    if result:
                        return result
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
                [binary, "--screen-root", "winit", "--assets-dir", ASSETS, "--bg", project,
                 "--scaling", "stretch", "--layer", "background", "--fps", "60",
                 "--no-fullscreen-pause", "--noautomute", "--no-audio-processing",
                 "--disable-mouse", "--silent"],
                capture_output=True, env=env, text=True, timeout=25,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

            def sequence_progress(minimum):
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
                offsets = (3 * (160 * 48 + x) for x in (45, 115))
                pixels = tuple(tuple(frame[i:i + 3]) for i in offsets)
                if all(pixel[1:] == (255, 0) and pixel[0] >= minimum for pixel in pixels):
                    return tuple(pixel[0] for pixel in pixels)
                return None

            first = wait_until(lambda: sequence_progress(16), "both sprite sheets have begun their sequence")
            self.assertLessEqual(abs(first[0] - first[1]), 1, f"Initial sequence values: {first}")
            later = wait_until(lambda: sequence_progress(max(first) + 16), "both sprite sequences advance")
            self.assertLessEqual(abs(later[0] - later[1]), 1, f"Later sequence values: {later}")
            daemon.terminate()
            self.assertEqual(daemon.wait(timeout=10), 0)
