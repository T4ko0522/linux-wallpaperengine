## 現在取り掛かっていること

着手中の項目は確認できていない。

## 残作業

1. **割当と入力（P2-3・5、#169・#438）** Wayland v3 の名前解決と Arch のハングを実機で確認する。稼働中の独立↔span 再割当、部分・全切断と同名復帰を製品 CLI で試し、未接続の割当を保持し、停止指定のないものだけ先頭から再生成することを確かめる。Scene・Web のポインター入力は Wayland の surface 座標を span の配置・scale に合わせて接続した。再配置・回転と出力復帰後の座標を実機で確認する。[模擬 compositor 試験](../../../../crates/platform/src/wayland/wire_tests.rs) · [専用ホストの物理切断試験](../../VALIDATION.md#画面外撮影物理切断互換性の検証2026-11-16)
2. **既存再生オプションと実切替（P2-2、#680・#727）** レイヤー、ハードウェアデコード、Particle・パララックスの無効化、Scene・Video の拡縮と clamp、automute、Scene の描画デバッグと構造出力を通常 CLI へ接続した。全画面停止は only-active と app_id の除外を含み、フェードとプレイリストの時計へ反映する。単一画面で確認した秒・分と時の時計注入、window の秒・周回・失敗回復を基に、3画面／span と window の分／時を検証する。先行準備、フェード開始、提示の実時刻を分け、1〜60 FPS の実頻度も測る。[CLI](../../../../crates/app/src/cli.rs) · [プレイリスト試験](../../../../tests/rewrite/test_daemon_playlist.py) · [独立ウィンドウ試験](../../../../tests/rewrite/test_daemon_window.py)
3. **実デスクトップでの描画・回収（P1、P2-1・8）** frame callback 待ちで Scene の中間フレームを提示できなかった条件を再現し、定常・準備・切替を実機で判定する。[実デスクトップと隔離試験](../../VALIDATION.md#p2--基盤の実装2026-11-13)
4. 最終 Nix 配置での独立ウィンドウ・撮影、[Video の報告素材](../video/TODO.md)・[Web の撮影画素](../web/TODO.md)を確認する。資源回収と耐久は[セッションの受け入れ](../session/TODO.md)で判定する。
