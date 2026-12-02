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
          inherit (import ./package.nix { inherit pkgs; }) packages webCef;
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
        in
        {
          inherit packages;
          apps.gui = {
            type = "app";
            program = "${packages.default}/bin/wallpaperengine-gui";
            meta.description = "Open the Linux Wallpaper Engine library";
          };
          checks.rust-app-install = import ./nix/tests/rust-app-install.nix {
            inherit pkgs;
            rustApp = packages.rust-app;
          };
          checks.dev-environment = import ./nix/tests/dev-environment.nix {
            inherit
              pkgs
              packages
              developmentTools
              webCef
              ;
          };
          checks.tooling = import ./nix/tests/tooling.nix { inherit pkgs; };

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
            LWE_FFMPEG = packages.rust-app.LWE_FFMPEG;
            LWE_FFPROBE = packages.rust-app.LWE_FFPROBE;
          };
          devShells.quality = pkgs.mkShell {
            packages = qualityTools;
          };
          devShells.ci-native = pkgs.mkShell {
            packages = qualityTools ++ [ pkgs.pkg-config ];
            buildInputs = packages.rust-app.buildInputs;
            LWE_SCENE_NATIVE_LIB_DIR = "${packages.scene}/lib";
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [ packages.scene ];
            LWE_EGL_LIBRARY = packages.rust-app.LWE_EGL_LIBRARY;
            LWE_GBM_LIBRARY = packages.rust-app.LWE_GBM_LIBRARY;
            LWE_WEB_HOST = packages.rust-app.LWE_WEB_HOST;
            LWE_FFMPEG = packages.rust-app.LWE_FFMPEG;
            LWE_FFPROBE = packages.rust-app.LWE_FFPROBE;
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
