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
  pname = "linux-wallpaperengine";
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
        sceneFixtures = [
          "tests/abi/fixtures/particle"
          "tests/rewrite/fixtures/authored-size"
          "tests/rewrite/fixtures/parented-text"
          "tests/rewrite/fixtures/puppet-effects"
        ];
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
          "tests/rewrite"
          "tests/rewrite/fixtures"
        ]
        || lib.any (fixture: relative == fixture || lib.hasPrefix (fixture + "/") relative) sceneFixtures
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

  nativeBuildInputs = [
    pkgs.pkg-config
    pkgs.makeWrapper
  ];
  buildInputs = [
    scene
    pkgs.SDL2
    mpv
    pkgs.wayland
    pkgs.libX11
    pkgs.libglvnd
    pkgs.libpng
    pkgs.freetype
    pkgs.fontconfig
    pkgs.libxkbcommon
    pkgs.libxcb
  ];
  # Platform loads EGL and GBM dynamically from compile-time trusted paths.
  LWE_EGL_LIBRARY = "${lib.getLib pkgs.libglvnd}/lib/libEGL.so.1";
  LWE_GBM_LIBRARY = "${lib.getLib pkgs.libgbm}/lib/libgbm.so.1";
  LWE_SCENE_NATIVE_LIB_DIR = "${scene}/lib";
  # The app embeds this trusted executable path at compile time, as for EGL.
  LWE_WEB_HOST = "${webHost}/bin/wallpaperengine-web-host";

  postInstall = ''
    mkdir -p "$out/etc/xdg/autostart"
    cat > "$out/etc/xdg/autostart/linux-wallpaperengine.desktop" <<EOF
    [Desktop Entry]
    Type=Application
    Name=Linux Wallpaper Engine
    Exec=$out/bin/wallpaperengine-app --autostart
    EOF
    mkdir -p "$out/share/applications"
    cat > "$out/share/applications/linux-wallpaperengine.desktop" <<EOF
    [Desktop Entry]
    Type=Application
    Name=Linux Wallpaper Engine
    Exec=$out/bin/wallpaperengine-gui
    Categories=Settings;DesktopSettings;
    EOF
  '';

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
    wrapProgram "$out/bin/wallpaperengine-gui" --prefix LD_LIBRARY_PATH : ${
      lib.makeLibraryPath [
        scene
        pkgs.vulkan-loader
      ]
    }
  '';

  cargoBuildFlags = [
    "--locked"
    "--package"
    "wallpaperengine-app"
    "--package"
    "wallpaperengine-gui"
  ];
  cargoTestFlags = [
    "--locked"
    "--package"
    "wallpaperengine-app"
  ];
  preCheck = ''
    HOME="$(mktemp -d "$TMPDIR/test-home.XXXXXXXX")"
    buildTmpDir="$TMPDIR"
    # Tests bind Unix sockets below TMPDIR. Keep their paths within sun_path.
    TMPDIR="$(mktemp -d /tmp/lwe-check.XXXXXXXX)"
    export HOME TMPDIR
  '';
  postCheck = ''
    rm -rf -- "$TMPDIR"
    TMPDIR="$buildTmpDir"
    unset buildTmpDir
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    "$out/bin/wallpaperengine-app" --help
    test -x "$out/bin/wallpaperengine-gui"
    runHook postInstallCheck
  '';

  meta = {
    description = "Wallpaper Engine backgrounds for Linux";
    homepage = "https://github.com/T4ko0522/linux-wallpaperengine";
    license = lib.licenses.gpl3Only;
    platforms = lib.platforms.linux;
    mainProgram = "wallpaperengine-app";
  };
}
