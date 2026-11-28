# 音声出力・システム音の解析・メディア情報

Scene の音声は C++ の再生器から managed bridge を通して、Web は CEF の PCM を Rust の有界キュー経由で、実行プロセスのメインスレッドが管理する SDL デバイスへ送る。Video は libmpv の音声出力を使う。切替は共通のセッションゲインで制御し、準備中を無音にする。隔離 Pulse で線形 PCM フェードと失敗時の旧音源への復帰を限定確認した。[Scene の bridge](../../../crates/app/src/render/scene_audio.rs) · [音声ランタイム](../../../crates/media/src/audio_runtime.rs) · [実 PCM 試験](../../rewrite/VALIDATION.md#p2--videoの線形pcmフェード2026-11-17)

音声連動を宣言した Scene の C++ 描画と Web では、共有モニターがシステム音から左右の周波数帯を取得する。本体の共有描画ホストは MPRIS の曲情報・再生状態も採取し、Scene のフレームと Web の通知へ渡す。[共有モニター](../../../crates/app/src/render/scene_backend.rs) · [MPRIS の ABI](../../../include/wallpaperengine/media.h)

[Particle](../particle/README.md) · [SceneScript](../scene-script/README.md) · [Video](../video/README.md) · [Web](../web/README.md) · [残作業](TODO.md) · [性能調査](PERF.md) · [全体計画](../../rewrite/PLAN.md)
