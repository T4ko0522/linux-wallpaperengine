# Linux Wallpaper Engine

[English](README.md)

このプロジェクトは [Almamu/linux-wallpaperengine](https://github.com/Almamu/linux-wallpaperengine) のフォークです。

Wallpaper Engine の Scene・Video・Web 壁紙を Linux で再生します。

## フォーク元との違い

- **内蔵 GUI**。`wallpaperengine-gui` でダウンロード済みの Steam Workshop 壁紙とローカルの壁紙を一覧表示します。デスクトップの再生を続けたまま別の壁紙をプレビューし、画面を選んで適用できます。
- **Rust 製の CLI と再生デーモン**。CLI と GUI は同じ常駐プロセスを操作します。GUI を閉じても壁紙の再生は続き、保存した画面ごとの割り当てはログイン時に復元できます。
- **Scene の描画**。素材の準備と Scene の評価の一部を Rust で行います。対応する Scene は Rust で直接描画し、それ以外はフォーク元の C++ 描画を使います。
- **Nix での配布**。CLI と GUI を一つの flake パッケージにまとめています。

## 📦 動作要件

- このフォークでデスクトップに適用するには layer-shell に対応した Wayland コンポジターが必要です。フォーク元は X11 のデスクトップにも対応しています。[フォーク元の動作要件](https://github.com/Almamu/linux-wallpaperengine/blob/main/README.md#-system-requirements)
- 独立ウィンドウでの再生には Xwayland が必要です。

## ❄️ Nix でインストールする

### バイナリキャッシュ（任意）

```ini
extra-substituters = https://nix.t4ko.pet
extra-trusted-public-keys = nix.t4ko.pet-1:0eRO18L1/5diWYWboKKPTejQGhGCHNITwELiUaX7Kps=
```

該当するビルドがキャッシュにない場合、Nix はソースからビルドします。

### CLI と GUI をインストールする

```sh
nix profile install 'git+https://github.com/T4ko0522/linux-wallpaperengine.git?ref=main#rust-app'
```

GUI は `wallpaperengine-gui` で起動します。CLI のオプションは `wallpaperengine-app --help` で確認できます。

プロファイルに追加せずに GUI を試すには、`nix run` を使います。

```sh
nix run 'git+https://github.com/T4ko0522/linux-wallpaperengine.git?ref=main#gui'
```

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
