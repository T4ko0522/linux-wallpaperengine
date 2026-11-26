# Web 壁紙

Rust の準備処理がプロジェクト内の入口を特定し、セッションごとに専用 CEF ホストを起動する。ホストが描いた画像を共有メモリから受け取り、要求と resize の世代が一致する最新フレームを GPU に転送して合成する。CEF が生成した PCM は別の有界キューで実行プロセスに渡し、セッションゲインを掛ける。[アルバム画像](../../../../crates/media/src/web/artwork.rs) · [CEF ホスト](../../../../native/web-host/main.cpp) · [起動・画像と PCM の受信](../../../../crates/media/src/web/playback.rs) · [描画への引き渡し](../../../../crates/app/src/render/web_session.rs)

通常 CLI で表示・独立ウィンドウ・撮影・音声付き切替を限定検証した。初回のユーザープロパティ全体、CLI の型付き上書きと再生中の差分、`applyGeneralProperties` の FPS 通知を接続した。Web の音声リスナーへ左右各64帯域、メディアリスナーへ MPRIS の曲情報・再生状態・秒単位の時間を渡す。メディアは変更時に通知し、再読込時に最新値を再通知する。通常 Wayland 再生は出力別・span のポインター移動、左・右・中クリック、ドラッグと surface 離脱を渡す。`--disable-mouse` で入力を止められる。アルバム画像は専用ジョブで PNG／JPEG／WebP／GIF を取得・縮小し、PNG data URI と抽出色・文字色を通知する。画像 URL、MPRIS の trackId または曲情報の変更で再生成し、古い結果を破棄する。URL は4096 bytes、符号化画像は4 MiB、入力は2048×2048まで、出力は最大64×64に制限する。CEF 自身の PCM 再生とシステム音解析は個別に有効化できる。[受付条件](../../../../crates/app/src/render/scene_backend.rs) · [プロジェクト分類](../../../../crates/app/src/render/project.rs) · [撮影・切替の結果](../../VALIDATION.md#p2--動画の上下方向撮影併用低fps2026-11-16)

一時停止では CEF のページを凍結して音声をミュートし、タイマーと音声時計を止める。初期プロパティを描画した画像を用意してから凍結する。停止中のプロパティ差分とメディア通知は保持し、再開時に反映する。

[出力・複数画面](../output/README.md) · [音声・メディア通知](../audio/README.md) · [残作業](TODO.md) · [性能調査](PERF.md) · [全体計画](../../PLAN.md)
