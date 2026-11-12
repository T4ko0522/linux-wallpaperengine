#!/usr/bin/env python3
"""Capture a comparison screenshot from a linux-wallpaperengine binary."""

import argparse
from datetime import datetime, timezone
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import shutil
import signal
import struct
import subprocess
import time


ROOT = Path(__file__).resolve().parents[1] / "tests" / "rewrite"
MANIFEST = json.loads((ROOT / "manifest.json").read_text(encoding="utf-8"))
BASELINE_PIXEL_RECORDINGS = {"puppet-effects", "parented-text", "web"}


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def tree_hashes(directory):
    return {
        path.relative_to(directory).as_posix(): sha256(path)
        for path in sorted(directory.rglob("*"))
        if path.is_file()
    }


def screenshot_data(path):
    try:
        data = path.read_bytes()
    except FileNotFoundError:
        return None
    if len(data) < 54:
        return None

    signature, file_size, _, _, offset = struct.unpack_from("<2sIHHI", data)
    header_size, width, height, planes, depth, compression = struct.unpack_from(
        "<IiiHHI", data, 14
    )
    if (
        signature != b"BM"
        or header_size != 40
        or offset < 54
        or width <= 0
        or height == 0
        or planes != 1
        or depth != 24
        or compression != 0
    ):
        raise ValueError("Expected a 24-bit uncompressed BMP screenshot")
    stride = (width * 3 + 3) & ~3
    if file_size != len(data) or offset + stride * abs(height) > len(data):
        return None

    return data, width, height, offset, stride


def run_renderer(command, output, timeout):
    screenshot = output / "screenshot.bmp"
    with (output / "renderer.log").open("wb") as log:
        process = subprocess.Popen(
            command, cwd=output, stdout=log, stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        try:
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                if (image := screenshot_data(screenshot)) is not None:
                    if process.poll() is None:
                        process.terminate()
                    try:
                        return process.wait(timeout=5), image, None
                    except subprocess.TimeoutExpired:
                        return None, image, "Renderer did not exit after SIGTERM within 5 seconds"
                if process.poll() is not None:
                    return process.returncode, screenshot_data(screenshot), None
                time.sleep(0.05)
            raise TimeoutError(f"No complete screenshot within {timeout:g} seconds")
        finally:
            # CEF may leave helper processes after the renderer exits.
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()


def generate_video(ffmpeg, project, width, height):
    command = [
        ffmpeg, "-hide_banner", "-loglevel", "error", "-nostdin",
        "-f", "lavfi", "-i", f"color=c=blue:s={width}x{height}:r=10:d=2",
        "-vf", f"drawbox=x={width // 2}:y=0:w={width // 2}:h={height}:color=lime:t=fill",
        "-an", "-c:v", "mpeg4", "-q:v", "2", "-pix_fmt", "yuv420p",
        "-threads", "1", "-map_metadata", "-1", str(project / "bars.mp4"),
    ]
    with (project.parent / "video-generation.log").open("w") as log:
        log.write(json.dumps(command) + "\n")
        log.flush()
        try:
            subprocess.run(command, check=True, timeout=30, stdout=log, stderr=subprocess.STDOUT)
        except (OSError, subprocess.SubprocessError) as error:
            log.write(str(error) + "\n")
            raise
    version = subprocess.check_output([ffmpeg, "-version"], text=True, timeout=5)
    return {"command": command, "version": version.splitlines()[0]}


def measure_screenshot(image, expected, width, height, *, enforce_pixels=True):
    data, actual_width, signed_height, offset, stride = image
    actual_height = abs(signed_height)
    result = {
        "resolution": [actual_width, actual_height],
        "sha256": hashlib.sha256(data).hexdigest(),
        "samples": [],
    }
    if (actual_width, actual_height) != (width, height):
        return result, f"Screenshot is {actual_width}x{actual_height}, expected {width}x{height}"

    for sample in expected:
        x, y = sample["position"]
        if not (0 <= x < actual_width and 0 <= y < actual_height):
            return result, f"Sample ({x}, {y}) is outside the screenshot"
        row = actual_height - 1 - y if signed_height > 0 else y
        start = offset + row * stride + x * 3
        actual_rgb = list(reversed(data[start:start + 3]))
        matches = all(
            abs(actual - target) <= sample["tolerance"]
            for actual, target in zip(actual_rgb, sample["rgb"])
        )
        result["samples"].append({**sample, "actual_rgb": actual_rgb, "matches": matches})
    if enforce_pixels and any(not sample["matches"] for sample in result["samples"]):
        return result, "Screenshot did not match the expected fixture pixels"
    return result, None


def executable(value):
    path = shutil.which(value)
    if not path:
        raise ValueError(f"Executable not found: {value}")
    # Keep the caller's entry point so Nix wrappers and launchers are honored.
    return os.path.abspath(path)


def capture(args):
    capture_settings = MANIFEST["capture"].copy()
    if args.screenshot_delay_frames is not None:
        capture_settings["screenshot_delay_frames"] = args.screenshot_delay_frames
    width, height = capture_settings["resolution"]
    enforce_pixels = args.comparison != "baseline" or args.fixture not in BASELINE_PIXEL_RECORDINGS
    binary = executable(args.binary)
    source = (args.wallpaper_dir or ROOT / "fixtures" / args.fixture).resolve()
    project = json.loads((source / "project.json").read_text(encoding="utf-8-sig"))
    wallpaper_type = project.get("type")
    if not isinstance(wallpaper_type, str):
        raise ValueError(f"Missing wallpaper type in {source / 'project.json'}")
    general = project.get("general")
    declared_properties = general.get("properties") if isinstance(general, dict) else None
    defaults = {
        key: prop["value"]
        for key, prop in declared_properties.items()
        if isinstance(prop, dict) and "value" in prop
    } if isinstance(declared_properties, dict) else {}
    assets = args.assets_dir.resolve() if args.assets_dir else None
    if assets is not None and not assets.is_dir():
        raise ValueError(f"Assets directory not found: {assets}")
    if args.fixture == "steam" and assets is None:
        raise ValueError("--assets-dir is required for a Steam wallpaper")
    output = args.output.resolve()
    if output.is_relative_to(source) or (assets is not None and output.is_relative_to(assets)):
        raise ValueError("Output must be outside the wallpaper and assets directories")

    ffmpeg = executable(args.ffmpeg) if args.fixture == "video" else None
    output.mkdir(parents=True, exist_ok=False)
    generation = None
    if ffmpeg:
        destination = output / "wallpaper"
        shutil.copytree(source, destination)
        source = destination
        generation = generate_video(ffmpeg, source, width, height)
    if assets is None:
        assets = output / "assets"
        assets.mkdir()

    fixture = MANIFEST["fixtures"].get(args.fixture, {})
    properties = {**fixture.get("properties", {}), **dict(args.property)}
    command = [
        binary, "--window", f"0x0x{width}x{height}",
        "--scaling", capture_settings["scaling"],
        "--fps", str(capture_settings["fps"]),
        "--screenshot-delay", str(capture_settings["screenshot_delay_frames"]),
        "--screenshot", str(output / "screenshot.bmp"),
        "--assets-dir", str(assets),
        "--silent", "--no-audio-processing", "--disable-mouse", "--no-fullscreen-pause",
    ]
    for key, value in properties.items():
        command.extend(["--set-property", f"{key}={value}"])
    command.extend(args.renderer_arg)
    command.append(str(source))

    report = {
        "schema_version": MANIFEST["schema_version"],
        "started_at_utc": datetime.now(timezone.utc).isoformat(),
        "fixture": args.fixture,
        "wallpaper": {
            "workshop_id": project.get("workshopid", source.name if source.name.isdecimal() else None),
            "type": wallpaper_type,
            "properties": properties,
            "property_defaults": defaults,
            "files": tree_hashes(source),
        },
        "global_asset_files": tree_hashes(assets),
        "video_generation": generation,
        "capture_settings": capture_settings,
        "result_policy": {
            "comparison": args.comparison,
            "pixels": "strict" if enforce_pixels else "record",
            "require_valid_bmp": True,
            "required_resolution": [width, height],
            "required_exit_code": 0,
        },
        "environment": {
            "kernel": platform.release(),
            "session_type": os.environ.get("XDG_SESSION_TYPE"),
            "display_scale": args.display_scale,
            "gpu": args.gpu,
            "driver": args.driver,
        },
        "command": command,
        "binary_sha256": sha256(Path(binary)),
        "exit_code": None,
        "screenshot": None,
    }
    try:
        exit_code, image, shutdown_error = run_renderer(command, output, args.timeout)
        report["exit_code"] = exit_code
        error = None
        if image is not None:
            report["screenshot"], error = measure_screenshot(
                image, fixture.get("expected_pixels", []), width, height,
                enforce_pixels=enforce_pixels,
            )
        if shutdown_error:
            error = shutdown_error
        elif exit_code != 0:
            error = f"Renderer exited with status {exit_code}"
        elif image is None:
            error = "Renderer exited without a complete screenshot"
    except (OSError, ValueError, subprocess.TimeoutExpired) as exception:
        error = str(exception)
    report["error"] = error
    (output / "capture.json").write_text(json.dumps(report, indent=2) + "\n")
    if error:
        raise ValueError(f"{error}. See {output / 'capture.json'} and renderer.log")
    print(output / "capture.json")


def property_override(value):
    name, separator, setting = value.partition("=")
    if not separator or not name:
        raise argparse.ArgumentTypeError("expected KEY=VALUE")
    return name, setting


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("list", help="List the fixture names from the manifest")
    command = commands.add_parser("capture")
    command.add_argument("fixture", choices=[*MANIFEST["fixtures"], "steam"])
    command.add_argument(
        "--comparison", choices=("current", "baseline"), default="current",
        help="Record known pixel differences on pinned baselines",
    )
    command.add_argument("--binary", required=True)
    command.add_argument("--output", type=Path, required=True)
    command.add_argument("--wallpaper-dir", type=Path)
    command.add_argument("--assets-dir", type=Path)
    command.add_argument("--ffmpeg")
    command.add_argument("--property", type=property_override, action="append", default=[])
    command.add_argument(
        "--renderer-arg", action="append", default=[],
        help="Pass one argument through to the renderer (use --renderer-arg=VALUE)",
    )
    command.add_argument("--timeout", type=float, default=30)
    command.add_argument("--screenshot-delay-frames", type=int, help="Override the manifest's screenshot delay")
    command.add_argument("--display-scale", type=float)
    command.add_argument("--gpu")
    command.add_argument("--driver")
    args = parser.parse_args()
    if args.command == "list":
        for fixture in MANIFEST["fixtures"]:
            print(fixture)
        return
    if (args.fixture == "steam") != (args.wallpaper_dir is not None):
        parser.error("--wallpaper-dir must be supplied for steam captures only")
    if args.fixture == "video" and not args.ffmpeg:
        parser.error("--ffmpeg is required for the video fixture")
    if args.property and args.fixture != "steam":
        parser.error("--property applies to Steam wallpapers only")
    if args.screenshot_delay_frames is not None and not 0 <= args.screenshot_delay_frames < 2**32:
        parser.error("--screenshot-delay-frames must be between 0 and 4294967295")
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("--timeout must be a finite positive number")
    try:
        capture(args)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
