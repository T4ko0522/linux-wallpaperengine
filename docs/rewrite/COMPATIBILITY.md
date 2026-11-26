# Wallpaper Engine との互換性調査

通常 Rust CLI のコードと保存済みの検証結果に基づく差分と残件。機能別の実装状況は[移行計画の一覧](plan/README.md)を参照する。原版の実行・命令・実素材との限定比較は実施済みで、各結果の範囲は[検証記録](VALIDATION.md)に記す。報告症状の解消と、作品全体の画素互換・段階全体の受け入れは分ける。採用Issueごとの現在判定は[Issue 台帳](ISSUES.json)を参照する。

## コードで確認した差と未接続の機能

| 項目 | 現行実装と確認事項 |
| --- | --- |
| タイムラインとフレームイベント | Rust の位置・拡大率・回転・可視性・alpha・シェーダー定数と、リンクしたトラックの評価は通常 CLI に接続済み。実素材由来の Bézier と `wraploop`、イベントを追記した MDL の引数・周回順は原版と限定照合済み。作者自身が非空イベントを設定した MDL、親子トラックの同時刻イベント順、再生中のプロパティ変更から音声反映までの原版比較は残る。[タイムラインの検証](VALIDATION.md#タイムライン補間とイベント配送2026-11-14) |
| SceneScript のメディア連携 | 公式仕様ではアルバムアートから抽出した色を取得できる。現行 C++ は色を固定値で返し、メディア情報の通知時に曲情報・再生状態・再生位置・サムネイルの4コールバックをまとめて呼ぶ。曲の切替、シーク、一時停止ごとにイベントの種類、順序、値を確認する。[公式メディアイベント](https://docs.wallpaperengine.io/en/scene/scenescript/reference/event/media.html) · [現行の配信処理](../../src/WallpaperEngine/Scripting/ScriptEngine.cpp) |
| Scene・Particle の音声反応 | 通常 CLI のシステム音キャプチャ、無音・解析無効の対照、切替後の解放は確認済み。Particle の発生・寿命・運動・曲線・力・動的な子の生成判定は Rust 評価器へ接続し、左右・平均チャンネルの反応も確認した。本体の FFT 帯域分割・ノイズ・時間刻みと、活動終了した子は原版で別配列に保持され、現行 C++ は破棄する。再利用時の初期化と表示差は未照合。#659 の低遅延・長時間 backlog は未解消。[Particle・音声の検証](VALIDATION.md#particletex親付き-text-と依存順2026-11-14) |
| #731 の時計グループ | `Simple_Audio_Bars` のチャンネルマスクを変換時に数値化した。未加工の元作品 `3299228616` で、英語・ベトナム語・ロシア語の時計が選択位置だけに表示されることを確認した。原版では表示位置の切替と色分けした3言語の AM/PM 表示を確認した。Linux の色分け試験では時刻数字が見え、同じ AM/PM 表示は確認できなかった。時計全体の照合と `getTextureAnimation` の対応は残る。[検証記録](VALIDATION.md#画面外撮影物理切断互換性の検証2026-11-16) |
| 光源とボリュームライト | 現行パーサーは `Light` と `VolumeLight` を未対応として扱う。照明、反射、ボリューム効果を使う素材で表示を確認する。[現行パーサー](../../src/WallpaperEngine/Data/Parsers/ObjectParser.cpp) · [公式の照明仕様](https://docs.wallpaperengine.io/en/scene/lighting/introduction.html) · [公式のボリューム照明](https://docs.wallpaperengine.io/en/scene/models/lighting.html) |
| Web のプロパティ・入力・音声 | Web ホストに `applyUserProperties` とポインター処理がある。通常 CLI はプロパティ上書きとマウス有効設定を拒否する。システム音解析を有効にした Web の準備も画面外撮影を除き拒否する。[受付条件](../../crates/app/src/render/scene_backend.rs)公式の初期値と差分通知、一般設定、メディアリスナー、左右の周波数データを検証対象とする。CEF の PCM 再生は Web が出す音の経路で、システム音の周波数データは別の入力経路。[Web ホスト](../../native/web-host/main.cpp) · [プロジェクト準備](../../crates/app/src/render/project.rs) · [公式設定イベント](https://docs.wallpaperengine.io/en/web/api/propertylistener.html) · [公式音声可視化](https://docs.wallpaperengine.io/en/web/audio/visualizer.html) · [公式メディア連携](https://docs.wallpaperengine.io/en/web/audio/media.html) |
| Video・複数画面・プレイリスト | 新 CLI は Scene／Video／Web の3画面独立再生と span 再生を実機 niri で限定検証済み。画面別timerプレイリストは単一出力で秒・分の実切替、独立ウィンドウでも秒指定の周回・失敗回復・closeを確認し、次項目の先行準備と4秒期限を限定再測定した。非表示のswap待ち中も時計・音声を更新し、表示/回収はfenceを待つ。Webページ内の時計は準備中も進み、Videoは個別音量の名目カーブを維持した線形PCM gainをprivate float Pulseで限定確認した。Pulse要求キュー20msで音源間の遅れを低減した。修正前の長時間試験では Web の短無音と Video ループ境界の無音を検出した。[修正後の録音](VALIDATION.md#p2--音切れ対策後の録音)でも正式 AV と他の音声出力は未判定。稼働中の独立・span 間の切替、プレイリストの3画面・実音声・正式時刻の受け入れは残る。[Video の受付判定](../../crates/app/src/render/scene_backend.rs) · [出力とプレイリストの制約](../../crates/app/src/cli.rs) · [検証記録](VALIDATION.md#p2--av再測定と20msキューの通常高負荷10分試験2026-11-17) |
| Video の上下方向・低FPS | Video のテクスチャ原点を修正し、上下が異なる動画の撮影と Xwayland 表示で期待色を確認した。通常 CLI は1〜60 FPSを受理する。実 GPU の描画頻度・負荷は未判定。RustScene では同時刻の再評価と変化のないターゲットの再描画を省く。[描画結果の再利用](plan/image-effects/perf/scene-target-reuse.md)[検証記録](VALIDATION.md#p2--動画の上下方向撮影併用低fps2026-11-16) |

## 本体との照合が必要な描画・評価

| 項目 | 確認した手掛かりと残件 |
| --- | --- |
| エフェクトの可視性と最終パス | 通常CLIで二段エフェクトを個別に切り替え、FBO の再配線後にパペットの変形結果が描画されることを確認した。本体の描画順、combo 依存 `requires` とユーザーテクスチャの割当の照合が残る。[エフェクトパス](../../src/WallpaperEngine/Render/Objects/CImage.cpp) · [シェーダー処理](../../src/WallpaperEngine/Render/Shaders/ShaderUnit.cpp) |
| TEX のスプライトシート | 親子 Particle は非空の埋め込み TEXS を優先し、sidecar を開かない。埋め込み表がない場合は sidecar を使う。Image・Particle の検証済みフレーム表と動画ストリームも Rust から渡す。旧描画の Image パスでも、束縛 TEX のフレーム選択を Rust 評価器へ渡す。[TEX 評価の試験](../../crates/scene/tests/evaluation_texture.rs)原版 build `26168761` で `once` の周回と Random frame の位相保持を照合した。作者による複数シーケンスの選択形式は未確認。[TEX の検証](VALIDATION.md#particletex親付き-text-と依存順2026-11-14) |
| 親付き Text | 親の回転・非一様スケールと字形境界は検証済み。親 scale 0.5 でも縮まない症状は、逆数補正の削除後に字形が16 pxから8 pxへ縮むことを確認した。原版でも67 pxから34 pxへ縮むが、300 DPIと中央アンカーによる絶対寸法・配置の差が残る。スクリプトによる動的縮小は未検証。[Text の比較](VALIDATION.md#particletex親付き-text-と依存順2026-11-14) |
| MDL とパペット評価 | MDLV0017／0019 の既知属性マスク、MDLS0002／MDLA0005、逆 bind と加算の参照姿勢は実装・限定照合済み。Coffee Break の0019未対応と髪・顔の分離は既存変更で解消確認済み。#626 の別素材と #669 の骨付き0017素材は未検証。追加 MDL セクションの影響、特殊な子骨・共有IK・複数レイヤーの原版比較は残る。旧 C++ 同期パーサーは0019未対応のまま。[Coffee Break](VALIDATION.md#coffee-break-の実素材検証2026-11-15) · [sora の参照姿勢](VALIDATION.md#sora-の基準姿勢と-mdls0002-末尾配列の利用先) |

## 次の限定検証

`authored-size` と `puppet-effects` 由来の静的な複数パス・Effect は C++ 版と全画素一致を確認済み。追加の TEX 形式や大容量素材は、対象機能で使う描画経路に実素材を通し、色・アルファ・mipmap の選択を確認する。[移行の実施順序](PLAN.md#6-残タスクの実施順序)

1. #626 の別素材・#669 の骨付き0017を検証し、Vec メソッドと音声の順次再生・停止APIに残る不具合を再現する。
2. Particle の未照合の帯域処理・ノイズ・子の再利用境界と、作者指定の複数 TEX シーケンスを確認する。
3. 既に通常 CLI で確認した二段エフェクトやタイムラインは、未実装扱いに戻さず、原版との比較が必要な条件に絞って検証する。

本体解析では対象ビルドと命令アドレスを記録する。手計算や実素材で照合した場合は、計算値や素材内オフセットを添える。公開仕様に基づく項目は参照資料を記録する。
