## 現在取り掛かっていること

着手中の項目は確認できていない。到達点は[実装状況](README.md)を参照。

## 残作業

1. **P4-1**　[Image の変換プロパティ・リンク付きトラック](../timeline/TODO.md)に合わせて最終パスを更新する。キャンバス拡張時も作者サイズ、Effect の座標と合成後のスキニングを保ち、パッチ fixture で画素を照合する。[作者サイズ](../../../../tests/rewrite/fixtures/authored-size) · [Effect と Puppet](../../../../tests/rewrite/fixtures/puppet-effects)
2. **P4-2**　シェーダーの既定 TEX、GLSL の `#require` によるモジュール展開、縮小シーン FBO を必要とする素材から扱う。Effect の有無で最終パスと中間 FBO がどう再配線されるか、combo の `requires` とユーザーテクスチャの優先順位を原版と比較する。整数デフォルトと明示指定の C++ 比較は済んでいる。[combo の記録](../../VALIDATION.md#p4--シェーダーコンボの整数デフォルト2026-11-23) · [テクスチャ指定の記録](../../VALIDATION.md#p4--image-ごとのテクスチャ指定2026-11-23)
3. **P4-2 → P4-5**　縮小 FBO・合成パスを使って生成 Bloom を RustScene で描く。強度・閾値・有効切替と再準備時の挙動を照合する。照明・反射・ボリューム効果は Light／VolumeLight を使う素材から必要範囲を定める。[互換性調査](../../COMPATIBILITY.md) · [旧描画計画](../../../../src/WallpaperEngine/Render/Planning/ScenePlan.cpp)
4. **統合確認**　実 GPU と実作品で Image の依存順、Effect の表示切替、シーン FBO、作者サイズと Puppet 合成を確認し、旧 Scene を使わず再生・撮影できる範囲を記録する。[画素と性能の合否条件](../../ACCEPTANCE.md)
