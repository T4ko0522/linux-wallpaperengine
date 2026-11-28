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
      perSystem = forLinuxSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          webCef = import ./nix/web-cef.nix { inherit pkgs; };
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
            default = packages.rust-app;
          };
        in
        {
          inherit packages;
          apps.gui = {
            type = "app";
            program = "${packages.default}/bin/wallpaperengine-gui";
            meta.description = "Open the Linux Wallpaper Engine library";
          };
          checks.dev-environment =
            pkgs.runCommand "development-environment-check"
              {
                nativeBuildInputs = [
                  pkgs.stdenv.cc
                  pkgs.glfw
                  pkgs.python3
                ]
                ++ packages.scene.nativeBuildInputs
                ++ packages.web-host.nativeBuildInputs
                ++ packages.rust-app.nativeBuildInputs
                ++ developmentTools;
                buildInputs = packages.scene.buildInputs ++ packages.rust-app.buildInputs ++ [ pkgs.glfw ];
                CEF_ROOT = webCef;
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
            inputsFrom = [
              packages.scene
              packages.web-host
              packages.rust-app
            ];
            packages = developmentTools ++ [
              pkgs.glfw
              pkgs.python3
              pkgs.dbus
            ];
            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
            CEF_ROOT = webCef;
            LWE_SCENE_NATIVE_LIB_DIR = "${packages.scene}/lib";
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [ packages.scene ];
            LWE_EGL_LIBRARY = packages.rust-app.LWE_EGL_LIBRARY;
            LWE_GBM_LIBRARY = packages.rust-app.LWE_GBM_LIBRARY;
            LWE_WEB_HOST = packages.rust-app.LWE_WEB_HOST;
          };
          devShells.quality = pkgs.mkShell {
            packages = qualityTools ++ [ pkgs.pkg-config ];
            buildInputs = packages.rust-app.buildInputs;
            LWE_SCENE_NATIVE_LIB_DIR = "${packages.scene}/lib";
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [ packages.scene ];
            LWE_EGL_LIBRARY = packages.rust-app.LWE_EGL_LIBRARY;
            LWE_GBM_LIBRARY = packages.rust-app.LWE_GBM_LIBRARY;
            LWE_WEB_HOST = packages.rust-app.LWE_WEB_HOST;
          };
          devShells.comparison = pkgs.mkShellNoCC {
            packages = with pkgs; [
              dbus
              cmake
              ffmpeg
              pulseaudio
              python3
              xvfb-run
            ];
            LIBGL_DRIVERS_PATH = "${pkgs.mesa}/lib/dri";
            __EGL_VENDOR_LIBRARY_FILENAMES = "${pkgs.mesa}/share/glvnd/egl_vendor.d/50_mesa.json";
            __GLX_VENDOR_LIBRARY_NAME = "mesa";
            # Keep Mesa and the SDL2 compatibility runtime on the test loader path.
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
      apps = forLinuxSystems (system: perSystem.${system}.apps);
      formatter = forLinuxSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
      checks = forLinuxSystems (system: perSystem.${system}.checks);
      devShells = forLinuxSystems (system: perSystem.${system}.devShells);
    };
}
