# Rust CLI と Scene の回帰試験

`fixtures/` は Rust の Scene 読み込み・描画と C ABI の試験で使う。`manifest.json` は作者指定の画像サイズと親付きテキストの画素検証に使う。

| 素材 | 確認内容 |
| --- | --- |
| `scene` | オブジェクトのないシーンのクリア色 |
| `authored-size` | テクスチャやモデルの寸法と異なる作者指定の画像サイズ |
| `puppet-effects` | 複数クリップの合成、左右反転、非表示レイヤー |
| `parented-text` | 親の回転、非等倍の拡縮、テキストの向きと UV |
| `web` | プロパティの型、初期通知、描画結果 |

合成テクスチャ、Puppet メッシュ、フォントは同梱している。再生成するときは FontTools 4.61.1 を使える環境で実行する。

```sh
python3 tests/rewrite/generate_assets.py
```

Python 試験の読み込みと、描画環境を必要としない検証を実行する。

```sh
python3 -m unittest discover -s tests/rewrite -v
```

Rust CLI を動かす試験は、各ファイルの `WALLPAPERENGINE_*_TEST_BINARY` を指定して有効にする。Wayland や Xwayland、専用の音声サーバーが必要なケースは、各試験の条件も満たす必要がある。`test_daemon_reassignment.py` は headless Sway を起動し、出力の再割当を検証する。ほかの描画試験も隔離したセッションへ接続して実行する。

| 試験 | 対象 |
| --- | --- |
| `test_daemon_capture.py` | Rust CLI の撮影時刻、出力、失敗処理 |
| `test_daemon_playlist.py` | プレイリスト切替と再生制御 |
| `test_daemon_reassignment.py` | 独立出力と span の再割当 |
| `test_daemon_window.py` | ウィンドウの位置・サイズと寿命 |
| `test_scene_*.py` | Scene の読み込み、描画、音声、タイムライン |

Web ホストの JavaScript インターフェースは Node.js で検証できる。

```sh
node tests/rewrite/test_web_api.mjs
```

D-Bus／MPRIS の試験はネイティブの `media-source-test` を使う。セッションバスを使うケースには `dbus-run-session` が必要。

```sh
cmake --build build/dev --target media-source-test
ctest --test-dir build/dev -R '^media-' --output-on-failure
```
