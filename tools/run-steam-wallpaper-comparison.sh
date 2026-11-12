#!/usr/bin/env bash
set -euo pipefail
umask 077

tool_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
if [[ ${1-} == --help || ${1-} == -h ]]; then
    exec python3 "$tool_dir/steam_wallpaper_comparison.py" "$@"
fi

session=$(mktemp -d)
trap 'rm -rf "$session"' EXIT
mkdir -m 700 "$session"/{cache,config,data,runtime}
cat > "$session/dbus.conf" <<'XML'
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
  </policy>
</busconfig>
XML
# The inner shell receives arguments through its own positional parameters.
# shellcheck disable=SC2016
env -u WAYLAND_DISPLAY -u GBM_BACKEND -u __GL_MaxFramesAllowed \
    XDG_SESSION_TYPE=x11 LIBGL_ALWAYS_SOFTWARE=1 \
    LC_ALL=C.UTF-8 TZ=UTC \
    PULSE_SERVER="unix:$session/runtime/pulse/native" \
    XDG_CACHE_HOME="$session/cache" XDG_CONFIG_HOME="$session/config" \
    XDG_DATA_HOME="$session/data" XDG_DATA_DIRS="$session/data" XDG_RUNTIME_DIR="$session/runtime" \
    dbus-run-session --config-file="$session/dbus.conf" -- \
    xvfb-run -n "${WALLPAPERENGINE_COMPARISON_DISPLAY:-232}" -s '-screen 0 640x384x24 -dpi 96 -nocursor' \
    bash -eu -o pipefail -c '
        tool=$1
        log=$2
        shift 2
        pulseaudio -n --daemonize=no --exit-idle-time=-1 \
            --load=module-native-protocol-unix --load=module-null-sink > "$log" 2>&1 &
        pulse_pid=$!
        trap "kill $pulse_pid 2>/dev/null || true; wait $pulse_pid || true" EXIT
        for attempt in {1..100}; do
            if pactl info >/dev/null 2>&1; then break; fi
            sleep 0.05
        done
        if ! pactl info >/dev/null; then
            cat "$log" >&2
            exit 1
        fi
        python3 "$tool" "$@"
    ' bash "$tool_dir/steam_wallpaper_comparison.py" "$session/pulseaudio.log" "$@"
