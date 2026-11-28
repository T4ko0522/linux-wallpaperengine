# Puppet

Puppet は Image に付属するメッシュ・骨格・クリップを読み、アニメーションレイヤーを合成して画像を変形する。

- **入力・計算**　Rust が MDL の頂点・重み・骨・クリップを読み、逆バインド、複数レイヤーの blend／additive、IK、スキニング後の頂点を評価する。MDLV0017／0019 は既知属性に対応する。Coffee Break では通常 CLI で髪と顔の分離解消を確認済み。[MDL 入力](../../../crates/scene/src/input/mdl.rs) · [評価器](../../../crates/scene/src/evaluation/puppet.rs) · [CPU 評価試験](../../../crates/scene/tests/evaluation_puppet.rs) · [実素材の比較](../../rewrite/VALIDATION.md#coffee-break-の実素材検証2026-11-15)
- **状態管理**　C++ 描画経路はレイヤーごとのクリップ時刻を保持し、プロパティ通知後の速度とフレーム時間差で進める。マーカーは区間内の MDL 記録順で [SceneScript](../scene-script/README.md) に届き、姿勢評価には同じクリップ時刻を渡す。[速度変更とイベント配送](../../rewrite/VALIDATION.md#p3--パペットの再生速度変更とイベント配送2026-11-19)
- **描画**　RustScene は固定設定のレイヤーとマーカーのないクリップを扱う。レイヤー未指定の既定クリップも評価し、[Image の Material・Effect](../image-effects/README.md) を合成してから最終パスを変形済みメッシュに描く。Effect の有無、複数レイヤー・非表示レイヤー、再生・巻き戻しを限定 fixture で画素照合した。[対応条件](../../../crates/app/src/render/rust_scene.rs) · [メッシュ描画](../../../crates/app/src/render/puppet_draw.rs) · [描画試験](../../rewrite/VALIDATION.md#p4--effect-合成後の-puppet-描画2026-11-20)

[残作業](TODO.md) · [性能調査](PERF.md) · [全体計画](../../rewrite/PLAN.md)
