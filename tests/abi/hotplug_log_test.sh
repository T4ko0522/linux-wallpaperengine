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
printf 'synthetic new library\n' > "$work/liblegacy-scene.so"
printf 'synthetic old library\n' > "$work/liblinux-wallpaperengine-lib.so"
cat > "$work/bin/niri" <<'SH'
#!/usr/bin/env bash
exit 0
SH
chmod +x "$work/bin/niri"
for configuration in split monolithic; do
    if [[ $configuration == split ]]; then name=liblegacy-scene.so; else name=liblinux-wallpaperengine-lib.so; fi
    printf '%s => %s (0x00000001)\n' "$name" "$work/$name" > "$HOTPLUG_TEST_LINKAGE"
    PATH="$work/bin:$PATH" bash "$root/tools/run-scene-hotplug-test.sh" "$host" --preflight "$work/$configuration" 5 > "$work/$configuration.out" 2>&1
    hash=$(sha256sum "$work/$name")
    grep -Fq "$hash" "$work/$configuration/run/manifest.txt" || { echo "FAIL: missing $configuration Scene library hash" >&2; exit 1; }
    grep -Fq "scene_library_configuration=$configuration" "$work/$configuration/run/manifest.txt"
done
# A directory name must not override the resolved provider's SONAME.
mkdir "$work/liblegacy-scene.so-directory"
cp "$work/liblinux-wallpaperengine-lib.so" "$work/liblegacy-scene.so-directory/liblinux-wallpaperengine-lib.so"
printf 'liblinux-wallpaperengine-lib.so => %s/liblegacy-scene.so-directory/liblinux-wallpaperengine-lib.so (0x00000001)\n' "$work" > "$HOTPLUG_TEST_LINKAGE"
PATH="$work/bin:$PATH" bash "$root/tools/run-scene-hotplug-test.sh" "$host" --preflight "$work/special-directory" 5 > "$work/special-directory.out" 2>&1
if ! grep -Fq 'scene_library_configuration=monolithic' "$work/special-directory/run/manifest.txt"; then
    echo 'FAIL: directory name incorrectly changed the Scene provider configuration' >&2
    exit 1
fi
hash=$(sha256sum "$work/liblegacy-scene.so-directory/liblinux-wallpaperengine-lib.so")
grep -Fq "$hash" "$work/special-directory/run/manifest.txt"
for failure in absent unresolved mixed missing_file ldd_error; do
    case $failure in
        absent) printf 'libc.so.6 => /unused/libc.so.6 (0x00000001)\n' > "$HOTPLUG_TEST_LINKAGE" ;;
        unresolved) printf 'liblegacy-scene.so => not found\n' > "$HOTPLUG_TEST_LINKAGE" ;;
        mixed) printf 'liblegacy-scene.so => %s/liblegacy-scene.so (0x00000001)\nliblinux-wallpaperengine-lib.so => %s/liblinux-wallpaperengine-lib.so (0x00000002)\n' "$work" "$work" > "$HOTPLUG_TEST_LINKAGE" ;;
        missing_file) printf 'liblegacy-scene.so => /nonexistent/scene-test.so (0x00000001)\n' > "$HOTPLUG_TEST_LINKAGE" ;;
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
printf 'liblegacy-scene.so => %s/liblegacy-scene.so (0x00000001)\n' "$work" > "$HOTPLUG_TEST_LINKAGE"
PATH="$work/bin:$PATH" bash "$root/tools/run-scene-hotplug-test.sh" "$host" --preflight "$work/success" 5 > "$work/success.out" 2>&1
[[ $(cat "$work/success/run/exit-status.txt") == 0 ]]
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
echo 'PASS synthetic split/monolithic hashes, invalid linkage rejection, and tee write failure'
