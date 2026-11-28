# CLI・セッション・共有資源

CLI は Workshop ID・ローカルパス・プレイリストと Steam／公式アセットの場所を解決し、同じデスクトップセッションの実行プロセスに要求を渡す。CLI は受付済み操作の結果を待って終了する。再生と保存は実行プロセスが所有する。[探索](../../../../crates/app/src/discovery.rs)・[CLI クライアント](../../../../crates/app/src/cli_client.rs)・[操作型](../../../../crates/protocol/src/types.rs)

Steam の標準パスに加え、`libraryfolders.vdf` に登録された別ライブラリも探す。手動指定には `LWE_STEAM_APP_DIR` に `wallpaper_engine` の絶対パス、`LWE_STEAM_WORKSHOP_DIR` に Workshop ID の親ディレクトリ（通常は `steamapps/workshop/content/431960`）の絶対パスを設定する。CLI、GUI、実行プロセスを同じ設定で起動する。CLI の `--assets-dir` は共通アセットの指定を優先する。[探索](../../../../crates/app/src/discovery.rs)

実行プロセスは対象と要求世代を確認し、準備できた壁紙を出力へ渡す。保存済み割当と実際の再生状態を分けて管理し、設定は共有ロック下で更新する。操作の重複・競合、保存の失敗、別セッションの追従と再試行には結合試験がある。[操作・保存](../../../../crates/app/src/daemon/execution.rs)・[設定](../../../../crates/runtime/src/settings/mod.rs)・[結合試験](../../../../crates/app/tests/control_integration)

プロパティ一覧は描画と独立したワーカーで取得する。Scene の準備・描画は CPU／GPU の予約を使い、変換結果とリンク済みプログラムを再利用する。追跡する割当の合計と、ネイティブライブラリやドライバーを含む実メモリには差がある。[一覧取得](../../../../crates/app/src/daemon/property_query.rs)・[予約の実装と試験](../../../../crates/resources)・[P2 の検証履歴](../../VALIDATION.md#p2--基盤の実装2026-11-13)

[出力・複数画面](../output/README.md)が提示と切替を、[Scene 入力・準備](../scene-input/README.md)がアセットの準備を担当する。[全体計画](../../PLAN.md)・[残作業](TODO.md)・[性能調査](PERF.md)
