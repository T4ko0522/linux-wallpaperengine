# GUI・プレビュー

`wallpaperengine-gui` は Steam Workshop とローカルの壁紙を一覧に表示する。プロパティの編集結果は独立プレビューで確認でき、「Apply wallpaper」で選択中の出力へ適用する。適用と停止には CLI と共通のプロトコルを使う。[GUI](../../../../crates/gui/src/main.rs)・[操作契約](../../../../crates/protocol/src/types.rs)

持続接続から独立したオフスクリーンプレビューを作成できる。開始時に渡したプロパティと再生設定を本番から独立して使い、音声指定を省略するとミュートになる。接続の切断、明示終了、準備失敗でそのプレビューを回収する。使い切りの CLI クライアントはプレビュー操作を拒否する。[実行側](../../../../crates/app/src/daemon/playback_preview.rs)・[接続管理](../../../../crates/app/src/daemon/mod.rs)

画像はプレビューごとに `image_buffers_per_path`（既定3枚）を上限として memfd に保持し、CPU 使用中予算へ計上する。枚数を下げても貸出中の画像は返却まで保持し、新規確保を制限する。`preview_frame` は最新の未読画像と世代・連番・寸法・stride・上下方向、読込用の `/proc/<pid>/fd/<fd>` を返す。受信側は画像を使い終わってから識別子を返却する。返却までは書き換えず、遅い受信側に古いフレームを蓄積しない。`resize_preview` は画像世代を進め、返却待ちの旧画像も枚数と予算に含める。[操作と画像型](../../../../crates/protocol/src/types.rs)・[応答型](../../../../crates/protocol/src/state.rs)

GUI の「Start at login」は共有設定に保存される。`rust-app` パッケージには XDG Autostart エントリが付属する。niri で XDG Autostart を実行するサービスを使っていない場合は、niri の設定に `spawn-at-startup "wallpaperengine-app" "--autostart"` を追加する。設定が有効なとき、保存済みの割当を復元する。[起動処理](../../../../crates/app/src/main.rs)・[Nix パッケージ](../../../../nix/rust-package.nix)

本番の保存・再生は[実行プロセス](../session/README.md)、3画面の提示と独立ウィンドウは[出力](../output/README.md)が所有する。[画像転送の限定実証](../../VALIDATION.md#限定実証の結果2026-11-13)・[残作業](TODO.md)・[性能調査](PERF.md)
