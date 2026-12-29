# Linux Wallpaper Engine

[English](README.md)

このプロジェクトは [Almamu/linux-wallpaperengine](https://github.com/Almamu/linux-wallpaperengine) のフォークです。

Wallpaper Engine の壁紙を Linux で楽しめるようにし、このフォークの土台を築いてくださった [Almamu](https://github.com/Almamu) さんと貢献者の皆さんに、心から感謝します。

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

## 描画と性能の比較

[Almamu a0ddce5](https://github.com/Almamu/linux-wallpaperengine/commit/a0ddce586e9ff12e9d31ca6b103f6036cc1b68fe) と [本プロジェクト v1.1.11](https://github.com/T4ko0522/linux-wallpaperengine/tree/v1.1.11) の両方に `--scaling fill` を指定して撮影しました。別々に撮影したため、アニメーションのタイミングは異なります。画像をクリックすると原寸で比較できます。

| Scene 壁紙 | Almamu/linux-wallpaperengine | 本プロジェクト |
| --- | --- | --- |
| [庭院中的少女](https://steamcommunity.com/sharedfiles/filedetails/?id=3583954054)<br>白と灰色の矩形に隠れていた庭と人物が見えます。 | [![庭院中的少女 (Almamu)](docs/benchmarks/garden-almamu.png)](docs/benchmarks/garden-almamu.png) | [![庭院中的少女 (T4ko)](docs/benchmarks/garden-t4ko.png)](docs/benchmarks/garden-t4ko.png) |
| [Stargazing Arona](https://steamcommunity.com/sharedfiles/filedetails/?id=2901582518)<br>Almamu でずれている顔のパーツ、髪、輪の位置がそろいます。画面中央付近には白い四角が残ります。 | [![Stargazing Arona (Almamu)](docs/benchmarks/arona-almamu.png)](docs/benchmarks/arona-almamu.png) | [![Stargazing Arona (T4ko)](docs/benchmarks/arona-t4ko.png)](docs/benchmarks/arona-t4ko.png) |
| [星浴](https://steamcommunity.com/sharedfiles/filedetails/?id=2932157836)<br>人物を囲む光の筋が Almamu では黒く、本プロジェクトでは水色に光ります。 | [![星浴 (Almamu)](docs/benchmarks/hoshi-yoku-almamu.png)](docs/benchmarks/hoshi-yoku-almamu.png) | [![星浴 (T4ko)](docs/benchmarks/hoshi-yoku-t4ko.png)](docs/benchmarks/hoshi-yoku-t4ko.png) |
| [若葉睦](https://steamcommunity.com/sharedfiles/filedetails/?id=3558034522)<br>フォーク元では欠けていた目が描画されます。 | [![若葉睦 (Almamu)](docs/benchmarks/mutsumi-almamu.png)](docs/benchmarks/mutsumi-almamu.png) | [![若葉睦 (T4ko)](docs/benchmarks/mutsumi-t4ko.png)](docs/benchmarks/mutsumi-t4ko.png) |
| [Robin – Flower field](https://steamcommunity.com/sharedfiles/filedetails/?id=3417957645)<br>上端と右端の帯がなくなり、画面全体に絵が広がります。 | [![Robin – Flower field (Almamu)](docs/benchmarks/robin-almamu.png)](docs/benchmarks/robin-almamu.png) | [![Robin – Flower field (T4ko)](docs/benchmarks/robin-t4ko.png)](docs/benchmarks/robin-t4ko.png) |

### 性能差が大きかった壁紙

各欄は **Almamu → 本プロジェクト** の順です。性能計測ではスケーリングを **既定値 → `fill`** としたため、設定の違いも結果に含まれます。この条件では、本プロジェクトの FPS はラミアで 24%、The girl under the reed で 18% 高くなりました。4K・60 FPS 動画 2 件では、両版とも上限の 30 FPS 付近を維持し、本プロジェクトの CPU 使用率が 16〜22% 低くなりました。

| 壁紙 | FPS | CPU (%) | RSS (MiB) |
| --- | ---: | ---: | ---: |
| [ラミア](https://steamcommunity.com/sharedfiles/filedetails/?id=3415680813) | 21.9 → 27.0 | 1,594 → 1,623 | 1,060 → 997 |
| [The girl under the reed](https://steamcommunity.com/sharedfiles/filedetails/?id=3671993849) | 23.1 → 27.2 | 1,722 → 1,682 | 977 → 935 |
| [Lonely Cat](https://steamcommunity.com/sharedfiles/filedetails/?id=3299228616) | 1.1 → 3.2 | 2,164 → 2,166 | 3,133 → 832 |
| [アークナイツ](https://steamcommunity.com/sharedfiles/filedetails/?id=3720432458) | 29.6 → 29.6 | 1,070 → 831 | 773 → 514 |
| [Lemon Giri](https://steamcommunity.com/sharedfiles/filedetails/?id=3549235003) | 29.8 → 30.0 | 1,102 → 923 | 751 → 507 |

Lonely Cat では本プロジェクトの RSS が 73% 少ないものの、再生は 3.2 FPS にとどまります。性能表には、別途計測した green グループの 17 件から、本プロジェクトで再生が停滞した 4K・120 FPS 動画を除き、差が大きい例を掲載しました。

[計測データ](docs/benchmarks/green.csv) は Core i7-14700F、headless Sway、Mesa llvmpipe、1280 × 720、ハードウェアデコード無効で取得しました。実行順を入れ替え、毎回 3 秒の準備後に 5 秒間計測した 2 回の平均です。FPS は Wayland へのバッファ送信数から算出し、CPU と RSS は描画プロセス単体を対象としました。CPU 100% は論理コア 1 個分です。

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

VRAM 不足時に描画リソースを解放するには、**Rendering → Suspend on low VRAM** を有効にするか、`playback.low_vram.enabled` を `true` にします。既定の条件では、空きが 2 GiB 未満の状態が5秒続くとデスクトップ壁紙の最終フレームを残して停止し、5 GiB 以上の状態が30秒続くと再開します。再開直後に再び停止した場合は、最大5分間、不足分を加味して復帰条件を引き上げます。この機能は既定で無効で、描画に使う GPU の `GL_NVX_gpu_memory_info` 対応が必要です。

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
| `--suspend-on-low-vram` | VRAM 不足時の自動停止を有効にします。`--suspend-on-low-vram=2048,5,5120,30` のように停止時の空き MiB・秒数、復帰時の空き MiB・秒数を指定できます。 |
| `--silent` | 壁紙の音声をミュートします。 |
| `--status` | 現在の再生状態を表示します。 |

ほかのオプションは `wallpaperengine-app --help` で確認できます。

### 設定と復元

一般設定と再生設定は `$XDG_CONFIG_HOME/linux-wallpaperengine/config.json`（既定は `~/.config/linux-wallpaperengine/config.json`）で管理します。`--daemon --config PATH` で別のファイルも指定できます。

```json
{
  "version": 1,
  "general": { "fade_ms": 200 },
  "playback": { "fps": 60, "audio_enabled": false },
  "outputs": { "DP-2": { "scaling": "fit", "playback": { "fps": 30 } } }
}
```

項目ごとに出力別設定、共通設定、組み込み既定値の順で適用します。複数画面にまたがる表示では、出力名を辞書順に並べた先頭の画面の設定を全体に使います。壁紙選択時の `--fps` などは一時指定が優先され、再起動・再選択時に消えます。ファイルが読み取り専用の場合は設定の保存を拒否し、ファイルで未指定の項目だけ一時指定を受け付けます。

`--check-config PATH` で検証し、編集後は `--reload` で再読み込みします。`--dump-config` で一時指定を除く有効値を確認できます。書き込み可能なら `--set-config '{"playback":{"fps":45}}'` で一部の設定を保存できます。

画面ごとの壁紙と再生状態、GUI の操作状態、作品ごとの編集値は `$XDG_STATE_HOME/linux-wallpaperengine/`（既定は `~/.local/state/linux-wallpaperengine/`）に保存します。同じ作品の編集値は全画面で共有されます。壁紙選択時に `--reset-property NAME` を付けると、指定項目が作者の既定値に戻ります。

## 🛠️ 開発

[開発手順](docs/DEVELOPMENT.md)にビルドとテストの実行方法をまとめています。本プロジェクトのライセンスは [GPL-3.0-only](LICENSE) です。
