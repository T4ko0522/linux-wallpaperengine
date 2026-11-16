{ pkgs }:
let
  mpv = pkgs.mpv-unwrapped;
in
assert mpv.version == "0.41.0";
mpv.overrideAttrs (old: {
  pname = "mpv-wallpaperengine";
  patches = (old.patches or [ ]) ++ [
    ../native/mpv/patches/async-gl.patch
    ../native/mpv/patches/gapless-loop.patch
  ];
})
