# 開発環境とビルド

Nix 2.27 以上で `nix-command` と `flakes` を有効にする。Linux の x86_64 と aarch64 向けの定義を用意している。

リポジトリのルートでサブモジュールを取得し、Rust CLI と GUI をビルドする。

```sh
git submodule update --init --recursive
nix build
```

生成物は `result/bin/wallpaperengine-app` と `result/bin/wallpaperengine-gui`。Nix は Scene の共有ライブラリ、Web ホスト、実行時依存もビルドして接続する。nixpkgs は `flake.lock`、CEF は `nix/web-cef.nix`、libmpv の追加パッチは `nix/mpv-async.nix` に固定する。

開発シェルで環境を確認する。

```sh
nix develop
bash tools/check-dev-environment.sh
```

シェルは Cargo、Rust の開発ツール、C/C++ コンパイラー、CMake、Ninja、pkg-config、Python、FFmpeg を提供する。`RUST_SRC_PATH` は Rust の標準ライブラリソースを指す。`LWE_SCENE_NATIVE_LIB_DIR` と `LD_LIBRARY_PATH` は Nix の Scene ライブラリを、`LWE_WEB_HOST` は Web ホストを指定する。`LWE_EGL_LIBRARY` と `LWE_GBM_LIBRARY` は `crates/platform` がコンパイル時に取り込むローダーのパスを指定する。

Rust の変更は対象パッケージや試験を指定してビルド・検証する。

```sh
cargo build --locked -p wallpaperengine-app
cargo test --locked -p wallpaperengine-scene-ffi --lib --test layout --test native
```

Scene の C++ 実装を変更した場合は、同じ開発シェルで構成して対象をビルドする。ルートの CMake は `scene-native` とその試験を扱い、Web ホストは `native/web-host` に独立した CMake 構成を持つ。

```sh
cmake --preset dev
cmake --build build/dev --target scene-native
export LWE_SCENE_NATIVE_LIB_DIR="$PWD/build/dev/lib"
export LD_LIBRARY_PATH="$LWE_SCENE_NATIVE_LIB_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
cargo test --locked -p wallpaperengine-scene-ffi --lib --test layout --test native
```

`dev` は `build/dev` に Ninja ファイルと `compile_commands.json` を生成する。clangd には `--compile-commands-dir=build/dev` を指定する。clang-tidy は単一ファイルにも実行できる。

```sh
clang-tidy -p build/dev src/WallpaperEngine/Maths.cpp
```

`bash tools/linting.sh` は構成済みの C++ ソースを解析する。別の構成先は第一引数に指定する。Nix ファイルの整形には `nixfmt flake.nix package.nix nix/*.nix nix/tests/*.nix` を使う。

ネイティブ試験も変更したターゲットだけをビルドする。

```sh
cmake --build build/dev --target scene-abi-contract media-source-test
ctest --test-dir build/dev -R '^(scene-abi-contract|media-)' --output-on-failure
python3 -m unittest discover -s tests/cmake -v
```

描画試験は隔離した headless Sway または Xvfb で実行する。Rust CLI の試験と素材は [tests/rewrite の手順](../tests/rewrite/README.md)を参照する。製品全体のビルドは `.github/workflows/rust-native.yml` の remote CI で行う。
