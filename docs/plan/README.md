# 機能別の移行計画

段階間の依存とリリースの節目は[全体計画](../rewrite/PLAN.md)、数値を含む合否条件は[受け入れ条件](../rewrite/ACCEPTANCE.md)にまとめている。Scene の各 TODO では、C++ 描画の継続、Rust での入力・計算、RustScene の直接描画から、何を改善するためにどこまで変更するかを扱う。性能の実測と未検証の仮説は各 PERF で確認できる。[P3・P4 の経路選定](#p3p4-の経路選定)に、現時点で使う範囲をまとめた。

Rust 版の動的 Scene・Video・Web で、再生中に繰り返す処理の改善候補と比較方法は[定常再生負荷の調査計画](steady-state-playback.md)にまとめた。

描画先を減らしたときの容量、停止後にメモリが残る条件、リークの検証結果は [VRAM と再生時メモリの調査](playback-memory.md) を参照。

| コンポーネント | 責務 | 実装状況 | 残作業 | 性能調査 |
| --- | --- | --- | --- | --- |
| CLI・セッション・共有資源 | CLI の要求、共有設定と実行プロセスの寿命を管理し、各再生経路に資源予算を配る。 | [README.md](session/README.md) | [TODO.md](session/TODO.md) | [PERF.md](session/PERF.md) |
| Scene 入力・準備 | 作品とアセットを読み、参照を解決して評価器と描画側へ渡す。 | [README.md](scene-input/README.md) | [TODO.md](scene-input/TODO.md) | [PERF.md](scene-input/PERF.md) |
| タイムライン | 再生時刻からレイヤーの値を求め、リンクしたトラックとイベントの順序を扱う。 | [README.md](timeline/README.md) | [TODO.md](timeline/TODO.md) | [PERF.md](timeline/PERF.md) |
| Image・Effect・Bloom | 画像と生成エフェクトを各パスの入力・出力につなぎ、シーンに合成する。 | [README.md](image-effects/README.md) | [TODO.md](image-effects/TODO.md) | [PERF.md](image-effects/PERF.md) |
| Text | 文字列とフォントから字形を作り、親の変換や不透明度を反映して配置する。 | [README.md](text/README.md) | [TODO.md](text/TODO.md) | [PERF.md](text/PERF.md) |
| Particle | 粒子の発生・寿命・運動を評価し、スプライトを描く。 | [README.md](particle/README.md) | [TODO.md](particle/TODO.md) | [PERF.md](particle/PERF.md) |
| Puppet | MDL の骨・アニメーションから姿勢を求め、画像を変形する。 | [README.md](puppet/README.md) | [TODO.md](puppet/TODO.md) | [PERF.md](puppet/PERF.md) |
| SceneScript | スクリプトへレイヤーやメディアの操作を公開し、更新と通知を評価器につなぐ。 | [README.md](scene-script/README.md) | [TODO.md](scene-script/TODO.md) | [PERF.md](scene-script/PERF.md) |
| 出力・複数画面 | 独立出力・span・ウィンドウの提示、プレイリスト切替、撮影と画面再接続を扱う。 | [README.md](output/README.md) | [TODO.md](output/TODO.md) | [PERF.md](output/PERF.md) |
| 音声 | システム音を取り込んで解析し、セッションの音量と音源間の切替を制御する。 | [README.md](audio/README.md) | [TODO.md](audio/TODO.md) | [PERF.md](audio/PERF.md) |
| Video | libmpv で動画を再生し、映像フレームと音声をセッションの進行に合わせる。 | [README.md](video/README.md) | [TODO.md](video/TODO.md) | [PERF.md](video/PERF.md) |
| Web | 専用 CEF ホストでページを動かし、画像と PCM を実行プロセスへ渡す。 | [README.md](web/README.md) | [TODO.md](web/TODO.md) | [PERF.md](web/PERF.md) |
| GUI・プレビュー | 壁紙の一覧・設定と、本番から独立したプレビューを提供する（P5）。 | [README.md](gui-preview/README.md) | [TODO.md](gui-preview/TODO.md) | [PERF.md](gui-preview/PERF.md) |

原版との未照合条件は[互換性調査](../rewrite/COMPATIBILITY.md)、実施時点の環境と結果は[検証履歴](../rewrite/VALIDATION.md)、報告素材や再開条件は[Issue 台帳](../rewrite/ISSUES.json)で確認できる。

## P3・P4 の経路選定

通常 CLI は Scene 全体について描画経路を選ぶ。音声解析対応を宣言せず、すべての要素が直接描画の受付条件を満たす作品には RustScene を使う。受付範囲外の要素を含む作品には、Rust の入力・評価と C++ 描画を組み合わせる。以下の範囲では、既存の評価器と描画処理を継続して使う。固定 Image＋Text の撮影時間には明確な差を確認できていない。各経路の定常再生性能、製品の受け入れは未検証である。[今回の比較条件と結果](../rewrite/VALIDATION.md#p3p4--scene-経路の選定2026-11-26)・[経路の選択](../../crates/app/src/render/scene_evaluation.rs)・[描画条件](../../crates/app/src/render/rust_scene.rs)

| 機能 | 現時点で使う範囲と理由 | 選定を見直す条件 |
| --- | --- | --- |
| Scene 入力・TEX | Rust で参照を解決し、C++ 描画にも検証済みのデータを渡す。共有アセットの再読込は限定素材で減っており、大容量 TEX も既存の分割転送で扱える。 | 大容量作品で転送コピーのピーク容量・準備時間が切替を制約するときに、対象形式だけ直接アップロードと比較する。[入力・準備](scene-input/TODO.md) |
| Image・Effect・Bloom | 対応する静的 TEX・Material・Effect は既に画素照合した RustScene を使う。生成 Bloom は Rust の定義を C++ で描く。 | 多段パスの GPU 時間と中間 FBO の容量を測り、C++ の配線改善と Rust 側に縮小パスを追加する費用を比べる。[Image・Effect・Bloom](image-effects/TODO.md) |
| Text | 固定文字列・対応フォントの合成には RustScene を使う。動的文字列やサイズ変更は、スクリプト通知と字形更新がつながっている C++ 経路で扱う。 | 時計では分の更新時にマスクを作り直す。次は表示前のマスク生成を遅らせた場合の起動時間と初回表示の負荷を比べる。[Text](text/perf/defer-first-mask.md) |
| タイムライン・SceneScript | Rust の共通評価を使い、単独トラックは対応 Scene で直接描く。リンク・イベント・スクリプトのある作品は C++ の時計・QuickJS-NG ホスト・描画を維持し、同一フレームの更新順を保つ。 | 通知先の走査、JS 実行、Rust への同期を別計測する。同期や参照管理の負担が残れば時計またはホストの変更を試す。[タイムライン](timeline/TODO.md)・[SceneScript](scene-script/TODO.md) |
| Particle | 静止 sprite 1個の対応する一回発生は RustScene。連続発生・子粒子を含む現行経路では主要演算・音声応答・子生成判定を Rust に渡し、乱数列・組立・生成破棄・描画は C++ が担う。 | 固定乱数で表示を揃え、状態割当・評価の受け渡し・描画のどれが重いかで変更範囲を決める。[Particle](particle/TODO.md) |
| Puppet | 対応する固定レイヤー・マーカーなしクリップは RustScene。動的制御では Rust が姿勢を計算し、C++ が時計・イベント配送・描画を担う。 | 速度変更と Effect 後の変形を保ち、頂点計算・転送・描画を別計測する。報告素材の互換性も確認する。[Puppet](puppet/TODO.md) |
| Scene 内動画 | Rust が準備した符号化ストリームを C++ 側の libmpv へ渡す。Video 壁紙との共用のために Scene 内のフレーム受渡しまで追加する利点は未確認。 | 同じ動画で初回表示・転送量・停止後の回収を比べ、共用で削減できる保守作業を見積もる。[Scene 内動画](video/TODO.md) |
