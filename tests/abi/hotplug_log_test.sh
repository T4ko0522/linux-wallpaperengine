#!/usr/bin/env bash
# Synthetic I/O-boundary test; does not connect to Wayland or change settings.
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/bin"
export HOTPLUG_REAL_TEE
HOTPLUG_REAL_TEE=$(type -P tee)
host="$work/host"
cat > "$host" <<'SH'
#!/usr/bin/env bash
printf 'synthetic host ran\n'
SH
chmod +x "$host"
export HOTPLUG_TEST_LINKAGE HOTPLUG_TEST_LDD_STATUS=0
HOTPLUG_TEST_LINKAGE="$work/linkage"
cat > "$work/bin/ldd" <<'SH'
#!/usr/bin/env bash
cat "$HOTPLUG_TEST_LINKAGE"
exit "$HOTPLUG_TEST_LDD_STATUS"
SH
chmod +x "$work/bin/ldd"
printf 'synthetic new library\n' > "$work/libscene-native.so"
printf 'synthetic old library\n' > "$work/liblinux-wallpaperengine-lib.so"
cat > "$work/bin/niri" <<'SH'
#!/usr/bin/env bash
exit 0
SH
chmod +x "$work/bin/niri"
for failure in absent legacy_only unresolved duplicate missing_file ldd_error; do
    case $failure in
        absent) printf 'libc.so.6 => /unused/libc.so.6 (0x00000001)\n' > "$HOTPLUG_TEST_LINKAGE" ;;
        unresolved) printf 'libscene-native.so => not found\n' > "$HOTPLUG_TEST_LINKAGE" ;;
        legacy_only) printf 'liblinux-wallpaperengine-lib.so => %s/liblinux-wallpaperengine-lib.so (0x00000001)\n' "$work" > "$HOTPLUG_TEST_LINKAGE" ;;
        duplicate) printf 'libscene-native.so => %s/libscene-native.so (0x00000001)\nlibscene-native.so.1 => %s/libscene-native.so (0x00000002)\n' "$work" "$work" > "$HOTPLUG_TEST_LINKAGE" ;;
        missing_file) printf 'libscene-native.so => /nonexistent/scene-test.so (0x00000001)\n' > "$HOTPLUG_TEST_LINKAGE" ;;
        ldd_error) HOTPLUG_TEST_LDD_STATUS=1 ;;
    esac
    if PATH="$work/bin:$PATH" bash "$root/tools/run-scene-hotplug-test.sh" "$host" --preflight "$work/$failure" 5 > "$work/$failure.out" 2>&1; then
        echo "FAIL: $failure linkage was accepted" >&2
        exit 1
    fi
    [[ ! -e "$work/$failure/run/host.log" ]]
    grep -q 'Scene library evidence failed' "$work/$failure.out"
done
HOTPLUG_TEST_LDD_STATUS=0
printf 'libscene-native.so => %s/libscene-native.so (0x00000001)\n' "$work" > "$HOTPLUG_TEST_LINKAGE"
PATH="$work/bin:$PATH" bash "$root/tools/run-scene-hotplug-test.sh" "$host" --preflight "$work/success" 5 > "$work/success.out" 2>&1
[[ $(cat "$work/success/run/exit-status.txt") == 0 ]]
hash=$(sha256sum "$work/libscene-native.so")
grep -Fq "$hash" "$work/success/run/manifest.txt"
cat > "$work/bin/tee" <<'SH'
#!/usr/bin/env bash
# Consume the host stream, then exercise a real failed write independently of its content.
cat >/dev/null
printf 'injected evidence record\n' | "$HOTPLUG_REAL_TEE" /dev/full >/dev/null
SH
chmod +x "$work/bin/tee"
set +e
PATH="$work/bin:$PATH" bash "$root/tools/run-scene-hotplug-test.sh" "$host" --preflight "$work/failure" 5 > "$work/failure.out" 2>&1
status=$?
set -e
cat "$work/failure.out"
if [[ $status == 0 ]]; then
    echo 'FAIL: evidence write failure incorrectly returned success' >&2
    exit 1
fi
[[ $(cat "$work/failure/run/exit-status.txt") != 0 ]]
grep -q 'Evidence save failed' "$work/failure.out"
echo 'PASS native Scene library hash, invalid linkage rejection, and tee write failure'
