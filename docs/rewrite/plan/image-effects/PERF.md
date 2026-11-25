# Image・Effect・Bloom の性能

- **実装済み・効果未計測**　出力寸法と内容が変わらない RustScene では、前回のターゲットを使い Image・Effect の再描画を省ける。[ターゲットの再利用](perf/scene-target-reuse.md)
- **改善候補**　多段 Effect や Bloom で画面全体の中間パスやコピーを減らせれば、GPU 時間と FBO の保持量を抑えられる。[中間パスの削減](perf/intermediate-passes.md)
- **改善候補（直接投入を保留）**　シェーダーの往復変換を省くと初回準備を短縮できる可能性がある。直接 GLSL がコンパイルできない例があり、互換性と時間の両方が判断条件になる。[GLSL の直接投入](perf/direct-glsl.md)
