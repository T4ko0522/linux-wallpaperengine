#!/usr/bin/env bash
set -euo pipefail

src=${1:?Pass the patched mpv source directory}
lib=${2:?Pass the patched libmpv library directory}
test_dir=$(cd -- "$(dirname -- "$0")" && pwd)
output=${3:?Pass an output directory for the CPU tests}
mkdir -p "$output"
ulimit -c 0

cc=("${CC:-cc}" -std=c11 -Wall -Wextra -Werror -pthread -I"$src" -I"$src/include")
link=(-L"$lib" -Wl,-rpath,"$lib" -lmpv)
for test in borrowed-program allocator; do
    "${cc[@]}" "$test_dir/$test.c" "$src/video/out/lwe_program.c" \
        "${link[@]}" -o "$output/$test"
    "$output/$test"
done

for test in frame-ticket frame-result; do
    "${cc[@]}" "$test_dir/$test.c" -o "$output/$test"
    "$output/$test"
done

for test in render-init display-size; do
    "${cc[@]}" "$test_dir/$test.c" "${link[@]}" -o "$output/$test"
    "$output/$test"
done

if [[ "${LWE_MPV_TEST_GL:-0}" == 1 ]]; then
    read -r -a gl_flags <<< "$(pkg-config --cflags --libs egl gl)"
    "${cc[@]}" "$test_dir/scaler-lut.c" "${link[@]}" "${gl_flags[@]}" -o "$output/scaler-lut"
    ffmpeg -v error -y -f lavfi -i 'color=red:s=48x32:r=30:d=1' -c:v mpeg4 "$output/scaler-lut.mp4"
    ffmpeg -v error -y -f lavfi -i "nullsrc=s=96x60,geq=lum='if(eq(mod(X,3),1),235,16)':cb=128:cr=128" \
        -frames:v 4 -c:v ffv1 "$output/stripes.mkv"
    env -u DISPLAY -u WAYLAND_DISPLAY -u WAYLAND_SOCKET EGL_PLATFORM=surfaceless \
        LIBGL_ALWAYS_SOFTWARE=1 "$output/scaler-lut" "$output/scaler-lut.mp4" "$output/stripes.mkv"
fi
