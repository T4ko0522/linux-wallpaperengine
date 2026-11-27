{ pkgs }:
let
  cef = pkgs.cef-binary.override {
    version = "158.0.6";
    gitRevision = "23f1736";
    chromiumVersion = "158.0.8127.89";
    srcHashes = {
      aarch64-linux = "sha256-5fgXik+lk1Wg+25zCebnAoNSrEZTzJ63iGqUeUHgQ8E=";
      x86_64-linux = "sha256-wLrHLPC8FeSZQNXll2jGyD9aC4g+euAbAlvzu2lj2wc=";
    };
  };
  runtimePath = pkgs.lib.makeLibraryPath (
    with pkgs;
    [
      stdenv.cc.cc
      glib
      nss
      nspr
      atk
      at-spi2-atk
      libdrm
      expat
      libxkbcommon
      libgbm
      gtk3
      pango
      cairo
      alsa-lib
      dbus
      at-spi2-core
      cups
      libGL
      udev
      systemdLibs
      libxcb
      libx11
      libxcomposite
      libxdamage
      libxext
      libxfixes
      libxrandr
      libxshmfence
    ]
  );
in
cef.overrideAttrs {
  # CEF 158 ships ANGLE inside libcef, without separate EGL/GLES DSOs.
  installPhase = ''
    runHook preInstall
    sed 's/-O0/-O2/' -i cmake/cef_variables.cmake
    patchelf --set-rpath "${runtimePath}" \
      --set-interpreter "${pkgs.stdenv.cc.bintools.dynamicLinker}" Release/chrome-sandbox
    for binary in libcef.so libvk_swiftshader.so libvulkan.so.1; do
      patchelf --set-rpath "${runtimePath}" "Release/$binary"
    done
    cp --recursive . "$out"
    runHook postInstall
  '';
}
