{
  pkgs,
  packages,
  developmentTools,
  webCef,
}:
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
    bash ${../../tools/check-dev-environment.sh}
    touch "$out"
  ''
