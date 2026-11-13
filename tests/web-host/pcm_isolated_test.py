"""Run a PCM probe against a private PulseAudio null sink; never use the host server."""
import argparse
import array
import json
import os
import signal
from pathlib import Path
import subprocess
import tempfile
import time


def finish(process):
    if process is not None:
        if process.poll() is None:
            process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)


def wait_for(predicate, seconds=8):
    deadline = time.monotonic() + seconds
    while not predicate():
        if time.monotonic() >= deadline:
            raise AssertionError("isolated audio readiness deadline")
        time.sleep(0.02)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command
    if command and command[0] == "--":
        command = command[1:]
    if not command:
        parser.error("probe command required")
    args.output.mkdir(parents=True, exist_ok=True)
    pulse = silence = recorder = None
    with tempfile.TemporaryDirectory(prefix="lwe-pcm-") as tmp:
        root = Path(tmp)
        (root / "asound.conf").write_text("pcm.!default { type null }\n")
        env = os.environ.copy()
        env["ALSA_CONFIG_PATH"] = str(root / "asound.conf")
        env.update(PULSE_RUNTIME_PATH=str(root), PULSE_SERVER=f"unix:{root}/native",
                   XDG_CONFIG_HOME=str(root / "config"), XDG_CACHE_HOME=str(root / "cache"),
                   DBUS_SESSION_BUS_ADDRESS=f"unix:path={root}/no-dbus", DISPLAY="", WAYLAND_DISPLAY="")
        with (args.output / "pulse.log").open("wb") as log, open(os.devnull, "wb") as null:
            try:
                pulse = subprocess.Popen([
                    "pulseaudio", "-n", "--daemonize=no", "--exit-idle-time=-1",
                    f"--load=module-native-protocol-unix socket={root}/native auth-anonymous=1",
                    "--load=module-null-sink sink_name=lwe_test rate=48000 channels=2",
                ], env=env, stdout=log, stderr=subprocess.STDOUT)
                wait_for(lambda: subprocess.run(["pactl", "info"], env=env, stdout=null, stderr=null).returncode == 0)
                info = subprocess.check_output(["pactl", "info"], env=env).decode()
                assert str(root / "native") in info, info
                (args.output / "server.txt").write_text(info)
                # A permanent zero stream prevents null-sink suspension during readiness and probe.
                with open("/dev/zero", "rb") as zero:
                    silence = subprocess.Popen(["pacat", "--device=lwe_test", "--raw", "--format=float32le", "--rate=48000", "--channels=2", "--latency-msec=20"], env=env, stdin=zero, stdout=null, stderr=log)
                record_args = ["parec", "--device=lwe_test.monitor", "--raw", "--format=float32le", "--rate=48000", "--channels=2", "--latency-msec=20"]
                def record(path):
                    with path.open("wb") as out:
                        proc = subprocess.Popen(record_args, env=env, stdout=out, stderr=log)
                    try:
                        wait_for(lambda: path.stat().st_size >= 38400)
                        return proc
                    except BaseException:
                        finish(proc)
                        raise
                positive = args.output / "positive.f32"
                recorder = record(positive)
                tone = array.array("f", [0.125] * 48000 * 2).tobytes()
                subprocess.run(["pacat", "--device=lwe_test", "--raw", "--format=float32le", "--rate=48000", "--channels=2", "--latency-msec=20"], env=env, input=tone, stdout=null, stderr=log, check=True, timeout=10)
                time.sleep(0.2)
                finish(recorder)
                recorder = None
                values = array.array("f")
                values.frombytes(positive.read_bytes())
                positive_peak = max(map(abs, values), default=0)
                assert positive_peak > 0.1, "monitor positive control failed"
                # Drain the positive stream before opening a fresh capture window.
                time.sleep(0.3)
                capture = args.output / "browser.f32"
                recorder = record(capture)
                start_bytes = capture.stat().st_size
                start = time.monotonic()
                with (args.output / "probe.log").open("wb") as probe_log:
                    probe = subprocess.Popen(command, env=env, stdout=probe_log, stderr=subprocess.STDOUT, start_new_session=True)
                    try:
                        probe.wait(timeout=90)
                    except BaseException:
                        # Kill the owned probe group, including cargo's test child.
                        # The native namespace lifetime remains tied to that child.
                        os.killpg(probe.pid, signal.SIGTERM)
                        try:
                            probe.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            os.killpg(probe.pid, signal.SIGKILL)
                            probe.wait(timeout=5)
                        raise
                duration = time.monotonic() - start
                time.sleep(0.2)
                end_bytes = capture.stat().st_size
                finish(recorder)
                recorder = None
                values = array.array("f")
                values.frombytes(capture.read_bytes())
                peak = max(map(abs, values), default=0)
                covered = (end_bytes - start_bytes) / (48000 * 2 * 4)
                summary = dict(probe_exit=probe.returncode, seconds=duration, recorded_probe_seconds=covered,
                               samples=len(values), peak=peak, nonzero=sum(v != 0 for v in values), positive_peak=positive_peak)
                (args.output / "result.json").write_text(json.dumps(summary, indent=2) + "\n")
                print(json.dumps(summary), flush=True)
                assert covered >= duration - 0.1, "monitor did not cover entire probe"
                assert peak == 0.0 and summary["nonzero"] == 0, "browser leaked ordinary audio output"
                assert probe.returncode == 0, "PCM probe failed; inspect probe.log"
            finally:
                finish(recorder)
                finish(silence)
                finish(pulse)


if __name__ == "__main__":
    main()
