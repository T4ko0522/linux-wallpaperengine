# Scene 準備の性能

- **効果を確認済み（open 回数）**　共有 Model・Material・Effect と TEX を準備側で解決すると、同じ資産を参照する Scene で描画側の再読込を減らせる。[アセットの再読込](perf/asset-reopens.md)
- **改善候補**　対応形式を RustScene に直接渡せると、大容量 TEX で C++ 向けの転送コピーと同時保持を減らせる可能性がある。[mipmap の所有権移転](perf/mipmap-transfer.md)
- **実装済み・製品での効果未計測**　共有プログラムと CPU・GPU キャッシュは繰り返し使うシェーダーの準備を省く。切替時間と旧壁紙の描画時間への影響をキャッシュ条件別に測る。[シェーダーの非同期準備](perf/shader-preparation.md)
