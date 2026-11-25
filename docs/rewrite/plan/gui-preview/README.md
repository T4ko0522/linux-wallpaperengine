# GUI・プレビュー

P5 では GPUI の別実行ファイルが壁紙一覧と設定を表示し、CLI と共通のプロトコルで本番操作を依頼する。編集時は実行プロセスに独立プレビューを作り、GUI には描画済み画像を渡す設計である。[プロセスと操作契約](../../../ARCHITECTURE.md#プロセスと操作契約)・[全体計画](../../PLAN.md)

現行のプロトコルにはプレビューの開始・終了と音声指定があり、音声指定の省略時はミュートになる。runtime は接続とビューでプレビュー対象を識別し、使い切りの CLI クライアントはこの操作を拒否する。GPUI の実行ファイル、プレビューの生成・表示、ログイン時起動への接続は残っている。共有設定には自動起動の値を保存できる。[操作型](../../../../crates/protocol/src/types.rs)・[通信試験](../../../../crates/protocol/tests/wire.rs)・[対象の識別](../../../../crates/runtime/src/session/targets.rs)・[クライアント](../../../../crates/app/src/cli_client.rs)・[設定](../../../../crates/runtime/src/settings/mod.rs)

本番の保存・再生は[実行プロセス](../session/README.md)、3画面の提示と独立ウィンドウは[出力](../output/README.md)が所有する。[画像転送の限定実証](../../VALIDATION.md#限定実証の結果2026-11-13)・[残作業](TODO.md)・[性能調査](PERF.md)
