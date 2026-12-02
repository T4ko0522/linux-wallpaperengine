#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

cargo fmt --all --check
find flake.nix package.nix nix -name '*.nix' -exec nixfmt --check {} +
actionlint
zizmor --offline .github
cargo deny --locked --all-features check
cargo machete
