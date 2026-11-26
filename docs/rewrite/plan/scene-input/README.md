# Scene の入力と準備

Rust の準備ワーカーは、プロジェクトが指定する Scene と参照先をディレクトリ・PKG・共通アセットから読み、描画前に依存関係と入力上限を検査する。[読込元](../../../../crates/scene/src/input/source.rs) · [参照解決](../../../../crates/scene/src/input/resolve.rs) · [入力試験](../../../../crates/scene/tests/input_resolver.rs)

1. **入力・計算**　Project、Scene、Model、Material、Effect と型別の入力を解決する。親子関係と描画依存は別々に検査する。既知の MDL はメッシュとクリップを読み、TEX は形式・寸法・フレーム表・mipmap または動画ストリームを準備する。[オブジェクト順](../../../../crates/scene/src/input/object_order.rs) · [MDL](../../../../crates/scene/src/input/mdl.rs) · [TEX](../../../../crates/scene/src/input/texture_resolve.rs)
2. **状態管理**　Scene ID と世代を割り当て、共有評価器、シェーダー定数のトラック、アセット転送用のデータを準備する。読込・展開・転送コピーに共有 CPU 予算を適用し、中止や上限超過を準備側で扱う。[準備の入口](../../../../crates/app/src/render/scene_evaluation.rs) · [転送契約](../../../../crates/scene/src/evaluation/mesh_packet.rs)
3. **描画への引渡し**　条件を満たす Scene は RustScene に進む。それ以外は Rust の型付きパケット（LWMP）を C++ の描画計画へ渡す。旧経路では対応形式の転送枠外 TEX も分割転送できる（単体の mipmap 合計上限 1 GiB、空き予算にも依存）。この経路で準備できる TEX の範囲は RustScene が直接描ける範囲より広い。[経路の選択](../../../../crates/app/src/render/scene_backend.rs) · [TEX の検証](../../VALIDATION.md#p3--mipmap-合計-256-mib-超の-tex2026-11-19) · [Image・Effect・Bloom](../image-effects/README.md)

実素材の入力差は[互換性調査](../../COMPATIBILITY.md)、評価への引渡しは[タイムライン](../timeline/README.md)、入力の担当と描画経路の選定は[全体計画](../../PLAN.md)と[残作業](TODO.md)、再読込と準備時間は[性能調査](PERF.md)を参照する。
