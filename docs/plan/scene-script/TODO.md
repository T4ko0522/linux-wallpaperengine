## 検証済みの範囲

2026-11-29 の通常 CLI 試験で、非表示 Image を含む作者順の更新、property 通知とタイムラインイベントに続く同一フレームの値反映、Effect のフレーム0イベントと親スクリプトの時計を確認した。試験は headless Sway 内の niri を使った。[通常 CLI](../../../tests/rewrite/test_scene_shader_timeline.py)

ホストは C++ と QuickJS-NG を継続する。実作品では QuickJS の更新呼び出しが SceneScript の約4分の3を占め、Rust 評価への受け渡しを含む評価区間は9.54 ms/秒だった。ホスト移管を必要にする値転送の負荷は、この測定で特定できていない。[JS の計測](perf/visit-scripted-layers.md) · [評価入力の計測](../timeline/perf/frame-evaluation.md#ネイティブ描画用の評価入力)

## 未検証条件

1. 現行ホストの通知・イベント・レイヤー更新の順を記録する。親子トラックの同時刻イベント、再生中のプロパティ変更から音声に反映する時点、Effect スクリプトの順を原版と照合する。[照合済みの順序と未確認条件](../../rewrite/VALIDATION.md#scenescript-のプロパティ通知とタイムライン入力2026-11-14)
2. P4-4 の #732 は Vec2／3／4 のメソッド取得・演算・原因付き例外を CPU-only JS 試験で確認済み。報告作品 `3299228616` は、隔離 headless Sway・Mesa の800×600出力で適用後の2秒から8秒間を観測し、描画の継続と JS エラーがないことを確認した。`3651484075` は未入手。#448 は `play()`、`pause()`、`stop()`、`isPlaying()` と、同一 Sound の順次再生・ループを接続した。タイムラインからの操作と PCM 出力は fixture で確認済み。報告作品で順次再生・曲送り・ループを確認する。実プレーヤーで曲切替・seek・pause 時の通知順と値を比較する。#731 の `getTextureAnimation` は個体ごとの時計と描画を接続済みで、AM/PM のフレーム指定と原版の表示を実素材で照合する。[Issue 台帳](../../rewrite/ISSUES.json) · [互換性調査](../../rewrite/COMPATIBILITY.md)

[実装と検証済みの範囲](README.md)
