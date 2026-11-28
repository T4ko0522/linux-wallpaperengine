# Particle

Particle は定義に従って粒子を発生させ、寿命・運動・子の生成を更新し、シーンの描画順に合成する。

- **入力・計算**　Rust が親子の定義・Material・TEX グリッドを解決し、通常 CLI の評価器で発生位置、初期値の範囲補間、寿命・運動・力、[音声入力](../audio/README.md)への応答、動的な子の生成判定を計算する。Sequence のスプライトフレーム位置も Rust で計算し、Random frame の出生時の抽選は C++ が担う。箱・円盤・球の発生位置と球の外向き初速も対象。[再生位置の受け渡し](../../SCENE_ABI.md) · [入力](../../../crates/scene/src/input/particle_definition.rs) · [初期化の評価とテスト](../../../crates/scene/tests/evaluation_particle_spawn.rs) · [更新の評価](../../../crates/scene/src/evaluation/particle.rs)
- **状態管理**　C++ 描画経路では乱数列、初期化子の適用順・制御点・シーケンス番号、粒子と子インスタンスの生成・破棄を C++ が持ち、単位乱数と範囲を Rust 評価器へ渡す。静的な子、発生・追従・死亡で生成する子、左右の音声反応は限定 fixture で確認済み。[CParticle](../../../src/WallpaperEngine/Render/Objects/CParticle.cpp) · [評価 ABI 試験](../../../tests/abi/scene_particle_evaluation.cpp) · [通常 CLI と原版の比較](../../rewrite/VALIDATION.md#particletex親付き-text-と依存順2026-11-14)
- **描画**　RustScene が直接扱うのは、インライン定義、単一 Material パス、テクスチャを参照しないシェーダー、距離ゼロの `boxrandom` による静止 sprite 1個の一回発生。専用時計が発生・寿命を管理する。発生前後と消滅の画素、Image との混在を確認済み。[採用条件と時計](../../../crates/app/src/render/particle_layer.rs) · [4フレームの照合](../../rewrite/VALIDATION.md#p4--基本-particle-の描画2026-11-23) · [統合後の描画試験](../../rewrite/VALIDATION.md#p4--描画実装の統合2026-11-25)

[残作業](TODO.md) · [性能調査](PERF.md) · [全体計画](../../rewrite/PLAN.md)
