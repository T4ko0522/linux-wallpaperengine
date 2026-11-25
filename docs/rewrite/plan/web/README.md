# Web 壁紙

Rust の準備処理がプロジェクト内の入口を特定し、セッションごとに専用 CEF ホストを起動する。ホストが描いた画像を共有メモリから受け取り、要求と resize の世代が一致する最新フレームを GPU に転送して合成する。CEF が生成した PCM は別の有界キューで実行プロセスに渡し、セッションゲインを掛ける。[CEF ホスト](../../../../native/web-host/main.cpp) · [起動・画像と PCM の受信](../../../../crates/media/src/web/playback.rs) · [描画への引き渡し](../../../../crates/app/src/render/web_session.rs)

通常 CLI で表示・独立ウィンドウ・撮影・音声付き切替を限定検証した。ホストにはポインターと `applyUserProperties` の処理があるが、通常再生はユーザープロパティ指定とマウス有効設定を受け付けず、画面外撮影以外はシステム音解析を有効にした要求も拒否する。Web 自身の音を再生する機能と、外部音に反応する可視化は別の経路である。[受付条件](../../../../crates/app/src/render/scene_backend.rs) · [プロジェクト分類](../../../../crates/app/src/render/project.rs) · [撮影・切替の結果](../../VALIDATION.md#p2--動画の上下方向撮影併用低fps2026-11-16)

[出力・複数画面](../output/README.md) · [音声・メディア通知](../audio/README.md) · [残作業](TODO.md) · [性能調査](PERF.md) · [全体計画](../../PLAN.md)
