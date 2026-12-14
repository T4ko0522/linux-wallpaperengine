#!/usr/bin/env bash
# Run from the repository root. Supply Steam IDs or paths to Scene/Video folders.
# tools/benchmark.sh --output ~/lwe-results --repeat 2 1415834125 2023531671
set -euo pipefail
root=$(git rev-parse --show-toplevel)
app_rev=custom
upstream_rev=custom
if [[ -n ${LWE_BENCH_APP:-} ]]; then
  app=$LWE_BENCH_APP
else
  app=$(nix build "$root#rust-app" --no-link --print-out-paths)
  app=$app/bin/wallpaperengine-app
  app_rev=$(git describe --always --dirty --abbrev=40 --long --tags)
fi
if [[ -n ${LWE_BENCH_UPSTREAM:-} ]]; then
  upstream=$LWE_BENCH_UPSTREAM
else
  upstream=$(nix build nixpkgs#linux-wallpaperengine --no-link --print-out-paths)
  upstream=$upstream/bin/linux-wallpaperengine
  upstream_rev=$(nix eval --raw nixpkgs#linux-wallpaperengine.src.rev)
fi
# Nix interpolates builtins.currentSystem.
# shellcheck disable=SC2016
mesa=$(cd "$root" && nix build --no-link --print-out-paths --impure --expr '
  (builtins.getFlake ("git+file://" + toString ./.)).inputs.nixpkgs.legacyPackages.${builtins.currentSystem}.mesa')
# Nix interpolates builtins.currentSystem.
# shellcheck disable=SC2016
exec nix shell --impure --expr '
  let pkgs = (builtins.getFlake "nixpkgs").legacyPackages.${builtins.currentSystem};
  in with pkgs; [ sway-unwrapped grim dbus (python3.withPackages (p: [p.pillow])) ]' \
  -c dbus-run-session -- python3 "$root/tools/benchmark.py" \
  --app-rev "$app_rev" --upstream-rev "$upstream_rev" \
  --app "$app" --upstream "$upstream" --mesa "$mesa" "$@"
