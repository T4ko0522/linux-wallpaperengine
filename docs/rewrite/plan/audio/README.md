# 音声出力・システム音の解析・メディア情報

Scene の音声は C++ の再生器から managed bridge を通して、Web は CEF の PCM を Rust の有界キュー経由で、実行プロセスのメインスレッドが管理する SDL デバイスへ送る。Video は libmpv の音声出力を使う。切替は共通のセッションゲインで制御し、準備中を無音にする。隔離 Pulse で線形 PCM フェードと失敗時の旧音源への復帰を限定確認した。[Scene の bridge](../../../../crates/app/src/render/scene_audio.rs) · [音声ランタイム](../../../../crates/media/src/audio_runtime.rs) · [実 PCM 試験](../../VALIDATION.md#p2--videoの線形pcmフェード2026-11-17)

音声連動を宣言した Scene の旧描画経路では、共有モニターがシステム音から左右の周波数帯を取得し、Particle やシェーダーに渡す。通常 CLI で無音・解析無効との表示差と切替後の解放を確認した。外部プレーヤーの曲情報・再生状態を送る MPRIS は Rust の通常再生に未接続。[共有モニター](../../../../crates/app/src/render/scene_backend.rs) · [キャプチャ試験](../../../../tests/rewrite/test_scene_audio_capture.py) · [再監査](../../VALIDATION.md#残件の再監査2026-11-15)

[Particle](../particle/README.md) · [SceneScript](../scene-script/README.md) · [Video](../video/README.md) · [Web](../web/README.md) · [残作業](TODO.md) · [性能調査](PERF.md) · [全体計画](../../PLAN.md)
