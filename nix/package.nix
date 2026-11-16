{ pkgs, cef }:
{
  src,
  version,
  frozen ? false,
  patches ? [ ],
  testsOnly ? false,
}:
let
  inherit (pkgs) lib;
  glfw =
    if frozen then
      pkgs.glfw
    else
      pkgs.glfw.overrideAttrs (old: {
        patches = (old.patches or [ ]) ++ [ ./patches/glfw-wayland-scaling-lifetime.patch ];
      });
in
(pkgs.linux-wallpaperengine.override { inherit glfw; }).overrideAttrs (
  old:
  {
    inherit src version;
    patches = (old.patches or [ ]) ++ patches;

    nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.ninja ];
    buildInputs =
      old.buildInputs
      ++ [
        pkgs.dbus
        pkgs.freetype
      ]
      ++ lib.optional (!frozen) pkgs.fontconfig;

    cmakeFlags = [
      "-DCEF_ROOT=${cef}"
      "-DCMAKE_INSTALL_PREFIX=${placeholder "out"}/share/linux-wallpaperengine"
      (lib.cmakeBool "BUILD_TESTING" testsOnly)
    ];

    # Use the supplied CEF distribution for both pinned revisions.
    postPatch =
      (old.postPatch or "")
      + lib.optionalString frozen ''
        substituteInPlace CMakeLists.txt \
          --replace-fail 'DownloadCEF("''${CEF_PLATFORM}" "''${CEF_VERSION}" "''${CMAKE_CURRENT_BINARY_DIR}/cef")' \
                         'message(STATUS "Using supplied CEF at ''${CEF_ROOT}")' \
          --replace-fail 'file(REMOVE "''${CEF_BINARY_DIR}/libvulkan.so.1")' ""
      '';
  }
  // lib.optionalAttrs testsOnly {
    pname = "linux-wallpaperengine-tests";
    ninjaFlags = [ "tests" ];
    installPhase = ''
      runHook preInstall
      install -Dm755 output/tests "$out/bin/linux-wallpaperengine-tests"
      install -Dm755 lib/liblegacy-scene.so "$out/lib/liblegacy-scene.so"
      runHook postInstall
    '';
    postInstall = null;
    preFixup = ''
      addAutoPatchelfSearchPath "${cef}/Release"
    '';
    meta = old.meta // {
      mainProgram = "linux-wallpaperengine-tests";
    };
  }
)
