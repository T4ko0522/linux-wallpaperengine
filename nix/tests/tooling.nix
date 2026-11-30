{ pkgs }:
pkgs.runCommand "rewrite-tooling-tests"
  {
    nativeBuildInputs = [
      pkgs.stdenv.cc
      pkgs.python3
      pkgs.cmake
    ];
    src = pkgs.lib.fileset.toSource {
      root = ../..;
      fileset = pkgs.lib.fileset.unions [
        ../../tests
        ../../tools/sync_rewrite_issues.py
        ../../CMakeModules/FindMPV.cmake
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
  ''
