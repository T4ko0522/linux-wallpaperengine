{ pkgs }:
let
  webCef = import ./nix/web-cef.nix { inherit pkgs; };
  mpv = import ./nix/mpv-async.nix { inherit pkgs; };
  scene = import ./nix/scene-package.nix { inherit pkgs; };
  webHost = import ./nix/web-host-package.nix {
    inherit pkgs;
    cef = webCef;
  };
  rustApp = import ./nix/rust-package.nix {
    inherit
      pkgs
      mpv
      scene
      webHost
      ;
  };
in
{
  inherit webCef;
  packages = {
    inherit mpv scene;
    web-host = webHost;
    rust-app = rustApp;
    default = rustApp;
  };
}
