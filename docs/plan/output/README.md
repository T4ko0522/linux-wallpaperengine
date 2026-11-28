# 出力・複数画面とプレイリスト

画面への割当、壁紙の提示、独立ウィンドウと画面外撮影を担当する。通常 CLI の要求を常駐プロセスが受け、画面別なら独立したセッション、span なら一つのセッションを用意する。niri では Scene・Video・Web の3画面独立と span をそれぞれ起動して確認した。[割当](../../../crates/runtime/src/routing.rs) · [描画と提示](../../../crates/app/src/render/scene_backend.rs) · [3画面の検証](../../rewrite/VALIDATION.md#p2--通常cliの3画面独立span再生2026-11-14)

タイマーはカタログから次項目を選び、通常の準備・フェードへ渡す。独立ウィンドウでは表示中に次の1件を無音で準備する。初回の提示完了で CLI が終了し、その後も再生は続く。撮影は本番と別の無音セッションで、再生開始から指定時間後の画像を保存する。[プレイリスト](../../../crates/app/src/playlist/playback.rs) · [ウィンドウ](../../../crates/app/src/daemon/playback_window.rs) · [撮影](../../../crates/app/src/daemon/playback_capture.rs) · [撮影・切断試験](../../rewrite/VALIDATION.md#画面外撮影物理切断互換性の検証2026-11-16)

全画面停止は foreign-toplevel-management v2 以降の状態を使う。`only-active` と app_id の大文字小文字を区別しない部分一致除外を適用し、フェードと、`updateonpause` が無効なプレイリストの時計を止める。プロトコルが使えない場合は診断を記録して再生を継続する。[検出](../../../crates/platform/src/wayland/fullscreen.rs) · [停止中の時計](../../../crates/app/tests/control_integration/playlists.rs)

複数出力の切替時刻と音量は[音声](../audio/README.md)、各素材の初回準備は [Video](../video/README.md) と [Web](../web/README.md) を参照する。[残作業](TODO.md) · [性能調査](PERF.md) · [全体計画](../../rewrite/PLAN.md)
