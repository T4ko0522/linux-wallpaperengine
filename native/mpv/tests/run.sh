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

"${cc[@]}" "$test_dir/render-init.c" "${link[@]}" -o "$output/render-init"
"$output/render-init"
