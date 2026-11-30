{ pkgs, rustApp }:
pkgs.runCommand "rust-app-install-check" { } ''
  ${rustApp}/bin/wallpaperengine-app --help
  test -x ${rustApp}/bin/wallpaperengine-gui
  touch "$out"
''
