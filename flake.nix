{
  description = "Wallpaper Engine backgrounds for Linux";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/ac588ef1c914865dad517b337ea0eb9694a4021c";
    self.submodules = true;
  };

  outputs =
    { nixpkgs, ... }:
    let
      forLinuxSystems = nixpkgs.lib.genAttrs [
        "x86_64-linux"
        "aarch64-linux"
      ];
      workspaceSource = nixpkgs.lib.fileset.toSource {
        root = ./.;
        fileset = nixpkgs.lib.fileset.unions [
          ./CMakeLists.txt
          ./CMakeModules
          ./LICENSE
          ./include
          ./native
          ./tests/abi
          ./tests/rewrite/fixtures
          ./protocols
          ./src
        ];
      };
      perSystem = forLinuxSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          cef = pkgs.cef-binary.override {
            version = "135.0.17";
            gitRevision = "cbc1c5b";
            chromiumVersion = "135.0.7049.52";
            srcHashes = {
              aarch64-linux = "sha256-LK5JvtcmuwCavK7LnWmMF2UDpM5iIZOmsuZS/t9koDs=";
              x86_64-linux = "sha256-JKwZgOYr57GuosM31r1Lx3DczYs35HxtuUs5fxPsTcY=";
            };
          };
          webCef = import ./nix/web-cef.nix { inherit pkgs; };
          mkPackage = import ./nix/package.nix { inherit pkgs cef; };
          fetchBaseline =
            { rev, hash }:
            pkgs.fetchFromGitHub {
              owner = "Almamu";
              repo = "linux-wallpaperengine";
              fetchSubmodules = true;
              inherit rev hash;
            };
          baselineWebShutdownPatch = ./nix/patches/close-baseline-web-before-cef-shutdown.patch;
          qualityTools = with pkgs; [
            actionlint
            cargo
            cargo-deny
            cargo-machete
            clippy
            nixfmt
            rustc
            rustfmt
            zizmor
          ];
          developmentTools =
            qualityTools
            ++ (with pkgs; [
              clang-tools
              ffmpeg
              gdb
              pulseaudio
              rust-analyzer
            ]);
          packages = {
            web-host = import ./nix/web-host-package.nix {
              inherit pkgs;
              cef = webCef;
            };
            scene = import ./nix/scene-package.nix { inherit pkgs; };
            rust-app = import ./nix/rust-package.nix {
              inherit pkgs;
              scene = packages.scene;
              webHost = packages.web-host;
            };
            default = mkPackage {
              src = workspaceSource;
              version = "0-unstable";
            };
            baseline-upstream = mkPackage {
              src = fetchBaseline {
                rev = "a0ddce586e9ff12e9d31ca6b103f6036cc1b68fe";
                hash = "sha256-4m+YUvVCN3VzL4/338qW/o4k0la0IJeAUCefHRkHHJk=";
              };
              version = "0-baseline-a0ddce5-web-shutdown";
              frozen = true;
              patches = [ baselineWebShutdownPatch ];
            };
            baseline-dotfiles = mkPackage {
              src = fetchBaseline {
                rev = "b016d7d1fdcf4e5fd2f9c9fa420a8aaa07fee02d";
                hash = "sha256-ExWAYdSFW5plPuS3/jxTPMXIly6zVb5GojE3e37imZM=";
              };
              version = "0-baseline-b016d7d1-web-shutdown";
              frozen = true;
              patches = [
                ./nix/patches/puppet-warp-skeletal-animation.patch
                ./nix/patches/preserve-authored-image-size.patch
                ./nix/patches/mdls0003-per-bone-metadata.patch
                ./nix/patches/compose-puppet-animation-layers.patch
                ./nix/patches/effects-before-puppet-skin.patch
                baselineWebShutdownPatch
              ];
            };
            tests = mkPackage {
              src = workspaceSource;
              version = "0-unstable";
              testsOnly = true;
            };
          };
        in
        {
          inherit packages;
          checks.dev-environment =
            pkgs.runCommand "development-environment-check"
              {
                nativeBuildInputs = [ pkgs.stdenv.cc ] ++ packages.default.nativeBuildInputs ++ developmentTools;
                buildInputs = packages.default.buildInputs;
                CEF_ROOT = cef;
              }
              ''
                bash ${./tools/check-dev-environment.sh}
                touch "$out"
              '';
          checks.tooling =
            pkgs.runCommand "rewrite-tooling-tests"
              {
                nativeBuildInputs = [
                  pkgs.stdenv.cc
                  pkgs.python3
                  pkgs.cmake
                ];
                src = pkgs.lib.fileset.toSource {
                  root = ./.;
                  fileset = pkgs.lib.fileset.unions [
                    ./tests
                    ./tools/sync_rewrite_issues.py
                    ./tools/rewrite-fixtures.py
                    ./tools/steam_wallpaper_comparison.py
                    ./CMakeModules/ResolveCEF.cmake
                    ./CMakeModules/FindMPV.cmake
                  ];
                };
              }
              ''
                cp -r "$src" source
                chmod -R u+w source
                cd source
                export PYTHONDONTWRITEBYTECODE=1
                python -m unittest discover -s tests/cmake -v
                python -m unittest discover -s tests/rewrite_issues -v
                python -m unittest discover -s tests/rewrite -v
                touch "$out"
              '';

          devShells.default = pkgs.mkShell {
            inputsFrom = [ packages.default ];
            packages = developmentTools;
            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
            CEF_ROOT = cef;
          };
          devShells.quality = pkgs.mkShell {
            packages = qualityTools ++ [ pkgs.pkg-config ];
            buildInputs = packages.rust-app.buildInputs;
            LWE_LEGACY_SCENE_LIB_DIR = "${packages.scene}/lib";
          };
          devShells.comparison = pkgs.mkShellNoCC {
            packages = with pkgs; [
              dbus
              cmake
              ffmpeg
              (lib.getBin imagemagick)
              mesa-demos
              pulseaudio
              python3
              xdotool
              xvfb-run
            ];
            LIBGL_DRIVERS_PATH = "${pkgs.mesa}/lib/dri";
            __EGL_VENDOR_LIBRARY_FILENAMES = "${pkgs.mesa}/share/glvnd/egl_vendor.d/50_mesa.json";
            __GLX_VENDOR_LIBRARY_NAME = "mesa";
            # ASan's dlopen interceptor needs SDL2-compat's SDL3 dependency on the search path.
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [
              pkgs.mesa
              (pkgs.sdl3.override { traySupport = false; })
            ];
          };
        }
      );
    in
    {
      packages = forLinuxSystems (system: perSystem.${system}.packages);
      formatter = forLinuxSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
      checks = forLinuxSystems (system: perSystem.${system}.checks);
      devShells = forLinuxSystems (system: perSystem.${system}.devShells);
    };
}
