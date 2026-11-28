# Image・Effect・Bloom

Image は作者指定のサイズと配置で画像を描き、Material と Effect のパスを順に合成する。Bloom はシーン全体の明部を処理するために生成される Image と Effect を使う。

- **入力・計算**　Rust はモデル・パス・定数・テクスチャ指定を解決し、Image ごとの通常／ユーザーテクスチャと整数 combo の既定値を扱う。Bloom の生成 Image、サイズ・位置、強度・閾値のパス定数と参照先も Rust が構築し、LWMP v23 で C++ に渡す。元の Scene・Material を外して6件の描画バリアントを従来計画と比較する試験がある。[参照解決](../../../crates/scene/src/input/resolve.rs) · [パス計画](../../../crates/scene/src/image_plan.rs) · [Bloom の計画試験](../../../crates/scene/tests/evaluation_mesh_packet.rs)
- **状態管理**　RustScene は表示プロパティ、単独トラック、親からの変換と可視性を評価し、有効な Effect に合わせて入力と描画先を選ぶ。Image の最終配置と Effect 内の座標を分け、Puppet の変形は Effect 合成後に適用する。[フレーム評価](../timeline/README.md) · [Puppet](../puppet/README.md) · [描画とプロパティ更新](../../../crates/app/src/render/rust_scene.rs)
- **描画**　RustScene は対応する静的 TEX（内部形式 `Argb8888`、1画像・1 mipmap）をアップロードする。複数 Image の基底 Material と可視 Effect を交互の中間 FBO・名前付き FBO に描き、`copy` や `bind` で結ぶ。シーン全体の FBO は前段の Image を含めて読み書きできる。`_rt_MipMappedFrameBuffer` は全画面 FBO の別名として扱う。Bloom 有効時またはプロパティ連動時は C++ 描画経路を使い、起動時の切替を限定検証済み。再生中の Bloom 切替には再準備が必要になる。[パス配線・TEX の受付条件](../../../crates/app/src/render/image_passes.rs) · [Bloom の検証](../../rewrite/VALIDATION.md#再生中のプロパティ変更と単一タイムラインのイベント2026-11-14)

統合後の照合はヘッドレス Sway・llvmpipe で実施し、RTX 4070 でも Image＋Text、Image＋Particle、Effect のシーン FBO 出力、Puppet を限定 fixture で再確認した。[実 GPU の照合範囲](../../rewrite/VALIDATION.md#p3p4--scene-経路の選定2026-11-26)・[統合試験](../../rewrite/VALIDATION.md#p4--描画実装の統合2026-11-25) · [全体計画](../../rewrite/PLAN.md) · [残作業](TODO.md) · [性能調査](PERF.md)
