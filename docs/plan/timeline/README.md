# タイムライン・親子変換・カメラ

フレーム時刻とプロパティから各オブジェクトの変換・可視性・不透明度、イベント、カメラ姿勢を求め、描画とスクリプトに反映する。

- **入力・計算**　Rust はキー、補間、ループ、親子トラック、シェーダー定数を解釈する。親の変換と可視性を子に合成し、選択 Camera のパスと共通ズームから正射影用の姿勢・倍率を評価する。Bézier と `wraploop` は対象ビルドと実素材の限定条件で照合済み。[タイムライン](../../../crates/scene/src/evaluation/timeline.rs) · [フレーム評価](../../../crates/scene/src/evaluation/scene_frame.rs) · [カメラパス](../../../crates/scene/src/evaluation/camera_path.rs)
- **状態管理**　C++ ホストを使う経路では、スクリプトとプロパティ更新後の状態・トラック時計を Rust に渡す。Rust が区間を横切ったイベントを選び、C++ がコールバックを配送する。巻き戻し、往復端点、同一フレームの画素と PCM は fixture で確認した。[イベント選択器](../../../crates/scene/src/evaluation/timeline_events.rs) · [検証記録](../../rewrite/VALIDATION.md#タイムライン補間とイベント配送2026-11-14)
- **描画**　RustScene は共通評価器で Image と親の位置・回転・拡縮・可視性、Image の alpha、Effect の可視性の単独トラックを描画する。名前・リンク・イベント・停止開始を持つトラックやカメラパス付きの Scene は C++ 描画経路に残る。[RustScene の受付・更新](../../../crates/app/src/render/rust_scene.rs) · [Image と Effect の画素比較](../../rewrite/VALIDATION.md#p4--image-と-effect-のタイムライン2026-11-19)

[Scene 入力](../scene-input/README.md) · [Image・Effect](../image-effects/README.md) · [SceneScript](../scene-script/README.md) · [全体計画](../../rewrite/PLAN.md) · [残作業](TODO.md) · [性能調査](PERF.md)
