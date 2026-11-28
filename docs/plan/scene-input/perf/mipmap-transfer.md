# mipmap の所有権移転

大容量 TEX を旧描画へ分割転送する間は、読込・展開領域と転送コピーが共有 CPU 予算を使う。隔離 niri では 768 MiB の予算で 320 MiB の合成 TEX を描画でき、停止後の追跡予算はゼロだった。これは容量・画素・返却の試験で、コピー時間の短縮量は未計測。[大容量 TEX の記録](../../../rewrite/VALIDATION.md#p3--mipmap-合計-256-mib-超の-tex2026-11-19)

RustScene は対応する静的 TEX の mipmap を取り出し、GPU へアップロードする。圧縮・高精度形式の直接アップロードを検討する場合は、C++ 描画への分割転送を基準に、同じ画素形式・mipmap・出力でピーク使用中 CPU 予算、プロセスツリー PSS、コピー量、準備時間を比較する。[直接描画の受付条件](../../../../crates/app/src/render/image_passes.rs) · [引渡しとアップロード](../../../../crates/app/src/render/rust_scene.rs)
