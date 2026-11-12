#!/usr/bin/env python3
"""Measure repeated X11 frames from locally installed Steam wallpapers."""

import argparse
import hashlib
import json
import os
import platform
import re
import signal
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path
from statistics import median


def pixel_difference(first, second, pixel_delta):
    changed = 0
    absolute_error = 0
    for index in range(0, len(first), 3):
        red = abs(first[index] - second[index])
        green = abs(first[index + 1] - second[index + 1])
        blue = abs(first[index + 2] - second[index + 2])
        changed += max(red, green, blue) > pixel_delta
        absolute_error += red + green + blue
    return {
        "rgb_mean_absolute_error": absolute_error / len(first),
        "changed_pixel_fraction": changed / (len(first) // 3),
    }


def measure_sequence(
    frames,
    size,
    pixel_delta,
    min_changed_fraction,
    min_motion_transitions_per_half,
    *,
    requires_motion=True,
):
    expected_length = size[0] * size[1] * 3
    if len(frames) < max(2, 2 * min_motion_transitions_per_half + 1):
        raise ValueError("Not enough frames for the motion requirement")
    if any(len(frame) != expected_length for frame in frames):
        raise ValueError("Unexpected RGB frame size")

    blank_frames = []
    for index, frame in enumerate(frames):
        channel_ranges = [
            max(frame[channel::3]) - min(frame[channel::3]) for channel in range(3)
        ]
        if max(channel_ranges) <= pixel_delta:
            blank_frames.append(index)
    transitions = [
        pixel_difference(first, second, pixel_delta)
        for first, second in zip(frames, frames[1:])
    ]
    motion = [
        transition["changed_pixel_fraction"] >= min_changed_fraction
        for transition in transitions
    ]
    midpoint = len(motion) // 2
    moving_by_half = [sum(motion[:midpoint]), sum(motion[midpoint:])]
    return {
        "blank_frames": blank_frames,
        "transitions": transitions,
        "motion_transitions": sum(moving_by_half),
        "motion_transitions_by_half": moving_by_half,
        "median_changed_pixel_fraction": median(
            transition["changed_pixel_fraction"] for transition in transitions
        ),
        "motion_required": requires_motion,
        "usable": not blank_frames
        and (
            not requires_motion
            or min(moving_by_half) >= min_motion_transitions_per_half
        ),
    }


def read_frame(path, resolution):
    width, height = resolution
    header = f"P6\n{width} {height}\n255\n".encode("ascii")
    data = path.read_bytes()
    if not data.startswith(header) or len(data) != len(header) + width * height * 3:
        raise ValueError(f"Invalid {width}x{height} RGB frame: {path}")
    return data[len(header) :]


def command_output(command):
    return subprocess.check_output(
        command, text=True, stderr=subprocess.STDOUT, timeout=10
    )


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def tree_hashes(directory):
    return {
        path.relative_to(directory).as_posix(): sha256(path)
        for path in sorted(directory.rglob("*"))
        if path.is_file()
    }


def binary_details(binary):
    result = {
        "path": str(binary),
        "resolved_path": str(binary.resolve()),
        "sha256": sha256(binary),
    }
    parent = binary.resolve().parent
    details = {}
    for name in ("liblinux-wallpaperengine-lib.so", "libcef.so"):
        path = parent / name
        if path.is_file():
            details[name] = {"path": str(path.resolve()), "sha256": sha256(path)}
    result["adjacent_libraries"] = details
    return result


def wallpaper_window(xdotool, pid, resolution):
    query = [
        xdotool,
        "search",
        "--all",
        "--onlyvisible",
        "--pid",
        str(pid),
        "--name",
        "^wallpaperengine$",
    ]
    try:
        matches = command_output(query).split()
    except subprocess.CalledProcessError as error:
        raise ValueError(
            f"Cannot find a visible wallpaperengine window for PID {pid}"
        ) from error
    if len(matches) != 1:
        raise ValueError(
            f"Expected one wallpaperengine window for PID {pid}, found {len(matches)}"
        )
    xid = matches[0]
    geometry = dict(
        line.split("=", 1)
        for line in command_output(
            [xdotool, "getwindowgeometry", "--shell", xid]
        ).splitlines()
    )
    size = [int(geometry["WIDTH"]), int(geometry["HEIGHT"])]
    if size != list(resolution):
        raise ValueError(
            f"Wallpaper window size {size} does not match {list(resolution)}"
        )
    return {
        "xid": f"0x{int(xid):x}",
        "pid": pid,
        "name": command_output([xdotool, "getwindowname", xid]).strip(),
        "position": [int(geometry["X"]), int(geometry["Y"])],
        "resolution": size,
        "screen": int(geometry["SCREEN"]),
    }


def capture(output, binary, wallpaper, assets, case, config, validity, magick, xdotool):
    width, height = config["resolution"]
    rate = config["capture_fps"]
    count = config["sample_count"]
    warmup = case.get("warmup_seconds", config["warmup_seconds"])
    output.mkdir(parents=True)
    command = [
        str(binary),
        "--window",
        f"0x0x{width}x{height}",
        "--scaling",
        config["scaling"],
        "--fps",
        str(config["render_fps"]),
        "--assets-dir",
        str(assets),
        "--silent",
        "--no-audio-processing",
        "--disable-mouse",
        "--no-fullscreen-pause",
        *case["renderer_args"],
    ]
    for key, value in case["properties"].items():
        command.extend(["--set-property", f"{key}={value}"])
    command.append(str(wallpaper))
    result = {
        "renderer_command": command,
        "errors": [],
        "samples": [],
    }
    frames = []
    with (
        tempfile.TemporaryDirectory(prefix="we-capture-") as session,
        (output / "renderer.log").open("wb") as renderer_log,
        (output / "capture.log").open("wb") as capture_log,
    ):
        isolated_env = dict(os.environ)
        for key in ("XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "TMPDIR"):
            directory = Path(session) / key
            directory.mkdir(mode=0o700)
            isolated_env[key] = str(directory)
        result["renderer_started_utc"] = datetime.now(timezone.utc).isoformat()
        started = time.monotonic()
        try:
            process = subprocess.Popen(
                command,
                stdout=renderer_log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
                env=isolated_env,
            )
        except OSError as error:
            result["errors"].append(str(error))
            return result, frames
        try:
            time.sleep(max(0, started + warmup - time.monotonic()))
            window = wallpaper_window(xdotool, process.pid, (width, height))
            result["window"] = window
            grab = [
                magick,
                "import",
                "-window",
                window["xid"],
                "-depth",
                "8",
                "-type",
                "TrueColor",
            ]
            result["capture_command"] = grab
            for index in range(count):
                scheduled = started + warmup + index / rate
                time.sleep(max(0, scheduled - time.monotonic()))
                if process.poll() is not None:
                    raise ValueError("Renderer exited before the capture completed")
                path = output / f"frame-{index:03d}.ppm"
                sample_start = time.monotonic()
                subprocess.run(
                    [*grab, str(path)],
                    stdout=capture_log,
                    stderr=subprocess.STDOUT,
                    check=True,
                    timeout=5,
                )
                sample_end = time.monotonic()
                frames.append(read_frame(path, (width, height)))
                result["samples"].append(
                    {
                        "file": path.name,
                        "started_elapsed_seconds": round(sample_start - started, 6),
                        "finished_elapsed_seconds": round(sample_end - started, 6),
                        "sha256": sha256(path),
                    }
                )
            if process.poll() is not None:
                raise ValueError("Renderer exited during recording")
            if wallpaper_window(xdotool, process.pid, (width, height)) != window:
                raise ValueError("Wallpaper window changed during recording")
        except (ValueError, OSError, subprocess.SubprocessError) as error:
            result["errors"].append(str(error))
        finally:
            if process.poll() is None:
                process.terminate()
            try:
                result["renderer_exit_code"] = process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                result["errors"].append(
                    "Renderer did not exit within 8 seconds after SIGTERM"
                )
            finally:
                # Terminate any browser subprocesses still in the renderer's private process group.
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                result["renderer_exit_code"] = process.wait()

    if result["renderer_exit_code"] != 0:
        result["errors"].append(
            f"Renderer exited with status {result['renderer_exit_code']}"
        )
    if len(frames) != count:
        result["errors"].append(f"Expected {count} frames, recorded {len(frames)}")
        return result, frames

    # Each capture must finish by the next scheduled sample.
    for index, sample in enumerate(result["samples"]):
        if sample["finished_elapsed_seconds"] > warmup + (index + 1) / rate:
            result["errors"].append(f"Sample {index} exceeded its capture interval")

    result["content"] = measure_sequence(
        frames,
        (width, height),
        validity["rgb_channel_noise_floor"],
        validity["min_changed_pixel_fraction"],
        validity["min_motion_transitions_per_half"],
        requires_motion=case.get("requires_motion", True),
    )
    return result, frames


def compare_sequences(candidate, baseline, pixel_delta):
    if not candidate or len(candidate) != len(baseline):
        raise ValueError("Frame sequences must have the same non-zero length")
    if any(len(first) != len(second) for first, second in zip(candidate, baseline)):
        raise ValueError("Paired frame dimensions differ")
    differences = [
        pixel_difference(first, second, pixel_delta)
        for first, second in zip(candidate, baseline)
    ]
    return {
        "same_index_frame_differences": differences,
        "median_rgb_mean_absolute_error": median(
            value["rgb_mean_absolute_error"] for value in differences
        ),
        "median_changed_pixel_fraction": median(
            value["changed_pixel_fraction"] for value in differences
        ),
    }


def write_filmstrip(directory, runs, magick, sample_count):
    indices = [0, sample_count // 2, sample_count - 1]
    rows = [label for label, run in runs.items() if len(run["samples"]) == sample_count]
    if not rows:
        return None
    path = directory / "filmstrip.png"
    frames = [
        str(directory / label / runs[label]["samples"][index]["file"])
        for label in rows
        for index in indices
    ]
    command_output(
        [
            magick,
            "montage",
            *frames,
            "-tile",
            "3x",
            "-geometry",
            "320x192+2+2",
            str(path),
        ]
    )
    return {"file": path.name, "renderer_rows": rows, "sample_columns": indices}


def read_wallpapers(workshop, cases):
    projects = {}
    for case in cases:
        wallpaper_id = case["id"]
        directory = workshop / wallpaper_id
        project = json.loads(
            (directory / "project.json").read_text(encoding="utf-8-sig")
        )
        if str(project.get("type", "")).lower() != case["type"]:
            raise ValueError(f"Expected {case['type']} wallpaper in {directory}")
        defaults = {
            key: prop["value"]
            for key, prop in project.get("general", {}).get("properties", {}).items()
            if isinstance(prop, dict) and "value" in prop
        }
        projects[wallpaper_id] = {
            "directory": str(directory),
            "type": case["type"],
            "property_defaults": defaults,
            "property_overrides": case["properties"],
            "file_hashes": tree_hashes(directory),
        }
    return projects


def parse_renderer(value):
    label, separator, path = value.partition("=")
    if not separator or not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_-]*", label):
        raise argparse.ArgumentTypeError(
            "Renderer must be LABEL=PATH with an alphanumeric label"
        )
    binary = Path(path).absolute()
    if not binary.is_file() or not os.access(binary, os.X_OK):
        raise argparse.ArgumentTypeError(f"Renderer is not executable: {binary}")
    return label, binary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--workshop-dir", required=True, type=Path, help="Steam Workshop content/431960"
    )
    parser.add_argument("--assets-dir", required=True, type=Path)
    parser.add_argument("--xdotool", default="xdotool", help="Path to xdotool")
    parser.add_argument(
        "--wallpaper",
        action="append",
        help="Capture only this Workshop ID (repeatable)",
    )
    parser.add_argument(
        "--magick", default="magick", help="Path to ImageMagick 7 with X11 support"
    )
    parser.add_argument(
        "--output",
        required=True,
        type=Path,
        help="New local directory for frame evidence",
    )
    parser.add_argument(
        "--renderer",
        required=True,
        action="append",
        type=parse_renderer,
        help="LABEL=PATH. Specify candidate first, then one or more baselines.",
    )
    args = parser.parse_args()
    renderers = dict(args.renderer)
    if len(renderers) != len(args.renderer) or len(renderers) < 2:
        parser.error(
            "Specify a candidate and at least one baseline with unique renderer labels"
        )
    if os.environ.get("XDG_SESSION_TYPE") != "x11" or not os.environ.get("DISPLAY"):
        parser.error(
            "Run through tools/run-steam-wallpaper-comparison.sh for an isolated X11 session"
        )
    output = args.output.resolve()
    workshop = args.workshop_dir.resolve()
    assets = args.assets_dir.resolve()
    if output.is_relative_to(workshop) or output.is_relative_to(assets):
        parser.error(
            "The output directory must be outside the Workshop and assets directories"
        )
    if not assets.is_dir():
        parser.error(f"Assets directory not found: {assets}")

    plan_file = (
        Path(__file__).resolve().parents[1] / "tests/rewrite/steam-wallpapers.json"
    )
    plan = json.loads(plan_file.read_text(encoding="utf-8"))
    wallpaper_ids = {case["id"] for case in plan["wallpapers"]}
    selected_ids = set(args.wallpaper or wallpaper_ids)
    if selected_ids - wallpaper_ids:
        parser.error(
            f"Workshop IDs absent from the plan: {sorted(selected_ids - wallpaper_ids)}"
        )
    selected_cases = [case for case in plan["wallpapers"] if case["id"] in selected_ids]
    output.mkdir(parents=True, exist_ok=False, mode=0o700)
    renderer_info = {
        label: binary_details(binary) for label, binary in renderers.items()
    }
    report = {
        "plan": plan,
        "plan_sha256": sha256(plan_file),
        "environment": {
            "kernel": platform.release(),
            "machine": platform.machine(),
            "display": os.environ["DISPLAY"],
            "session_type": os.environ["XDG_SESSION_TYPE"],
            "glxinfo": command_output(["glxinfo", "-B"]),
            "pulse": command_output(["pactl", "info"]),
            "imagemagick": command_output([args.magick, "-version"]).splitlines()[0],
            "xdotool": command_output([args.xdotool, "--version"]).strip(),
            "graphics_variables": {
                key: os.environ.get(key)
                for key in (
                    "LIBGL_ALWAYS_SOFTWARE",
                    "LIBGL_DRIVERS_PATH",
                    "LD_LIBRARY_PATH",
                    "__EGL_VENDOR_LIBRARY_FILENAMES",
                    "__GLX_VENDOR_LIBRARY_NAME",
                    "GBM_BACKEND",
                    "GALLIUM_DRIVER",
                    "VK_DRIVER_FILES",
                    "VK_ICD_FILENAMES",
                )
            },
            "locale": os.environ.get("LC_ALL"),
            "timezone": os.environ.get("TZ"),
        },
        "assets_directory": str(assets),
        "asset_file_hashes": tree_hashes(assets),
        "wallpapers": read_wallpapers(workshop, selected_cases),
        "renderers": renderer_info,
        "cases": {},
    }
    validity = plan["validity"]
    candidate, *baselines = renderers
    report["candidate_renderer"] = candidate
    for case in selected_cases:
        wallpaper_id = case["id"]
        case_report = {"runs": {}, "comparisons": {}}
        report["cases"][wallpaper_id] = case_report
        frames = {}
        for label, binary in renderers.items():
            print(f"Recording {wallpaper_id} ({case['type']}) with {label}", flush=True)
            run_report, frames[label] = capture(
                output / wallpaper_id / label,
                binary,
                workshop / wallpaper_id,
                assets,
                case,
                plan["capture"],
                validity,
                args.magick,
                args.xdotool,
            )
            case_report["runs"][label] = run_report
        try:
            case_report["filmstrip"] = write_filmstrip(
                output / wallpaper_id,
                case_report["runs"],
                args.magick,
                plan["capture"]["sample_count"],
            )
        except (OSError, subprocess.SubprocessError) as error:
            case_report["filmstrip_error"] = str(error)
        for label in baselines:
            runs = [case_report["runs"][key] for key in (candidate, label)]
            comparable = all(
                not run["errors"] and run["content"]["usable"] for run in runs
            )
            comparison = {
                "status": "review_required" if comparable else "invalid_capture"
            }
            if frames[candidate] and len(frames[candidate]) == len(frames[label]):
                comparison.update(
                    compare_sequences(
                        frames[candidate],
                        frames[label],
                        validity["rgb_channel_noise_floor"],
                    )
                )
            case_report["comparisons"][label] = comparison
            print(
                f"{wallpaper_id}: {candidate} / {label}: {comparison['status']}",
                flush=True,
            )
    path = output / "comparison.json"
    path.write_text(
        json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    print(f"Report: {path}")
    # This experiment records the evidence. No automatic appearance parity verdict is defined.
    return (
        1
        if any(
            comparison["status"] == "invalid_capture"
            for case in report["cases"].values()
            for comparison in case["comparisons"].values()
        )
        else 0
    )


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
