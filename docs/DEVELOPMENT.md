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
