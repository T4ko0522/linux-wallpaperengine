#!/bin/bash

set -euo pipefail
shopt -s globstar
build_dir=${1:-build/dev}
if [[ ! -f "$build_dir/compile_commands.json" ]]; then
    echo "Missing $build_dir/compile_commands.json. Run cmake --preset dev first." >&2
    exit 1
fi
clang-tidy --format-style file src/WallpaperEngine/**/*.cpp src/*.cpp src/Steam/**/*.cpp -p "$build_dir"
