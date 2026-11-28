# TEX と sidecar の再オープン削減

C++ 描画への移行経路では、グリッド解決とアップロード用 TEX の読込が重なっていた。Rust がヘッダーとグリッドの有無を渡し、非空の埋め込み TEXS があれば sidecar の読込を省く。[グリッドの準備](../../../../crates/app/src/render/scene_evaluation.rs)

隔離 niri の fixture では同じ TEX の open が2回から1回、空の sidecar を親と eventspawn の子が共有すると4回から1回になった。非空 TEXS の親子では sidecar 0回・TEX 1回だった。各 fixture で期待画素も確認した。[条件別の記録](../../../rewrite/VALIDATION.md#particletex親付き-text-と依存順2026-11-14)

確認できた効果は I/O 回数の削減。多数の親子を含む作品で、冷・温キャッシュの準備時間とフレーム時間への影響は未計測。
