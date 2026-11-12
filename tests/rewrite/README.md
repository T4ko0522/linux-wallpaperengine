# 書き換え前後の比較用 fixture

ウィンドウ表示が可能な環境で、リポジトリのルートから実行する。Python 3.11 以上が必要。動画だけ FFmpeg の実行ファイルを明示する。各比較ビルドで同じケースを別の出力先に実行する。

```sh
python3 tools/rewrite-fixtures.py capture scene --binary /path/to/linux-wallpaperengine --output /tmp/rewrite-current/scene
python3 tools/rewrite-fixtures.py capture web --binary /path/to/linux-wallpaperengine --output /tmp/rewrite-current/web
python3 tools/rewrite-fixtures.py capture video --binary /path/to/linux-wallpaperengine --ffmpeg /path/to/ffmpeg --output /tmp/rewrite-current/video
```

| ケース | 画像で確認する内容 |
| --- | --- |
| Scene | オブジェクトのないシーンのクリア色 |
| `authored-size` | 8×4 のテクスチャと 24×16 のモデルを持つ画像を、作者指定の 64×36 で描画する。矩形の内外を左右上下で確認する。 |
| `puppet-effects` | 2つのクリップを各50%で合成し、元の画像領域から右へ32 px 移動する。左右反転後の青緑が移動先にあり、アニメーションレイヤーを非表示にした別のオブジェクトは元の位置にある。 |
| `parented-text` | 親の90度回転を受けた F と、非回転・非等倍の F で、オフセット、正立、回転方向、UVを確認する。 |
| Web | 左の塗りつぶしと右のプロパティ受信状態。青は未受信、赤は `false`、緑は `true`。CLI に `fixturetoggle=1` を渡したときは緑を期待する。青のままならプロパティ未反映として検出する。 |
| 動画 | FFmpeg で生成した青と緑の2秒の映像。全フレームで同じ配色を使う。 |

シーンの合成テクスチャ、Puppet メッシュ、フォントは fixture に同梱している。再生成するときだけ、FontTools 4.61.1 を使える環境で `python3 tests/rewrite/generate_assets.py` を実行する。

```sh
python3 tools/rewrite-fixtures.py capture puppet-effects --binary /path/to/linux-wallpaperengine --output /tmp/rewrite-current/puppet-effects
```

Steam の壁紙は Workshop の壁紙ディレクトリと Wallpaper Engine の共通アセットディレクトリを渡す。アセットの SHA-256 と設定をローカルのレポートに保存する。画像の期待値は利用者が比較する。

```sh
python3 tools/rewrite-fixtures.py capture steam \
  --binary /path/to/linux-wallpaperengine \
  --wallpaper-dir /path/to/steamapps/workshop/content/431960/WORKSHOP_ID \
  --assets-dir /path/to/steamapps/common/wallpaper_engine/assets \
  --output /tmp/rewrite-current/steam
```

Steam のプロパティは `--property KEY=VALUE` を繰り返して指定できる。GPU、ドライバー、表示倍率の確認値は `--gpu`、`--driver`、`--display-scale` で記録する。省略した項目は `null` になる。

描画オプションを追加する場合は `--renderer-arg=VALUE` を繰り返す。渡した引数は `capture.json` の `command` に残る。

撮影の待機フレーム数は `--screenshot-delay-frames N` で上書きできる。実際の値は `capture.json` の `capture_settings` に記録する。

出力ディレクトリには `screenshot.bmp`、`renderer.log`、`capture.json` が入る。ランナーは BMP が書き終わるとプロセスに SIGTERM を送り、終了ステータス、画像寸法、fixture の画素を検証する。失敗した場合も取得済みの画像とログを残す。描画時刻と乱数 seed は旧 CLI から固定できないため、キャプチャに使ったフレーム遅延と実行開始時刻を記録する。時刻や入力に依存する Steam 壁紙は実行ごとの差が出る。

ランナーのテストは次のコマンドで実行する。

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests/rewrite -p test_fixtures.py
```

実行中の X11 比較セッションでは、`WALLPAPERENGINE_WEB_TEST_BINARY` に製品バイナリを指定して `python3 -m unittest discover -s tests/rewrite -p test_web_runtime.py -v` を実行すると、Web 描画・URL・欠落ファイル時の終了を検証できる。`WALLPAPERENGINE_WEB_TEST_PLAYLIST=1` を加えると、1分待って Scene から Web へ切り替えた後の停止も検証する。

Nix の X11 比較環境では、Xvfb、Mesa と専用の音声サーバーを使って同梱 fixture を順番に実行する。Web にだけ `--disable-software-rasterizer` を渡す。この条件は製品の既定設定には適用しない。

```sh
nix develop path:.#comparison -c bash tools/run-rewrite-comparison.sh /path/to/linux-wallpaperengine /tmp/rewrite-comparison
```

CI は製品と比較用2系統でこの処理を実行し、失敗時も画像・ログを artifact に保存する。製品は全 fixture の画素を厳格に判定する。固定2系統は `--baseline` を指定し、既知の差がある `puppet-effects`、`parented-text`、`web` の画素だけを記録する。判定方針は `capture.json` の `result_policy` に残る。どちらも有効なBMP、指定解像度、終了コード0を必須とし、終了待ちが5秒を超えた場合も失敗する。比較用2系統にはCEF終了修正を追加し、`-web-shutdown` の版名で未修正版と区別している。元リビジョンと既存5パッチは維持した。通常Webとポップアップの正常終了、固定Web fixtureの修正前後のBMP一致を確認した。

製品 CI は `--web-runtime-tests` を指定して同じX11セッションでWeb実行テストと動画撮影テストを行う。WebはCEFが受け取るFPS、動画は待機フレーム数と初回描画、出力画素・寸法を検証する。動画だけ実行する場合は `WALLPAPERENGINE_VIDEO_TEST_BINARY` を設定し、`python3 -m unittest discover -s tests/rewrite -p test_video_screenshot.py -v` を実行する。CIでは `WALLPAPERENGINE_WEB_TEST_PLAYLIST=1` を設定し、遅延起動後の停止も検証する。

D-Bus／MPRISの回帰テストは `cmake --build build/dev --target media-source-test` でビルドし、`ctest --test-dir build/dev -R '^media-' --output-on-failure` で実行する。セッションバスを使うケースには `dbus-run-session` が必要。

Xvfb／Mesa で統合版と固定ベースラインの画素を比較した結果を示す。以下の比較用2系統はCEF終了修正を含む。表の数値は期待色と一致したサンプル数。3系統とも正常終了した。

| ケース | 統合版 | `a0ddce5` | 5パッチ適用済み `b016d7d1` |
| --- | --- | --- | --- |
| `authored-size` | 9/9 | 9/9 | 9/9 |
| `puppet-effects` | 6/6 | 1/6 | 3/6 |
| `parented-text` | 10/10 | 4/10 | 7/10 |

現行版のWebは初期プロパティ通知後の緑を含めて期待画素に一致し、終了コード0だった。固定ベースラインの実測色は製品の期待値には採用しない。

Web の初期通知ではプロパティの型とコンボの選択ラベルを保持する。数値コンボの小数を整数へ切り捨てる旧処理は修正したため、宣言値 `2.5` に対応するCLI指定とSceneの条件キーは `2.5` を使う（旧処理の `2` には一致しない）。実行中の動的プロパティ更新や専用ディレクトリAPIは対象外。

通常CLIの1分間隔のプレイリストでも Scene→Web→Scene の画素遷移、次のWebのHTML欠落時の旧Scene維持、SIGTERM後の正常終了とCEF終了を確認した。これは静的fixtureでの結果で、音声付きSceneの停止やWayland・実GPUの保証は含まない。

## 実壁紙の時系列比較

[steam-wallpapers.json](steam-wallpapers.json) に素材ID、プロパティ、解像度、採取間隔、描画引数を固定する。素材やユーザー設定を変更せず、画像はローカル出力先だけに保存する。

```sh
nix develop path:.#comparison -c bash tools/run-steam-wallpaper-comparison.sh \
  --workshop-dir /path/to/steamapps/workshop/content/431960 \
  --assets-dir /path/to/steamapps/common/wallpaper_engine/assets \
  --output /tmp/steam-comparison \
  --renderer current=/path/to/current/linux-wallpaperengine \
  --renderer upstream=/path/to/upstream-web-shutdown/linux-wallpaperengine \
  --renderer dotfiles=/path/to/dotfiles-web-shutdown/linux-wallpaperengine
```

640×384、4Hzで25枚を採取する。専用Xvfb上でPID・タイトル・寸法から対象ウィンドウを特定し、XIDを固定して撮影する。`comparison.json` にバイナリと隣接ライブラリ、アセットのハッシュ、撮影時刻、環境、画素差、動いた区間数、終了状態を保存する。`filmstrip.png` は行が引数のrenderer順、列が先頭・中央・末尾のフレーム。

単色・黒画面、欠測、異常終了を検出し、動的ケースは系列の前半と後半の両方に変化を要求する。RGB差2以下と孤立した画素の変化を除く閾値は撮影の有効性の確認用であり、見た目の一致の許容差ではない。動画の再生位相・乱数・壁紙内部の時刻は固定できないため、同じ番号のフレーム間の差だけで描画回帰とは判定しない。音声とマウス入力は無効で、自動アニメーションが確認範囲となる。

測定と目視確認の結果は次のとおり。終了修正版の全12プロセスは終了コード0だった。初回の300枚の比較で見つかった文字反転を修正し、影響する静的Sceneだけを各系統25枚ずつ再撮影した。

| Workshop ID | 用途 | 確認結果 |
| --- | --- | --- |
| `3452980452` | 静的Sceneの外観 | 文字の上下反転を修正。現行とdotfiles基準は25枚すべてRGB一致。upstreamには文字位置と引用符の差が残る。 |
| `1415834125` | 動的Scene | 3系統とも24/24区間で変化。車・人物・夕景の構図が一致し、雪や雲などの変化を目視確認。位相・乱数による差を含む。 |
| `3165339302` | 動画 | 3系統とも24/24区間で変化。階段と人物の構図、まばたきや髪の変化を確認。再生位相は未制御。 |
| `3650880224` | WebGL | 現行はキャラクターを描画し24/24区間で変化。両基準版は素材が待つ初期プロパティ通知に未対応で25枚すべて黒。外観・動きの一致は比較不能。 |

Webは比較環境だけでANGLE GLを指定し、素材の2K・idle設定を要求する。旧基準版には初期プロパティ通知がないため、同じCLI指定でも適用できない。黒画面を一致扱いせず、この素材を含む比較コマンドは失敗を返す。有効な系列も自動で外観一致とはせず、`review_required` として画像と測定値を確認する。
