## 現在取り掛かっていること

CEF 158.0.6 でページの凍結要求後もタイマーと AudioContext が進む条件を調査している。

## 残作業

1. **入力と JavaScript への通知（P2-3・4）** Wayland のポインター移動・ボタン・離脱を通常 CLI に接続した。再配置・回転・span での動作を実機で確認する。初回のプロパティ全体・型付き上書き・変更時の差分、一般設定の FPS、MPRIS の曲情報・状態・時間、左右の周波数帯は接続済みで、実作品で確認する。アルバム画像の PNG 化・抽出色・文字色の通知は接続済みで、実プレーヤーの画像切替と通知を確認する。[ホストの制御 API](../../../crates/media/src/web/session.rs) · [公式仕様との対応](../../rewrite/COMPATIBILITY.md) · [音声側の依存](../audio/TODO.md)
2. **初回画像と音声（P2-1・2・6、#680）** 起動時に壁紙の URL を直接開き、0 ms 撮影の反復試験で正常な初回画素を確認した。過去の上側だけが黒くなった条件の特定、低 FPS と先行準備中も進むページ内時計を含む素材での提示・フェード・実音声の確認が残る。[追加検証](../../rewrite/VALIDATION.md#p2--リリース前の追加検証2026-11-28) · [無音の調査](perf/pcm-buffering.md)
3. **配布と回収（P2-7・8、#628）** 最終 Nix 配置で CEF ホスト、ICU・locale・V8 snapshot、RUNPATH、実ページの撮影と終了を確認した。報告された Arch／Ubuntu 配布物は今回未入手。親異常終了・高負荷・resize 中・終了期限超過で子孫、音声、共有領域を回収できることを製品で確認する。[最終 Nix の結果](../../rewrite/VALIDATION.md#機能別計画の追加検証2026-11-29) · [CEF 試験](../../../crates/media/tests/web_cef.rs) · [合否条件](../../rewrite/ACCEPTANCE.md)
4. **一時停止（P2-2）** CEF 158.0.6 の `paused_page_freezes_timers_and_audio_then_applies_pending_properties` が単独でも失敗した。`Page.setWebLifecycleState` は成功応答でも、250 msの停止中にタイマーが6→31回、AudioContext が0.1016→0.3512秒と進み、`document.visibilityState` は `visible` だった。凍結要求と `WasHidden` の順序変更、JavaScript 完了待ちの試作でも解消していない。OSR の可視性と凍結の成立条件を調べ、停止中の時計と再開後の差分反映を同じ試験で確認する。記録は `.cache/rewrite/media-plan-20261129/cef-{current,pause-single,pause-values-warm}.log` に保存した。

音声生成を外した同一タイマーの対照は通過した。Chromium の音声ループバックは `stay_hidden=false` でページを可視に保ち、Blink は可視ページへの凍結を拒否する。CEF の公開 API で既存キャプチャを即時停止する手段は確認できていない。対照の記録は `.cache/rewrite/media-plan-20261129/cef-pause-no-audio.log`。[ループバックの登録](https://chromium.googlesource.com/chromium/src/+/lkgr/content/browser/media/forwarding_audio_stream_factory.cc) · [Chromium 158 の凍結条件](https://raw.githubusercontent.com/chromium/chromium/158.0.8127.89/third_party/blink/renderer/platform/scheduler/main_thread/page_scheduler_impl.cc)
