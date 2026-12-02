{ pkgs }:
let
  inherit (pkgs) lib;
in
pkgs.stdenv.mkDerivation {
  pname = "wallpaperengine-scene-native";
  version = "0-unstable";

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../CMakeLists.txt
      ../CMakeModules
      ../LICENSE
      ../include
      ../native/scene-native
      ../crates/scene/src/input/pic.c
      ../crates/scene/src/input/pic.h
      ../src/WallpaperEngine
      ../src/External/glslang-WallpaperEngine
      ../src/External/SPIRV-Cross-WallpaperEngine
      ../src/External/quickjs
      ../src/External/kissfft
      ../src/External/json/include
      ../src/External/MimeTypes
      ../src/External/stb
    ];
  };

  nativeBuildInputs = with pkgs; [
    cmake
    ninja
    pkg-config
  ];
  buildInputs = with pkgs; [
    libglvnd
    glew
    SDL2
    ffmpeg
    mpv-unwrapped
    wayland
    freetype
    fontconfig
    zlib
    lz4
    glm
    gmp
    pulseaudio
    dbus
  ];
  cmakeFlags = [
    "-GNinja"
    (lib.cmakeBool "BUILD_TESTING" false)
    (lib.cmakeBool "ENABLE_GLSLANG_BINARIES" false)
  ];
  buildPhase = ''
    runHook preBuild
    cmake --build . --target scene-native -j2
    runHook postBuild
  '';
  # Installing the subdirectory avoids unrelated vendor install rules.
  installPhase = ''
    runHook preInstall
    cmake --install native/scene-native
    runHook postInstall
  '';

  meta = {
    description = "Native Scene renderer C ABI library";
    license = lib.licenses.gpl3Only;
    platforms = lib.platforms.linux;
  };
}
