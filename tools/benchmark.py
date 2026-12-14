"""Compare Scene and Video playback in disposable software-rendered Sway sessions."""

import argparse
import hashlib
import json
import os
import re
import signal
import subprocess as sp
import tempfile
import time
from contextlib import contextmanager, suppress
from html import escape
from pathlib import Path
from urllib.parse import quote

from PIL import Image, ImageChops, ImageDraw, ImageStat


def frame_count(trace):
    return len(re.findall(rb"wl_surface[#@]\d+\.attach\(wl_buffer[#@]", trace))


@contextmanager
def service(command, env, log):
    with sp.Popen(
        command, env=env, cwd=env["HOME"], start_new_session=True, stdout=log, stderr=sp.STDOUT
    ) as proc:
        try:
            yield proc
        finally:
            for sig in (signal.SIGTERM, signal.SIGKILL):
                try:
                    os.killpg(proc.pid, sig)
                except ProcessLookupError:
                    break
                with suppress(sp.TimeoutExpired):
                    proc.wait(timeout=3)


def wait_for(proc, check, label):
    deadline = time.monotonic() + 45
    while proc.poll() is None and time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.05)
    raise RuntimeError(f"Failed waiting for {label}, exit={proc.poll()}")


def sample(proc):
    # utime/stime include all threads of the renderer process.
    fields = Path(f"/proc/{proc.pid}/stat").read_text().rsplit(")", 1)[1].split()
    cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    rss = int(fields[21]) * os.sysconf("SC_PAGE_SIZE") / 2**20
    return time.monotonic(), cpu, rss


def measure(proc, trace, seconds):
    with trace.open("rb") as stream:
        stream.seek(0, 2)
        start, cpu, _ = sample(proc)
        memory = []
        while True:
            time.sleep(0.1)
            end, total, rss = sample(proc)
            memory.append(rss)
            if end - start >= seconds:
                break
        frames = frame_count(stream.read())
    if proc.poll() is not None:
        raise RuntimeError("Renderer stopped")
    elapsed = end - start
    return {
        "seconds": round(elapsed, 3),
        "buffers": frames,
        "fps": round(frames / elapsed, 2),
        "cpu_pct": round(100 * (total - cpu) / elapsed, 1),
        "rss_mib": round(sum(memory) / len(memory), 1),
    }


def run(name, binary, wallpaper, out, args):
    trace = out / f"{name}.log"
    with tempfile.TemporaryDirectory(prefix="lwe-", dir="/tmp") as tmp, trace.open("wb") as log:
        root = Path(tmp)
        env = {
            "PATH": os.environ["PATH"],
            "HOME": tmp,
            "XDG_RUNTIME_DIR": tmp,
            "XDG_SESSION_TYPE": "wayland",
            "XDG_SESSION_ID": "benchmark",
            "DBUS_SESSION_BUS_ADDRESS": os.environ["DBUS_SESSION_BUS_ADDRESS"],
            "DBUS_SYSTEM_BUS_ADDRESS": f"unix:path={tmp}/none",
            "SDL_AUDIODRIVER": "dummy",
            "PULSE_SERVER": f"unix:{tmp}/none",
            "LIBGL_ALWAYS_SOFTWARE": "1",
            "__EGL_VENDOR_LIBRARY_FILENAMES": str(
                args.mesa / "share/glvnd/egl_vendor.d/50_mesa.json"
            ),
            "LD_LIBRARY_PATH": str(args.mesa / "lib"),
        }
        config = root / "sway.conf"
        config.write_text(
            "xwayland disable\nseat seat0 fallback true\noutput HEADLESS-1 mode 1280x720@60Hz\n"
        )
        sway_env = dict(
            env, WLR_BACKENDS="headless", WLR_RENDERER="pixman", WLR_HEADLESS_OUTPUTS="1"
        )
        with service(["sway", "-c", config], sway_env, log) as sway:
            socket = wait_for(
                sway,
                lambda: next((p for p in root.glob("wayland-*") if p.is_socket()), None),
                "Sway",
            )
            env.update(WAYLAND_DISPLAY=str(socket))
            flags = [
                "--screen-root",
                "HEADLESS-1",
                "--bg",
                wallpaper,
                "--fps",
                "30",
                "--assets-dir",
                args.assets,
                "--silent",
                "--noautomute",
                "--hwdec",
                "no",
                "--disable-mouse",
                "--no-audio-processing",
                "--no-fullscreen-pause",
            ]
            daemon = name == "T4ko"
            command = [binary, "--daemon"] if daemon else [binary, *flags]
            with service(command, dict(env, WAYLAND_DEBUG="client"), log) as proc:
                if daemon:
                    wait_for(proc, lambda: any(root.glob("we-*/control.sock")), "daemon")
                    sp.run(
                        [binary, *flags],
                        env=env,
                        cwd=root,
                        check=True,
                        timeout=60,
                        stdout=log,
                        stderr=sp.STDOUT,
                    )
                wait_for(proc, lambda: frame_count(trace.read_bytes()), "first buffer")
                time.sleep(args.warmup)
                for i in (1, 2):
                    sp.run(
                        ["grim", "-o", "HEADLESS-1", out / f"{name}-{i}.png"],
                        env=env,
                        check=True,
                        timeout=10,
                    )
                    if i == 1:
                        result = measure(proc, trace, args.seconds)
                return result


def compare(out, index):
    sheet = Image.new("RGB", (3840, 760), "#171a20")
    draw = ImageDraw.Draw(sheet)
    left, right = [
        Image.open(out / f"{name}-{index}.png").convert("RGB") for name in ("T4ko", "Almamu")
    ]
    if left.size != right.size or left.size != (1280, 720):
        raise RuntimeError("Unexpected capture size")
    diff = ImageChops.difference(left, right)
    for col, (label, image) in enumerate(
        zip(("T4ko", "Almamu", "Absolute RGB difference"), (left, right, diff))
    ):
        sheet.paste(image, (1280 * col, 40))
        draw.text((1280 * col + 12, 7), label, font_size=23)
    sheet.save(out / f"comparison-{index}.png")
    return round(sum(ImageStat.Stat(diff).mean) / 3, 3)


def report_html(rows):
    parts = [
        """<!doctype html><html lang="ja"><meta charset="utf-8">
<title>壁紙の描画比較</title>
<style>
body{font:16px/1.6 system-ui;background:#14171e;color:#eee;margin:3vw}
img{width:100%}a{color:#90cdfb}td,th{padding:4px 20px;text-align:right}
h2{border-top:1px solid #505865;padding-top:1em}
</style><h1>壁紙の描画比較</h1>
<p>Headless Sway · Mesa ソフトウェア描画 · 1280 × 720 · 上限 30 FPS</p>
<p>FPS は Wayland へ送ったバッファ数から算出。CPU は 1 コアを 100% とし、
RSS は計測中の平均。いずれも描画プロセス単体を対象としています。</p>
<p>左から T4ko、Almamu、RGB の絶対差です。画像をクリックすると原寸で開きます。
アニメーションの位相や乱数でも差が出ます。平均絶対誤差は 0〜255 で示します。</p>"""
    ]
    for row in rows:
        title = escape(Path(row["wallpaper"]).name)
        folder = quote(row["folder"], safe="")
        parts.append(f"<h2>{title} · {row['repeat']} 回目</h2>")
        parts.append(
            "<table><tr><th>実装</th><th>送信 FPS</th><th>CPU %</th><th>RSS MiB</th><th>エラー</th></tr>"
        )
        for name in ("T4ko", "Almamu"):
            data = row[name]
            parts.append(f'<tr><td><a href="{folder}/{name}.log">{name}</a></td>')
            for key in ("fps", "cpu_pct", "rss_mib"):
                parts.append(f"<td>{data.get(key, '—')}</td>")
            parts.append(f"<td>{escape(data.get('error', ''))}</td></tr>")
        parts.append("</table>")
        for i, mae in enumerate(row.get("rgb_mae", []), 1):
            link = f"{folder}/comparison-{i}.png"
            label = "計測前" if i == 1 else "計測後"
            parts.append(
                f"<p>{label} · 平均絶対誤差 {mae} · "
                f'<a href="{folder}/T4ko-{i}.png">T4ko</a> / '
                f'<a href="{folder}/Almamu-{i}.png">Almamu</a></p>'
                f'<a href="{link}"><img loading="lazy" src="{link}" alt="{title} {label}"></a>'
            )
    return "\n".join(parts) + "</html>"


def fingerprint(path):
    if path.is_file():
        with path.open("rb") as stream:
            return hashlib.file_digest(stream, "sha256").hexdigest()
    digest = hashlib.sha256()
    for file in sorted(path.rglob("*")):
        if file.is_file():
            digest.update(os.fsencode(file.relative_to(path)) + b"\0")
            digest.update(bytes.fromhex(fingerprint(file)))
    return digest.hexdigest()


def metadata(args, paths):
    cpu = next(
        (
            line.split(":", 1)[1].strip()
            for line in Path("/proc/cpuinfo").read_text().splitlines()
            if line.startswith("model name")
        ),
        os.uname().machine,
    )
    return {
        **vars(args),
        "cpu": cpu,
        "kernel": os.uname().release,
        "sway": sp.check_output(["sway", "--version"], text=True).strip(),
        "sha256": {
            str(path): fingerprint(path) for path in [args.app, args.upstream, args.assets, *paths]
        },
    }


def terminate(signum, _frame):
    raise SystemExit(128 + signum)


def main():
    signal.signal(signal.SIGTERM, terminate)
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog="Writes index.html, JSON, PNG and logs. Exit 1 indicates a failed run or zero buffers.",
    )
    parser.add_argument("--app-rev")
    parser.add_argument("--upstream-rev")
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--mesa", type=Path, required=True)
    steam = Path.home() / ".local/share/Steam/steamapps"
    parser.add_argument("--assets", type=Path, default=steam / "common/wallpaper_engine/assets")
    parser.add_argument("--output", type=Path, required=True, help="New directory for all results")
    parser.add_argument("--seconds", type=int, default=5)
    parser.add_argument("--warmup", type=int, default=3)
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument(
        "--upstream-first", action="store_true", help="Start the first pair with Almamu"
    )
    parser.add_argument("wallpapers", nargs="+", help="Workshop IDs or local project directories")
    args = parser.parse_args()
    if min(args.seconds, args.warmup, args.repeat) < 1:
        parser.error("seconds, warmup and repeat must be positive")
    for key in ("app", "upstream", "mesa", "assets"):
        setattr(args, key, getattr(args, key).resolve(strict=True))
    paths = []
    for item in args.wallpapers:
        path = steam / "workshop/content/431960" / item if item.isdecimal() else Path(item)
        project = json.loads((path / "project.json").read_text(encoding="utf-8-sig"))
        if project["type"].lower() not in ("scene", "video"):
            parser.error(f"Expected Scene or Video: {path}")
        paths.append(path.resolve())
    for source in [args.assets, *paths]:
        if args.output.resolve().is_relative_to(source):
            parser.error("Choose an output directory outside the benchmark inputs")
    args.output.mkdir(parents=True)
    (args.output / "settings.json").write_text(
        json.dumps(metadata(args, paths), default=str, indent=2)
    )
    rows = []
    failed = False
    for repeat in range(args.repeat):
        for n, path in enumerate(paths):
            out = args.output / f"{repeat + 1}-{n + 1}-{path.name}"
            out.mkdir()
            row = {"folder": out.name, "wallpaper": str(path), "repeat": repeat + 1}
            engines = [("T4ko", args.app), ("Almamu", args.upstream)]
            if (repeat + n + args.upstream_first) % 2:
                engines.reverse()
            row["order"] = [name for name, _ in engines]
            for name, binary in engines:
                print(out.name, name, flush=True)
                try:
                    row[name] = run(name, binary, path, out, args)
                    if not row[name]["buffers"]:
                        row[name]["error"] = "No buffers during measurement"
                        failed = True
                except (RuntimeError, OSError, sp.SubprocessError) as exc:
                    row[name] = {"error": str(exc)}
                    failed = True
                print(row[name], flush=True)
            if all("fps" in row[name] for name, _ in engines):
                row["rgb_mae"] = [compare(out, i) for i in (1, 2)]
            with (args.output / "results.jsonl").open("a") as results:
                print(json.dumps(row), file=results)
            rows.append(row)
            (args.output / "index.html").write_text(report_html(rows), encoding="utf-8")
    print(args.output / "index.html")
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
