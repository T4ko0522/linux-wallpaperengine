#!/usr/bin/env bash
set -euo pipefail
# Explicit opt-in, after entering the Nix toolchain. Only a small Xwayland window.
: "${LWE_RUN_DESKTOP:?set LWE_RUN_DESKTOP=1 for a live desktop diagnostic}"
[[ "$LWE_RUN_DESKTOP" == 1 ]]
cd "$(dirname "$0")/../../.."
record="$PWD/.cache/rewrite/p2-rust-scene-gl"
mkdir -p "$record"
: "${LWE_SCENE_NATIVE_LIB_DIR:?set LWE_SCENE_NATIVE_LIB_DIR to the directory containing libscene-native.so}"
export LWE_SCENE_NATIVE_LIB_DIR
export LD_LIBRARY_PATH="$LWE_SCENE_NATIVE_LIB_DIR:${LD_LIBRARY_PATH:-}"
sha256sum "$LWE_SCENE_NATIVE_LIB_DIR/libscene-native.so" include/wallpaperengine/scene.h > "$record/hashes.txt"
c++ -std=c++20 -shared -fPIC crates/scene-ffi/tests/gl_observer.cpp -o "$record/observer.so" -lGLEW -lGL -ldl -lmpv
export LWE_DIAGNOSTIC_VIDEO_SCENE="$record/video-scene"
mkdir -p "$LWE_DIAGNOSTIC_VIDEO_SCENE"
ffmpeg -v error -y -f lavfi -i color=c=yellow:s=16x16:r=10 -t 1 -an -c:v libx264 -pix_fmt yuv420p "$record/fixture.mp4"
python3 - <<'PY'
import os, shutil, struct
from pathlib import Path
out=Path(os.environ['LWE_DIAGNOSTIC_VIDEO_SCENE'])
shutil.copytree('tests/rewrite/fixtures/authored-size',out,dirs_exist_ok=True)
video=(out.parent/'fixture.mp4').read_bytes()
(out/'materials/rectangle.tex').write_bytes(b'TEXV0005\0TEXI0001\0'+struct.pack('<7I',0,32,16,16,16,16,0)+b'TEXB0001\0'+struct.pack('<5I',1,1,16,16,len(video))+video)
PY
cargo test --locked -p wallpaperengine-scene-ffi --features desktop-diagnostics --test desktop --no-run
LD_PRELOAD="$record/observer.so" cargo test --locked -p wallpaperengine-scene-ffi --features desktop-diagnostics --test desktop -- --ignored --nocapture --test-threads=1
