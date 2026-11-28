# 変化のないシーンターゲットの再利用

RustSceneSlot は `advance` の変更通知または property 更新で dirty になり、同じ寸法のターゲットは dirty のときだけ再描画する。resize 時には新しいターゲットへ描く。静的 Image と Effect を毎回描き直す処理を省ける。[ターゲットの更新](../../../../crates/app/src/render/scene.rs)

統合試験は画素の比較で、静的 Scene の実 GPU フレーム時間や電力への効果は未計測。静止・アニメーション・切替中で、Scene 描画回数、合成・present を除く GPU パス別時間、出力間隔を分けて測る。[統合試験](../../../rewrite/VALIDATION.md#p4--描画実装の統合2026-11-25) · [合否条件](../../../rewrite/ACCEPTANCE.md)
