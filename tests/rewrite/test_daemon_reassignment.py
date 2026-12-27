"""Exercise live independent/span reassignment in a fresh headless Sway."""

import fcntl
import json
import os
import shutil
import socket
import struct
import subprocess
import tempfile
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path

BINARY = os.getenv("WALLPAPERENGINE_REASSIGNMENT_TEST_BINARY")
SWAY = shutil.which("sway")
SWAYMSG = shutil.which("swaymsg")
GRIM = shutil.which("grim")
FIXTURE = Path(__file__).resolve().parent / "fixtures/authored-size"
OUTPUTS = tuple(f"HEADLESS-{index}" for index in range(1, 4))
WIDTH, HEIGHT = 160, 96
INDEPENDENT_COLORS = ((255, 0, 0), (0, 255, 0), (0, 0, 255))
SPAN_COLOR = (255, 255, 255)


@unittest.skipUnless(BINARY and SWAY and SWAYMSG and GRIM,
                     "set WALLPAPERENGINE_REASSIGNMENT_TEST_BINARY and provide sway, swaymsg and grim")
class DaemonReassignmentTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="lwe-reassign-", dir="/tmp")))
        self.binary = Path(BINARY).resolve(strict=True)
        self.env = {key: os.environ[key] for key in
                    ("PATH", "LANG", "LD_LIBRARY_PATH", "__EGL_VENDOR_LIBRARY_FILENAMES")
                    if key in os.environ}
        for variable, name in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                               ("XDG_CACHE_HOME", "cache"), ("XDG_STATE_HOME", "state"),
                               ("XDG_DATA_HOME", "data")):
            directory = self.root / name
            directory.mkdir()
            self.env[variable] = str(directory)
        bus = f"unix:path={self.root / 'no-dbus.sock'}"
        self.env.update(XDG_RUNTIME_DIR=str(self.root), XDG_SESSION_TYPE="wayland",
                        XDG_SESSION_ID="reassignment-test", LIBGL_ALWAYS_SOFTWARE="1",
                        SDL_AUDIODRIVER="dummy", PULSE_SERVER=f"unix:{self.root / 'no-pulse.sock'}",
                        DBUS_SESSION_BUS_ADDRESS=bus, DBUS_SYSTEM_BUS_ADDRESS=bus)
        self.settings_path = self.root / "config/linux-wallpaperengine/settings.json"
        config = self.root / "sway.conf"
        config.write_text("xwayland disable\nseat seat0 fallback true\n" + "".join(
            f"output {name} mode {WIDTH}x{HEIGHT}@60Hz pos {index * WIDTH} 0\n"
            for index, name in enumerate(OUTPUTS)))
        sway = self.start_service("sway", [SWAY, "-c", config],
                                  dict(self.env, WLR_BACKENDS="headless", WLR_HEADLESS_OUTPUTS="3",
                                       WLR_RENDERER="pixman", WLR_LIBINPUT_NO_DEVICES="1"))
        display = self.wait_for(
            lambda: next((p for p in self.root.glob("wayland-*") if p.is_socket()), None),
            "private Wayland socket",
        )
        socket = self.root / f"sway-ipc.{os.getuid()}.{sway.pid}.sock"
        self.wait_for(socket.is_socket, "private Sway IPC socket")
        self.env.update(WAYLAND_DISPLAY=str(display), SWAYSOCK=str(socket))
        layouts = self.wait_for(self.sway_layouts, "three private headless outputs")
        self.assertEqual(layouts, {name: (index * WIDTH, 0, WIDTH, HEIGHT)
                                  for index, name in enumerate(OUTPUTS)})
        self.start_service("daemon", [self.binary, "--daemon"], self.env)
        self.wait_for(lambda: next((p for p in self.root.glob("we-*/control.sock") if p.is_socket()), None),
                      "daemon socket")
        self.independent = tuple(self.make_scene(output, color)
                                 for output, color in zip(OUTPUTS, INDEPENDENT_COLORS))
        self.span = self.make_scene("span", SPAN_COLOR)
        self.span_colors = (SPAN_COLOR,) * len(OUTPUTS)
        self.invalid = self.root / "load-failure"
        self.invalid.mkdir()
        (self.invalid / "project.json").write_text(json.dumps({
            "type": "scene", "title": "Broken Scene", "file": "missing-reassignment-scene.json",
        }))
        self.flags = ("--assets-dir", self.span, "--scaling", "stretch", "--layer", "background",
                      "--no-fullscreen-pause", "--noautomute", "--disable-mouse",
                      "--no-audio-processing", "--silent", "--fps", "60")

    def start_service(self, name, command, env):
        path = self.root / f"{name}.log"
        log = self.enterContext(path.open("wb"))
        process = subprocess.Popen(command, cwd=self.root, env=env, stdout=log, stderr=subprocess.STDOUT)

        def stop():
            if process.poll() is None:
                process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
                self.fail(f"{name} required SIGKILL\n{path.read_text(errors='replace')}")
            if name == "daemon":
                self.assertEqual(process.returncode, 0, path.read_text(errors="replace"))

        self.addCleanup(stop)
        return process

    def wait_for(self, predicate, label, seconds=15):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if result := predicate():
                return result
            time.sleep(0.02)
        logs = {p.name: p.read_text(errors="replace") for p in self.root.glob("*.log")}
        self.fail(f"timed out waiting for {label}\n{logs}")

    def sway_layouts(self):
        result = subprocess.run([SWAYMSG, "-r", "-t", "get_outputs"], env=self.env,
                                capture_output=True, check=False, timeout=5)
        if result.returncode == 0:
            return {row["name"]: tuple(row["rect"][key] for key in ("x", "y", "width", "height"))
                    for row in json.loads(result.stdout) if row["active"]}

    def make_scene(self, name, color):
        project = self.root / name
        shutil.copytree(FIXTURE, project)
        channels = [str(channel / 255) for channel in color]
        scene = project / "scene.json"
        description = json.loads(scene.read_text())
        description["general"]["clearcolor"] = " ".join(channels)
        scene.write_text(json.dumps(description))
        (project / "shaders/rectangle.frag").write_text(
            f"void main() {{ gl_FragColor = vec4({','.join(channels)},1.0); }}\n")
        return project

    def paint_span_crops(self):
        self.span_colors = ((0, 255, 255), (255, 0, 255), (255, 255, 0))
        scene = self.span / "scene.json"
        description = json.loads(scene.read_text())
        width = len(OUTPUTS) * WIDTH
        description["general"]["orthogonalprojection"]["width"] = width
        description["objects"][0]["origin"] = f"{width // 2} {HEIGHT // 2} 0"
        description["objects"][0]["size"] = f"{width} {HEIGHT}"
        scene.write_text(json.dumps(description))
        (self.span / "shaders/rectangle.frag").write_text("""
varying vec2 v_TexCoord;
void main() {
    if (v_TexCoord.x < 1.0 / 3.0) {
        gl_FragColor = vec4(0.0, 1.0, 1.0, 1.0);
    } else if (v_TexCoord.x < 2.0 / 3.0) {
        gl_FragColor = vec4(1.0, 0.0, 1.0, 1.0);
    } else {
        gl_FragColor = vec4(1.0, 1.0, 0.0, 1.0);
    }
}
""")

    def run_cli(self, *args):
        return subprocess.run([self.binary, *args], cwd=self.root, env=self.env,
                              capture_output=True, text=True, check=False, timeout=25)

    def successful_lines(self, returncode, stdout, stderr, count):
        self.assertEqual(returncode, 0, stdout + stderr)
        lines = [json.loads(line) for line in stdout.splitlines()]
        self.assertEqual(len(lines), count, lines)
        for line in lines:
            self.assertEqual(line["outcome"]["status"], "success", line)

    def status(self):
        result = self.run_cli("--status")
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)["result"]["snapshot"]

    def saved(self):
        return json.loads(self.settings_path.read_text())["saved"]

    def set_cpu_budget(self, size):
        self.update_general(cpu_active_bytes=size)

    def update_general(self, **patch):
        document = json.loads(self.settings_path.read_text())
        saved = document["saved"]
        saved["generation"] += 1
        saved["general"].update(patch)
        updated = self.settings_path.with_suffix(".new")
        updated.write_text(json.dumps(document))
        updated.chmod(0o600)
        updated.replace(self.settings_path)
        self.wait_for(lambda: self.status()["config_generation"] == saved["generation"],
                      "the new general configuration")

    @contextmanager
    def control_peer(self, timeout=10):
        with socket.socket(socket.AF_UNIX) as peer:
            peer.settimeout(timeout)
            peer.connect(str(next(self.root.glob("we-*/control.sock"))))
            with peer.makefile("rb") as replies:
                def receive():
                    count, = struct.unpack("!I", replies.read(4))
                    return json.loads(replies.read(count))["message"]

                def request(identity, operation, scope=None):
                    body = json.dumps({"version": 1, "message": {
                        "type": "request", "id": identity, "scope": scope, "operation": operation,
                    }}).encode()
                    peer.sendall(struct.pack("!I", len(body)) + body)
                    return receive()

                scope = request("lease", {"op": "acquire_client"})["result"]["lease"]["scope"]
                yield lambda identity, operation: request(identity, operation, scope), receive

    def stop_outputs(self, *outputs):
        with self.control_peer() as (request, receive):
            reply = request("stop", {
                "op": "stop", "targets": {"kind": "outputs", "outputs": outputs},
            })
            self.assertEqual(reply["type"], "accepted", reply)
            completed = receive()
            self.assertEqual(completed["type"], "completed", completed)
            self.assertEqual(completed["key"], reply["key"])
            self.assertEqual(completed["outcome"]["status"], "success", completed)

    def set_output_enabled(self, output, enabled):
        action = (f"enable mode --custom {WIDTH}x{HEIGHT}@60Hz pos {OUTPUTS.index(output) * WIDTH} 0"
                  if enabled else "disable")
        reply = subprocess.check_output([SWAYMSG, "-r", f"output {output} {action}"],
                                        env=self.env, timeout=5)
        results = json.loads(reply)
        self.assertTrue(all(result["success"] for result in results), results)

    def pixels(self):
        region = f"0,0 {len(OUTPUTS) * WIDTH}x{HEIGHT}"
        raw = subprocess.check_output([GRIM, "-t", "ppm", "-g", region, "-"], env=self.env, timeout=5)
        magic, dimensions, maximum, pixels = raw.split(b"\n", 3)
        width = len(OUTPUTS) * WIDTH
        self.assertEqual((magic, dimensions, maximum), (b"P6", f"{width} {HEIGHT}".encode(), b"255"))
        self.assertEqual(len(pixels), width * HEIGHT * 3)
        offsets = [3 * (HEIGHT // 2 * width + index * WIDTH + WIDTH // 2)
                   for index in range(len(OUTPUTS))]
        return tuple(tuple(pixels[offset:offset + 3]) for offset in offsets)

    def selection(self, span, projects):
        if span:
            return ("--screen-span", ",".join(OUTPUTS), "--bg", projects[0])
        return tuple(arg for output, project in zip(OUTPUTS, projects)
                     for arg in ("--screen-root", output, "--bg", project))

    def assert_layout(self, snapshot, span, projects):
        rows = {row["output_id"]: row for row in snapshot["outputs"]}
        self.assertEqual(set(rows), set(OUTPUTS))
        for output, project in zip(OUTPUTS, projects):
            self.assertTrue(rows[output]["connected"], rows[output])
            expected_target = {"kind": "span" if span else "independent",
                               "outputs": list(OUTPUTS) if span else [output]}
            for field in ("saved", "displayed"):
                selection = rows[output][field]
                self.assertIsNotNone(selection, rows[output])
                self.assertEqual(selection["target"], expected_target)
                self.assertEqual(selection["wallpaper"]["source"]["path"], str(project))
        sessions = snapshot["sessions"]
        self.assertTrue(all(session["lifecycle"] == "running" for session in sessions), sessions)
        self.assertEqual(sorted(tuple(session["outputs"]) for session in sessions),
                         [OUTPUTS] if span else [(output,) for output in OUTPUTS])

    def start_layout(self, span):
        projects = (self.span,) * len(OUTPUTS) if span else self.independent
        colors = self.span_colors if span else INDEPENDENT_COLORS
        result = self.run_cli(*self.flags, *self.selection(span, projects))
        self.successful_lines(result.returncode, result.stdout, result.stderr, 1 if span else len(OUTPUTS))
        self.wait_for(lambda: self.pixels() == colors, "initial wallpaper on all outputs")
        snapshot = self.status()
        self.assert_layout(snapshot, span, projects)
        return colors, projects, snapshot

    def check_preparation_failure(self, initially_span):
        colors, _, before = self.start_layout(initially_span)
        durable = self.saved()
        # Splitting a span starts with a single output, as the normal CLI does.
        result = self.run_cli(*self.flags, *self.selection(not initially_span, (self.invalid,)))
        self.assertNotEqual(result.returncode, 0, result.stdout)
        message = result.stderr
        self.assertIn("operation did not succeed: ", message)
        outcome = json.loads(message.split("operation did not succeed: ", 1)[1].split("; request_key=", 1)[0])
        self.assertEqual(outcome["status"], "failed", outcome)
        self.assertEqual(outcome["error"]["code"], "load_failed", outcome)
        self.assertEqual(outcome["effect"], "unchanged", outcome)
        after = self.status()
        for field in ("config_generation", "sessions"):
            self.assertEqual(after[field], before[field])
        for old, new in zip(before["outputs"], after["outputs"]):
            self.assertEqual((new["saved"], new["displayed"]), (old["saved"], old["displayed"]))
        self.assertEqual(self.saved(), durable)
        self.assertEqual(self.pixels(), colors)
        print(f"{self._testMethodName}: all three pixels, saved assignments and sessions retained", flush=True)

    def check_fade_then_save(self, initially_span):
        old_colors, old_projects, before = self.start_layout(initially_span)
        old_assignments = self.saved()["assignments"]
        new_colors = INDEPENDENT_COLORS if initially_span else self.span_colors
        new_projects = self.independent if initially_span else (self.span,) * len(OUTPUTS)
        command = [self.binary, *self.flags, *self.selection(not initially_span, new_projects)]
        saw_fade = {}
        saved_after_fade = set()
        with subprocess.Popen(command, cwd=self.root, env=self.env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, text=True) as process:
            end = time.monotonic() + 25
            try:
                while time.monotonic() < end and process.poll() is None:
                    assignments_before = self.saved()["assignments"]
                    pixels = self.pixels()
                    assignments_after = self.saved()["assignments"]
                    for output, pixel, old, new, old_project, new_project in zip(
                            OUTPUTS, pixels, old_colors, new_colors, old_projects, new_projects):
                        # Read the settings on both sides of the screenshot. A save
                        # between reads is not evidence of saving an in-flight frame.
                        source_before = assignments_before[output]["wallpaper"]["source"]["path"]
                        source_after = assignments_after[output]["wallpaper"]["source"]["path"]
                        delta = tuple(b - a for a, b in zip(old, new))
                        channel = max(range(3), key=lambda index: abs(delta[index]))
                        alpha = (pixel[channel] - old[channel]) / delta[channel]
                        self.assertTrue(all(abs(value - (a + alpha * difference)) <= 3
                                            for value, a, difference in zip(pixel, old, delta)),
                                        (output, pixel, old, new))
                        if 0.05 < alpha < 0.95:
                            self.assertEqual(source_before, str(old_project), (output, pixel))
                            if not initially_span or output == OUTPUTS[0]:
                                self.assertEqual(assignments_before[output], old_assignments[output])
                            if source_after == str(old_project):
                                saw_fade[output] = pixel
                        if source_before == str(new_project) and pixel == new:
                            saved_after_fade.add(output)
                stdout, stderr = process.communicate(timeout=0.5)
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=5)
        self.successful_lines(process.returncode, stdout, stderr, len(OUTPUTS) if initially_span else 1)
        self.assertEqual(set(saw_fade), set(OUTPUTS), saw_fade)
        self.wait_for(lambda: self.pixels() == new_colors, "new wallpaper on all outputs")
        after = self.wait_for(
            lambda: snapshot if len((snapshot := self.status())["sessions"]) == (
                len(OUTPUTS) if initially_span else 1) else None,
            "retirement of previous playback groups",
        )
        self.assert_layout(after, not initially_span, new_projects)
        self.assertGreater(after["config_generation"], before["config_generation"])
        assignments = self.saved()["assignments"]
        for output, project in zip(OUTPUTS, new_projects):
            self.assertEqual(assignments[output]["wallpaper"]["source"]["path"], str(project))
            self.assertEqual(assignments[output]["ownership"]["kind"], "independent" if initially_span else "span")
        print(f"{self._testMethodName}: saved-last mixed pixels {saw_fade}, "
              f"new saved/visible before CLI completion {sorted(saved_after_fade)}", flush=True)

    def test_independent_to_span_keeps_old_playback_on_preparation_error(self):
        self.check_preparation_failure(initially_span=False)

    def test_shared_wallpaper_syncs_multiple_properties_without_restarting(self):
        project = self.independent[0]
        metadata = project / "project.json"
        document = json.loads(metadata.read_text())
        document["general"] = {"properties": {
            name: {"type": "bool", "value": True, "text": name} for name in ("clock", "particles")
        }}
        metadata.write_text(json.dumps(document))

        first, second = OUTPUTS[:2]
        result = self.run_cli(*self.flags, "--screen-root", first, "--bg", project)
        self.successful_lines(result.returncode, result.stdout, result.stderr, 1)
        # Keep the original connection so polling cannot auto-start a replacement daemon.
        request, _ = self.enterContext(self.control_peer())
        before = request("before", {"op": "status"})["result"]["snapshot"]
        result = self.run_cli(*self.flags, "--screen-root", second, "--bg", project,
                              "--property", "clock=false", "--property", "particles=false")
        self.successful_lines(result.returncode, result.stdout, result.stderr, 1)

        def synced():
            snapshot = request("after", {"op": "status"})["result"]["snapshot"]
            rows = {row["output_id"]: row for row in snapshot["outputs"]}
            for output in (first, second):
                displayed = rows[output]["displayed"]
                if not displayed:
                    return False
                edits = displayed["wallpaper"]["raw_properties"]
                if {p["name"]: p["value"] for p in edits} != {"clock": "false", "particles": "false"}:
                    return False
            return snapshot

        after = self.wait_for(synced, "shared properties on both outputs")
        sessions = {tuple(s["outputs"]): s["session_id"] for s in after["sessions"]}
        self.assertEqual(sessions[(first,)], before["sessions"][0]["session_id"])
        self.assertIn((second,), sessions)

    def test_failed_workshop_apply_logs_wallpaper_id_and_missing_scene(self):
        workshop_id = "1234567890"
        project = self.root / "steamapps/workshop/content/431960" / workshop_id
        project.parent.mkdir(parents=True)
        shutil.copytree(self.invalid, project)

        result = self.run_cli(*self.flags, "--screen-root", OUTPUTS[0], "--bg", project)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('"code":"load_failed"', result.stderr)
        self.assertIn("missing-reassignment-scene.json", result.stderr)
        log = (self.root / "daemon.log").read_text()
        self.assertTrue(any(
            f"workshop_id={workshop_id}" in line and "missing-reassignment-scene.json" in line
            for line in log.splitlines()
        ), log)

    def test_failed_apply_preserves_workshop_id_for_a_resolved_path(self):
        workshop_id = "2234567890"
        link = self.root / "steamapps/workshop/content/431960" / workshop_id
        link.parent.mkdir(parents=True)
        link.symlink_to(self.invalid, target_is_directory=True)
        with self.control_peer() as (request, receive):
            accepted = request("apply-resolved-workshop", {
                "op": "select",
                "target": {"kind": "independent", "outputs": [OUTPUTS[0]]},
                "wallpaper": {
                    "source": {"kind": "path", "path": str(link.resolve())},
                    "workshop_id": workshop_id,
                    "properties": [],
                    "assets_override": str(self.span),
                    "playback": {"audio_enabled": False},
                },
            })
            self.assertEqual(accepted["type"], "accepted", accepted)
            completed = receive()
            self.assertEqual(completed["outcome"]["error"]["code"], "load_failed", completed)
        log = (self.root / "daemon.log").read_text()
        self.assertTrue(any(
            f"workshop_id={workshop_id}" in line
            and "missing-reassignment-scene.json" in line
            for line in log.splitlines()
        ), log)

    def test_failed_playlist_item_logs_workshop_id_from_project_metadata(self):
        workshop_id = "3234567890"
        metadata = self.invalid / "project.json"
        project = json.loads(metadata.read_text())
        project["workshopid"] = workshop_id
        metadata.write_text(json.dumps(project))
        catalog = self.root / "playlist.json"
        catalog.write_text(json.dumps({"steamuser": {"general": {"playlists": [{
            "name": "diagnostics",
            "items": [str(self.independent[0]), str(self.invalid)],
            "settings": {"delay": 1, "timeunit": "seconds"},
        }]}}}))
        with self.control_peer(timeout=30) as (request, receive):
            accepted = request("apply-playlist", {
                "op": "select",
                "target": {"kind": "independent", "outputs": [OUTPUTS[0]]},
                "wallpaper": {
                    "source": {"kind": "playlist", "name": "diagnostics", "catalog_path": str(catalog)},
                    "properties": [],
                    "assets_override": str(self.span),
                    "playback": {"audio_enabled": False, "pause_on_fullscreen": False},
                    "presentation": {"scaling": "stretch"},
                },
            })
            self.assertEqual(accepted["type"], "accepted", accepted)
            try:
                completed = receive()
            except TimeoutError:
                self.fail((self.root / "daemon.log").read_text(errors="replace"))
            self.assertEqual(completed["outcome"]["status"], "success", completed)
        log = self.root / "daemon.log"
        self.wait_for(lambda: any(
            f"workshop_id={workshop_id}" in line
            and "missing-reassignment-scene.json" in line
            for line in log.read_text().splitlines()
        ), "the failed second playlist item's Workshop ID and error", seconds=25)

    def test_gpu_cap_can_be_enabled_and_removed_during_playback(self):
        colors, _, before = self.start_layout(span=False)
        project = self.make_scene("gpu-candidate", SPAN_COLOR)
        selection = ("--screen-root", OUTPUTS[0], "--bg", project)

        self.update_general(gpu_active_bytes=1)
        saved = self.saved()
        result = self.run_cli(*self.flags, *selection)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertRegex(result.stderr, r"GPU (?:in-use )?budget (?:exhausted|exceeded)")
        self.assertEqual(self.saved(), saved)
        self.assertEqual(self.status()["sessions"], before["sessions"])
        self.assertEqual(self.pixels(), colors)

        self.update_general(gpu_active_bytes=0)
        result = self.run_cli(*self.flags, *selection)
        self.successful_lines(result.returncode, result.stdout, result.stderr, 1)
        self.wait_for(lambda: self.pixels() == (SPAN_COLOR, *colors[1:]),
                      "the same wallpaper to be displayed after removing the GPU cap")

    def test_scene_preparation_budget_refusal_keeps_live_wallpapers_and_saved_assignments(self):
        colors, _, before = self.start_layout(span=False)
        self.update_general(
            cpu_active_bytes=128 << 20,
            cpu_queue_bytes=128 << 20,
            image_buffer_bytes=128 << 20,
        )
        saved = self.saved()
        project = self.make_scene("budget-candidate", SPAN_COLOR)
        selection = ("--screen-root", OUTPUTS[0], "--bg", project)

        result = self.run_cli(*self.flags, *selection)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('"code":"load_failed"', result.stderr)
        self.assertIn('"effect":"unchanged"', result.stderr)
        self.assertEqual(self.saved(), saved)
        self.assertEqual(self.status()["sessions"], before["sessions"])
        self.assertEqual(self.pixels(), colors)

        self.set_cpu_budget(256 << 20)
        result = self.run_cli(*self.flags, *selection)
        self.successful_lines(result.returncode, result.stdout, result.stderr, 1)
        self.wait_for(lambda: self.pixels() == (SPAN_COLOR, *colors[1:]), "wallpaper after budget restoration")

    def test_output_reconnect_preserves_stopped_assignment_and_restores_running_assignment(self):
        colors, _, _ = self.start_layout(span=False)
        stopped, running, sibling = OUTPUTS
        self.stop_outputs(stopped)
        saved = self.saved()
        self.assertEqual(saved["intents"][stopped], "stopped")
        self.set_output_enabled(stopped, False)
        self.set_output_enabled(running, False)

        def disconnected():
            rows = {row["output_id"]: row for row in self.status()["outputs"]}
            return (not rows[stopped]["connected"] and not rows[running]["connected"]
                    and self.sway_layouts().keys() == {sibling})

        self.wait_for(disconnected, "both outputs disconnected")
        self.set_output_enabled(stopped, True)
        self.set_output_enabled(running, True)

        def restored():
            snapshot = self.status()
            rows = {row["output_id"]: row for row in snapshot["outputs"]}
            paired = [rows[output] for output in (stopped, running)]
            return snapshot if all(row["connected"] for row in paired) and rows[running]["displayed"] else None

        snapshot = self.wait_for(restored, "running assignment restored on the reconnected output")
        rows = {row["output_id"]: row for row in snapshot["outputs"]}
        self.assertIsNone(rows[stopped]["displayed"])
        self.assertEqual(rows[stopped]["current_intent"], "stopped")
        self.assertEqual({tuple(session["outputs"]) for session in snapshot["sessions"]}, {(running,), (sibling,)})
        self.assertEqual(self.saved(), saved)
        self.wait_for(lambda: self.pixels() == ((0, 0, 0), *colors[1:]), "stopped and running output pixels")

    def test_a_partially_disconnected_span_stays_stopped_when_its_output_returns(self):
        self.start_layout(span=True)
        disconnected = OUTPUTS[0]
        self.set_output_enabled(disconnected, False)

        def rows():
            return {row["output_id"]: row for row in self.status()["outputs"]}

        self.wait_for(lambda: not rows()[disconnected]["connected"], "partial span disconnection")
        self.stop_outputs(*OUTPUTS)
        saved = self.saved()
        self.assertEqual(saved["intents"], dict.fromkeys(OUTPUTS, "stopped"))
        self.set_output_enabled(disconnected, True)

        def reconnected():
            state = rows()
            return state if all(row["connected"] for row in state.values()) else None

        restored = self.wait_for(reconnected, "all outputs connected again after stopping the span")
        self.assertTrue(all(row["displayed"] is None and row["current_intent"] == "stopped"
                            for row in restored.values()), restored)
        self.assertEqual(self.status()["sessions"], [])
        self.assertEqual(self.saved(), saved)

    def test_span_to_independent_keeps_old_playback_on_preparation_error(self):
        self.paint_span_crops()
        self.check_preparation_failure(initially_span=True)

    def test_independent_to_span_fades_all_outputs_before_save(self):
        self.paint_span_crops()
        self.check_fade_then_save(initially_span=False)

    def test_stop_during_join_cleans_the_candidate_and_keeps_other_independent_outputs(self):
        self.paint_span_crops()
        colors, _, _ = self.start_layout(span=False)
        old_assignments = self.saved()["assignments"]
        self.update_general(fade_ms=3000)
        output = OUTPUTS[0]
        with ThreadPoolExecutor(max_workers=1) as worker:
            join = worker.submit(self.run_cli, *self.flags, *self.selection(True, (self.span,)))
            self.wait_for(lambda: self.pixels()[0] not in (colors[0], self.span_colors[0]),
                          "an intermediate reassignment frame")
            self.stop_outputs(output)
            result = join.result()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('"status":"cancelled"', result.stderr)
        self.assertIn('"reason":"stopped"', result.stderr)
        self.assertEqual(self.saved()["assignments"], old_assignments)
        self.assertEqual(self.saved()["intents"][output], "stopped")
        self.assertEqual({tuple(session["outputs"]) for session in self.status()["sessions"]},
                         {(remaining,) for remaining in OUTPUTS[1:]})
        self.wait_for(lambda: self.pixels() == ((0, 0, 0), *colors[1:]),
                      "stopped first output and the two original wallpapers")

    def test_stop_during_split_stops_the_whole_original_span(self):
        colors, _, _ = self.start_layout(span=True)
        old_assignments = self.saved()["assignments"]
        self.update_general(fade_ms=3000)
        output = OUTPUTS[0]
        with ThreadPoolExecutor(max_workers=1) as worker:
            split = worker.submit(self.run_cli, *self.flags, "--screen-root", output,
                                  "--bg", self.independent[0])
            self.wait_for(lambda: self.pixels()[0] not in (colors[0], INDEPENDENT_COLORS[0]),
                          "an intermediate split frame")
            self.stop_outputs(*OUTPUTS)
            result = split.result()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('"status":"cancelled"', result.stderr)
        self.assertIn('"reason":"stopped"', result.stderr)
        self.assertEqual(self.saved()["assignments"], old_assignments)
        self.assertEqual(self.saved()["intents"], dict.fromkeys(OUTPUTS, "stopped"))
        self.assertEqual(self.status()["sessions"], [])
        self.wait_for(lambda: self.pixels() == ((0, 0, 0),) * len(OUTPUTS),
                      "all original span outputs stopped")

    def test_stop_waits_for_an_earlier_reassignment_settings_reservation(self):
        colors, _, _ = self.start_layout(span=False)
        output = OUTPUTS[0]
        old_assignments = self.saved()["assignments"]
        with self.control_peer() as (request, receive):
            with self.settings_path.with_name("settings.lock").open("rb") as settings_lock:
                fcntl.flock(settings_lock, fcntl.LOCK_EX)
                select = request("select", {
                    "op": "select", "target": {"kind": "span", "outputs": OUTPUTS},
                    "wallpaper": old_assignments[output]["wallpaper"],
                })
                self.assertEqual(select["type"], "accepted", select)
                stop = request("stop", {
                    "op": "stop", "targets": {"kind": "outputs", "outputs": [output]},
                })
                self.assertEqual(stop["type"], "accepted", stop)
            completed = [receive(), receive()]
        self.assertTrue(all(message["type"] == "completed" for message in completed), completed)
        outcomes = {message["key"]["request_id"]: message["outcome"] for message in completed}
        self.assertEqual(outcomes[select["key"]["request_id"]], {"status": "cancelled", "reason": "stopped"})
        self.assertEqual(outcomes[stop["key"]["request_id"]]["status"], "success")
        self.assertEqual(self.saved()["assignments"], old_assignments)
        self.assertEqual(self.saved()["intents"][output], "stopped")
        self.wait_for(lambda: self.pixels() == ((0, 0, 0), *colors[1:]),
                      "stop fenced late reassignment preparation")

    def test_stop_after_handoff_stops_the_new_span_while_the_select_waits_to_save(self):
        self.paint_span_crops()
        colors, _, _ = self.start_layout(span=False)
        self.update_general(fade_ms=3000)
        output = OUTPUTS[0]
        with ThreadPoolExecutor(max_workers=1) as worker:
            join = worker.submit(self.run_cli, *self.flags, *self.selection(True, (self.span,)))
            self.wait_for(lambda: self.pixels()[0] not in (colors[0], self.span_colors[0]),
                          "an intermediate reassignment frame")
            with self.control_peer() as (request, receive):
                with self.settings_path.with_name("settings.lock").open("rb") as settings_lock:
                    fcntl.flock(settings_lock, fcntl.LOCK_EX)
                    self.wait_for(lambda: all(
                        row["displayed"] and tuple(row["displayed"]["target"]["outputs"]) == OUTPUTS
                        for row in self.status()["outputs"]), "the live span handoff")
                    self.assertFalse(join.done())
                    stop = request("stop", {
                        "op": "stop", "targets": {"kind": "outputs", "outputs": [output]},
                    })
                    self.assertEqual(stop["type"], "accepted", stop)
                completed = receive()
                self.assertEqual(completed["key"], stop["key"], completed)
                self.assertEqual(completed["outcome"]["status"], "success", completed)
            join.result()
        self.assertEqual(self.saved()["intents"], dict.fromkeys(OUTPUTS, "stopped"))
        self.assertEqual(self.status()["sessions"], [])
        self.wait_for(lambda: self.pixels() == ((0, 0, 0),) * len(OUTPUTS),
                      "all outputs in the newly presented span stopped")

    def test_span_to_independent_fades_all_outputs_before_save(self):
        self.check_fade_then_save(initially_span=True)

    def test_partial_split_keeps_sibling_span_and_can_rejoin_same_target(self):
        self.paint_span_crops()
        colors, _, initial = self.start_layout(span=True)
        initial_id = initial["sessions"][0]["session_id"]
        initial_assignments = self.saved()["assignments"]
        output, *siblings = OUTPUTS
        independent = self.independent[0]
        with ThreadPoolExecutor(max_workers=1) as worker:
            split = worker.submit(self.run_cli, *self.flags, "--screen-root", output, "--bg", independent)
            while not split.done():
                self.assertEqual(self.pixels()[1:], colors[1:])
            result = split.result()
        self.successful_lines(result.returncode, result.stdout, result.stderr, 1)
        self.wait_for(lambda: self.pixels() == (INDEPENDENT_COLORS[0], *colors[1:]),
                      "independent wallpaper next to the unchanged sibling span")

        after_split = self.status()
        sessions = {tuple(session["outputs"]): session for session in after_split["sessions"]}
        self.assertEqual(set(sessions), {(output,), tuple(siblings)})
        self.assertEqual(sessions[tuple(siblings)]["session_id"], initial_id)
        self.assertTrue(all(session["lifecycle"] == "running" for session in sessions.values()))
        saved = self.saved()["assignments"]
        self.assertEqual(saved[output]["ownership"], {"kind": "independent"})
        self.assertEqual(saved[output]["wallpaper"]["source"]["path"], str(independent))
        for sibling in siblings:
            self.assertEqual(saved[sibling], initial_assignments[sibling])
        rows = {row["output_id"]: row for row in after_split["outputs"]}
        for sibling in siblings:
            for state in ("displayed", "saved"):
                self.assertEqual(rows[sibling][state]["target"], {"kind": "span", "outputs": siblings})
                self.assertEqual(rows[sibling][state]["wallpaper"]["source"]["path"], str(self.span))
        print(f"{self._testMethodName}: {siblings} kept the original span {initial_id} and original pixels",
              flush=True)

        merged_scene = self.make_scene("span-rejoined", SPAN_COLOR)
        merged_projects = (merged_scene,) * len(OUTPUTS)
        result = self.run_cli(*self.flags, *self.selection(True, merged_projects))
        self.successful_lines(result.returncode, result.stdout, result.stderr, 1)
        self.wait_for(lambda: self.pixels() == (SPAN_COLOR,) * len(OUTPUTS), "new wallpaper on the restored span")
        self.assert_layout(self.status(), True, merged_projects)
        saved = self.saved()["assignments"]
        owner = saved[output]["ownership"]
        self.assertEqual(owner["kind"], "span")
        for name in OUTPUTS:
            self.assertEqual(saved[name]["ownership"], owner)
            self.assertEqual(saved[name]["wallpaper"]["source"]["path"], str(merged_scene))
        print(f"{self._testMethodName}: {OUTPUTS} rejoined in one visible and saved span", flush=True)
