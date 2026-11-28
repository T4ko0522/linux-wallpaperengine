# Video 壁紙と Scene 内の動画

通常 CLI は Video プロジェクトのローカルファイルを開き、Rust の準備ワーカーが libmpv を起動する。描画所有スレッドは完成したフレームを専用 FBO に描き、出力側で壁紙と合成する。音声は libmpv が出力し、Rust が個別音量・セッションゲインを設定する。[準備](../../../crates/media/src/preparation.rs) · [描画と音量制御](../../../crates/app/src/render/video_session.rs) · [libmpv の契約](../../../native/mpv/README.md)

通常再生・初回フレーム待ち、破損した切替先からの復帰、上下の色が異なる素材の撮影と Xwayland 表示を限定検証した。報告素材 `3314492008` は 0ms PNG と 900ms JPEG を4Kで保存できた。[通常 CLI 試験](../../rewrite/VALIDATION.md#p2--通常cliの単一出力video接続2026-11-14) · [撮影と低 FPS](../../rewrite/VALIDATION.md#p2--動画の上下方向撮影併用低fps2026-11-16)

Scene 内の動画 TEX は Rust が符号化ストリームと必要なフレーム情報を用意し、既存 C++ 描画側の libmpv が復号・描画する。[動画 TEX の描画](../../../src/WallpaperEngine/Render/CTexture.cpp) · [入力・準備](../scene-input/README.md) · [動画 TEX の検証](../../rewrite/VALIDATION.md#particletex親付き-text-と依存順2026-11-14) · [残作業](TODO.md) · [性能調査](PERF.md) · [全体計画](../../rewrite/PLAN.md)
