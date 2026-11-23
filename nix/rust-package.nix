{
  pkgs,
  scene,
  webHost,
}:
let
  inherit (pkgs) lib;
  root = ../.;
  mpv = import ./mpv-async.nix { inherit pkgs; };
  manifest = builtins.fromTOML (builtins.readFile ../crates/app/Cargo.toml);
in
pkgs.rustPlatform.buildRustPackage {
  pname = manifest.package.name;
  version = manifest.package.version;

  # Keep every workspace manifest and the local libmpv2 patch available to Cargo,
  # plus embedded Scene inputs and the catalog fixture, without importing build
  # outputs or the unrelated C++ source tree.
  src = lib.cleanSourceWith {
    src = root;
    name = "wallpaperengine-rust-source";
    filter =
      path: type:
      let
        relative = lib.removePrefix (toString root + "/") (toString path);
        parts = lib.splitString "/" relative;
        sceneFixture = "tests/rewrite/fixtures/authored-size";
        textFixture = "tests/rewrite/fixtures/parented-text";
        puppetFixture = "tests/rewrite/fixtures/puppet-effects";
        particleFixture = "tests/abi/fixtures/particle";
        bloomAssets = "src/WallpaperEngine/Assets/resources";
      in
      (
        builtins.elem (builtins.head parts) [
          "Cargo.toml"
          "Cargo.lock"
          "LICENSE"
          "crates"
        ]
        || builtins.elem relative [
          "src"
          "src/External"
          "src/External/stb"
          "src/External/stb/stb_image.h"
          "src/External/stb/stb_image_write.h"
          "src/WallpaperEngine"
          "src/WallpaperEngine/Assets"
          bloomAssets
          "${bloomAssets}/bloom_effect.json"
          "${bloomAssets}/bloom_material.json"
          "${bloomAssets}/bloom_model.json"
          "tests"
          "tests/abi"
          "tests/abi/fixtures"
          particleFixture
          "tests/rewrite"
          "tests/rewrite/fixtures"
          sceneFixture
          textFixture
          puppetFixture
        ]
        || lib.hasPrefix (sceneFixture + "/") relative
        || lib.hasPrefix (textFixture + "/") relative
        || lib.hasPrefix (puppetFixture + "/") relative
        || lib.hasPrefix (particleFixture + "/") relative
      )
      && !(lib.any (
        part:
        builtins.elem part [
          "target"
          ".cache"
          ".git"
        ]
      ) parts)
      && lib.cleanSourceFilter path type;
  };
  cargoLock.lockFile = ../Cargo.lock;

  nativeBuildInputs = [ pkgs.pkg-config ];
  buildInputs = [
    scene
    pkgs.SDL2
    mpv
    pkgs.wayland
    pkgs.libX11
    pkgs.libglvnd
    pkgs.libpng
    pkgs.freetype
  ];
  # Platform loads EGL and GBM dynamically from compile-time trusted paths.
  LWE_EGL_LIBRARY = "${lib.getLib pkgs.libglvnd}/lib/libEGL.so.1";
  LWE_GBM_LIBRARY = "${lib.getLib pkgs.libgbm}/lib/libgbm.so.1";
  LWE_LEGACY_SCENE_LIB_DIR = "${scene}/lib";
  # The app embeds this trusted executable path at compile time, as for EGL.
  LWE_WEB_HOST = "${webHost}/bin/wallpaperengine-web-host";

  # dlopen libraries are not DT_NEEDED entries: keep their resolver paths and
  # store references after the standard RPATH shrinking pass.
  postFixup = ''
    patchelf --add-rpath ${
      lib.makeLibraryPath [
        scene
        pkgs.libX11
        pkgs.libglvnd
      ]
    } \
      "$out/bin/wallpaperengine-app"
  '';

  cargoBuildFlags = [
    "--locked"
    "--package"
    "wallpaperengine-app"
  ];
  cargoTestFlags = [
    "--locked"
    "--package"
    "wallpaperengine-app"
  ];

  meta = {
    description = "Rust Wallpaper Engine CLI and control daemon";
    license = lib.licenses.gpl3Only;
    platforms = lib.platforms.linux;
    mainProgram = "wallpaperengine-app";
  };
}
