## 直近の検証

2026-11-29 に Effect 入力の Rust 試験と、Mesa の surfaceless EGL で framebuffer の確保・容量を確認する試験が通過した。[実装状況](README.md)

## 残作業

1. **P4-1**　[Image の変換プロパティ・リンク付きトラック](../timeline/TODO.md)を変更したときの最終パスを、対象素材を扱える描画経路で確認する。キャンバス拡張時も作者サイズ、Effect の座標と合成後のスキニングを保ち、パッチ fixture で画素を照合する。[作者サイズ](../../../tests/rewrite/fixtures/authored-size) · [Effect と Puppet](../../../tests/rewrite/fixtures/puppet-effects)
2. **P4-2**　シェーダーの既定 TEX、GLSL の `#require` によるモジュール展開、縮小シーン FBO を必要とする素材から扱う。Effect の有無で最終パスと中間 FBO がどう再配線されるか、combo の `requires` とユーザーテクスチャの優先順位を原版と比較する。整数デフォルトと明示指定の C++ 比較は済んでいる。[combo の記録](../../rewrite/VALIDATION.md#p4--シェーダーコンボの整数デフォルト2026-11-23) · [テクスチャ指定の記録](../../rewrite/VALIDATION.md#p4--image-ごとのテクスチャ指定2026-11-23)
3. **P4-2 → P4-5**　生成 Bloom は、Rust の定義を受け取る C++ 描画で強度・閾値・有効切替と再準備時の挙動を照合する。全画面パスやコピーが負荷を占めた場合は、C++ で配線を見直す案と RustScene の中間 FBO を再利用する案を比べる。パス別 GPU 時間、FBO 容量、縮小パスの実装・画素試験の費用から描画担当を選ぶ。照明・反射・ボリューム効果は Light／VolumeLight を使う素材から必要範囲を定める。[測定条件](perf/intermediate-passes.md) · [互換性調査](../../rewrite/COMPATIBILITY.md) · [旧描画計画](../../../src/WallpaperEngine/Render/Planning/ScenePlan.cpp)
4. **統合確認**　実 GPU と実作品で Image の依存順、Effect の表示切替、シーン FBO、作者サイズと Puppet 合成を確認し、採用した経路と再生・撮影できる素材の範囲を記録する。[画素と性能の合否条件](../../rewrite/ACCEPTANCE.md)
