#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 2 || $# -gt 3 ]]; then
    printf 'Usage: %s BINARY OUTPUT_DIRECTORY [--baseline|--web-runtime-tests]\n' "$0" >&2
    exit 2
fi

binary=$1
output=$2
mode=${3-}
case "$mode" in
    ''|--baseline|--web-runtime-tests) ;;
    *) printf 'Unknown comparison option: %s\n' "$mode" >&2; exit 2 ;;
esac
mkdir -p "$output"

session=$(mktemp -d)
trap 'rm -rf "$session"' EXIT
mkdir -m 700 "$session"/{cache,config,data,runtime}
cat > "$session/dbus.conf" <<'XML'
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow receive_sender="*" eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
XML
# The inner shell expands its own positional arguments and variables.
# shellcheck disable=SC2016
env -u WAYLAND_DISPLAY XDG_SESSION_TYPE=x11 LIBGL_ALWAYS_SOFTWARE=1 \
    PULSE_SERVER="unix:$session/runtime/pulse/native" \
    XDG_CACHE_HOME="$session/cache" XDG_CONFIG_HOME="$session/config" \
    XDG_DATA_HOME="$session/data" XDG_DATA_DIRS="$session/data" XDG_RUNTIME_DIR="$session/runtime" \
    dbus-run-session --config-file="$session/dbus.conf" -- xvfb-run -a -s '-screen 0 640x480x24 -dpi 96' \
    bash -eu -o pipefail -c '
        binary=$1
        output=$2
        mode=$3
        comparison=current
        if [[ "$mode" == --baseline ]]; then
            comparison=baseline
        fi
        pulseaudio -n --daemonize=no --exit-idle-time=-1 \
            --load=module-native-protocol-unix --load=module-null-sink > "$output/pulseaudio.log" 2>&1 &
        pulse_pid=$!
        trap "kill $pulse_pid 2>/dev/null || true; wait $pulse_pid || true" EXIT
        for attempt in {1..100}; do
            if pactl info >/dev/null 2>&1; then break; fi
            sleep 0.05
        done
        pactl info >/dev/null
        glxinfo -B > "$output/glxinfo.txt"
        gpu=$(sed -n "s/^OpenGL renderer string: //p" "$output/glxinfo.txt")
        driver=$(sed -n "s/^OpenGL version string: //p" "$output/glxinfo.txt")

        fixtures=$(python3 tools/rewrite-fixtures.py list)
        status=0
        while IFS= read -r fixture; do
            renderer_args=()
            if [[ "$fixture" == web ]]; then
                renderer_args+=(--renderer-arg=--disable-software-rasterizer)
            fi
            python3 tools/rewrite-fixtures.py capture "$fixture" \
                --binary "$binary" --ffmpeg ffmpeg --output "$output/$fixture" \
                --comparison "$comparison" "${renderer_args[@]}" \
                --gpu "$gpu" --driver "$driver" --display-scale 1 || status=1
        done <<< "$fixtures"
        if [[ "$mode" == --web-runtime-tests ]]; then
            WALLPAPERENGINE_WEB_TEST_BINARY="$binary" \
                python3 -m unittest discover -s tests/rewrite -p test_web_runtime.py -v \
                2>&1 | tee "$output/web-runtime.log" || status=1
            WALLPAPERENGINE_VIDEO_TEST_BINARY="$binary" \
                python3 -m unittest discover -s tests/rewrite -p test_video_screenshot.py -v \
                2>&1 | tee "$output/video-screenshot.log" || status=1
        fi
        exit "$status"
    ' bash "$binary" "$output" "$mode"
