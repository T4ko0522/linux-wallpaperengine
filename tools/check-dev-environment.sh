#!/usr/bin/env bash
set -euo pipefail

for tool in cmake ninja c++ clang-format clang-tidy python3 cargo rustc rustfmt clippy-driver nixfmt actionlint zizmor cargo-deny cargo-machete pkg-config ffmpeg; do
    if ! command -v "$tool" >/dev/null; then
        printf 'Missing development tool: %s\n' "$tool" >&2
        exit 1
    fi
done

test -f "${CEF_ROOT:?Run this check inside nix develop}/cmake/FindCEF.cmake"
test -f "$CEF_ROOT/Release/libcef.so"
grep -q '^#define CEF_VERSION "158\.0\.6+g23f1736+chromium-158\.0\.8127\.89"$' "$CEF_ROOT/include/cef_version.h"

probe_dir=$(mktemp -d)
trap 'rm -rf "$probe_dir"' EXIT

cat > "$probe_dir/native.cpp" <<'CPP'
#include <concepts>
#include <dbus/dbus.h>
#include <mpv/client.h>
#include <pulse/version.h>
#include <GLFW/glfw3.h>
#include <glm/glm.hpp>
#include <png.h>
#include <fontconfig/fontconfig.h>
#include <ft2build.h>
#include FT_FREETYPE_H

static_assert(std::integral<int>);
int main() {
    FT_Library library;
    if (FT_Init_FreeType(&library) != 0) return 1;
    FT_Done_FreeType(library);
    int major, minor, micro;
    dbus_get_version(&major, &minor, &micro);
    return major > 0 && mpv_client_api_version() > 0
        && pa_get_library_version() && glfwGetVersionString()
        && glm::vec2(1.0f).x == 1.0f && png_access_version_number()
        && FcGetVersion() > 0 ? 0 : 1;
}
CPP

# pkg-config emits compiler arguments separated by whitespace.
read -r -a native_flags <<< "$(pkg-config --cflags --libs dbus-1 mpv libpulse glfw3 libpng fontconfig freetype2)"
c++ -std=c++20 "$probe_dir/native.cpp" "${native_flags[@]}" -o "$probe_dir/native"
"$probe_dir/native"

cat > "$probe_dir/main.rs" <<'RS'
fn main() {
    assert_eq!(std::mem::size_of::<u64>(), 8);
}
RS
rustc --edition=2024 "$probe_dir/main.rs" -o "$probe_dir/rust"
"$probe_dir/rust"
printf '%s\n' 'Development tools, native linking, and Rust compilation passed.'
