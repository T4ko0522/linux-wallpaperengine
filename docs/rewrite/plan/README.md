# 機能別の移行計画

段階間の依存とリリースの節目は[全体計画](../PLAN.md)、数値を含む合否条件は[受け入れ条件](../ACCEPTANCE.md)にまとめている。Scene の各 TODO では、C++ 描画の継続、Rust での入力・計算、RustScene の直接描画から、何を改善するためにどこまで変更するかを扱う。性能の実測と未検証の仮説は各 PERF で確認できる。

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

原版との未照合条件は[互換性調査](../COMPATIBILITY.md)、実施時点の環境と結果は[検証履歴](../VALIDATION.md)、報告素材や再開条件は[Issue 台帳](../ISSUES.json)で確認できる。
