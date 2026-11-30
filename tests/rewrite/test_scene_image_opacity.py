"""Check scene layer composition through the capture CLI."""

import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest


BINARY = os.environ.get("WALLPAPERENGINE_SCENE_CAPTURE_TEST_BINARY")
FIXTURE = Path(__file__).parent / "fixtures" / "authored-size"


@unittest.skipUnless(BINARY, "Set WALLPAPERENGINE_SCENE_CAPTURE_TEST_BINARY for a running test daemon")
class SceneImageOpacityTest(unittest.TestCase):
    def test_generic_image_shaders_render_the_authored_layer_opacity(self):
        with tempfile.TemporaryDirectory(prefix="lwe-image-opacity-") as temporary:
            root = Path(temporary)
            project = root / "project"
            shutil.copytree(FIXTURE, project)
            scene_path = project / "scene.json"
            scene = json.loads(scene_path.read_text())
            original = scene["objects"][0]
            scene["objects"] = []
            layers = [(1, "genericimage4", 40, 0), (2, "genericimage3", 120, 0.5)]
            for layer_id, shader, x, alpha in layers:
                model = f"models/{shader}.json"
                material = f"materials/{shader}.json"
                scene["objects"].append(
                    dict(original, id=layer_id, alpha=alpha, origin=f"{x} 48 0", image=model)
                )
                (project / model).write_text(json.dumps({
                    "material": material, "width": 24, "height": 16,
                }))
                passes = [{"shader": shader, "textures": ["rectangle"], "blending": "translucent"}]
                if shader == "genericimage3":
                    passes.append({"shader": "genericimage4"})
                (project / material).write_text(json.dumps({"passes": passes}))
                shutil.copyfile(project / "shaders/rectangle.vert", project / f"shaders/{shader}.vert")
                (project / f"shaders/{shader}.frag").write_text(
                    "uniform vec4 g_Color4;\nvoid main() { gl_FragColor = g_Color4; }\n"
                )
            (project / "shaders/genericimage4.frag").write_text(
                "uniform vec4 g_Color4;\nuniform sampler2D g_Texture0;\n"
                "varying vec2 v_TexCoord;\n"
                "void main() { gl_FragColor = texSample2D(g_Texture0, v_TexCoord) * g_Color4; }\n"
            )
            scene_path.write_text(json.dumps(scene))
            output = root / "frame.png"
            result = subprocess.run(
                [BINARY, "--bg", project, "--assets-dir", project, "--scaling", "stretch",
                 "--silent", "--screenshot", "0", "--screenshot-output", output],
                capture_output=True, text=True, timeout=25,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            rgb = subprocess.check_output(
                ["ffmpeg", "-v", "error", "-i", output, "-vf", "scale=160:96:flags=neighbor",
                 "-frames:v", "1", "-pix_fmt", "rgb24", "-threads", "1", "-f", "rawvideo", "-"],
                timeout=5,
            )
            self.assertEqual(len(rgb), 160 * 96 * 3)
            for x, expected in [(40, (51, 102, 204)), (120, (153, 179, 230))]:
                with self.subTest(x=x):
                    offset = (48 * 160 + x) * 3
                    pixel = tuple(rgb[offset:offset + 3])
                    self.assertTrue(
                        all(abs(actual - wanted) <= 1 for actual, wanted in zip(pixel, expected)),
                        f"Expected {expected}, got {pixel}",
                    )

    def test_direct_mesh_and_image_share_depth_order(self):
        with tempfile.TemporaryDirectory(prefix="lwe-mesh-depth-") as temporary:
            root = Path(temporary)
            project = root / "project"
            shutil.copytree(FIXTURE, project)
            scene_path = project / "scene.json"
            scene = json.loads(scene_path.read_text())
            scene["objects"][0]["origin"] = "80 48 -5"
            scene["objects"].append({
                "id": 2, "name": "Near triangle", "model": "models/triangle.mdl",
                "origin": "80 48 5",
            })
            scene_path.write_text(json.dumps(scene))

            material = {
                "shader": "rectangle", "textures": ["rectangle"],
                "depthtest": "enabled", "depthwrite": "enabled",
            }
            (project / "materials/rectangle.json").write_text(json.dumps({"passes": [material]}))
            (project / "materials/triangle.json").write_text(json.dumps({
                "passes": [dict(material, shader="triangle")],
            }))
            shutil.copyfile(project / "shaders/rectangle.vert", project / "shaders/triangle.vert")
            (project / "shaders/triangle.frag").write_text(
                "void main() { gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }\n"
            )

            vertices = b"".join(
                struct.pack("<3f36x", x, y, 0.0) for x, y in [(-20, -15), (20, -15), (0, 20)]
            )
            mesh = (
                b"MDLV0023\0" + struct.pack("<3I", 0xF, 1, 1)
                + b"materials/triangle.json\0" + bytes(28)
                + struct.pack("<2I", 0xF, len(vertices)) + vertices
                + struct.pack("<I3H", 6, 0, 1, 2)
            )
            (project / "models/triangle.mdl").write_bytes(mesh)

            output = root / "frame.png"
            result = subprocess.run(
                [BINARY, "--bg", project, "--assets-dir", project, "--scaling", "stretch",
                 "--window", "0x0x160x96", "--silent", "--screenshot", "0",
                 "--screenshot-output", output],
                capture_output=True, text=True, timeout=25,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            rgb = subprocess.check_output(
                ["ffmpeg", "-v", "error", "-i", output, "-frames:v", "1",
                 "-pix_fmt", "rgb24", "-threads", "1", "-f", "rawvideo", "-"],
                timeout=5,
            )
            self.assertEqual(len(rgb), 160 * 96 * 3)
            offset = (48 * 160 + 80) * 3
            self.assertEqual(tuple(rgb[offset:offset + 3]), (255, 0, 0))
