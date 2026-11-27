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
  # The embedded OpenGL renderer loads CUDA from libmpv itself.
  postFixup =
    (old.postFixup or "")
    + pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
      addDriverRunpath "$out/lib/libmpv.so"
    '';
})
