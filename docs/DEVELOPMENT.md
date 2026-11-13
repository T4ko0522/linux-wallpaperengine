# Nix 開発環境

Nix 2.27 以上で `nix-command` と `flakes` を有効にする。Linux の x86_64 と aarch64 向けの定義を用意している。実行検証は x86_64 で行う。

リポジトリのルートでサブモジュールを取得し、開発シェルに入る。

```sh
git submodule update --init --recursive
nix develop path:.
```

`path:.` は未追跡の Nix ファイルを含む作業ツリーでも利用できる。初回は固定された依存を取得する。nixpkgs のリビジョンは `flake.nix` と `flake.lock` に、CEF のバージョンとハッシュは `flake.nix` に固定する。

シェルには C/C++ コンパイラー、CMake、Ninja、pkg-config、Python、FFmpeg、clang-format／clang-tidy／clangd、GDB、Cargo、rustc、Clippy、rustfmt、rust-analyzer、nixfmt が入る。Rust の標準ライブラリソースは `RUST_SRC_PATH` で参照できる。

開発シェル内で環境チェックと構成を実行する。

```sh
bash tools/check-dev-environment.sh
cmake --preset dev
```

環境チェックはネイティブ依存を使った小さな C++20 プログラムと Rust 2024 プログラムをコンパイル・リンクして実行する。CMake はシェルが指定する `CEF_ROOT` を使用し、`build/dev` に Ninja ファイルと `compile_commands.json` を生成する。KissFFT 自身のテストとツールは preset で無効にしている。

変更したターゲットだけをビルドするときは、同じシェル内で対象を明示する。

```sh
cmake --build build/dev --target <target>
```

Cargo で Wayland／Xwayland の描画を伴う CLI や試験をビルドするときは、先に `LWE_EGL_LIBRARY` を設定する。Nix の `rust-app` パッケージはこの変数に固定 nixpkgs の libglvnd が提供する `libEGL.so.1` を指定する。開発シェルから Cargo を直接使う場合は、ルートの `flake.lock` から同じ nixpkgs を参照してパスを求める。これで作業ツリー全体を Nix の入力にせずに済む。

```sh
lwe_egl_library=$(nix eval --raw --impure --expr '
  let
    lock = builtins.fromJSON (builtins.readFile ./flake.lock);
    source = lock.nodes.${lock.nodes.root.inputs.nixpkgs}.locked;
    nixpkgs = builtins.getFlake "github:${source.owner}/${source.repo}/${source.rev}";
    pkgs = nixpkgs.legacyPackages.${builtins.currentSystem};
  in "${pkgs.lib.getLib pkgs.libglvnd}/lib/libEGL.so.1"
') &&
  test -r "$lwe_egl_library" &&
  export LWE_EGL_LIBRARY="$lwe_egl_library"
```

評価で得たパスは、ローダーが現在の Nix store にあり読み取れる場合に使う。`crates/platform` はこの値をコンパイル時に取り込む。未設定でビルドしたバイナリで描画するには、設定後に対象の Cargo ターゲットを再ビルドする。実行時の export だけでは描画を初期化できない。

clangd の起動時には `--compile-commands-dir=build/dev` を指定する。clang-tidy は単一ファイルにも実行できる。

```sh
clang-tidy -p build/dev src/WallpaperEngine/Maths.cpp
```

`bash tools/linting.sh` は全プロジェクトソースを解析する。別の構成先を使う場合は第一引数に指定する。Nix ファイルは 開発シェル内の `nixfmt flake.nix nix/package.nix` で整形する。

開発環境だけを Nix のサンドボックスで検証する。

```sh
nix build path:.#checks.x86_64-linux.dev-environment --no-link
```

CEF の選択処理だけを検証する。

```sh
nix develop path:. -c python3 -m unittest discover -s tests/cmake -v
```

製品全体と C++ テストのビルドは `.github/workflows/rewrite.yml` の remote CI で行う。開発環境のチェックはツールとリンクの検証であり、実 GPU 上での描画や音声・Web 壁紙の動作確認は別途必要になる。
