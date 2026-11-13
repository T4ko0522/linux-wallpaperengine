# Wallpaper Engine との互換性調査

2026-11-14 時点の差分と検証候補。Wallpaper Engine 本体の公開仕様と、現行 Linux 版の Rust／C++ の実装を照合した。公開仕様の各機能について、ローカル本体の Steam build `26168761` での実行結果は未確認。本体バイナリまで確認した範囲は[検証記録](VALIDATION.md#wallpaper-engine-本体の-mdl-読込分岐2026-11-14)に記す。fork 元との比較は既存挙動との差の検出に使い、[受け入れ条件](ACCEPTANCE.md)の閾値を適用する。本体との画素互換は未検証。

## コードで確認した差と未接続の機能

| 項目 | 現行実装と確認事項 |
| --- | --- |
| タイムラインとフレームイベント | 公式仕様には Bézier 補間によるプロパティアニメーションと、タイムライン／パペットの指定フレームで効果や音を起動するイベントがある。現行 Scene の評価経路では汎用タイムライン評価とイベント発火を確認できていない。[公式タイムライン](https://docs.wallpaperengine.io/en/scene/timeline/introduction.html) · [公式イベント仕様](https://docs.wallpaperengine.io/en/scene/timeline/animationevents.html) · [現行のフレーム評価](../../crates/scene/src/evaluation/scene_frame.rs) |
| SceneScript のメディア連携 | 公式仕様ではアルバムアートから抽出した色を取得できる。現行 C++ は色を固定値で返し、メディア情報の通知時に曲情報・再生状態・再生位置・サムネイルの4コールバックをまとめて呼ぶ。曲の切替、シーク、一時停止ごとにイベントの種類、順序、値を確認する。[公式メディアイベント](https://docs.wallpaperengine.io/en/scene/scenescript/reference/event/media.html) · [現行の配信処理](../../src/WallpaperEngine/Scripting/ScriptEngine.cpp) |
| Particle の音声反応 | 現行 C++ はエミッターの音声変調が未実装。vortex は振幅をゼロに固定し、音声モードが有効なら処理を打ち切る。親子の制御点を使う素材では、親からのコピーと座標変換も照合する。[現行 Particle](../../src/WallpaperEngine/Render/Objects/CParticle.cpp) · [公式の制御点仕様](https://docs.wallpaperengine.io/en/scene/particles/component/control_point.html) |
| 光源とボリュームライト | 現行パーサーは `Light` と `VolumeLight` を未対応として扱う。照明、反射、ボリューム効果を使う素材で表示を確認する。[現行パーサー](../../src/WallpaperEngine/Data/Parsers/ObjectParser.cpp) · [公式の照明仕様](https://docs.wallpaperengine.io/en/scene/lighting/introduction.html) · [公式のボリューム照明](https://docs.wallpaperengine.io/en/scene/models/lighting.html) |
| Web のプロパティ・入力・音声 | Web ホストに `applyUserProperties` とポインター処理がある。通常 CLI はプロパティ上書き・マウス・音声処理を有効にした再生を拒否する。公式の初期値と差分通知、一般設定、メディアリスナー、左右の周波数データを検証対象とする。CEF の PCM 再生は Web が出す音の経路で、システム音の周波数データは別の入力経路。[Web ホスト](../../native/web-host/main.cpp) · [CLI](../../crates/app/src/main.rs) · [公式設定イベント](https://docs.wallpaperengine.io/en/web/api/propertylistener.html) · [公式音声可視化](https://docs.wallpaperengine.io/en/web/audio/visualizer.html) · [公式メディア連携](https://docs.wallpaperengine.io/en/web/audio/media.html) |
| Video・複数画面・プレイリスト | 新 CLI の通常再生は Scene／Web の単一出力に限定され、Video とプレイリストは未接続。libmpv アダプターの限定試験は記録済み。旧 Linux 版で動作する動画と複数画面を新経路の回帰確認に使う。[Video の受付判定](../../crates/app/src/render/scene_backend.rs) · [出力とプレイリストの制約](../../crates/app/src/cli.rs) · [検証記録](VALIDATION.md#p2--基盤の実装2026-11-13) |

## 本体との照合が必要な描画・評価

| 項目 | 確認した手掛かりと残件 |
| --- | --- |
| エフェクトの可視性と最終パス | 現行 `CImage` に、可視性が変わったときに最終パスを選び直す処理の TODO がある。シェーダーの combo 依存 `requires` とユーザーテクスチャにも未対応箇所がある。中間エフェクトの可視性を切り替え、描画先、テクスチャ割当、スキニングの順を確認する。[エフェクトパス](../../src/WallpaperEngine/Render/Objects/CImage.cpp) · [シェーダー処理](../../src/WallpaperEngine/Render/Shaders/ShaderUnit.cpp) |
| TEX のスプライトシート | 現行 C++ の `.tex-json` 読込は先頭シーケンスを使う。複数シーケンスの選択、フレーム補間、速度倍率の適用を本体と照合する。[TEX 読込](../../src/WallpaperEngine/Data/Parsers/TextureParser.cpp) · [公式のスプライト設定](https://docs.wallpaperengine.io/en/scene/particles/component/general.html) |
| 親付き Text | 隔離 nested niri の単一出力で、新 App の通常 SceneBackend は期待画素10点中5点が一致した。保存済み旧 CLI 画像を鏡像比較すると8点が一致し、上下反転は原因候補。親の回転・スケール、テキストのアンカー、字形境界の補間を個別に検証する。[P3 の検証記録](VALIDATION.md#p3--入力基盤2026-11-13) · [App の試験コード](../../crates/app/tests/scene_backend.rs) |
| MDL とパペット評価 | 本体の頂点幅は属性マスクから計算され、現行 Rust は MDLV の版から固定幅を選ぶ。本体の主トラックはヘッダーの最終フレーム値＋1とフレーム数を照合する（`0x140263c5c–0x140263c95`）。Rust はトラック間の件数を照合する。追加セクション `MDAT0001`／`MDMP0001`／`MDLE0002` は本体で分岐を確認済みで、用途は未確認。MDLS0002 末尾の基準姿勢候補と骨の判定領域候補を sora で確認した。ループ終端、逆再生、加算レイヤーの基準と適用順は未照合。[本体の読込調査](VALIDATION.md#wallpaper-engine-本体の-mdl-読込分岐2026-11-14) · [sora の末尾配列の調査](VALIDATION.md#sora-の基準姿勢と-mdls0002-末尾配列の利用先) · [Rust の MDL 入力](../../crates/scene/src/input/mdl.rs) · [Rust のパペット評価](../../crates/scene/src/evaluation/puppet.rs) |

## 次の限定検証

1. プロパティ変更から SceneScript、タイムラインイベント、描画・音への反映を小さな fixture で追う。初期値と変更通知、フレーム境界の発火、同一フレームの書き込み順を確認する。
2. Particle では固定した音声入力と親子制御点を使い、発生数、渦の変化、座標変換を確認する。
3. 二段エフェクトの中間パスを非表示にし、出力先と変形後の描画結果を確認する。

本体解析では対象ビルドと命令アドレスを記録する。手計算や実素材で照合した場合は、計算値や素材内オフセットを添える。公開仕様に基づく項目は参照資料を記録する。
