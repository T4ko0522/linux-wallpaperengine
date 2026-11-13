#!/usr/bin/env bash
# Run from an existing Nix development shell. No monitor or audio settings are changed.
set -euo pipefail
if [[ $# -lt 1 || $# -gt 4 ]]; then
    echo "Usage: $0 BINARY [--preflight|--observe] [LOG_DIRECTORY] [TIMEOUT_SECONDS]" >&2
    exit 1
fi
binary=$(realpath "$1")
mode=${2:---preflight}
log_dir=${3:-/tmp/lwe-scene-hotplug-$(date +%Y%m%d-%H%M%S)}
timeout_seconds=${4:-30}
[[ $timeout_seconds =~ ^[0-9]+$ ]] && (( timeout_seconds >= 1 && timeout_seconds <= 3600 )) || { echo 'Timeout must be 1..3600 seconds' >&2; exit 1; }
[[ $mode == --preflight || $mode == --observe ]] || { echo 'Unknown mode' >&2; exit 1; }
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
mkdir -p -- "$log_dir"
# Refuse to overwrite an earlier evidence set.
mkdir -- "$log_dir/run"
log_dir=$(realpath "$log_dir/run")
{
    date --iso-8601=seconds
    printf 'mode=%s timeout_seconds=%s binary=%s\n' "$mode" "$timeout_seconds" "$binary"
    git -C "$root" rev-parse HEAD
    sha256sum "$binary"
    find "$root/tests/rewrite/fixtures/authored-size" -type f -print0 | sort -z | xargs -0 sha256sum
    # Resolve once under the same loader environment used to launch the host.
    # A directory/build name is not evidence of which ABI implementation it uses.
    if ! LC_ALL=C ldd "$binary" > "$log_dir/linkage.txt" 2>&1; then
        echo 'Scene library evidence failed: ldd could not resolve the host' >&2
        exit 1
    fi
    cat "$log_dir/linkage.txt"
    mapfile -t scene_entries < <(awk '
        $1 ~ /^(liblegacy-scene|liblinux-wallpaperengine-lib)\.so(\.[0-9]+)*$/ && $2 == "=>" { print }
    ' "$log_dir/linkage.txt")
    if (( ${#scene_entries[@]} != 1 )); then
        echo "Scene library evidence failed: expected one Scene provider, found ${#scene_entries[@]}" >&2
        exit 1
    fi
    if grep -q '=> not found' "$log_dir/linkage.txt"; then
        echo 'Scene library evidence failed: unresolved host dependency' >&2
        exit 1
    fi
    entry=${scene_entries[0]}
    library=${entry#*=> }
    library=${library% (0x*}
    if [[ $library != /* || ! -f $library || ! -r $library ]]; then
        echo "Scene library evidence failed: unreadable resolved library: $library" >&2
        exit 1
    fi
    library=$(realpath -- "$library")
    read -r soname _ <<< "$entry"
    if [[ $soname == liblegacy-scene.so || $soname == liblegacy-scene.so.* ]]; then configuration=split; else configuration=monolithic; fi
    printf 'scene_library_configuration=%s\nscene_library_path=%s\n' "$configuration" "$library"
    if ! sha256sum "$library"; then
        echo 'Scene library evidence failed: could not hash resolved library' >&2
        exit 1
    fi
} > "$log_dir/manifest.txt"
if command -v niri >/dev/null; then niri msg --json outputs > "$log_dir/outputs-before.json" 2> "$log_dir/outputs-before.err" || true; fi
set +e
timeout --signal=TERM --kill-after=5s "${timeout_seconds}s" "$binary" "$mode" "$root/tests/rewrite/fixtures/authored-size" "$timeout_seconds" 2>&1 | tee "$log_dir/host.log"
pipeline_status=("${PIPESTATUS[@]}")
status=${pipeline_status[0]}
if (( pipeline_status[1] != 0 )); then
    echo "Evidence save failed: tee exited ${pipeline_status[1]} (host exited $status)" >&2
    (( status != 0 )) || status=${pipeline_status[1]}
fi
if [[ $status == 124 || $status == 137 ]]; then echo "INCOMPLETE external timeout; cleanup not verified" | tee -a "$log_dir/host.log"; fi
set -e
if command -v niri >/dev/null; then niri msg --json outputs > "$log_dir/outputs-after.json" 2> "$log_dir/outputs-after.err" || true; fi
printf '%s\n' "$status" > "$log_dir/exit-status.txt"
printf 'Evidence: %s (exit %s)\n' "$log_dir" "$status"
exit "$status"
