# Text

Text は文字列を字形マスクに変換し、親子変換・可視性・不透明度を反映して Scene に合成する。

- **入力・計算**　Rust は文字列、フォント、サイズ、色、配置、余白を読み取る。RustScene の準備ワーカーでは、埋め込みフォントか Fontconfig のシステムフォントを選び、FreeType で単一行のマスクを作る。[入力型](../../../../crates/scene/src/input/text.rs) · [ラスタライズ](../../../../crates/app/src/render/text_raster.rs)
- **状態管理**　RustScene は文字列・ポイントサイズ・色が固定で、寸法・余白がゼロ、水平・垂直が既定の中央指定の Text を受理する。親子変換、継承可視性、対応する alpha トラックを共通評価器から受け取る。スクリプト付き文字列の更新は [SceneScript](../scene-script/README.md) を使う C++ 経路に残る。[RustScene の準備・更新](../../../../crates/app/src/render/rust_scene.rs)
- **描画**　RustScene がマスクと色を [Image と同じシーン FBO](../image-effects/README.md) に合成する。親付き、Image 上の半透明 Text、alpha の変化と巻き戻しを同期 C++ 描画と画素照合した。原版では 300 DPI とフォント指標を使うため、親スケールに伴う縮小を確認できても字形の絶対寸法とアンカーには差がある。[Rust 描画の比較](../../VALIDATION.md#p4--text-のフォント合成不透明度2026-11-20) · [原版の寸法と配置](../../VALIDATION.md#particletex親付き-text-と依存順2026-11-14)

[残作業](TODO.md) · [性能調査](PERF.md) · [全体計画](../../PLAN.md)
