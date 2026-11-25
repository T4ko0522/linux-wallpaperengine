## 現在取り掛かっていること

着手中の項目は確認できていない。

## 残作業

1. **入力と通知（P2-3・4、#659・#725・#737）** キャプチャの要求値と長時間 backlog を[測定・是正](perf/capture-backlog.md)する。Rust から MPRIS の取得・更新・利用不可診断を接続し、明示的に D-Bus がない場合も描画を継続できること、実プレーヤーへの問い合わせ頻度とフレーム時間を確認する。[既存の C++ 取得処理](../../../../src/WallpaperEngine/Media/DBusMediaSource.cpp) · [Issue 台帳](../../ISSUES.json)
2. **音声フェードと障害回収（P2-6・8、#448）** [Video のキュー・ループ](../video/PERF.md)、[Web の充填](../web/perf/pcm-buffering.md)の修正後の録音を評価する。他の音声出力、デバイス再接続・準備失敗でも個別音量・ミュート・旧音源の復帰を保ち、span と切替で二重出力しないことを確認する。物理提示と音響出力を校正し、300ms の映像・音声フェードと音声再接続100回を受け入れる。[条件](../../ACCEPTANCE.md)
3. **シーンの音声 API（P3-3、P4-4）** イベント・property 更新から PCM への反映時点を原版と照合する。順次再生・pause／stop・曲送り・ループ、曲切替・seek の通知は[SceneScript の作業](../scene-script/TODO.md)と合わせて確認する。
