# SceneScript

SceneScript は壁紙の JavaScript を実行し、プロパティ変更、タイマー、フレームイベント、音声・メディア入力をレイヤーの状態へ反映する。

- **入力・計算**　Rust はスクリプトの設定値・参照を読み込む。現在のホストは C++ と QuickJS-NG で、モジュールをロードし、初回のプロパティ値と変更されたキーを通知する。Image・Text のプロパティスクリプトの呼出順を原版と限定照合済み。[設定の入力試験](../../../../crates/scene/tests/input_scene_settings.rs) · [ホスト](../../../../src/WallpaperEngine/Scripting/ScriptEngine.cpp) · [原版と通常 CLI の検証](../../VALIDATION.md#scenescript-のプロパティ通知とタイムライン入力2026-11-14)
- **状態管理と描画への反映**　JS 値・モジュール・購読は C++ セッションが所有する。プロパティ通知、[タイムライン](../timeline/README.md)・[Puppet](../puppet/README.md) のイベント、全レイヤーの更新を経て、Rust 評価器が同じフレームの値を読み、既存の描画へ渡す。スクリプト付きの壁紙にはこの C++ 経路を使う。Rust ホスト用に採用した rquickjs の接続は P4 の残作業。[Scene ABI](../../../SCENE_ABI.md) · [Rust 評価器の登録](../../../../crates/app/src/render/scene_evaluation.rs) · [ホストの移行方針](../../../ARCHITECTURE.md)

[残作業](TODO.md) · [性能調査](PERF.md) · [全体計画](../../PLAN.md)
