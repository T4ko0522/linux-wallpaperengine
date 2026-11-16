import array
from contextlib import ExitStack
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest


BINARY = os.environ.get("WALLPAPERENGINE_SCENE_AUDIO_TEST_BINARY")
TESTS = Path(__file__).resolve().parent.parent
PARTICLE_FIXTURE = TESTS / "abi" / "fixtures" / "particle"
COMMON_ASSETS = TESTS / "rewrite" / "fixtures" / "authored-size"
BACKGROUND = (51, 102, 204)
PARTICLE = (255, 255, 255)


@unittest.skipUnless(BINARY, "Set WALLPAPERENGINE_SCENE_AUDIO_TEST_BINARY in a Wayland session")
class SceneAudioCaptureTest(unittest.TestCase):
    def test_monitor_tone_drives_the_authored_particle_band(self):
        self.check_monitor_tone(external=False)

    def test_monitor_tone_drives_an_external_particle_emitter(self):
        self.check_monitor_tone(external=True)

    def test_opposite_phase_stereo_drives_the_authored_particle_band(self):
        self.check_monitor_tone(external=False, stereo="opposite-phase")

    def test_stereo_channels_drive_their_own_particle_and_script(self):
        self.check_monitor_tone(external=False, stereo="separate-channels")

    def test_stereo_tone_moves_particles_with_audio_turbulence(self):
        self.check_monitor_tone(external=False, stereo="turbulence")

    def test_group_script_starts_its_timeline_for_child_particles(self):
        self.check_monitor_tone(external=False, group_timeline=True)

    def test_non_visual_parents_animate_child_particles(self):
        for parent in ({"sound": [], "startsilent": True}, {"light": {}}, {"shape": {}}):
            with self.subTest(parent=parent):
                self.check_monitor_tone(external=False, group_timeline=True, parent=parent)

    def check_monitor_tone(self, *, external, group_timeline=False, parent=None, stereo=None):
        separate_channels = stereo == "separate-channels"
        turbulence = stereo == "turbulence"
        outer = Path(os.environ["WAYLAND_DISPLAY"])
        if not outer.is_absolute():
            outer = Path(os.environ["XDG_RUNTIME_DIR"]) / outer
        with tempfile.TemporaryDirectory(prefix="lwe-audio-") as temporary, ExitStack() as processes:
            root = Path(temporary)
            project = root / "particle"
            shutil.copytree(PARTICLE_FIXTURE, project)
            metadata = json.loads((project / "project.json").read_text())
            metadata["general"] = {
                "supportsaudioprocessing": True,
                "properties": {
                    "particles": {"type": "bool", "value": False},
                    "move": {"type": "bool", "value": False},
                },
            }
            (project / "project.json").write_text(json.dumps(metadata))
            scene = json.loads((project / "scene.json").read_text())
            layer = scene["objects"][0]
            particle = layer["particle"]
            layer["parent"] = 3
            layer["origin"] = {
                "value": "60 48 0",
                "animation": {
                    "options": {
                        "fps": 30, "length": 15, "mode": "single",
                        "name": "move", "startpaused": True,
                    },
                    "c0": [{"frame": 0, "value": 60}, {"frame": 15, "value": 80}],
                },
                "script": """const move = thisLayer.getAnimation('move');
export function applyUserProperties(changed) {
    if (changed.move === true) move.play();
}""",
            }
            group = {
                "id": 3,
                "name": "Particle group",
                "solid": True,
                "origin": "6 0 0",
                "visible": {"value": False, "user": "particles"},
            }
            if group_timeline:
                group["origin"] = layer["origin"]
                group["origin"]["value"] = "6 0 0"
                keys = group["origin"]["animation"]["c0"]
                keys[0]["value"] = 6
                keys[1]["value"] = 26
                layer["origin"] = "60 48 0"
            if parent:
                group.update(parent)
            scene["objects"].insert(0, group)
            layer["instanceoverride"] = {"rate": 2.0}
            particle["maxcount"] = 128
            emitter = particle["emitter"][0]
            emitter.update(instantaneous=0, rate=120, origin="-38 0 0", controlpoint=1)
            particle["emitter"].insert(0, dict(
                emitter, origin="2 0 0", audioprocessingmode=3,
                audioprocessingbounds="0.25 0.75", audioprocessingexponent=2,
                audioprocessingfrequencystart=6, audioprocessingfrequencyend=6,
            ))
            if separate_channels:
                average_emitter = particle["emitter"][0]
                particle["emitter"].extend([
                    dict(average_emitter, origin="-83 0 0", audioprocessingmode=1),
                    dict(average_emitter, origin="-15 0 0", audioprocessingmode=2),
                ])
            particle["renderer"] = [{"name": "sprite"}]
            particle["controlpoint"] = [{"id": 1, "offset": "12 0 0"}]
            particle["initializer"] = [
                {"name": "lifetimerandom", "min": 0.25, "max": 0.25},
                {"name": "sizerandom", "min": 8, "max": 8},
            ]
            # The samples five pixels from the emitter centers require the
            # authored size to be enlarged by SizeChange.
            particle["operator"] = [
                {"name": "sizechange", "startvalue": 4, "endvalue": 4},
            ]
            if external:
                (project / "particle.json").write_text(json.dumps(particle))
                layer["particle"] = "particle.json"
            if turbulence:
                scene["objects"].append({
                    "id": 6,
                    "name": "Audio turbulence",
                    "parent": 3,
                    "origin": "19 24 0",
                    "particle": {
                        "maxcount": 1,
                        "material": particle["material"],
                        "emitter": [dict(emitter, instantaneous=1, rate=0,
                                         origin="0 0 0", controlpoint=0)],
                        "renderer": particle["renderer"],
                        "initializer": [
                            {"name": "lifetimerandom", "min": 30, "max": 30},
                            {"name": "sizerandom", "min": 10, "max": 10},
                        ],
                        # Zero spatial and time scales keep the curl constant.
                        "operator": [{
                            "name": "turbulence",
                            "scale": 0, "timescale": 0, "mask": "1 0 0",
                            "speedmin": 350, "speedmax": 350,
                            "phasemin": 0, "phasemax": 0,
                            "audioprocessingmode": 1,
                            "audioprocessingbounds": "0.25 0.75",
                            "audioprocessingexponent": 2,
                            "audioprocessingfrequencystart": 6,
                            "audioprocessingfrequencyend": 6,
                        }, {"name": "movement"}],
                    },
                })

            def add_spectrum_indicator(layer_id, x, channel, condition):
                scene["objects"].append({
                    "id": layer_id,
                    "name": f"SceneScript spectrum {channel}",
                    "image": "models/rectangle.json",
                    "origin": f"{x} 48 0",
                    "size": "16 16",
                    "visible": {
                        "value": False,
                        "script": f"""const bins = engine.registerAudioBuffers(engine.AUDIO_RESOLUTION_16).{channel};
export function update() {{ return {condition}; }}""",
                    },
                })

            if separate_channels or turbulence:
                add_spectrum_indicator(2, 130, "average", "bins[6] > 0.25 && bins[6] < 0.75")
                add_spectrum_indicator(4, 117, "left", "bins[6] > 0.5")
                add_spectrum_indicator(5, 147, "right", "bins[6] > 0.5")
            else:
                add_spectrum_indicator(2, 130, "average", "bins[6] > 0.5")
            # The spectrum indicator samples a default declared in a shader include.
            shaders = project / "shaders"
            (shaders / "spectrum.h").write_text(
                'uniform sampler2D g_Texture1; // {"default":"spectrum"}\n'
            )
            (shaders / "rectangle.frag").write_text(
                '#include "spectrum.h"\n'
                'void main() { gl_FragColor = texSample2D(g_Texture1, vec2(0.5)); }\n'
            )
            shutil.copyfile(COMMON_ASSETS / "materials/rectangle.tex",
                            project / "materials/spectrum.tex")
            (project / "scene.json").write_text(json.dumps(scene))

            env = dict(os.environ, XDG_RUNTIME_DIR=temporary,
                       XDG_CONFIG_HOME=str(root / "config"), WAYLAND_DISPLAY=str(outer),
                       PULSE_SERVER=f"unix:{root}/pulse", PULSE_RUNTIME_PATH=temporary,
                       XDG_SESSION_ID="scene-audio-test", SDL_AUDIODRIVER="dummy")
            for key in ("DISPLAY", "WAYLAND_SOCKET", "NIRI_SOCKET", "DBUS_SESSION_BUS_ADDRESS"):
                env.pop(key, None)

            def start(name, args, **kwargs):
                log = processes.enter_context((root / f"{name}.log").open("w+b"))
                child = subprocess.Popen(args, env=env, stdout=log, stderr=log, **kwargs)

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

            def wait_until(predicate, description):
                deadline = time.monotonic() + 6
                while not predicate():
                    if time.monotonic() >= deadline:
                        logs = {p.name: p.read_text(errors="replace") for p in root.glob("*.log")}
                        self.fail(f"{description}: {logs}")
                    time.sleep(0.02)

            def run(args):
                result = subprocess.run(args, env=env, capture_output=True, timeout=25)
                self.assertEqual(result.returncode, 0, result.stderr.decode(errors="replace"))
                return result.stdout

            sink_channels = 2 if stereo else 1
            start("pulse", [
                "pulseaudio", "-n", "--daemonize=no", "--exit-idle-time=-1",
                f"--load=module-native-protocol-unix socket={root}/pulse auth-anonymous=1",
                f"--load=module-null-sink sink_name=lwe_test rate=44100 channels={sink_channels}",
            ])
            wait_until(lambda: subprocess.run(
                ["pactl", "info"], env=env, capture_output=True, timeout=1
            ).returncode == 0, "private PulseAudio startup")
            config = root / "niri.kdl"
            config.write_text("hotkey-overlay { skip-at-startup; }\nanimations { off; }\n")
            start("niri", ["niri", "-c", config])
            wait_until(lambda: list(root.glob("niri.*.sock"))
                       and any(p.is_socket() for p in root.glob("wayland-*")), "nested niri startup")
            env["NIRI_SOCKET"] = str(next(root.glob("niri.*.sock")))
            env["WAYLAND_DISPLAY"] = next(p.name for p in root.glob("wayland-*") if p.is_socket())
            start("daemon", [BINARY, "--daemon"])
            wait_until(lambda: list(root.glob("we-*/control.sock")), "CLI daemon startup")
            select = [
                BINARY, "--assets-dir", COMMON_ASSETS, "--screen-root", "winit", "--bg", project,
                "--fps", "60", "--scaling", "stretch", "--layer", "background",
                "--no-fullscreen-pause", "--noautomute", "--disable-mouse", "--silent",
            ]

            sample_points = [(x, 48) for x in (65, 105, 130, 45)]
            silent_details = ()
            if separate_channels:
                sample_points += [(x, 48) for x in (15, 83, 117, 147)]
                silent_details = (BACKGROUND,) * 4
            if turbulence:
                shifted_points = (4, 8, 12, 16, 34, 38, 42, 46, 50, 54, 58)
                sample_points += [(117, 48), (147, 48)]
                sample_points += [(x, 72) for x in (25,) + shifted_points]
                turbulence_at_spawn = (PARTICLE,) + (BACKGROUND,) * len(shifted_points)
                silent_details = (BACKGROUND, BACKGROUND) + turbulence_at_spawn

            def pixels():
                shot = root / "frame.png"
                shot.unlink(missing_ok=True)
                run(["niri", "msg", "action", "screenshot-screen", "--show-pointer", "false",
                     "--path", shot])
                wait_until(shot.is_file, "screenshot")
                frame = run(["ffmpeg", "-v", "error", "-i", shot, "-vf",
                             "scale=160:96:flags=neighbor", "-frames:v", "1",
                             "-pix_fmt", "rgb24", "-threads", "1", "-f", "rawvideo", "-"])
                offsets = ((y * 160 + x) * 3 for x, y in sample_points)
                return tuple(tuple(frame[offset:offset + 3]) for offset in offsets)

            def expect_pixels(expected, description):
                actual = None

                def matches():
                    nonlocal actual
                    actual = pixels()[:len(expected)]
                    return actual == expected

                try:
                    wait_until(matches, description)
                except AssertionError as failure:
                    failure.add_note(f"Expected pixels {expected}, last capture {actual}")
                    raise

            def capture_streams():
                return json.loads(run(["pactl", "--format=json", "list", "source-outputs"]))

            def play_tone(name, samples, channels):
                track = processes.enter_context((root / f"{name}.raw").open("w+b"))
                samples.tofile(track)
                track.seek(0)
                return start(name, [
                    "pacat", "--device=lwe_test", "--raw", "--format=float32ne",
                    "--rate=44100", f"--channels={channels}", "--latency-msec=20",
                ], stdin=track)

            def play_stereo_tone(name, tone, left_gain, right_gain):
                samples = array.array("f", (
                    sample for amplitude in tone
                    for sample in (left_gain * amplitude, right_gain * amplitude)
                ))
                return play_tone(name, samples, 2)

            run(select)
            silent = (PARTICLE, BACKGROUND, BACKGROUND, BACKGROUND) + silent_details
            expect_pixels((BACKGROUND,) * len(sample_points), "initial particle visibility")
            run([BINARY, "--screen-root", "winit", "--set-property", "particles=true"])
            initial = (BACKGROUND, BACKGROUND, BACKGROUND, PARTICLE) + silent_details
            expect_pixels(initial[:4] if turbulence else initial, "paused Particle timeline")
            run([BINARY, "--screen-root", "winit", "--set-property", "move=true"])
            expect_pixels(silent, "Particle timeline finished on a silent monitor")
            # The existing 16-band extractor selects FFT bin 54 for band 6.
            tone = array.array("f", (
                0.5 * math.sin(math.tau * 54 * i / 1024) for i in range(44100 * 16)
            ))
            indicator = (224, 80, 32)
            audible = (PARTICLE, PARTICLE, indicator, BACKGROUND)
            if turbulence:
                player = play_stereo_tone("right-only", tone, 0, 1)
                right_only = audible + (BACKGROUND, indicator) + turbulence_at_spawn
                expect_pixels(right_only,
                              "right-only tone leaves left-channel turbulence at spawn")
                # Give a misrouted half-amplitude spectrum time to displace the particle.
                time.sleep(0.75)
                self.assertEqual(pixels(), right_only)
                player.terminate()
                player.wait(timeout=5)
                expect_pixels(silent, "turbulence stays at spawn after the right-only tone stops")
                player = play_stereo_tone("left-only", tone, 1, 0)

                def turbulence_particle_displaced():
                    frame = pixels()
                    return (frame[:7] == audible + (indicator, BACKGROUND, BACKGROUND)
                            and PARTICLE in frame[7:])

                wait_until(turbulence_particle_displaced, "left-only tone moves the turbulence particle")
                return
            if separate_channels:
                player = play_stereo_tone("left-only", tone, 1, 0)
                expect_pixels(audible + (PARTICLE, BACKGROUND, indicator, BACKGROUND),
                              "left-only stereo tone in band 6")
                player.terminate()
                player.wait(timeout=5)
                expect_pixels(silent, "monitor after the left-only tone stops")
                player = play_stereo_tone("right-only", tone, 0, 1)
                expect_pixels(audible + (BACKGROUND, PARTICLE, BACKGROUND, indicator),
                              "right-only stereo tone in band 6")
            else:
                player = play_tone("tone", tone, 1)
                expect_pixels(audible, "tone in band 6")
            if stereo == "opposite-phase":
                player.terminate()
                player.wait(timeout=5)
                expect_pixels(silent, "monitor after the mono tone stops")
                # Mixing these interleaved channels before the FFT yields silence.
                player = play_stereo_tone("opposite-phase", tone, 1, -1)
                expect_pixels(audible, "opposite-phase stereo tone in band 6")
            self.assertEqual(len(capture_streams()), 1)
            run(select + ["--no-audio-processing", "--set-property", "particles=true"])
            expect_pixels(initial, "capture disabled during tone")
            wait_until(lambda: not capture_streams(), "monitor stream release")
            self.assertIsNone(player.poll(), "tone ended before the disabled-capture check")
