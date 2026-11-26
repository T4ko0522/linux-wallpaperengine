{ pkgs }:
let
  inherit (pkgs) lib;
in
pkgs.stdenv.mkDerivation {
  pname = "wallpaperengine-legacy-scene";
  version = "0-unstable";

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../CMakeLists.txt
      ../CMakeModules
      ../LICENSE
      ../include
      ../native/legacy-scene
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
    (lib.cmakeBool "WALLPAPER_SCENE_ONLY" true)
    (lib.cmakeBool "BUILD_TESTING" false)
    (lib.cmakeBool "ENABLE_GLSLANG_BINARIES" false)
  ];
  buildPhase = ''
    runHook preBuild
    cmake --build . --target legacy-scene -j2
    runHook postBuild
  '';
  # Installing the subdirectory avoids unrelated vendor install rules.
  installPhase = ''
    runHook preInstall
    cmake --install native/legacy-scene
    runHook postInstall
  '';

  meta = {
    description = "Legacy Scene renderer C ABI library";
    license = lib.licenses.gpl3Only;
    platforms = lib.platforms.linux;
  };
}
