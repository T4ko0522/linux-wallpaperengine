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
in
pkgs.linux-wallpaperengine.overrideAttrs (
  old:
  {
    inherit src version;
    patches = (old.patches or [ ]) ++ patches;

    nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.ninja ];
    buildInputs = old.buildInputs ++ [
      pkgs.dbus
      pkgs.freetype
    ];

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
