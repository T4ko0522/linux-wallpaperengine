# Linux Wallpaper Engine

[English](README.md)

このプロジェクトは [Almamu/linux-wallpaperengine](https://github.com/Almamu/linux-wallpaperengine) のフォークです。

Wallpaper Engine の Scene・Video・Web 壁紙を Linux で再生します。フォーク元をベースに、壁紙の描画互換性の向上、Rust による再実装、GUI の統合を進めています。

## フォーク元との違い

### 対応する壁紙形式

| 壁紙形式 | フォーク元 | 本プロジェクト |
| --- | --- | --- |
| Scene（2D・3D） | 対応（一部の描画・機能に制限あり） | 対応・描画互換性の改善 |
| Video | 対応 | 対応 |
| Web（HTML / CSS / JavaScript） | 対応（一部の壁紙で大きな描画崩れが発生） | 対応・描画処理の再実装 |
| Application | 非対応 | 非対応 |

ユーザープロパティ、マウス入力、音声スペクトラム、MPRIS によるメディア情報やアルバムアートの連携にも対応しています。

すべての壁紙が Windows 版 Wallpaper Engine と同じように動作することを保証するものではありません。詳細は [互換性情報](docs/rewrite/COMPATIBILITY.md) を参照してください。

### その他の機能

- **内蔵 GUI**。`wallpaperengine-gui` でダウンロード済みの Steam Workshop 壁紙とローカルの壁紙を一覧表示します。デスクトップの再生を続けたまま別の壁紙をプレビューし、画面を選んで適用できます。
- **Rust 製の CLI と再生デーモン**。CLI と GUI は同じ常駐プロセスを操作します。GUI を閉じても壁紙の再生は続き、保存した画面ごとの割り当てはログイン時に復元できます。
- **Nix での配布**。CLI と GUI を一つの flake パッケージにまとめています。

## 📦 動作要件

- このフォークでデスクトップに適用するには layer-shell に対応した Wayland コンポジターが必要です。フォーク元は X11 のデスクトップにも対応しています。[フォーク元の動作要件](https://github.com/Almamu/linux-wallpaperengine/blob/main/README.md#-system-requirements)
- 独立ウィンドウでの再生には Xwayland が必要です。

## ❄️ NixOS へのインストール

### Flake input の追加

`flake.nix` の `inputs` に以下を追加します。

```nix
inputs.linux-wallpaperengine.url = "github:T4ko0522/linux-wallpaperengine";
```

### パッケージの追加

`configuration.nix` などの NixOS モジュールに以下を追加します。

```nix
{ inputs, pkgs, ... }:

{
  environment.systemPackages = [
    inputs.linux-wallpaperengine.packages.${pkgs.stdenv.hostPlatform.system}.rust-app
  ];
}
```

`inputs` は `nixpkgs.lib.nixosSystem` の `specialArgs` を通じてモジュールに渡してください。

```nix
specialArgs = { inherit inputs; };
```

### バイナリキャッシュ（任意）

ソースからのビルドを省略するには、以下の設定を追加します。

```nix
{
  nix.settings = {
    extra-substituters = [
      "https://nix.t4ko.pet"
    ];

    extra-trusted-public-keys = [
      "nix.t4ko.pet-1:0eRO18L1/5diWYWboKKPTejQGhGCHNITwELiUaX7Kps="
    ];
  };
}
```

GUI は `wallpaperengine-gui` で起動します。CLI のオプションは `wallpaperengine-app --help` で確認できます。

## 🚀 はじめに

### 壁紙を用意する

Steam Workshop から壁紙をダウンロードするか、`project.json` を含むローカルの壁紙フォルダーを用意します。一部の Scene 壁紙は、Steam 版 Wallpaper Engine のインストール先にある `assets` も必要です。

### GUI

1. `wallpaperengine-gui` を起動し、一覧から壁紙を選びます。ローカルの壁紙は **Open folder** から選びます。
2. プレビューを確認し、適用先の画面を選んで **Apply wallpaper** を押します。

ログイン時に壁紙を復元するには、GUI で **Start at login** を有効にします。デスクトップがパッケージの XDG 自動起動エントリを読み込まない場合は、セッションの設定で `wallpaperengine-app --autostart` をログイン時に実行してください。

使用中の GPU メモリに上限を設けるには、設定の **Rendering** で **Limit GPU memory** を有効にし、MiB 単位で指定します。既定では上限は無効です。

## CLI の使い方

### 使用例

ダウンロード済みの Workshop 壁紙を1画面に適用します。`DP-1` と `1234567890` は実際の画面名と Workshop ID に置き換えてください。

```sh
wallpaperengine-app --screen-root DP-1 --bg 1234567890
```

ローカルの壁紙を2画面にまたがって表示します。

```sh
wallpaperengine-app --screen-span DP-1,HDMI-A-1 --bg /path/to/wallpaper
```

### 主なオプション

| オプション | 説明 |
| --- | --- |
| `--screen-root OUTPUT` | 指定した1画面で壁紙を再生します。 |
| `--screen-span OUTPUT,OUTPUT,...` | 1枚の壁紙を複数画面にまたがって表示します。 |
| `--bg ID_OR_PATH` | ダウンロード済みの Workshop ID またはローカルの壁紙フォルダーを指定します。 |
| `--window XxYxWIDTHxHEIGHT` | Xwayland の独立ウィンドウで再生します。 |
| `--fps FPS` | フレームレートの上限を1〜60 FPSで指定します。既定値は30です。 |
| `--silent` | 壁紙の音声をミュートします。 |
| `--status` | 現在の再生状態を表示します。 |

ほかのオプションは `wallpaperengine-app --help` で確認できます。

## 🛠️ 開発

[開発手順](docs/DEVELOPMENT.md)にビルドとテストの実行方法をまとめています。本プロジェクトのライセンスは [GPL-3.0-only](LICENSE) です。
