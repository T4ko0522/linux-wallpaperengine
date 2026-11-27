{ pkgs, cef }:
pkgs.stdenv.mkDerivation {
  pname = "wallpaperengine-web-host";
  version = "0-unstable";

  src = pkgs.lib.fileset.toSource {
    root = ../.;
    fileset = pkgs.lib.fileset.unions [
      ../native/web-host
      ../src/External/json/include
    ];
  };

  nativeBuildInputs = [
    pkgs.cmake
    pkgs.ninja
  ];
  buildInputs = [ pkgs.libx11 ];
  cmakeDir = "../native/web-host";
  cmakeFlags = [
    "-GNinja"
    "-DBUILD_TESTING=ON"
    "-DCEF_ROOT=${cef}"
  ];

  buildPhase = ''
    runHook preBuild
    cmake --build . --target wallpaperengine-web-host web-image-pool-test web-dma-paint-test web-environment-test web-session-wake-test -j2
    runHook postBuild
  '';

  doCheck = true;
  checkPhase = ''
    runHook preCheck
    ctest --output-on-failure -R '^web-(image-pool|dma-paint|environment|session-wake)-test$'
    runHook postCheck
  '';

  # CEF re-execs this ELF for both the worker and Chromium subprocesses.
  # ICU and the V8 snapshot must be adjacent to that same executable.
  installPhase = ''
    runHook preInstall
    install -Dm755 wallpaperengine-web-host "$out/bin/wallpaperengine-web-host"
    ln -s "${cef}/Resources/icudtl.dat" "$out/bin/icudtl.dat"
    ln -s "${cef}/Release/v8_context_snapshot.bin" "$out/bin/v8_context_snapshot.bin"
    for resource in chrome_100_percent.pak chrome_200_percent.pak resources.pak locales; do
      ln -s "${cef}/Resources/$resource" "$out/bin/$resource"
    done
    for binary in libcef.so libvk_swiftshader.so libvulkan.so.1 vk_swiftshader_icd.json; do
      ln -s "${cef}/Release/$binary" "$out/bin/$binary"
    done
    runHook postInstall
  '';

  meta = {
    description = "Dedicated CEF host for Wallpaper Engine web sessions";
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
    ];
    mainProgram = "wallpaperengine-web-host";
  };
}
